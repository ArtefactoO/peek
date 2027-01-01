use super::*;
use std::io::Write;
use std::process::Stdio;

const FORMATS: [&str; 3] = ["agy", "claude", "codex"];

fn stop_output(repo: &Repo, format: &str, input: &str, sync: bool) -> Output {
    let mut command = repo.command(env!("CARGO_BIN_EXE_peek"));
    command.args(["hook-stop", "--format", format]);
    if sync {
        command.arg("--sync");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn blocked_or_continued(format: &str) -> &'static str {
    if format == "agy" {
        "continue"
    } else {
        "block"
    }
}

#[test]
fn suppression_requires_reason_on_same_or_previous_line() {
    let repo = Repo::new("marker-reasons");
    config(
        &repo,
        r#"
[ui_policy]
enabled = true
forbid_raw_elements = ["dialog"]
[arch_lint.css_cascade]
enabled = true
forbid_data_slot_overrides = true
[i18n_lint]
enabled = true
forbid_cyrillic_locales = ["en"]
[i18n_lint.locales]
en = "en.ts"
"#,
    );
    for previous in [false, true] {
        let place = |code: &str, comment: &str| {
            if previous {
                format!("{comment}\n{code}\n")
            } else {
                format!("{code} {comment}\n")
            }
        };
        for (comment, reason, suppressed) in [
            ("MARK:", "MARK:", false),
            ("MARK:   ", "MARK:   ", false),
            ("MARK: */", "unrelated text", false),
            (
                "unrelated MARK: explanation",
                "unrelated MARK: explanation",
                false,
            ),
            ("MARK: approved exception", "MARK: approved exception", true),
        ] {
            let ui = format!("// {}", comment.replace("MARK", "ui-ok"));
            let css = format!("/* {} */", reason.replace("MARK", "ui-slot-ok"));
            let i18n = format!("// {}", comment.replace("MARK", "i18n-ok"));
            repo.file("src/View.tsx", &place("const view = <dialog/>;", &ui));
            repo.file("src/index.css", &place("[data-slot='button'] {}", &css));
            repo.file(
                "en.ts",
                &format!("export default {{\n{}}};\n", place("text: 'А',", &i18n)),
            );
            let found = policy_run(&repo, "sync", suppressed);
            let rules: Vec<_> = issues(&found)
                .iter()
                .map(|issue| issue["rule"].as_str().unwrap())
                .collect();
            let expected: &[&str] = if suppressed {
                &[]
            } else {
                &["css-data-slot-override", "forbid-raw-elements", "cyrillic"]
            };
            assert_eq!(rules, expected, "{previous} {comment:?}: {found}");
        }
        for (reason, suppressed) in [("", false), (" \t", false), (" approved", true)] {
            let ui = format!("{{/* ui-ok:{reason} */}}");
            let css = format!("/* ui-slot-ok:{reason} */");
            let i18n = format!("/* i18n-ok:{reason} */");
            repo.file(
                "src/View.tsx",
                &format!("const view = <>\n{}</>;\n", place("<dialog/>", &ui)),
            );
            repo.file("src/index.css", &place("[data-slot] {}", &css));
            repo.file(
                "en.ts",
                &format!("export default {{\n{}}};\n", place("text: 'А',", &i18n)),
            );
            let found = policy_run(&repo, "sync", suppressed);
            assert_eq!(
                issues(&found).len(),
                if suppressed { 0 } else { 3 },
                "{found}"
            );
        }
    }
}

#[test]
fn stop_hook_always_emits_one_json_object_for_valid_formats() {
    let repo = Repo::new("stop-json-contract");
    config(&repo, "");
    policy_run(&repo, "sync", true);
    repo.commit();
    for sync in [false, true] {
        for format in FORMATS {
            assert_eq!(
                report(stop_output(&repo, format, "{}", sync), true),
                json!({})
            );
        }
    }
    repo.file("dirty.txt", "a change that passes checks");
    for format in FORMATS {
        assert_eq!(
            report(stop_output(&repo, format, "{}", false), true),
            json!({})
        );
    }
    repo.file(".peek.toml", "[invalid");
    for format in FORMATS {
        for input in [r#"{"stop_hook_active":true}"#, r#"{"stopHookActive":true}"#] {
            assert_eq!(
                report(stop_output(&repo, format, input, true), true),
                json!({})
            );
        }
        let payload = report(stop_output(&repo, format, "{}", true), true);
        assert_eq!(
            payload["decision"],
            blocked_or_continued(format),
            "{payload}"
        );
        assert!(payload["reason"]
            .as_str()
            .unwrap()
            .contains("failed to parse"));
    }
    repo.commit();
    for format in FORMATS {
        let payload = report(stop_output(&repo, format, "{}", false), true);
        assert_eq!(payload["decision"], blocked_or_continued(format));
        assert!(payload["reason"]
            .as_str()
            .unwrap()
            .contains("failed to parse"));
    }
}

#[test]
fn dirty_stop_reuses_policy_severity_exclusions_and_budget() {
    let repo = Repo::new("stop-policy-parity");
    repo.file("src/View.tsx", "export const view = <dialog/>;");
    repo.file("src/excluded.test.tsx", "export const view = <dialog/>;");
    repo.file("en.ts", "export default {message: 'ԁ', skip: 'А'};");
    repo.file(".agents/skills/review/SKILL.md", "# Review");
    let settings = |severity, budget| {
        format!(
            r#"
[ui_policy]
enabled = true
severity = "{severity}"
{budget}
include = ["src/**/*.tsx"]
exclude = ["**/*.test.tsx"]
forbid_raw_elements = ["dialog"]
[i18n_lint]
enabled = true
severity = "{severity}"
forbid_cyrillic_locales = ["en"]
ignore_keys = ["skip"]
[i18n_lint.locales]
en = "en.ts"
[skills]
required = ["review"]
"#
        )
    };
    for (severity, budget, expected_issues, blocks) in [
        ("error", "", 2, true),
        ("warn", "", 2, false),
        ("warn", "max_violations = 1", 1, false),
        ("warn", "max_violations = 0", 2, true),
    ] {
        config(&repo, &settings(severity, budget));
        let check = policy_run(&repo, "sync", !blocks);
        assert_eq!(issues(&check).len(), expected_issues, "{check}");
        assert_eq!(issues(&check), issues(&policy_run(&repo, "check", !blocks)));
        for format in FORMATS {
            let output = stop_output(&repo, format, "{}", true);
            let warnings = String::from_utf8_lossy(&output.stderr).into_owned();
            let payload = report(output, true);
            let key = if blocks || format == "agy" {
                "reason"
            } else {
                "systemMessage"
            };
            let reason = payload[key].as_str().unwrap();
            assert_eq!(reason.matches("skills: found").count(), 1, "{payload}");
            assert_eq!(
                reason.matches("ui-policy:forbid-raw-elements").count(),
                usize::from(blocks)
            );
            assert_eq!(
                reason.matches("i18n-lint:cyrillic").count(),
                usize::from(severity == "error")
            );
            assert_eq!(
                warnings.matches("i18n-lint:cyrillic").count(),
                usize::from(severity == "warn")
            );
            assert_eq!(
                warnings.matches("ui-policy:forbid-raw-elements").count(),
                usize::from(severity == "warn" && budget.is_empty())
            );
            let decision = if blocks {
                json!(blocked_or_continued(format))
            } else if format == "agy" {
                json!("continue")
            } else {
                Value::Null
            };
            assert_eq!(payload["decision"], decision, "{payload}");
        }
    }

    config(&repo, &settings("error", ""));
    repo.commit();
    for format in FORMATS {
        let payload = report(stop_output(&repo, format, "{}", true), true);
        assert_eq!(
            payload["decision"],
            if format == "agy" {
                json!("continue")
            } else {
                Value::Null
            }
        );
        assert!(!payload.to_string().contains("forbid-raw-elements"));
        assert!(!payload.to_string().contains("cyrillic"));
        assert_eq!(payload.to_string().matches("skills: found").count(), 1);
    }
}

#[test]
fn ui_rule_regressions_cover_templates_column_returns_and_drawer_cancel() {
    let repo = Repo::new("ui-review");
    config(
        &repo,
        r#"
[ui_policy]
enabled = true
forbid_packages = ["antd"]
forbid_button_in_column_def = true
forbid_delete_in_drawer_footer = true
"#,
    );
    repo.file(
        "src/Columns.tsx",
        r#"
        const staticImport = import(`antd/es/select`);
        const runtimeImport = import(`antd/${suffix}`);
        function build(): ColumnDef<Row>[] {
            const unused = [{cell: () => <Button>Unused</Button>}];
            return [
                {cell: () => <Button>Edit</Button>},
                {cell: () => <Button>{ok && <Icon/>}</Button>},
            ];
        }
        const arrow = (): ColumnDef<Row>[] => [{cell: () => <Button>View</Button>}];
        const panel = <Drawer footer={
            <>
                <Button onClick={onCancel}>Cancel delete</Button>
                <Button onClick={() => handleDismiss()}>Dismiss remove</Button>
                <Button>Cancel delete</Button>
                <Button onClick={onDelete}>Delete</Button>
                <Button>Remove</Button>
            </>
        }/>;
    "#,
    );
    let diagnostics = policy_run(&repo, "sync", false);
    let hits: Vec<_> = issues(&diagnostics)
        .iter()
        .map(|issue| {
            (
                issue["rule"].as_str().unwrap(),
                issue["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        hits,
        [
            ("forbid-packages", 2),
            ("button-in-column-def", 7),
            ("button-in-column-def", 11),
            ("delete-in-drawer-footer", 17),
            ("delete-in-drawer-footer", 18),
        ],
        "{diagnostics}"
    );
}

#[test]
fn css_validates_first_layer_mentions_and_import_prologue() {
    let repo = Repo::new("css-review");
    config(
        &repo,
        r#"
[arch_lint.css_cascade]
enabled = true
entry_files = ["index.css"]
required_layer_order = ["theme", "base", "utilities"]
forbid_data_slot_overrides = true
[[arch_lint.css_cascade.required_layer_imports]]
package = "lib/styles.css"
layer = "base"
"#,
    );
    let import = r#"@import "lib/styles.css" layer(base);"#;
    let order = "@layer theme, base, utilities;";
    for (source, expected) in [
        (format!("{order}\n{import}\nbody {{}}"), &[][..]),
        (
            format!("@layer theme;\n{import}\n@layer utilities;"),
            &[][..],
        ),
        (
            format!("@layer utilities, theme;\n{order}\n{import}"),
            &["css-layer-order"][..],
        ),
        (
            format!("@layer utilities {{}}\n{order}\n{import}"),
            &["css-layer-order", "css-layer-import"][..],
        ),
        (
            format!("{order}\nbody {{}}\n{import}"),
            &["css-layer-import"][..],
        ),
        (
            format!("{order}\n@media (width > 20px) {{body {{}}}}\n{import}"),
            &["css-layer-import"][..],
        ),
        (
            format!(
                "{order}\n{import}\n[data-slot], [data-slot = \"label\"], [data-slot-name] {{}}"
            ),
            &["css-data-slot-override", "css-data-slot-override"][..],
        ),
    ] {
        repo.file("index.css", &source);
        let diagnostics = policy_run(&repo, "sync", expected.is_empty());
        let rules: Vec<_> = issues(&diagnostics)
            .iter()
            .map(|issue| issue["rule"].as_str().unwrap())
            .collect();
        assert_eq!(rules, expected, "{source} {diagnostics}");
    }
}

#[test]
fn i18n_detects_supplement_and_both_extended_cyrillic_blocks() {
    let repo = Repo::new("i18n-cyrillic-blocks");
    config(
        &repo,
        r#"
[i18n_lint]
enabled = true
forbid_cyrillic_locales = ["en", "uz"]
[i18n_lint.locales]
en = "en.json"
uz = "uz.ts"
ru = "ru.json"
"#,
    );
    let dict = json!({"a":"r\u{0501}w","b":"r\u{2de0}w","c":"r\u{a640}w","d":"row"});
    repo.file("en.json", &dict.to_string());
    repo.file("ru.json", &dict.to_string());
    repo.file(
        "uz.ts",
        r#"export default {a: 'r\u0501w', b: 'r\u2de0w', c: 'r\ua640w', d: 'row'};"#,
    );
    let diagnostics = policy_run(&repo, "sync", false);
    assert_eq!(issues(&diagnostics).len(), 6, "{diagnostics}");
    for file in ["en.json", "uz.ts"] {
        assert_eq!(
            issues(&diagnostics)
                .iter()
                .filter(|issue| { issue["rule"] == "cyrillic" && issue["file"] == file })
                .count(),
            3,
            "{diagnostics}"
        );
    }
}
