use crate::config::Config;
use crate::indexer::RepoIndex;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use super::shell_commands;

pub(super) fn modules(root: &Path, cfg: &Config, index: &RepoIndex) -> BTreeSet<String> {
    let manifests: BTreeSet<_> = index
        .modules
        .keys()
        .flat_map(|dir| Path::new(dir).ancestors())
        .map(|dir| dir.join("package.json"))
        .chain(cfg.codemap.package_json.iter().map(Into::into))
        .collect();
    let ignore = crate::gitignore::GitIgnore::for_root(root);
    let includes = crate::sources::include_paths(root, &cfg.codemap.include_dirs);
    let mut modules = BTreeSet::new();
    for manifest in manifests {
        let Some((manifest, dir)) = manifest.to_str().zip(manifest.parent()) else {
            continue;
        };
        if crate::atomicfile::project_path(root, Path::new(manifest)).is_err()
            || ignore.is_ignored(manifest)
        {
            continue;
        }
        let Ok(scripts) = crate::extractors::extract_package_scripts(root, manifest) else {
            continue;
        };
        for (_, script) in scripts {
            let Some(file) = package_script_file(&script) else {
                continue;
            };
            let path = crate::deps::normalize_path(&dir.join(file));
            let Some(rel) = path.to_str() else { continue };
            let module = crate::deps::module_dir(rel);
            if index.modules.contains_key(module)
                && crate::sources::includes_file(&includes, &path)
                && !cfg.codemap.excludes(rel)
                && !ignore.is_ignored(rel)
                && crate::atomicfile::project_path(root, &path).is_ok_and(|path| path.is_file())
            {
                modules.insert(module.to_owned());
            }
        }
    }
    modules
}

fn package_script_file(script: &str) -> Option<PathBuf> {
    // shortcut: direct invocations only, use explicit audit allowances for shell workflows.
    if script.contains([
        '\n', '\r', ';', '&', '|', '`', '(', ')', '<', '>', '*', '{', '}', '[', ']', '~',
    ]) || script.contains("\"\"")
        || script.contains("''")
    {
        return None;
    }
    let commands = shell_commands(script);
    let [words] = commands.as_slice() else {
        return None;
    };
    let (command, args) = words.split_first()?;
    let file = match command.as_str() {
        "node" | "tsx" => args.first()?.as_str(),
        "vite" => {
            let args = match args.split_first()? {
                (mode, rest) if matches!(mode.as_str(), "preview" | "dev" | "serve") => rest,
                _ => args,
            };
            let (option, rest) = args.split_first()?;
            if matches!(option.as_str(), "--config" | "-c") {
                rest.first()?.as_str()
            } else {
                option.strip_prefix("--config=")?
            }
        }
        command if command.starts_with("./") => command,
        _ => return None,
    };
    // Keep expansion markers out of the invocation and path. Plain Node can pass them to its script.
    if script.contains(['$', '?'])
        && !(command == "node"
            && script
                .trim_start_matches([' ', '\t'])
                .strip_prefix("node")
                .is_some_and(|tail| tail.starts_with([' ', '\t']))
            && !file.contains(['$', '?']))
    {
        return None;
    }
    let path = Path::new(file);
    (!file.starts_with('-')
        && !path.has_root()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_))))
    .then(|| path.to_owned())
}
