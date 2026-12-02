//! Bounded native Git framing readers for COB references, commits, trees, and blobs.

const MAX_REFS: usize = 16_384;
const MAX_COMMIT_BYTES: usize = 65_536;
const MAX_TREE_BYTES: usize = 65_536;
const MAX_MANIFEST_BYTES: usize = 4096;
const MAX_TREE_ENTRIES: usize = 256;
const BLOB_MODE: i32 = 0o100644;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct RefTip {
    pub(super) reference: String,
    pub(super) operation_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    #[serde(alias = "typename")]
    type_name: String,
    #[serde(default = "manifest_version")]
    version: usize,
}

const fn manifest_version() -> usize {
    1
}

pub(super) fn is_oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn open(policy: &super::RepositoryPolicy) -> Result<git2::Repository, ()> {
    let metadata = std::fs::symlink_metadata(&policy.git_directory).map_err(|_| ())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(());
    }
    git2::Repository::open_ext(
        &policy.git_directory,
        git2::RepositoryOpenFlags::NO_SEARCH | git2::RepositoryOpenFlags::NO_DOTGIT,
        std::iter::empty::<&std::ffi::OsStr>(),
    )
    .map_err(|_| ())
}

pub(super) fn commit(
    repository: &git2::Repository,
    oid: git2::Oid,
) -> Result<git2::Commit<'_>, ()> {
    let (size, kind) = repository
        .odb()
        .map_err(|_| ())?
        .read_header(oid)
        .map_err(|_| ())?;
    if kind != git2::ObjectType::Commit || size > MAX_COMMIT_BYTES {
        return Err(());
    }
    repository.find_commit(oid).map_err(|_| ())
}

pub(super) fn tree<'repo>(
    repository: &'repo git2::Repository,
    commit: &git2::Commit<'repo>,
) -> Result<git2::Tree<'repo>, ()> {
    let (size, kind) = repository
        .odb()
        .map_err(|_| ())?
        .read_header(commit.tree_id())
        .map_err(|_| ())?;
    if kind != git2::ObjectType::Tree || size > MAX_TREE_BYTES {
        return Err(());
    }
    repository.find_tree(commit.tree_id()).map_err(|_| ())
}

pub(super) fn blob<'repo>(
    repository: &'repo git2::Repository,
    entry: &git2::TreeEntry<'_>,
    maximum: usize,
) -> Result<git2::Blob<'repo>, ()> {
    if entry.filemode() != BLOB_MODE {
        return Err(());
    }
    let (size, kind) = repository
        .odb()
        .map_err(|_| ())?
        .read_header(entry.id())
        .map_err(|_| ())?;
    if kind != git2::ObjectType::Blob || size > maximum {
        return Err(());
    }
    repository.find_blob(entry.id()).map_err(|_| ())
}

pub(super) fn manifest(
    repository: &git2::Repository,
    tree: &git2::Tree<'_>,
    type_name: &str,
) -> Result<(), ()> {
    if tree.len() > MAX_TREE_ENTRIES {
        return Err(());
    }
    let entry = tree.get_name("manifest").ok_or(())?;
    let bytes = blob(repository, &entry, MAX_MANIFEST_BYTES)?;
    let parsed: Manifest = serde_json::from_slice(bytes.content()).map_err(|_| ())?;
    if parsed.type_name != type_name || parsed.version != 1 {
        return Err(());
    }
    Ok(())
}

fn object_ref(name: &str) -> Result<Option<(&str, &str)>, ()> {
    let rest = if let Some(rest) = name.strip_prefix("refs/cobs/") {
        rest
    } else if let Some(rest) = name.strip_prefix("refs/namespaces/") {
        let Some((namespace, rest)) = rest.split_once("/refs/cobs/") else {
            return Ok(None);
        };
        if namespace.is_empty() || namespace.contains('/') {
            return Err(());
        }
        rest
    } else {
        return Ok(None);
    };
    let Some((type_name, object)) = rest.split_once('/') else {
        return Err(());
    };
    if !super::supported_type(type_name) {
        return Ok(None);
    }
    if !is_oid(object) {
        return Err(());
    }
    Ok(Some((type_name, object)))
}

pub(super) fn scan(
    repository: &git2::Repository,
) -> Result<std::collections::BTreeMap<(String, String), Vec<RefTip>>, ()> {
    let mut objects: std::collections::BTreeMap<(String, String), Vec<RefTip>> =
        std::collections::BTreeMap::new();
    for (index, reference) in repository.references().map_err(|_| ())?.enumerate() {
        if index >= MAX_REFS {
            return Err(());
        }
        let reference = reference.map_err(|_| ())?;
        let name = reference.name().map_err(|_| ())?;
        let Some((type_name, object_id)) = object_ref(name)? else {
            continue;
        };
        let target = reference.target().ok_or(())?;
        let tip = commit(repository, target)?;
        manifest(repository, &tree(repository, &tip)?, type_name)?;
        let entry_key = (type_name.to_owned(), object_id.to_owned());
        if objects.len() >= super::MAX_OBJECTS && !objects.contains_key(&entry_key) {
            return Err(());
        }
        let tips = match objects.entry(entry_key) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Vec::new()),
        };
        if tips.len() >= super::MAX_REF_TIPS {
            return Err(());
        }
        tips.push(RefTip {
            reference: name.to_owned(),
            operation_id: target.to_string(),
        });
    }
    for tips in objects.values_mut() {
        tips.sort_by(|left, right| left.reference.cmp(&right.reference));
    }
    Ok(objects)
}
