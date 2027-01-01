use super::Repo;
use std::collections::BTreeSet;
use std::fs;

fn configured_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.file(
        ".peek.toml",
        "[project]\nname = 'fixture'\n[codemap]\ninclude_dirs = ['src']\n",
    );
    repo
}

fn assert_impact(
    repo: &Repo,
    base: &str,
    targets: &BTreeSet<String>,
    downstream: &BTreeSet<String>,
) {
    let output = repo.peek(&[
        "impact",
        "--base",
        base,
        "--affected",
        "--affected-format",
        "vitest",
    ]);
    assert!(output.status.success(), "{output:?}");
    let affected = String::from_utf8(output.stdout).unwrap();
    let output = repo.peek(&["impact", "--base", base, "--brief"]);
    assert!(output.status.success(), "{output:?}");
    let brief = String::from_utf8(output.stdout).unwrap();
    let expected_targets: String = targets.iter().map(|module| format!("{module}\n")).collect();
    assert_eq!(affected, expected_targets, "{brief}");
    let expected = if downstream.is_empty() {
        "None.\n".to_owned()
    } else {
        downstream
            .iter()
            .map(|module| format!("- {module}\n"))
            .collect()
    };
    assert!(
        brief.contains(&format!("### Transitive blast radius\n\n{expected}\n")),
        "{brief}"
    );
}

#[derive(Clone, Copy)]
enum Import {
    Ts,
    Js,
    Mjs,
    Type,
    ConstEnum,
    Require,
    CjsRequire,
    Reexport,
    Dynamic,
}

impl Import {
    fn source(self, spec: &str) -> (&'static str, String) {
        use Import::*;
        match self {
            Ts | Js | Mjs => (
                match self {
                    Mjs => "mjs",
                    Js => "js",
                    _ => "ts",
                },
                format!("import {{ count }} from '{spec}'; export const total = count;\n"),
            ),
            Type => (
                "ts",
                format!("import type {{ Count }} from '{spec}'; export const total: Count = 1;\n"),
            ),
            ConstEnum => (
                "ts",
                format!("import {{ Flags }} from '{spec}'; export const total = Flags.visible;\n"),
            ),
            Require | CjsRequire => (
                if matches!(self, Require) { "js" } else { "cjs" },
                format!("module.exports = require('{spec}').count;\n"),
            ),
            Reexport => ("ts", format!("export {{ count }} from '{spec}';\n")),
            Dynamic => (
                "ts",
                format!("export const load = () => import('{spec}');\n"),
            ),
        }
    }
}

use Import::*;

fn body(path: &str) -> &'static str {
    if path.ends_with(".d.ts") {
        "export declare const count: number; export type Count = number; export declare const enum Flags { visible = 1 }\n"
    } else {
        "export const count = 1;\n"
    }
}

// Each row has its own modules. One pair of CLI calls checks all rows of a phase.
struct Case(
    &'static str,
    Import,
    &'static str,
    &'static [&'static str],
    &'static str,
    bool,
);

fn prepare(repo: &Repo, cases: &[Case], with_changed_file: bool) {
    for &Case(name, import, spec, siblings, changed, _) in cases {
        let (ext, source) = import.source(&format!("../lib/{spec}"));
        repo.file(&format!("src/{name}/app/main.{ext}"), &source);
        for path in siblings
            .iter()
            .copied()
            .chain(with_changed_file.then_some(changed))
        {
            repo.file(&format!("src/{name}/lib/{path}"), body(path));
        }
    }
}

fn assert_matrix(repo: &Repo, base: &str, cases: &[Case]) {
    let is_source = |path: &std::path::Path| {
        matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("ts" | "tsx" | "mts" | "js" | "jsx" | "mjs" | "cjs")
        )
    };
    let mut targets = BTreeSet::new();
    let mut downstream = BTreeSet::new();
    for &Case(name, _, _, _, changed, hit) in cases {
        let path = format!("src/{name}/lib/{changed}");
        let module = std::path::Path::new(&path).parent().unwrap();
        if is_source(std::path::Path::new(&path))
            && fs::read_dir(repo.0.join(module)).is_ok_and(|dir| {
                dir.flatten()
                    .any(|entry| entry.path().is_file() && is_source(&entry.path()))
            })
        {
            targets.insert(module.to_str().unwrap().to_owned());
        }
        if hit {
            downstream.insert(format!("src/{name}/app"));
        }
    }
    targets.extend(downstream.iter().cloned());
    assert_impact(repo, base, &targets, &downstream);
}

fn edit_matrix(name: &str, cases: &[Case]) {
    let repo = configured_repo(name);
    prepare(&repo, cases, true);
    let base = repo.commit();
    edit_cases(&repo, cases);
    assert_matrix(&repo, &base, cases);
}

fn check_snapshots(name: &str, cases: &[Case]) {
    let repo = configured_repo(name);
    prepare(&repo, cases, true);
    let base = repo.commit();
    edit_cases(&repo, cases);
    assert_matrix(&repo, &base, cases);
    for &Case(name, _, _, _, path, _) in cases {
        fs::remove_file(repo.0.join(format!("src/{name}/lib/{path}"))).unwrap();
    }
    assert_matrix(&repo, &base, cases);
    let without = repo.commit();
    prepare(&repo, cases, true);
    assert_matrix(&repo, &without, cases);
}

fn edit_cases(repo: &Repo, cases: &[Case]) {
    for &Case(name, _, _, _, changed, _) in cases {
        repo.file(
            &format!("src/{name}/lib/{changed}"),
            &format!("{}// edited\n", body(changed)),
        );
    }
}

#[test]
#[rustfmt::skip]
fn impact_imports_selects_unambiguous_file_or_index() {
    edit_matrix("imports-selected", &[
        Case("file", Ts, "foo", &["foo/other.ts"], "foo.ts", true),
        Case("no-index", Ts, "foo", &["foo.ts"], "foo/other.ts", false),
        Case("unresolved-dir", Ts, "foo", &[], "foo/other.ts", false),
        Case("unresolved-parent", Ts, "foo", &[], "other.ts", false),
        Case("shadowed", Ts, "foo", &["foo.ts"], "foo/index.ts", false),
        Case("index", Ts, "foo", &[], "foo/index.ts", true),
        Case("mts-index", Ts, "foo", &["foo.mts"], "foo/index.ts", true),
        Case("mjs-index", Ts, "foo", &["foo.mjs"], "foo/index.ts", true),
        Case("cjs-index", Ts, "foo", &["foo.cjs"], "foo/index.ts", true),
        Case("mts-ignored-for-types", Type, "foo", &["foo/index.ts"], "foo.mts", false),
        Case("mjs-ignored-for-types", Type, "foo", &["foo/index.ts"], "foo.mjs", false),
        Case("mts-index-for-types", Type, "foo", &["foo.mts"], "foo/index.ts", true),
        Case("mjs-index-for-types", Type, "foo", &["foo.mjs"], "foo/index.ts", true),
        Case("cjs-ignored", Ts, "foo", &["foo/index.ts"], "foo.cjs", false),
        Case("cjs-require-index", CjsRequire, "foo", &["foo.cjs"], "foo/index.js", true),
        Case("js-require-index", Require, "foo", &["foo.ts"], "foo/index.js", true),
        Case("cjs-require-ignored", CjsRequire, "foo", &["foo/index.js"], "foo.cjs", false),
        Case("cjs-require-ts-index", CjsRequire, "foo", &["foo.ts"], "foo/index.js", true),
        Case("cjs-require-ts-ignored", CjsRequire, "foo", &["foo/index.js"], "foo.ts", false),
        Case("cjs-require-file", CjsRequire, "foo", &["foo/index.js"], "foo.js", true),
        Case("cjs-require-shadowed", CjsRequire, "foo", &["foo.js"], "foo/index.js", false),
        Case("js-require-ignored", Require, "foo", &["foo/index.js"], "foo.ts", false),
        Case("require-file", Require, "foo", &["foo/index.js"], "foo.js", true),
        Case("require-shadowed", Require, "foo", &["foo.js"], "foo/index.js", false),
        Case("slash-index", Ts, "foo/", &["foo.ts"], "foo/index.ts", true),
        Case("require-slash-index", Require, "foo/", &["foo.js"], "foo/index.js", true),
        Case("require-slash-ignores-file", Require, "foo/", &["foo/index.js"], "foo.js", false),
        Case("explicit-ts", Ts, "foo.ts", &["foo/index.ts"], "foo.ts", true),
        Case("explicit-mts", Ts, "foo.mts", &["foo/index.ts"], "foo.mts", true),
        Case("explicit-js", Ts, "foo.js", &["foo/index.d.ts"], "foo.js", true),
        Case("explicit-js-to-ts", Ts, "foo.js", &["foo/index.ts"], "foo.ts", true),
        Case("explicit-cjs", Require, "foo.cjs", &["foo/index.js"], "foo.cjs", true),
        Case("explicit-shadowed", Ts, "foo.js", &["foo.js"], "foo/index.d.ts", false),
        Case("explicit-declaration", Ts, "foo.d.ts", &["foo.d.ts"], "foo/index.ts", false),
        Case("explicit-declaration-file", Ts, "foo.d.ts", &["foo/index.ts"], "foo.d.ts", true),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_unions_typing_and_execution() {
    edit_matrix("imports-ambiguous", &[
        Case("declaration-ts", Ts, "foo", &["foo.d.ts"], "foo/index.ts", true),
        Case("declaration-tsx", Ts, "foo", &["foo.d.ts"], "foo/index.tsx", true),
        Case("reexport-js", Reexport, "foo", &["foo.d.ts"], "foo/index.js", true),
        Case("dynamic-js", Dynamic, "foo", &["foo.d.ts"], "foo/index.js", true),
        Case("typed-value", Ts, "foo", &["foo/index.ts"], "foo.d.ts", true),
        Case("shadowed-declaration", Ts, "foo", &["foo.d.ts"], "foo/index.d.ts", false),
        Case("js-file", Ts, "foo", &["foo/index.ts"], "foo.js", true),
        Case("jsx-file", Ts, "foo", &["foo/index.ts"], "foo.jsx", true),
        Case("js-index", Ts, "foo", &["foo.js"], "foo/index.ts", true),
        Case("jsx-index", Ts, "foo", &["foo.jsx"], "foo/index.ts", true),
        Case("js-type-index", Type, "foo", &["foo.js"], "foo/index.ts", true),
        Case("jsx-type-index", Type, "foo", &["foo.jsx"], "foo/index.ts", true),
        Case("js-no-index", Ts, "foo", &["foo.js"], "foo/other.ts", false),
        Case("jsx-no-index", Ts, "foo", &["foo.jsx"], "foo/other.ts", false),
        Case("declaration-no-index", Ts, "foo", &["foo.d.ts"], "foo/other.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_r3_mixed_runtime_index() {
    edit_matrix("imports-mixed", &[
        Case("ts-to-js", Ts, "foo", &["foo.d.ts"], "foo/index.js", true),
        Case("js-to-ts", Js, "foo", &["foo.d.ts"], "foo/index.ts", true),
        Case("ts-to-jsx", Ts, "foo", &["foo.d.ts"], "foo/index.jsx", true),
        Case("ts-typing", Ts, "foo", &["foo/index.js"], "foo.d.ts", true),
        Case("type-only-declaration", Type, "foo", &["foo/index.js"], "foo.d.ts", true),
        Case("type-only-skips-runtime", Type, "foo", &["foo.d.ts"], "foo/index.js", false),
        Case("type-only-with-ts-index", Type, "foo", &["foo/index.ts"], "foo.d.ts", true),
        Case("type-only-skips-ts-index", Type, "foo", &["foo.d.ts"], "foo/index.ts", false),
        Case("emitted-index", Ts, "foo", &["foo.d.ts", "foo.js"], "foo/index.ts", true),
        Case("js-with-declaration-and-js-file", Js, "foo", &["foo.d.ts", "foo.js"], "foo/index.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_r3_dotted_module() {
    edit_matrix("imports-dotted", &[
        Case("declaration-index", Ts, "foo.v2", &["foo.v2.d.ts"], "foo.v2/index.ts", true),
        Case("declaration-file", Ts, "foo.v2", &["foo.v2/index.ts"], "foo.v2.d.ts", true),
        Case("js-index", Ts, "foo.v2", &["foo.v2.js"], "foo.v2/index.ts", true),
        Case("js-file", Ts, "foo.v2", &["foo.v2/index.ts"], "foo.v2.js", true),
        Case("jsx-index", Ts, "foo.v2", &["foo.v2.jsx"], "foo.v2/index.ts", true),
        Case("jsx-file", Ts, "foo.v2", &["foo.v2/index.ts"], "foo.v2.jsx", true),
        Case("explicit-file", Ts, "foo.v2.js", &["foo.v2/index.ts"], "foo.v2.js", true),
        Case("explicit-skips-index", Ts, "foo.v2.js", &["foo.v2.js"], "foo.v2/index.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_r3_directory_declaration() {
    edit_matrix("imports-index-declaration", &[
        Case("const-enum", ConstEnum, "foo", &["foo.js"], "foo/index.d.ts", true),
        Case("import-type", Type, "foo", &["foo.js"], "foo/index.d.ts", true),
        Case("bundler-js", Ts, "foo", &["foo/index.d.ts"], "foo.js", true),
        Case("bundler-jsx", Ts, "foo", &["foo/index.d.ts"], "foo.jsx", true),
        // Impact propagates at module granularity after selecting index.d.ts.
        Case("same-module", Ts, "foo", &["foo.js", "foo/index.d.ts"], "foo/other.ts", true),
        Case("same-module-jsx", Ts, "foo", &["foo.jsx", "foo/index.d.ts"], "foo/other.ts", true),
        Case("unselected-module", Ts, "foo", &["foo.d.ts", "foo/index.d.ts"], "foo/other.ts", false),
        Case("ts-file", Ts, "foo", &["foo.js", "foo/index.d.ts"], "foo.ts", true),
        Case("ts-shadows-index", Ts, "foo", &["foo.ts", "foo.js"], "foo/index.d.ts", false),
        Case("ts-with-declaration", Ts, "foo", &["foo.d.ts", "foo/index.ts"], "foo.ts", true),
        Case("ts-with-js", Ts, "foo", &["foo.js", "foo/index.ts"], "foo.ts", true),
        Case("ts-with-jsx", Ts, "foo", &["foo.jsx", "foo/index.ts"], "foo.ts", true),
        Case("ts-shadows-index-with-declaration", Ts, "foo", &["foo.ts", "foo.d.ts"], "foo/index.ts", false),
        Case("ts-shadows-index-with-js", Ts, "foo", &["foo.ts", "foo.js"], "foo/index.ts", false),
        Case("ts-shadows-index-with-jsx", Ts, "foo", &["foo.ts", "foo.jsx"], "foo/index.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_tracks_commonjs_execution_after_typescript_emit() {
    check_snapshots("imports-ts-emit", &[
        Case("node-index-beside-mjs", Ts, "foo", &["foo.d.ts", "foo.mjs"], "foo/index.js", true),
        Case("node-index-beside-mts", Ts, "foo", &["foo.d.ts", "foo.mts"], "foo/index.js", true),
        Case("vite-mjs", Ts, "foo", &["foo.d.ts", "foo/index.js"], "foo.mjs", true),
        Case("vite-mts", Ts, "foo", &["foo.d.ts", "foo/index.js"], "foo.mts", true),
        Case("typescript-declaration", Type, "foo", &["foo.mjs", "foo/index.js"], "foo.d.ts", true),
        Case("type-only-skips-node", Type, "foo", &["foo.d.ts", "foo.mjs"], "foo/index.js", false),
        Case("type-only-skips-vite-index", Type, "foo", &["foo.d.ts"], "foo/index.mts", false),
        Case("compiled-ts-shadows-index", Ts, "foo", &["foo.ts", "foo.mts"], "foo/index.js", false),
        Case("physical-js-shadows-index", Ts, "foo", &["foo.js", "foo.d.ts", "foo.mjs"], "foo/index.js", false),
        Case("no-node-index", Ts, "foo", &["foo.d.ts", "foo.mjs"], "foo/other.js", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_finds_declarations_alongside_data() {
    check_snapshots("imports-data-types", &[
        Case("json", Type, "foo.json", &["foo.json"], "foo.json.d.ts", true),
        Case("versioned", Type, "foo.v2", &["foo.v2"], "foo.v2.d.ts", true),
        Case("value", Ts, "foo.v2", &["foo.v2"], "foo.v2.d.ts", true),
        Case("no-trigger", Type, "foo.json", &["foo.json.d.ts"], "foo.json", false),
        Case("explicit-data-stem", Type, "foo.json", &["foo.json"], "foo.d.ts", false),
        Case("implicit-data-stem", Type, "foo", &["foo.v2", "foo/index.d.ts"], "foo.v2.d.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_resolves_node_esm_encoded_paths() {
    check_snapshots("imports-node-esm", &[
        Case("space-query", Mjs, "foo%20bar.mjs?v=2", &[], "foo bar.mjs", true),
        Case("hash", Mjs, "foo%23bar.mjs", &[], "foo#bar.mjs", true),
        Case("dynamic-query-and-hash", Dynamic, "foo%20bar.mjs?v=2#hash", &[], "foo bar.mjs", true),
        Case("encoded-question", Mjs, "foo%3Fbar.mjs#v2", &[], "foo?bar.mjs", true),
        Case("encoded-unicode", Mjs, "caf%C3%A9.mjs", &[], "café.mjs", true),
        Case("decode-once", Mjs, "foo%2520bar.mjs", &[], "foo%20bar.mjs", true),
        Case("no-second-decode", Mjs, "foo%2520bar.mjs", &[], "foo bar.mjs", false),
        Case("literal-vite-path", Mjs, "foo%20bar/main.mjs", &["foo bar/main.mjs"], "foo%20bar/main.mjs", true),
        Case("decoded-node-path", Mjs, "foo%20bar/main.mjs", &["foo%20bar/main.mjs"], "foo bar/main.mjs", true),
        Case("bad-escape-literal", Mjs, "foo%G0bar.mjs", &[], "foo%G0bar.mjs", true),
        Case("short-escape-literal", Mjs, "foo.mjs%2", &[], "foo.mjs", false),
        Case("invalid-utf8-escape", Mjs, "foo%FFbar.mjs", &[], "foobar.mjs", false),
        Case("encoded-null", Mjs, "foo%00bar.mjs", &[], "foobar.mjs", false),
        Case("encoded-separator", Mjs, "foo%2Fbar.mjs", &[], "foo/bar.mjs", false),
        Case("encoded-backslash", Mjs, "foo%5Cbar.mjs", &[], "foo/bar.mjs", false),
        Case("no-decoded-directory-fallback", Mjs, "foo%20bar", &[], "foo bar/index.mjs", false),
        Case("encoded-dot-segment", Mjs, "nested/%2e%2e/foo.mjs", &[], "foo.mjs", true),
        Case("escaped-root", Mjs, "%2e%2e/%2e%2e/%2e%2e/%2e%2e/src/escaped-root/lib/foo.mjs", &[], "foo.mjs", false),
        Case("require-stays-literal", CjsRequire, "foo%20bar.js", &["foo bar.js"], "foo%20bar.js", true),
        Case("require-does-not-decode", CjsRequire, "foo%20bar.js", &[], "foo bar.js", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_keeps_vite_files_and_typescript_indices_for_slashes() {
    check_snapshots("imports-slash", &[
        Case("only-ts", Ts, "foo/", &[], "foo.ts", true),
        Case("only-mjs", Ts, "foo/", &[], "foo.mjs", true),
        Case("only-dot-ts", Ts, "foo/.", &[], "foo.ts", true),
        Case("only-dot-mjs", Ts, "foo/.", &[], "foo.mjs", true),
        Case("slash-vite-file", Ts, "foo/", &["foo/index.ts"], "foo.ts", true),
        Case("dot-mjs-beside-index", Ts, "foo/.", &["foo/index.ts"], "foo.mjs", true),
        Case("index-beside-ts", Ts, "foo/", &["foo.ts"], "foo/index.ts", true),
        Case("dot-index-beside-mjs", Ts, "foo/.", &["foo.mjs"], "foo/index.ts", true),
        Case("type-ignores-sibling", Type, "foo/", &["foo/index.ts"], "foo.ts", false),
        Case("type-without-index", Type, "foo/.", &[], "foo.ts", false),
        Case("type-uses-index", Type, "foo/.", &["foo.ts"], "foo/index.ts", true),
        Case("require-ignores-sibling", Require, "foo/", &["foo/index.js"], "foo.js", false),
        Case("require-without-index", CjsRequire, "foo/.", &[], "foo.js", false),
        Case("require-uses-index", CjsRequire, "foo/.", &["foo.js"], "foo/index.js", true),
        Case("no-index", Ts, "foo/", &["foo.ts"], "foo/other.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_keeps_literal_typescript_paths_alongside_urls() {
    check_snapshots("imports-literal-typescript", &[
        Case("literal-hash", Ts, "foo#v2", &[], "foo#v2.ts", true),
        Case("literal-query", Ts, "foo?raw", &[], "foo?raw.ts", true),
        Case("type-query", Type, "foo?raw", &["foo"], "foo?raw.d.ts", true),
        Case("type-asset-query", Type, "foo.svg?react", &["foo.svg"], "foo.svg?react.d.ts", true),
        Case("value-asset-query", Ts, "foo.svg?react", &["foo.svg"], "foo.svg?react.d.ts", true),
        Case("value-asset-data", Ts, "foo.svg?react", &["foo.svg?react.d.ts"], "foo.svg", false),
        Case("literal-beside-url-index", Ts, "foo#v2", &["foo/index.ts"], "foo#v2.ts", true),
        Case("url-index-beside-literal", Ts, "foo#v2", &["foo#v2.ts"], "foo/index.ts", true),
        Case("literal-index-beside-url", Ts, "foo#v2", &["foo.ts"], "foo#v2/index.ts", true),
        Case("url-beside-literal-index", Ts, "foo#v2", &["foo#v2/index.ts"], "foo.ts", true),
        Case("node-require-after-emit", Ts, "foo?raw", &["foo?raw.d.ts", "foo.ts"], "foo?raw/index.js", true),
        Case("type-ignores-node", Type, "foo?raw", &["foo?raw.d.ts"], "foo?raw/index.js", false),
        Case("type-ignores-vite", Type, "foo#v2", &["foo#v2.ts"], "foo/index.ts", false),
        Case("url-valid-with-literal-escape", Ts, "foo#v2/../../../../../../outside", &[], "foo.ts", true),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_keeps_node_indices_when_jsx_emit_can_miss_the_sibling() {
    check_snapshots("imports-jsx-emit", &[
        Case("jsx-js-index", Ts, "foo.jsx", &["foo.tsx"], "foo.jsx/index.js", true),
        Case("jsx-ts-index", Ts, "foo.jsx", &["foo.tsx"], "foo.jsx/index.ts", true),
        Case("jsx-vite-sibling", Ts, "foo.jsx", &["foo.jsx/index.ts"], "foo.tsx", true),
        Case("jsx-preserve-js-index", Ts, "foo", &["foo.tsx"], "foo/index.js", true),
        Case("jsx-preserve-ts-index", Ts, "foo", &["foo.tsx"], "foo/index.ts", true),
        Case("jsx-preserve-vite-sibling", Ts, "foo", &["foo/index.js"], "foo.tsx", true),
        Case("ts-shadows-index", Ts, "foo", &["foo.ts"], "foo/index.ts", false),
        Case("type-prefers-sibling", Type, "foo.jsx", &["foo.tsx"], "foo.jsx/index.ts", false),
        Case("no-index", Ts, "foo.jsx", &["foo.tsx"], "foo.jsx/other.ts", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_resolves_each_snapshot() {
    let cases = [
        Case("declaration-and-ts", Ts, "foo", &["foo.d.ts", "foo/other.ts"], "foo/index.ts", true),
        Case("declaration-and-js", Ts, "foo.v2", &["foo.v2.d.ts", "foo.v2/other.ts"], "foo.v2/index.js", true),
        Case("js-and-ts", Ts, "foo", &["foo.js", "foo/other.ts"], "foo/index.ts", true),
        Case("jsx-and-ts", Ts, "foo", &["foo.jsx", "foo/other.ts"], "foo/index.ts", true),
        Case("js-and-types", Type, "foo", &["foo.js", "foo/other.ts"], "foo/index.d.ts", true),
        Case("ts-with-keep", Ts, "foo", &["keep.ts", "foo/index.ts"], "foo.ts", true),
        Case("ts-without-keep", Ts, "foo", &["foo/index.ts"], "foo.ts", true),
        Case("js-with-keep", Require, "foo", &["keep.ts", "foo/index.js"], "foo.js", true),
        Case("js-without-keep", Require, "foo", &["foo/index.js"], "foo.js", true),
        Case("shadowed-index", Ts, "foo", &["foo.ts", "foo/other.ts"], "foo/index.ts", false),
        Case("mjs-file", Ts, "foo", &[], "foo.mjs", true),
        Case("mts-file", Ts, "foo", &[], "foo.mts", true),
        Case("index-mjs", Ts, "foo", &[], "foo/index.mjs", true),
        Case("index-mts", Ts, "foo", &[], "foo/index.mts", true),
        Case("esm-query", Dynamic, "foo.ts?raw#v2", &[], "foo.ts", true),
        Case("expanded-filename", Ts, "foo.js", &["foo.js/index.ts"], "foo.js.ts", true),
    ];
    let repo = configured_repo("imports-snapshots");
    prepare(&repo, &cases, false);
    let without = repo.commit();
    prepare(&repo, &cases, true);
    assert_matrix(&repo, &without, &cases);
    let with = repo.commit();
    for &Case(name, _, _, _, changed, _) in &cases {
        fs::remove_file(repo.0.join(format!("src/{name}/lib/{changed}"))).unwrap();
    }
    assert_matrix(&repo, &with, &cases);
}

#[test]
#[rustfmt::skip]
fn impact_imports_separates_vite_and_typescript() {
    edit_matrix("imports-vite", &[
        Case("mjs-value", Js, "foo", &[], "foo.mjs", true),
        Case("mts-value", Ts, "foo", &[], "foo.mts", true),
        Case("mjs-index-value", Ts, "foo", &["foo.d.ts"], "foo/index.mjs", true),
        Case("mts-index-value", Ts, "foo", &[], "foo/index.mts", true),
        Case("mts-runtime-over-index", Ts, "foo", &["foo/index.ts"], "foo.mts", true),
        Case("mjs-runtime-over-index", Ts, "foo", &["foo/index.ts"], "foo.mjs", true),
        Case("require-skips-mjs", CjsRequire, "foo", &["foo/index.js"], "foo.mjs", false),
        Case("require-skips-mts-index", CjsRequire, "foo", &["foo.js"], "foo/index.mts", false),
        Case("require-honors-json-file", CjsRequire, "foo", &["foo.json"], "foo/index.js", false),
        Case("type-skips-mjs-index", Type, "foo", &["foo.d.ts"], "foo/index.mjs", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_expands_full_filename_before_directory() {
    edit_matrix("imports-full-name", &[
        Case("js-ts", Ts, "foo.js", &[], "foo.js.ts", true),
        Case("js-dts", Type, "foo.js", &[], "foo.js.d.ts", true),
        Case("ts-ts", Ts, "foo.ts", &[], "foo.ts.ts", true),
        Case("js-ts-beside-index", Ts, "foo.js", &["foo.js/index.ts"], "foo.js.ts", true),
        Case("js-dts-beside-index", Type, "foo.js", &["foo.js/index.ts"], "foo.js.d.ts", true),
        Case("ts-ts-beside-index", Ts, "foo.ts", &["foo.ts/index.ts"], "foo.ts.ts", true),
        Case("js-ts-shadows-index", Ts, "foo.js", &["foo.js.ts"], "foo.js/index.ts", false),
        Case("js-dts-shadows-index-for-types", Type, "foo.js", &["foo.js.d.ts"], "foo.js/index.ts", false),
        Case("ts-ts-shadows-index", Ts, "foo.ts", &["foo.ts.ts"], "foo.ts/index.ts", false),
        Case("js-uses-index-without-file", Ts, "foo.js", &[], "foo.js/index.ts", true),
        Case("js-uses-substitution", Ts, "foo.js", &["foo.js/index.ts"], "foo.ts", true),
        Case("js-substitution-shadows-index", Ts, "foo.js", &["foo.ts"], "foo.js/index.ts", false),
        Case("ts-keeps-explicit-file", Ts, "foo.ts", &["foo.ts.ts"], "foo.ts", true),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_resolves_esm_url_suffixes() {
    edit_matrix("imports-url", &[
        Case("raw", Ts, "foo.ts?raw", &[], "foo.ts", true),
        Case("query", Js, "foo.mjs?v=2", &[], "foo.mjs", true),
        Case("fragment", Ts, "foo.mjs#v2", &[], "foo.mjs", true),
        Case("dynamic", Dynamic, "foo.mts?tag=v2#hash", &[], "foo.mts", true),
        Case("query-with-asset-suffix", Ts, "foo.ts?tag=.css", &[], "foo.ts", true),
        Case("directory-slash", Ts, "foo/?raw", &["foo.ts"], "foo/index.mts", true),
        Case("missing-after-normalization", Ts, "foo.ts?raw", &[], "foo.ts/other.ts", false),
        Case("require-keeps-query", CjsRequire, "foo?raw.js", &["foo.js"], "foo?raw.js", true),
        Case("require-keeps-fragment", CjsRequire, "foo#v2.js", &["foo.js"], "foo#v2.js", true),
        Case("require-does-not-strip-suffix", CjsRequire, "foo.js?raw", &[], "foo.js", false),
    ]);
}

#[test]
#[rustfmt::skip]
fn impact_imports_uses_excluded_targets_from_each_snapshot() {
    let cases = [
        Case("ts-file", Ts, "foo.generated", &[], "foo.generated.ts", true),
        Case("cjs-file", CjsRequire, "foo.generated", &["keep.ts"], "foo.generated.js", true),
        Case("ts-index", Ts, "foo/", &[], "foo/index.generated.mts", false),
        Case("excluded-index", Ts, "foo.generated", &["foo.generated/other.ts"], "foo.generated/index.mts", true),
    ];
    let repo = configured_repo("imports-excluded");
    let config = fs::read_to_string(repo.0.join(".peek.toml")).unwrap();
    repo.file(".peek.toml", &format!("{config}exclude_patterns = ['.generated']\n"));
    prepare(&repo, &cases, true);
    let base = repo.commit();
    edit_cases(&repo, &cases);
    assert_matrix(&repo, &base, &cases);
    for &Case(name, _, _, _, path, _) in &cases {
        fs::remove_file(repo.0.join(format!("src/{name}/lib/{path}"))).unwrap();
    }
    assert_matrix(&repo, &base, &cases);
    let without = repo.commit();
    prepare(&repo, &cases, true);
    assert_matrix(&repo, &without, &cases);
}

#[test]
fn impact_imports_keeps_original_url_for_architecture_rules() {
    let repo = configured_repo("imports-strict-url");
    repo.file(
        "src/app/main.ts",
        "import '../lib/foo.ts#v2';\nimport '../lib/foo%20bar.ts#v2';\n",
    );
    repo.file("src/lib/foo.ts", body("foo.ts"));
    repo.file("src/lib/foo bar.ts", body("foo bar.ts"));
    let config = fs::read_to_string(repo.0.join(".peek.toml")).unwrap();
    repo.file(
        ".peek.toml",
        &format!(
            "{config}
[[arch_lint.rules]]
name = 'original-url'
from = ['src/app/**']
forbid_imports = ['src/lib/foo.ts#v2', 'src/lib/foo%20bar.ts#v2']

[[arch_lint.rules]]
name = 'physical-file'
from = ['src/app/**']
forbid_imports = ['src/lib/foo.ts', 'src/lib/foo bar.ts']
"
        ),
    );
    let output = repo.peek(&["arch-lint"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("original-url")
            && stderr.contains("foo%20bar.ts#v2")
            && !stderr.contains("physical-file"),
        "{output:?}"
    );
}

#[test]
fn impact_imports_uses_baseline_when_consumer_and_index_are_deleted() {
    let repo = configured_repo("imports-deleted-chain");
    for ext in ["ts", "js"] {
        repo.file(
            &format!("src/{ext}/app/main.{ext}"),
            "export { count } from '../lib/foo';\n",
        );
        repo.file(&format!("src/{ext}/lib/foo/index.mts"), body("index.mts"));
        repo.file(
            &format!("src/{ext}/test/main.test.ts"),
            "export { count } from '../app/main';\n",
        );
    }
    let base = repo.commit();
    for ext in ["ts", "js"] {
        fs::remove_file(repo.0.join(format!("src/{ext}/app/main.{ext}"))).unwrap();
        fs::remove_file(repo.0.join(format!("src/{ext}/lib/foo/index.mts"))).unwrap();
    }
    let targets = ["src/js/test".into(), "src/ts/test".into()].into();
    assert_impact(&repo, &base, &targets, &targets);
}

#[test]
fn impact_imports_keep_strict_targets_for_map_cycles_and_rules() {
    let repo = configured_repo("imports-strict");
    repo.file(
        "src/app/main.ts",
        "import { count } from '../lib/foo'; export const total = count;\n",
    );
    repo.file("src/lib/foo.d.ts", body("foo.d.ts"));
    repo.file(
        "src/lib/foo/index.ts",
        "import { total } from '../../app/main'; export const count = total;\n",
    );

    let config = fs::read_to_string(repo.0.join(".peek.toml")).unwrap();
    let rule = |target: &str| {
        repo.file(
            ".peek.toml",
            &format!("{config}\n[arch_lint]\nforbid_cycles = true\n[[arch_lint.rules]]\nname = 'boundary'\nfrom = ['src/app/**']\nforbid_imports = ['{target}']\n"),
        );
    };
    // The rule also matches literal relative paths. Forbid the strict parent
    // target to distinguish it from the candidate directory.
    rule("src/unrelated");
    let output = repo.peek(&["codemap"]);
    assert!(output.status.success(), "{output:?}");
    let codemap = fs::read_to_string(repo.0.join("docs/CODEMAP.md")).unwrap();
    assert!(codemap.contains("| `src/app` | `src/lib` |"), "{codemap}");
    assert!(
        codemap.contains("| `src/lib/foo` | `src/app` |"),
        "{codemap}"
    );
    let output = repo.peek(&["arch-lint"]);
    assert!(output.status.success(), "{output:?}");

    rule("src/lib");
    let output = repo.peek(&["arch-lint"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("boundary"),
        "{output:?}"
    );

    fs::rename(
        repo.0.join("src/lib/foo.d.ts"),
        repo.0.join("src/lib/foo.mts"),
    )
    .unwrap();
    let output = repo.peek(&["codemap"]);
    assert!(output.status.success(), "{output:?}");
    let codemap = fs::read_to_string(repo.0.join("docs/CODEMAP.md")).unwrap();
    assert!(
        codemap.contains("| `src/app` | `src/lib/foo` |"),
        "{codemap}"
    );
    let output = repo.peek(&["arch-lint"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cycle") && !stderr.contains("boundary"),
        "{output:?}"
    );
}
