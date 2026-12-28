use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use super::systemd_parse::{
    FstabMountEntry, LoadedGenerationUnits, ParsedSystemdUnit, apply_systemd_unit_text,
    expand_template_specifiers, is_masked_to_dev_null, is_supported_unit_filename,
    is_template_unit_name, parse_fstab_text, read_bounded_utf8_allowing_unit_symlink,
    resolve_unit_alias, split_template_instance,
};
use super::{
    MAX_CONFIG_FILE_BYTES, MAX_SYSTEMD_UNIT_BYTES, MAX_SYSTEMD_UNIT_FILES,
    MAX_SYSTEMD_UNIT_FILES_USIZE,
};

pub(super) fn load_systemd_units_and_fstab(generation_dir: &Path) -> LoadedGenerationUnits {
    let mut units: BTreeMap<String, ParsedSystemdUnit> = BTreeMap::new();
    let mut template_sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unit_aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut masked_units: BTreeSet<String> = BTreeSet::new();
    let mut fstab_mounts: Vec<FstabMountEntry> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut raw_content_entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    if !generation_dir.exists() {
        errors.push(format!(
            "generation directory '{}' does not exist",
            generation_dir.display()
        ));
        return LoadedGenerationUnits {
            units,
            template_sources,
            unit_aliases,
            masked_units,
            fstab_mounts,
            errors,
            raw_content_entries,
        };
    }

    let systemd_dir = generation_dir.join("etc/systemd/system");
    if !systemd_dir.is_dir() {
        errors.push(format!(
            "missing systemd unit directory '{}'",
            systemd_dir.display()
        ));
        return LoadedGenerationUnits {
            units,
            template_sources,
            unit_aliases,
            masked_units,
            fstab_mounts,
            errors,
            raw_content_entries,
        };
    }

    let entries = match fs::read_dir(&systemd_dir) {
        Ok(read_dir) => read_dir,
        Err(err) => {
            errors.push(format!("failed to list '{}': {err}", systemd_dir.display()));
            return LoadedGenerationUnits {
                units,
                template_sources,
                unit_aliases,
                masked_units,
                fstab_mounts,
                errors,
                raw_content_entries,
            };
        }
    };

    let mut base_unit_files: Vec<(String, PathBuf)> = Vec::new();
    let mut dropin_dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut wants_dirs: Vec<PathBuf> = Vec::new();
    let mut seen_entries = 0usize;

    for entry_res in entries {
        seen_entries = seen_entries.saturating_add(1);
        if seen_entries > MAX_SYSTEMD_UNIT_FILES_USIZE {
            errors.push(format!(
                "systemd unit directory '{}' exceeds bound of {MAX_SYSTEMD_UNIT_FILES} entries",
                systemd_dir.display()
            ));
            break;
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                errors.push(format!(
                    "failed to read entry in '{}': {err}",
                    systemd_dir.display()
                ));
                continue;
            }
        };
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            errors.push(format!("non-UTF-8 entry in '{}'", systemd_dir.display()));
            continue;
        };
        let path = entry.path();
        if let Some(base_unit) = name.strip_suffix(".d")
            && is_supported_unit_filename(base_unit)
            && path.is_dir()
        {
            dropin_dirs.push((base_unit.to_owned(), path));
        } else if (name.ends_with(".wants") || name.ends_with(".requires")) && path.is_dir() {
            wants_dirs.push(path);
        } else if is_supported_unit_filename(&name) {
            base_unit_files.push((name, path));
        }
    }

    base_unit_files.sort_by(|a, b| a.0.cmp(&b.0));
    dropin_dirs.sort_by(|a, b| a.0.cmp(&b.0));
    wants_dirs.sort();

    // Track explicit template instance names referenced via symlinks or `.wants`/`.requires`.
    let mut referenced_template_instances: BTreeSet<String> = BTreeSet::new();

    for (unit_name, path) in &base_unit_files {
        match is_masked_to_dev_null(path) {
            Ok(true) => {
                let _ = masked_units.insert(unit_name.clone());
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    b"SYMLINK:/dev/null".to_vec(),
                );
                continue;
            }
            Ok(false) => {}
            Err(err) => {
                errors.push(err.to_string());
                continue;
            }
        }
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            if !path.exists() {
                let target_display = fs::read_link(path)
                    .map_or_else(|_| "<unreadable>".to_owned(), |t| t.display().to_string());
                errors.push(format!(
                    "dangling symlink systemd unit '{unit_name}' -> '{target_display}'"
                ));
                continue;
            }
            if let Ok(link_target) = fs::read_link(path)
                && let Some(target_name) = link_target.file_name().and_then(std::ffi::OsStr::to_str)
                && is_supported_unit_filename(target_name)
                && target_name != unit_name
            {
                if is_template_unit_name(target_name)
                    && split_template_instance(unit_name).is_some()
                {
                    // Template instance symlink (e.g. `foo@bar.service -> foo@.service`):
                    // instantiate from template rather than collapsing into a single alias node.
                    let _ = referenced_template_instances.insert(unit_name.clone());
                    let _ = raw_content_entries.insert(
                        format!("etc/systemd/system/{unit_name}"),
                        format!("TEMPLATE_LINK:{target_name}").into_bytes(),
                    );
                    continue;
                }
                // Unit alias symlink (e.g. `alias.service -> real.service`): resolve to canonical target.
                let _ = unit_aliases.insert(unit_name.clone(), target_name.to_owned());
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    format!("ALIAS_LINK:{target_name}").into_bytes(),
                );
                continue;
            }
        }
        if !path.is_file() {
            continue;
        }
        match read_bounded_utf8_allowing_unit_symlink(path, MAX_SYSTEMD_UNIT_BYTES) {
            Ok(content) => {
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    content.as_bytes().to_vec(),
                );
                if is_template_unit_name(unit_name) {
                    template_sources
                        .entry(unit_name.clone())
                        .or_default()
                        .push(content);
                } else {
                    let parsed = units.entry(unit_name.clone()).or_default();
                    apply_systemd_unit_text(parsed, &content);
                }
            }
            Err(err) => errors.push(err.to_string()),
        }
    }

    // Collect template instances enabled under `*.wants/` and `*.requires/`.
    for wdir in &wants_dirs {
        if let Ok(rd) = fs::read_dir(wdir) {
            let mut names: Vec<String> = rd
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
                .collect();
            names.sort();
            for name in names {
                if is_supported_unit_filename(&name) && split_template_instance(&name).is_some() {
                    let _ = referenced_template_instances.insert(name);
                }
            }
        }
    }

    // Collect drop-in contents in sorted order (both concrete units and templates).
    let mut instance_dropins: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (base_unit, dir_path) in &dropin_dirs {
        if masked_units.contains(base_unit) {
            continue;
        }
        let dropin_entries = match fs::read_dir(dir_path) {
            Ok(rd) => rd,
            Err(err) => {
                errors.push(format!(
                    "failed to read drop-in directory '{}': {err}",
                    dir_path.display()
                ));
                continue;
            }
        };
        let mut conf_files: Vec<(String, PathBuf)> = Vec::new();
        for item_res in dropin_entries {
            let item = match item_res {
                Ok(i) => i,
                Err(err) => {
                    errors.push(format!(
                        "failed to read drop-in entry in '{}': {err}",
                        dir_path.display()
                    ));
                    continue;
                }
            };
            let Some(fname) = item.file_name().to_str().map(ToOwned::to_owned) else {
                errors.push(format!("non-UTF-8 drop-in in '{}'", dir_path.display()));
                continue;
            };
            if fname.ends_with(".conf") {
                conf_files.push((fname, item.path()));
            }
        }
        conf_files.sort_by(|a, b| a.0.cmp(&b.0));
        for (fname, conf_path) in conf_files {
            if !conf_path.is_file() {
                continue;
            }
            match read_bounded_utf8_allowing_unit_symlink(&conf_path, MAX_SYSTEMD_UNIT_BYTES) {
                Ok(content) => {
                    let _ = raw_content_entries.insert(
                        format!("etc/systemd/system/{base_unit}.d/{fname}"),
                        content.as_bytes().to_vec(),
                    );
                    if is_template_unit_name(base_unit) {
                        template_sources
                            .entry(base_unit.clone())
                            .or_default()
                            .push(content);
                    } else if split_template_instance(base_unit).is_some()
                        && !units.contains_key(base_unit)
                    {
                        let _ = referenced_template_instances.insert(base_unit.clone());
                        instance_dropins
                            .entry(base_unit.clone())
                            .or_default()
                            .push(content);
                    } else {
                        let canonical = resolve_unit_alias(base_unit, &unit_aliases);
                        let parsed = units.entry(canonical).or_default();
                        apply_systemd_unit_text(parsed, &content);
                    }
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
    }

    // Register `[Install] Alias=` directives from all parsed units.
    let mut install_aliases: Vec<(String, String)> = Vec::new();
    for (unit_name, parsed) in &units {
        for alias in &parsed.aliases {
            if is_supported_unit_filename(alias) && alias != unit_name {
                install_aliases.push((alias.clone(), unit_name.clone()));
            }
        }
        for dep in parsed.before.iter().chain(parsed.after.iter()) {
            if is_supported_unit_filename(dep) && split_template_instance(dep).is_some() {
                let _ = referenced_template_instances.insert(dep.clone());
            }
        }
    }
    for (alias, target) in install_aliases {
        let _ = unit_aliases.entry(alias).or_insert(target);
    }

    // Instantiate every referenced template instance from its `foo@.service` template.
    let mut instantiated_queue: VecDeque<String> =
        referenced_template_instances.into_iter().collect();
    let mut seen_instances: BTreeSet<String> = BTreeSet::new();
    while let Some(inst_name) = instantiated_queue.pop_front() {
        if !seen_instances.insert(inst_name.clone())
            || masked_units.contains(&inst_name)
            || units.contains_key(&inst_name)
        {
            continue;
        }
        if let Some((template_name, prefix, instance)) = split_template_instance(&inst_name)
            && let Some(sources) = template_sources.get(&template_name)
        {
            let mut parsed = ParsedSystemdUnit::default();
            for src in sources {
                let expanded = expand_template_specifiers(src, &inst_name, &prefix, &instance);
                apply_systemd_unit_text(&mut parsed, &expanded);
            }
            if let Some(extra_dropins) = instance_dropins.get(&inst_name) {
                for src in extra_dropins {
                    let expanded = expand_template_specifiers(src, &inst_name, &prefix, &instance);
                    apply_systemd_unit_text(&mut parsed, &expanded);
                }
            }
            for dep in parsed.before.iter().chain(parsed.after.iter()) {
                if is_supported_unit_filename(dep)
                    && split_template_instance(dep).is_some()
                    && !seen_instances.contains(dep)
                {
                    instantiated_queue.push_back(dep.clone());
                }
            }
            let _ = units.insert(inst_name, parsed);
        }
    }

    let fstab_path = generation_dir.join("etc/fstab");
    if fstab_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&fstab_path, MAX_CONFIG_FILE_BYTES) {
            Ok(fstab_text) => {
                let _ = raw_content_entries
                    .insert("etc/fstab".to_owned(), fstab_text.as_bytes().to_vec());
                fstab_mounts = parse_fstab_text(&fstab_text);
            }
            Err(err) => errors.push(err.to_string()),
        }
    }

    LoadedGenerationUnits {
        units,
        template_sources,
        unit_aliases,
        masked_units,
        fstab_mounts,
        errors,
        raw_content_entries,
    }
}
