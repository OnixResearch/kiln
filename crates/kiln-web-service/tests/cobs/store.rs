const MAX_OBJECTS: usize = 32;

pub struct ObjectFixture {
    pub type_name: &'static str,
    pub root: git2::Oid,
    pub left: git2::Oid,
    pub right: git2::Oid,
    pub expected_operations: std::collections::BTreeMap<String, serde_json::Value>,
    pub expected_tips: serde_json::Value,
}

pub struct Fixture {
    _root: tempfile::TempDir,
    pub repository: git2::Repository,
    pub objects: Vec<ObjectFixture>,
}

struct BranchCommits {
    root_id: git2::Oid,
    left: git2::Oid,
    right: git2::Oid,
    root_message: String,
    left_message: String,
    right_message: String,
    root_actions: Vec<serde_json::Value>,
    left_actions: Vec<serde_json::Value>,
    right_actions: Vec<serde_json::Value>,
}

fn record_branch_commits(
    repository: &git2::Repository,
    index: usize,
    type_name: &'static str,
    anchors: (git2::Oid, git2::Oid),
) -> crate::helpers::TestResult<BranchCommits> {
    let (resource, related) = anchors;
    let root_message =
        format!("Object {index}: {type_name}\n\nInitial observation, not reduced state.\n");
    let root_actions = vec![
        serde_json::json!({"type":"create", "title":format!("Fixture {index}"), "body":"<script>alert('inert')</script>\nraw text"}),
        serde_json::json!({"type":"metadata", "nested":{"number":index,"enabled":true,"unset":null},"items":[1,"two"]}),
    ];
    // Root has a non-COB parent without a trailer: history must stop at the selected ID.
    let root_id = crate::helpers::record_operation(
        repository,
        &crate::helpers::RecordSpec {
            type_name,
            message: &root_message,
            actions: &root_actions,
            parents: &[resource],
        },
    )?;
    let left_actions = vec![serde_json::json!({"type":"comment", "body":"left update"})];
    let left_message =
        format!("Left update {index}\n\nRad-Resource: {resource}\nRad-Related: {related}\n");
    let left = crate::helpers::record_operation(
        repository,
        &crate::helpers::RecordSpec {
            type_name,
            message: &left_message,
            actions: &left_actions,
            parents: &[root_id, resource, related],
        },
    )?;
    let right_actions = vec![serde_json::json!({"type":"comment", "body":"right update"})];
    let right_message = format!("Right update {index}\n");
    let right = crate::helpers::record_operation(
        repository,
        &crate::helpers::RecordSpec {
            type_name,
            message: &right_message,
            actions: &right_actions,
            parents: &[root_id],
        },
    )?;
    Ok(BranchCommits {
        root_id,
        left,
        right,
        root_message,
        left_message,
        right_message,
        root_actions,
        left_actions,
        right_actions,
    })
}

fn create_object_tips(
    repository: &git2::Repository,
    type_name: &'static str,
    commits: &BranchCommits,
) -> crate::helpers::TestResult<serde_json::Value> {
    let tips = [
        (
            format!("refs/cobs/{type_name}/{}", commits.root_id),
            commits.left,
        ),
        (
            format!(
                "refs/namespaces/alice/refs/cobs/{type_name}/{}",
                commits.root_id
            ),
            commits.right,
        ),
        (
            format!(
                "refs/namespaces/bob/refs/cobs/{type_name}/{}",
                commits.root_id
            ),
            commits.root_id,
        ),
    ];
    for (name, tip) in &tips {
        crate::helpers::create_reference(repository, name, *tip, false, "fixture")?;
    }
    Ok(serde_json::json!(
        tips.iter()
            .map(|(name, tip)| serde_json::json!({"reference": name, "operation_id": tip.to_string()}))
            .collect::<Vec<_>>()
    ))
}

fn build_object_fixture(
    repository: &git2::Repository,
    index: usize,
    type_name: &'static str,
    anchors: (git2::Oid, git2::Oid),
) -> crate::helpers::TestResult<ObjectFixture> {
    let (resource, related) = anchors;
    let commits = record_branch_commits(repository, index, type_name, anchors)?;
    let expected_tips = create_object_tips(repository, type_name, &commits)?;
    let expected_operations = crate::model::build_expected_operations(
        repository,
        &[
            crate::model::OperationSpec {
                id: commits.root_id,
                message: &commits.root_message,
                git_parents: &[resource],
                history_parents: &[resource],
                actions: &commits.root_actions,
            },
            crate::model::OperationSpec {
                id: commits.left,
                message: &commits.left_message,
                git_parents: &[commits.root_id, resource, related],
                history_parents: &[commits.root_id],
                actions: &commits.left_actions,
            },
            crate::model::OperationSpec {
                id: commits.right,
                message: &commits.right_message,
                git_parents: &[commits.root_id],
                history_parents: &[commits.root_id],
                actions: &commits.right_actions,
            },
        ],
    )?;
    Ok(ObjectFixture {
        type_name,
        root: commits.root_id,
        left: commits.left,
        right: commits.right,
        expected_operations,
        expected_tips,
    })
}

impl Fixture {
    pub fn new() -> crate::helpers::TestResult<Self> {
        let root = tempfile::tempdir()?;
        let repository = git2::Repository::init_bare(root.path().join("private-cob-store.git"))?;
        // Deliberately not COB commits. Following these parents would fail manifest admission.
        let resource = crate::helpers::operation(
            &repository,
            &[("source", b"resource".to_vec())],
            "resource",
            &[],
        )?;
        let related = crate::helpers::operation(
            &repository,
            &[("source", b"related".to_vec())],
            "related",
            &[],
        )?;
        let mut objects = Vec::with_capacity(kiln_review_core::cob::INITIAL_CAIRN_TYPES.len());
        for (index, type_name) in kiln_review_core::cob::INITIAL_CAIRN_TYPES.into_iter().enumerate() {
            if objects.len() >= MAX_OBJECTS {
                return Err("fixture object limit exceeded".into());
            }
            objects.push(build_object_fixture(
                &repository,
                index,
                type_name,
                (resource, related),
            )?);
        }
        // An unrelated producer's refs and ordinary source refs are not Onix objects.
        crate::helpers::create_reference(
            &repository,
            "refs/cobs/org.example.other/not-an-onix-id",
            resource,
            false,
            "fixture",
        )?;
        crate::helpers::create_reference(
            &repository,
            "refs/heads/main",
            resource,
            false,
            "fixture",
        )?;
        Ok(Self {
            _root: root,
            repository,
            objects,
        })
    }

    pub fn browser(&self) -> crate::helpers::TestResult<kiln_web_service::cobs::Browser> {
        crate::helpers::browser(vec![crate::helpers::policy(
            "onix",
            crate::helpers::NATIVE_ID,
            self.repository.path(),
        )])
    }

    pub fn assert_private(
        &self,
        response: &kiln_web_service::engine::ApiResponse,
    ) -> crate::helpers::TestResult {
        let body = String::from_utf8(response.body.clone())?;
        let path_str = self
            .repository
            .path()
            .to_str()
            .ok_or("repository path is not utf-8")?;
        assert!(!body.contains(path_str));
        assert!(!body.contains("private-cob-store.git"));
        assert!(!body.contains("git_directory"));
        Ok(())
    }
}
