use super::Repo;
use serde_json::{json, Value};
use std::fs;
use std::process::Output;

const PROJECT: &str = "[project]\nname = 'fixture'\n";

fn config(repo: &Repo, settings: &str) {
    repo.file(".peek.toml", &format!("{PROJECT}{settings}"));
}

fn result(output: Output, success: bool) -> Output {
    assert_eq!(
        output.status.success(),
        success,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn report(output: Output, success: bool) -> Value {
    serde_json::from_slice(&result(output, success).stdout).unwrap()
}

fn issues(report: &Value) -> &[Value] {
    report["issues"].as_array().unwrap()
}

fn policy_run(repo: &Repo, command: &str, success: bool) -> Value {
    report(repo.peek(&[command, "--format", "json"]), success)
}

#[test]
fn ui_rules_detect_ast_contexts_and_respect_escapes_and_path_filters() {
    let repo = Repo::new("ui-ast");
    config(
        &repo,
        r#"
[ui_policy]
enabled = true
include = ["src/**/*.tsx", "src/**/*.ts"]
exclude = ["**/*.test.tsx"]
forbid_packages = ["antd", "@mui/material"]
forbid_raw_elements = ["select", "dialog"]
forbid_savebar_with_manual_actions = true
forbid_button_in_column_def = true
forbid_delete_in_drawer_footer = true
"#,
    );
    repo.file(
        "src/View.tsx",
        r#"
import Select from "antd/es/select";
import Other from "antd-alternative";
export { default as Dialog } from "@mui/material/Dialog";
const fake = '<dialog/><Button>Delete</Button>';
const columns: ColumnDef<Row>[] = [
  { cell: () => <Button><span>Details</span></Button> },
  { cell: () => <Button><EditIcon /></Button> },
];
const namedColumns = { columns: [{ cell: () => <Button>{'Show'}</Button> }] };
export const View = () => (
  <section>
    <select/>
    {/* ui-ok: browser fallback */}
    <dialog />
    <SaveBar cancel={<Button>Cancel</Button>} />
    <Button type={'submit'}>Save</Button>
    <Button title="Cancel"><Icon /></Button>
    <Drawer footer={<Button aria-label="Remove item" />}>
      <DrawerFooter><Button>Delete item</Button></DrawerFooter>
      <Button>Delete outside footer</Button>
    </Drawer>
    <Button>Detail outside cell</Button>
  </section>
);
"#,
    );
    repo.file("src/skip.test.tsx", "export const skip = <select/>;");
    repo.file("outside.tsx", "export const outside = <select/>;");
    repo.file(
        "src/extra.ts",
        r#"
        // ui-ok: migration adapter
        import "antd/old";
        import "antd/isolated"; // ui-ok: static dependency kept for now
        const options = "ui-ok: this is a string";
        import "\u0061ntd/encoded";
    "#,
    );
    let diagnostics = policy_run(&repo, "sync", false);
    let count = |rule| {
        issues(&diagnostics)
            .iter()
            .filter(|issue| issue["rule"] == rule)
            .count()
    };
    assert_eq!(count("forbid-packages"), 3, "{diagnostics}");
    assert_eq!(count("forbid-raw-elements"), 1);
    assert_eq!(count("savebar-manual-actions"), 2);
    assert_eq!(count("button-in-column-def"), 2);
    assert_eq!(count("delete-in-drawer-footer"), 2);
    assert_eq!(issues(&diagnostics).len(), 10);
    assert_eq!(
        issues(&diagnostics),
        issues(&policy_run(&repo, "check", false))
    );
}

#[test]
fn ui_policy_overlay_local_precedence_and_ratchet() {
    let repo = Repo::new("ui-overlay");
    repo.file("src/view.tsx", "import x from 'pkg/allow';\nimport y from 'pkg/block';\nconst view = <><select/><dialog/><SaveBar/><Button type='submit'/></>;");
    repo.file(
        "external/policy.json",
        r#"{
        "forbid_packages": ["pkg"],
        "allowed_ui_packages": ["pkg/allow"],
        "forbid_raw_elements": ["select"],
        "forbid_savebar_with_manual_actions": true
    }"#,
    );
    let settings = r#"
[ui_policy]
enabled = true
policy_file = "policy.json"
standards_dir_env = "PEEK_STANDARDS_DIR"
forbid_raw_elements = ["dialog"]
forbid_savebar_with_manual_actions = false
severity = "warn"
"#;
    let run = |command| {
        repo.command(env!("CARGO_BIN_EXE_peek"))
            .env("PEEK_STANDARDS_DIR", repo.0.join("external"))
            .args([command, "--format", "json"])
            .output()
            .unwrap()
    };
    config(&repo, &format!("{settings}max_violations = 3\n"));
    let accepted = report(run("sync"), true);
    assert!(issues(&accepted).is_empty());
    assert!(accepted["statuses"]
        .to_string()
        .contains("3 violation(s) within budget 3"));
    config(&repo, &format!("{settings}max_violations = 2\n"));
    let rejected = report(run("check"), false);
    assert_eq!(issues(&rejected).len(), 3);
    assert!(issues(&rejected)
        .iter()
        .all(|issue| issue["severity"] == "error"));
    config(&repo, settings);
    let warned = report(run("check"), true);
    assert_eq!(warned["warnings"], 3);
    repo.file("policy.json", "{}");
    assert_eq!(report(run("check"), true)["warnings"], 1);
    fs::remove_file(repo.0.join("policy.json")).unwrap();
    let missing = policy_run(&repo, "check", true);
    assert_eq!(issues(&missing)[0]["rule"], "policy-file");
}

#[test]
fn css_cascade_validates_entry_orders_imports_and_only_real_slot_selectors() {
    let repo = Repo::new("css-layers");
    config(
        &repo,
        r#"
[codemap]
exclude_dirs = ["vendor-styles"]
[arch_lint.css_cascade]
enabled = true
entry_files = ["src/index.css", "src/other.css"]
required_layer_order = ["theme", "base", "platform-ui", "components", "utilities"]
forbid_data_slot_overrides = true
allow_data_slot_files = ["src/allowed.css"]
[[arch_lint.css_cascade.required_layer_imports]]
package = "@example/ui/styles.css"
layer = "platform-ui"
"#,
    );
    repo.file(
        "src/index.css",
        r#"
        /* @layer utilities, base; */
        @layer theme, /* tokens */ base, platform-ui, extras, components, utilities;
        @import "@example/ui/styles.css" /* in this layer */ layer(platform-ui);
        @media (width > 20px) {
            /* ui-slot-ok: vendor bug */
            [data-slot="icon"] { display: block }
            .a[data-slot = 'close'] { display: block } /* ui-slot-ok: temporary */
        }
        /* [data-slot="comment"] { display: none; } */
        .copy::after { content: '[data-slot="text"]'; }
        [title='[data-slot=text]'] { display: block }
    "#,
    );
    repo.file(
        "src/other.css",
        "@layer theme, base, platform-ui, components, utilities;",
    );
    repo.file("vendor-styles/no.css", "[data-slot=x] {}");
    repo.file("src/allowed.css", "[data-slot=x] {}");
    policy_run(&repo, "sync", true);

    repo.file(
        "src/index.css",
        r#"
        /* @layer theme, base, platform-ui, components, utilities; */
        @layer theme, platform-ui, base, components, utilities;
        @import "@example/ui/styles.css" layer(base);
        /* @import "@example/ui/styles.css" layer(platform-ui); */
        @media (width > 20px) { :is([data-slot~="bad"]) { display: block } }
    "#,
    );
    let report = policy_run(&repo, "check", false);
    assert_eq!(
        issues(&report)
            .iter()
            .map(|issue| issue["rule"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "css-layer-order",
            "css-layer-import",
            "css-data-slot-override"
        ],
        "{report}"
    );
    assert_eq!(issues(&report)[2]["line"], 6);
}

#[test]
fn release_notes_limits_new_ids_against_explicit_and_implicit_baselines() {
    let repo = Repo::new("release-limit");
    config(
        &repo,
        r#"
[release_notes]
locales = ["en", "ru"]
require_on_change = false
max_new_entries_per_branch = 1
forbid_terms = ["dev-mock", "Mock SSO"]
"#,
    );
    let old = json!({"id":"old","date":"2026-01-01","en":"Old note","ru":"Старая запись"});
    let note = |id, en: Value, ru: Value| json!({"id":id,"date":"2026-01-01","en":en,"ru":ru});
    let a = note("a", json!("New note"), json!("Новая запись"));
    let b = note(
        "b",
        json!({
            "title":"New feature",
            "description":"Requires MoCk SSO",
            "items":["Use DEV-MOCK for setup"]
        }),
        json!({
            "title":"Новая возможность",
            "description":"Инструмент входа",
            "items":["Порядок настройки"]
        }),
    );
    let write =
        |entries: Vec<Value>| repo.file("src/release-notes.json", &json!(entries).to_string());
    write(vec![old.clone()]);
    policy_run(&repo, "sync", true);
    let base = repo.commit();

    // Removing an old ID must not offset adding two new ones.
    write(vec![a.clone(), b.clone()]);
    let dirty = policy_run(&repo, "check", false);
    assert_eq!(
        issues(&dirty)
            .iter()
            .map(|issue| issue["rule"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["forbid-terms", "forbid-terms", "max-new-entries"]
    );
    repo.commit();
    assert!(issues(&policy_run(&repo, "check", false))
        .iter()
        .all(|issue| issue["rule"] == "forbid-terms"));
    let explicit = report(
        repo.peek(&["check", "--format", "json", "--base", &base]),
        false,
    );
    assert_eq!(issues(&explicit), issues(&dirty));
    write(vec![old, a]);
    report(
        repo.peek(&["check", "--format", "json", "--base", &base]),
        true,
    );
}

#[test]
fn i18n_checks_mixed_dictionaries_and_prefers_local_glossary() {
    let repo = Repo::new("i18n-overlay");
    config(
        &repo,
        r#"
[i18n_lint]
enabled = true
check_key_symmetry = true
check_placeholders = true
forbid_cyrillic_locales = ["uz", "en"]
typography_preset = "ru-basic"
glossary_file = "glossary.toml"
standards_dir_env = "PEEK_STANDARDS_DIR"
ignore_keys = ["ignored"]
[i18n_lint.locales]
en = "locales/en.json"
ru = "locales/ru.ts"
uz = "locales/uz.js"
"#,
    );
    repo.file(
        "locales/en.json",
        r#"{"form":{"hello":"Hi {{user}}","extra":"Dev-MoCk only"},"ignored":"Привет"}"#,
    );
    repo.file(
        "locales/ru.ts",
        r#"
        const ru = {
            form: {
                hello: "САБМИТ  {user}!",
                extra: 'Dev-Mock',
                // i18n-ok: legacy spelling
                protected: 'САБМИТ',
            },
        } as const;
        export { ru as default };
    "#,
    );
    repo.file(
        "locales/uz.js",
        r#"
        export default {
            'form.hello': 'Salom {other}',
            'form.protected': '\u0410',
        };
    "#,
    );
    let glossary = r#"
[[terms]]
forbid = "сабмит"
prefer = "отправить"
locales = ["ru"]
note = "Use clear language"

[[rules]]
pattern = '(?i)\bdev-mock\b'
message = "Use product wording"
locales = ["ru", "en"]
"#;
    repo.file("external/glossary.toml", glossary);
    let run = |command, success| {
        report(
            repo.command(env!("CARGO_BIN_EXE_peek"))
                .env("PEEK_STANDARDS_DIR", repo.0.join("external"))
                .args([command, "--format", "json"])
                .output()
                .unwrap(),
            success,
        )
    };
    let remote = run("sync", false);
    let count = |value: &Value, rule| {
        issues(value)
            .iter()
            .filter(|issue| issue["rule"] == rule)
            .count()
    };
    assert_eq!(count(&remote, "missing-key"), 2, "{remote}");
    assert_eq!(count(&remote, "placeholders"), 1);
    assert_eq!(count(&remote, "cyrillic"), 1);
    assert_eq!(count(&remote, "typography"), 1);
    assert_eq!(count(&remote, "glossary-term"), 1);
    assert_eq!(count(&remote, "glossary-rule"), 2);
    repo.file(
        "glossary.toml",
        "[[terms]]\nforbid='other text'\nprefer='example'",
    );
    let local = run("check", false);
    assert_eq!(count(&local, "glossary-rule"), 0);
    assert_eq!(count(&local, "glossary-term"), 0);
    repo.file("glossary.toml", glossary);
    assert_eq!(issues(&remote), issues(&policy_run(&repo, "check", false)));
    fs::remove_file(repo.0.join("glossary.toml")).unwrap();
    assert_eq!(
        count(&policy_run(&repo, "check", false), "glossary-file"),
        1
    );

    repo.file(
        "locales/en.json",
        r#"{"form":{"hello":"Hi {{user}}","extra":"Example","protected":"Example"}}"#,
    );
    repo.file("locales/ru.ts", "export const ru = { form: {hello: 'Привет {user}', extra: 'Пример', protected: 'Пример'} } satisfies Locale;");
    repo.file(
        "locales/uz.js",
        "export default { form: {hello:'Salom {user}', extra:'Misol', protected:'Misol'} };",
    );
    run("check", true);
}

#[test]
fn skills_support_default_and_custom_dirs_strict_reports_and_stop_json() {
    let repo = Repo::new("skills-pack");
    repo.file(".agents/skills/local-skill/SKILL.md", "# Local skill");
    repo.file("codex/skills/codex-skill/SKILL.md", "# Codex skill");
    repo.file("custom/custom-skill/SKILL.md", "# Custom skill");
    repo.file("custom/dir-only/SKILL.md/file", "not a regular SKILL.md");
    repo.file("escape/SKILL.md", "# Unsafe relative name");

    config(
        &repo,
        r#"
[skills]
required = ["local-skill", "codex-skill"]
dirs = []
strict = true
"#,
    );
    let doctor = result(
        repo.command(env!("CARGO_BIN_EXE_peek"))
            .env("CODEX_HOME", repo.0.join("codex"))
            .arg("doctor")
            .output()
            .unwrap(),
        true,
    );
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(doctor.contains(".agents/skills/local-skill/SKILL.md"));
    assert!(doctor.contains("codex/skills/codex-skill/SKILL.md"));

    for strict in [false, true] {
        config(
            &repo,
            &format!(
                r#"
[skills]
required = ["local-skill", "custom-skill", "dir-only", "missing", "../escape"]
dirs = [".agents/skills", "custom"]
strict = {strict}
"#
            ),
        );
        let diagnostics = policy_run(&repo, "sync", !strict);
        assert!(diagnostics["statuses"].to_string().contains(
            "found 2 [local-skill, custom-skill], missing 3 [dir-only, missing, ../escape]"
        ));
        assert_eq!(issues(&diagnostics).len(), 3);
        assert_eq!(issues(&diagnostics)[2]["rule"], "invalid-name");
        assert_eq!(
            issues(&diagnostics)[2]["severity"],
            if strict { "error" } else { "warn" }
        );
        assert_eq!(
            issues(&diagnostics),
            issues(&policy_run(&repo, "check", !strict))
        );
        let doctor = result(repo.peek(&["doctor"]), !strict);
        let doctor = String::from_utf8(doctor.stdout).unwrap();
        assert!(doctor.contains("[OK]   custom-skill"));
        assert!(doctor.contains(if strict { "[MISS]" } else { "[WARN]" }));
        repo.commit();
        for format in ["agy", "claude", "codex"] {
            let payload = report(repo.peek(&["hook-stop", "--format", format]), true);
            let summary = if strict || format == "agy" {
                &payload["reason"]
            } else {
                &payload["systemMessage"]
            };
            let summary = summary.as_str().unwrap();
            assert!(
                summary.contains("local-skill") && summary.contains("missing 3"),
                "{payload}"
            );
            assert_eq!(
                payload["decision"],
                match (format, strict) {
                    ("agy", _) => json!("continue"),
                    (_, true) => json!("block"),
                    (_, false) => Value::Null,
                }
            );
        }
    }
}

#[test]
fn rebrand_init_version_scaffolding_and_wrapper_cache_use_peek() {
    let repo = Repo::new("peek-bootstrap");
    let version = result(repo.peek(&["--version"]), true);
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        "peek 0.2.0"
    );
    result(repo.peek(&["init"]), true);
    assert!(repo.0.join(".peek.toml").is_file());
    for path in [
        ".agents/hooks.json",
        ".claude/settings.json",
        ".codex/hooks.json",
    ] {
        let hook = fs::read_to_string(repo.0.join(path)).unwrap();
        assert!(hook.contains("scripts/peek hook-stop"), "{hook}");
        serde_json::from_str::<Value>(&hook).unwrap();
    }
    result(repo.peek(&["install-hooks"]), true);
    assert!(fs::read_to_string(repo.0.join(".githooks/pre-commit"))
        .unwrap()
        .contains("scripts/peek"));
    let wrapper = include_str!("../../wrapper/peek");
    assert!(wrapper.contains("${PEEK_VERSION:-v0.2.0}"));
    assert!(wrapper.contains("}/peek/"));
}

#[path = "review_fixes.rs"]
mod review_fixes;

#[path = "impact_imports.rs"]
mod impact_imports;
