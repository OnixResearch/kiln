//! Fixed-seed PR properties with an explicit scheduled lane and read-only promoted replay.
//!
//! No `PROPTEST_*` environment variable changes either lane.

mod schedule;

use proptest::test_runner::FailurePersistence;

// r[impl campaign.methodology.adequacy]
const PROMOTED: &str = include_str!("../../../../../assurance/property-regressions.tsv");

/// Fixed `ChaCha` seed shared by every property; the same build always generates the same cases.
pub(crate) const RNG_SEED: u64 = 0x4341_4d50_4149_474e;
/// Cases for properties over directly generated campaign inputs.
pub(crate) const INPUT_CASES: u32 = 256;
/// Cases for properties over generated control histories (each rebuilds every prefix).
pub(crate) const HISTORY_CASES: u32 = 128;
/// Shrink iterations after a failure; bounded so a failing run still ends quickly.
const SHRINK_ITERATIONS: u32 = 512;
/// Zero disables the wall-clock shrink limit, keeping shrinking a pure function of the seed.
const SHRINK_TIME_LIMIT_MS: u32 = 0;
/// Local and global filter rejections; the suite's strategies never filter.
const MAX_LOCAL_REJECTS: u32 = 1024;
const MAX_GLOBAL_REJECTS: u32 = 1024;
/// Regenerations allowed for dependent (`prop_flat_map`) strategies.
const MAX_FLAT_MAP_REGENS: u32 = 1024;
/// Size range for collection strategies without an explicit size.
const DEFAULT_SIZE_RANGE: usize = 16;
/// No per-case runner output.
const VERBOSITY: u32 = 0;

#[derive(Clone, Copy)]
struct RunInput {
    cases: u32,
    seed: u64,
}

impl RunInput {
    const fn new(cases: u32, seed: u64) -> Self {
        debug_assert!(cases > 0);
        Self { cases, seed }
    }

    const fn quick(cases: u32) -> Self {
        Self::new(cases, RNG_SEED)
    }
}

const fn settings(
    input: RunInput,
    failure_persistence: Option<Box<dyn FailurePersistence>>,
) -> proptest::test_runner::Config {
    proptest::test_runner::Config {
        cases: input.cases,
        max_local_rejects: MAX_LOCAL_REJECTS,
        max_global_rejects: MAX_GLOBAL_REJECTS,
        max_flat_map_regens: MAX_FLAT_MAP_REGENS,
        failure_persistence,
        source_file: None,
        test_name: None,
        max_shrink_time: SHRINK_TIME_LIMIT_MS,
        max_shrink_iters: SHRINK_ITERATIONS,
        max_default_size_range: DEFAULT_SIZE_RANGE,
        result_cache: proptest::test_runner::noop_result_cache,
        verbose: VERBOSITY,
        rng_algorithm: proptest::test_runner::RngAlgorithm::ChaCha,
        rng_seed: proptest::test_runner::RngSeed::Fixed(input.seed),
        _non_exhaustive: (),
    }
}

/// Runs the named property, replaying its promoted failures before generating cases.
pub(crate) fn check<S>(
    cases: u32,
    strategy: &S,
    property: impl Fn(S::Value) -> Result<(), String>,
) -> Result<(), String>
where
    S: proptest::strategy::Strategy,
{
    let current = std::thread::current();
    let name = current
        .name()
        .ok_or_else(|| String::from("property must run in a named test"))?;
    let promoted = Catalog(PROMOTED).seeds_for(name)?;
    if let Some(scheduled) = schedule::Scheduled::for_property(name, cases)? {
        return scheduled.run(name, promoted, strategy, property);
    }
    let persistence = Persistence {
        promoted,
        saved: None,
    };
    run(RunInput::quick(cases), persistence, strategy, property)
}

struct Catalog<'a>(&'a str);

impl Catalog<'_> {
    fn seeds_for(&self, name: &str) -> Result<Vec<proptest::test_runner::PersistedSeed>, String> {
        let matching_rows = self
            .rows()
            .filter(|line| {
                line.strip_prefix(name)
                    .is_some_and(|tail| tail.starts_with('\t'))
            })
            .count();
        let mut seeds = Vec::with_capacity(matching_rows);
        for line in self.rows() {
            let (property, seed) = Self::parse_row(line)?;
            if property == name && !seeds.contains(&seed) {
                seeds.push(seed);
            }
        }
        Ok(seeds)
    }

    fn rows(&self) -> impl Iterator<Item = &str> {
        self.0
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
    }

    fn parse_row(line: &str) -> Result<(&str, proptest::test_runner::PersistedSeed), String> {
        let (property, encoded) = line
            .split_once('\t')
            .ok_or_else(|| format!("invalid property regression row: {line}"))?;
        if !encoded.starts_with("cc ") {
            return Err(format!(
                "property regression for {property} must use ChaCha"
            ));
        }
        let seed = encoded
            .parse::<proptest::test_runner::PersistedSeed>()
            .map_err(|()| format!("invalid property regression seed for {property}"))?;
        Ok((property, seed))
    }
}

type SavedSeed = std::sync::Arc<std::sync::Mutex<Option<proptest::test_runner::PersistedSeed>>>;

#[derive(Clone, Debug)]
struct Persistence {
    promoted: Vec<proptest::test_runner::PersistedSeed>,
    saved: Option<SavedSeed>,
}

impl FailurePersistence for Persistence {
    fn load_persisted_failures2(
        &self,
        _: Option<&'static str>,
    ) -> Vec<proptest::test_runner::PersistedSeed> {
        self.promoted.clone()
    }

    fn save_persisted_failure2(
        &mut self,
        _: Option<&'static str>,
        seed: proptest::test_runner::PersistedSeed,
        _: &dyn core::fmt::Debug,
    ) {
        if let Some(saved) = &self.saved
            && let Ok(mut slot) = saved.lock()
        {
            *slot = Some(seed);
        }
    }

    fn box_clone(&self) -> Box<dyn FailurePersistence> {
        Box::new(self.clone())
    }

    fn eq(&self, other: &dyn FailurePersistence) -> bool {
        let Some(candidate) = other.as_any().downcast_ref::<Self>() else {
            return false;
        };
        self.promoted.eq(&candidate.promoted)
            && self
                .saved
                .as_ref()
                .map(std::sync::Arc::as_ptr)
                .eq(&candidate.saved.as_ref().map(std::sync::Arc::as_ptr))
    }

    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
}

fn run<S: proptest::strategy::Strategy>(
    input: RunInput,
    persistence: Persistence,
    strategy: &S,
    property: impl Fn(S::Value) -> Result<(), String>,
) -> Result<(), String> {
    let persistence = (!persistence.promoted.is_empty() || persistence.saved.is_some())
        .then(|| Box::new(persistence) as Box<dyn FailurePersistence>);
    proptest::test_runner::TestRunner::new(settings(input, persistence))
        .run(strategy, |value| {
            property(value).map_err(proptest::test_runner::TestCaseError::fail)
        })
        .map_err(|error| format!("{error}"))
}

// r[verify campaign.methodology.adequacy]
#[test]
fn a_generated_failure_seed_replays_before_fresh_cases() -> Result<(), String> {
    let capture = std::sync::Arc::new(std::sync::Mutex::new(None));
    let strategy = proptest::arbitrary::any::<u64>();
    let fail = |_| Err(String::from("control failure"));
    let first = run(
        RunInput::quick(1),
        Persistence {
            promoted: Vec::new(),
            saved: Some(capture.clone()),
        },
        &strategy,
        fail,
    );
    let seed = capture
        .lock()
        .map_err(|error| format!("{error}"))?
        .clone()
        .ok_or_else(|| String::from("control failure did not capture a replay seed"))?;
    let text = format!("control\t{seed}\n");
    let catalog = Catalog(&text);
    let promoted = catalog.seeds_for("control")?;
    assert!(first.is_err());
    let replay = run(
        RunInput::new(1, !RNG_SEED),
        Persistence {
            promoted,
            saved: None,
        },
        &strategy,
        fail,
    );
    assert_eq!(first, replay);
    assert!(
        catalog
            .seeds_for("other")
            .is_ok_and(|seeds| seeds.is_empty())
    );
    assert!(
        Catalog("control\tcc not-a-seed")
            .seeds_for("control")
            .is_err()
    );
    Ok(())
}
