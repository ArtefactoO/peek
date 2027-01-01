use super::imports::{directory_only, repo_relative};
use super::module_dir;
use crate::sources::extension;
use std::collections::BTreeSet;
use std::path::Path;

const TYPES: &[&str] = &[".ts", ".tsx", ".d.ts"];
const JS: &[&str] = &[".js", ".jsx"];
const VITE: &[&str] = &[".mjs", ".js", ".mts", ".ts", ".jsx", ".tsx", ".json"];
const NODE_REQUIRE: &[&str] = &[".js", ".json", ".node"];

pub(super) enum ImportKind {
    NodeRequire,
    TypeOnly,
    Value {
        commonjs_emit: bool,
        vite_path: Option<String>,
        vite_directory_only: bool,
        node_esm: Option<String>,
    },
}

impl ImportKind {
    pub(super) fn value(
        parent: &Path,
        spec: &str,
        physical: &str,
        ext: &str,
        import_require: bool,
    ) -> Self {
        let directory = directory_only(physical);
        let asset = ignored_asset(physical);
        Self::Value {
            commonjs_emit: matches!(ext, "ts" | "tsx"),
            vite_path: (!asset).then(|| repo_relative(parent, physical)).flatten(),
            // Vite normalizes a terminal slash or /. before extracting any URL postfix.
            vite_directory_only: directory
                && (spec != physical
                    || import_require
                    || !(spec.ends_with('/') || spec.ends_with("/."))),
            node_esm: if import_require || asset || directory {
                None
            } else {
                decode_esm_path(physical).and_then(|path| repo_relative(parent, &path))
            },
        }
    }
}

pub(super) struct RelativeImport {
    pub path: Option<String>,
    pub kind: ImportKind,
    pub directory_only: bool,
}

pub(super) fn ignored_asset(path: &str) -> bool {
    [
        ".css", ".scss", ".sass", ".less", ".svg", ".png", ".jpg", ".webp", ".woff2",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
}

pub(super) fn is_declaration(path: &str) -> bool {
    [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

fn decode_esm_path(path: &str) -> Option<String> {
    if !path.contains('%') {
        return None;
    }
    let mut bytes = path.bytes();
    let mut decoded = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            let escaped = (high * 16 + low) as u8;
            if matches!(escaped, b'/' | b'\\' | 0) {
                return None;
            }
            decoded.push(escaped);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

pub(super) fn targets(import: &RelativeImport, files: &BTreeSet<String>) -> Vec<String> {
    let first = |stem: &str, suffixes: &[&str]| {
        suffixes
            .iter()
            .map(|suffix| format!("{stem}{suffix}"))
            .find_map(|candidate| files.get(&candidate).map(String::as_str))
    };
    let index_stem = |path: &str| {
        if path == "." {
            "index".to_owned()
        } else {
            format!("{path}/index")
        }
    };
    let (vite, esm) = match &import.kind {
        ImportKind::Value {
            vite_path,
            vite_directory_only,
            node_esm,
            ..
        } => {
            let vite = vite_path.as_deref().and_then(|path| {
                let file = if *vite_directory_only {
                    None
                } else {
                    files.get(path).map(String::as_str).or_else(|| {
                        let suffix = extension(path);
                        let replacements: &[&str] = match suffix {
                            "js" => &["ts", "tsx"],
                            "jsx" => &["tsx"],
                            "mjs" => &["mts"],
                            "cjs" => &["cts"],
                            _ => &[],
                        };
                        let stem = path.strip_suffix(suffix).unwrap();
                        first(stem, replacements).or_else(|| first(path, VITE))
                    })
                };
                file.or_else(|| first(&index_stem(path), VITE))
            });
            let esm = node_esm
                .as_ref()
                .and_then(|path| files.get(path))
                .map(String::as_str);
            (vite, esm)
        }
        _ => (None, None),
    };
    let modules = |targets: &[Option<&str>]| {
        targets
            .iter()
            .flatten()
            .map(|file| module_dir(file).to_owned())
            .collect()
    };
    let Some(path) = import.path.as_deref() else {
        return modules(&[vite, esm]);
    };
    let index = index_stem(path);
    let exact = || files.get(path).map(String::as_str);
    let node_file = || {
        if import.directory_only {
            None
        } else {
            exact().or_else(|| first(path, NODE_REQUIRE))
        }
    };
    let node_index = || first(&index, NODE_REQUIRE);
    if matches!(import.kind, ImportKind::NodeRequire) {
        return modules(&[node_file().or_else(node_index)]);
    }

    let suffix = extension(path);
    let stem = path.strip_suffix(suffix).unwrap();
    let (typed_file, js_file) = if import.directory_only {
        (None, None)
    } else {
        let (typed, js) = match suffix {
            "js" | "ts" => (
                first(stem, &["ts", "tsx", "d.ts"]),
                first(stem, &["js", "jsx"]),
            ),
            "jsx" | "tsx" => (
                first(stem, &["tsx", "ts", "d.ts"]),
                first(stem, &["jsx", "js"]),
            ),
            "mjs" | "mts" => (first(stem, &["mts", "d.mts"]), first(stem, &["mjs"])),
            "cjs" => (None, first(path, &[""])),
            _ => (None, None),
        };
        // An exact runtime file can still have a TypeScript declaration at its full name.
        let typed = typed.or_else(|| first(path, TYPES));
        let js = js.or_else(|| {
            if exact().is_none() {
                first(path, JS)
            } else {
                None
            }
        });
        (typed, js)
    };

    let typed_index = first(&index, TYPES);
    let js_index = first(&index, JS);
    let executable = |file: &&str| !is_declaration(file);
    // JSX emit can leave a sibling Node cannot load, while typing still sees it.
    let ts_file = typed_file.filter(executable).filter(|file| {
        !file.ends_with(".tsx") && (suffix != "jsx" || file.strip_suffix(".ts") == Some(path))
    });
    let ts_index = typed_index.filter(executable);

    // Node10 searches both typed locations before JS. Bundler searches the sibling first.
    let node10 = typed_file.or(typed_index).or(js_file).or(js_index);
    let bundler = typed_file.or(js_file).or(typed_index).or(js_index);
    // Include TS-only output and CommonJS with JS copied or available in place.
    let (emitted, commonjs) = match import.kind {
        ImportKind::Value {
            commonjs_emit: true,
            ..
        } => (
            ts_file.or(ts_index),
            ts_file.or_else(node_file).or(ts_index).or_else(node_index),
        ),
        _ => (None, None),
    };
    modules(&[node10, bundler, vite, emitted, commonjs, esm])
}
