//! Scheduling and failure-file output for the integration test target only.

// The adequacy shell sets the pair only for the Cargo build of this test target.
// Cargo fingerprints `option_env!` values in rustc dep-info: adding, changing, or
// removing either fixture input invalidates the compiled test. No build script is needed.
const BUILD_SEED: Option<&str> = option_env!("CAMPAIGN_TEST_PROPERTY_SEED");
const BUILD_FAILURE_DIR: Option<&str> = option_env!("CAMPAIGN_TEST_PROPERTY_FAILURE_DIR");
const CASE_MULTIPLIER: u32 = 10;

pub(super) struct Scheduled {
    input: super::RunInput,
    failure_path: std::path::PathBuf,
}

impl Scheduled {
    pub(super) fn for_property(name: &str, quick_cases: u32) -> Result<Option<Self>, String> {
        let (seed, directory) = match (BUILD_SEED, BUILD_FAILURE_DIR) {
            (None, None) => return Ok(None),
            (Some(seed), Some(directory)) => (seed, std::path::Path::new(directory)),
            _ => {
                return Err(String::from(
                    "scheduled properties require both seed and failure directory",
                ));
            }
        };
        let seed = seed
            .parse::<u64>()
            .map_err(|_| String::from("scheduled property seed must be a decimal u64"))?;
        let failure_path = failure_file(name, directory)?;
        let cases = quick_cases
            .checked_mul(CASE_MULTIPLIER)
            .ok_or_else(|| String::from("scheduled property case count overflow"))?;
        Ok(Some(Self {
            input: super::RunInput::new(cases, seed),
            failure_path,
        }))
    }

    pub(super) fn run<S: proptest::strategy::Strategy>(
        &self,
        name: &str,
        promoted: Vec<proptest::test_runner::PersistedSeed>,
        strategy: &S,
        property: impl Fn(S::Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let super::RunInput { cases, seed } = self.input;
        eprintln!(
            "adequacy-property: {name} seed={seed} cases={cases} failure={}",
            self.failure_path.display()
        );
        let capture = std::sync::Arc::new(std::sync::Mutex::new(None));
        let persistence = super::Persistence {
            promoted,
            saved: Some(capture.clone()),
        };
        let result = super::run(self.input, persistence, strategy, property);
        persist_failure(name, &self.failure_path, &capture)?;
        result
    }
}

fn persist_failure(
    name: &str,
    failure_path: &std::path::Path,
    capture: &super::SavedSeed,
) -> Result<(), String> {
    let saved = capture
        .lock()
        .map_err(|error| format!("could not retrieve failure seed: {error}"))?;
    let Some(seed) = saved.as_ref() else {
        return Ok(());
    };
    let path = failure_path.display();
    std::fs::write(failure_path, format!("{name}\t{seed}\n"))
        .map_err(|error| format!("could not persist property failure to {path}: {error}"))?;
    eprintln!("adequacy-property: persisted {name} failure to {path}");
    Ok(())
}

fn failure_file(name: &str, directory: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(String::from(
            "scheduled failure directory must exist and be absolute",
        ));
    }
    if !name
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b':'))
    {
        return Err(format!("cannot persist an invalid test name: {name}"));
    }
    Ok(directory.join(format!("{}.tsv", name.replace("::", "--"))))
}
