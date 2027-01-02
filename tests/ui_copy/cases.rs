use super::Repo;
use serde_json::Value;
use std::fs;
use std::process::Output;

const ENABLED: &str = "[project]\nname = 'fixture'\n[ui_policy]\nenabled = true\nwarn_ui_copy = true\nseverity = 'error'\nmax_violations = 0\nforbid_raw_elements = ['select']\n";

fn json(output: Output, success: bool) -> Value {
    assert_eq!(
        output.status.success(),
        success,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn locations(report: &Value) -> Vec<(&str, u64)> {
    report["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|issue| issue["rule"] == "ui-copy")
        .map(|issue| {
            assert_eq!(issue["severity"], "warn");
            (
                issue["file"].as_str().unwrap(),
                issue["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn recognizes_unicode_component_names_in_jsx_and_tsx() {
    let repo = Repo::new("ui-copy-unicode");
    repo.file(".peek.toml", ENABLED);
    let view = r#"const view = <>
  <Поле description="Guidance" />
  <Form.Поле helperText={t('example.hint')} />
  <Field description="Guidance" />
  <Form.Field helperText={t('example.hint')} />
  <поле description="Guidance" />
  <Form.поле helperText={t('example.hint')} />
  <input description="Guidance" />
  <Form. Поле description="Guidance" />
  <Form .
    Field helperText={t('example.hint')} />
  <UI. Tooltip content="Guidance" />
  <Form. поле description="Guidance" />
</>;
"#;
    let files = ["src/view.jsx", "src/view.tsx"];
    for file in files {
        repo.file(file, view);
    }
    let report = json(repo.peek(&["sync", "--format", "json"]), true);
    let expected: Vec<_> = files
        .into_iter()
        .flat_map(|file| [2, 3, 4, 5, 9, 11, 12].map(|line| (file, line)))
        .collect();
    assert_eq!(locations(&report), expected);
}

#[test]
fn detects_opt_in_copy_and_honors_only_local_ast_markers() {
    let repo = Repo::new("ui-copy-syntax");
    let fixtures = r#"const view = <>
  <Field helperText="Сначала выберите проект" />
  <Field description={t('sensitive.example')} />
  <Tooltip content={t('tooltip.example')}><Button>Save</Button></Tooltip>
  <Hint>More information</Hint>
  <ui.Tooltip><ui.TooltipContent>Nested hint</ui.TooltipContent></ui.Tooltip>
  <HelpText>{('Escaped \'quote\'')}</HelpText>
  <Field helperText="" description={false} />
  <Hint>{null}{true}{value}{42}{unrelated('text')}{'\u0020\n'}&nbsp;</Hint>
  <Field description={` ${data}`} helperText={'\t'} />
  <Field description="&#32;" />
  <Tooltip content={null}><InfoIcon /></Tooltip>
  <Button title="Title" aria-label="Explanation">Ordinary button</Button>
  <h2>Ordinary title</h2><img alt="Alternative" />
  <p>{t('plain.jsx')}</p>
  {/* ui-copy-ok: deliberately approved */}
  <Hint>Suppressed</Hint><Hint>Adjacent on the same line</Hint>
  <Field helperText={/* ui-copy-ok: reviewed */ t('suppressed')} description="Adjacent attribute" />
  {/* ui-copy-ok: */}
  <Hint>Reason is required</Hint>
  <Field description={/* ui-copy-ok: */ 'Reason is required'} />
  <Field description="ui-copy-ok: this is visible text" />
  {/* ui-copy-ok: applies only to the next element */}
  <Button>Save</Button><Hint>Unrelated sibling</Hint>
  {/* ui-ok: unrelated legacy escape */}
  <Tooltip>Still detected</Tooltip>
  {/* i18n-ok: unrelated locale escape */}
  <HelpText>Still detected</HelpText>
</>;
/* ui-copy-ok: general comment */
const separate = <Hint>Still detected</Hint>;
const fake = '<Hint>Fake JSX</Hint>';
const nested = <>{/* ui-copy-ok: outer hint */}<Tooltip content="Suppressed"><Hint>Nested hint still detected</Hint></Tooltip></>;
"#;
    repo.file("src/view.tsx", fixtures);
    repo.file(".peek.toml", &ENABLED.replace("warn_ui_copy = true\n", ""));
    let off = json(repo.peek(&["sync", "--format", "json"]), true);
    assert_eq!(off["count"], 0);
    repo.file(
        ".peek.toml",
        &ENABLED.replace("enabled = true", "enabled = false"),
    );
    assert_eq!(
        json(repo.peek(&["check", "--format", "json"]), true)["count"],
        0
    );

    repo.file(".peek.toml", ENABLED);
    repo.file("src/new.jsx", "const x = <Hint>New JSX file</Hint>;\n");
    let on = json(repo.peek(&["sync", "--format", "json"]), true);
    let mut actual = locations(&on);
    actual.sort_unstable();
    let mut expected = vec![("src/new.jsx", 1)];
    expected.extend(
        [2, 3, 4, 5, 6, 7, 17, 18, 20, 21, 22, 24, 26, 28, 31, 33]
            .map(|line| ("src/view.tsx", line)),
    );
    assert_eq!(actual, expected, "{on}");
    assert_eq!(on["warnings"], expected.len());
    assert!(!on.to_string().contains("sensitive.example"));
    assert!(!on.to_string().contains("выберите проект"));

    let plain = repo.peek(&["check"]);
    assert!(plain.status.success());
    let stderr = String::from_utf8(plain.stderr).unwrap();
    assert!(stderr.contains("[warn][ui-policy:ui-copy] src/view.tsx:2:"));
    assert!(!stderr.contains("выберите проект"));
    let gitlab = json(repo.peek(&["check", "--format", "gitlab"]), true);
    let entries = gitlab.as_array().unwrap();
    assert_eq!(entries.len(), expected.len());
    assert!(entries.iter().all(|finding| {
        finding["check_name"] == "peek/ui-policy/ui-copy" && finding["severity"] == "minor"
    }));
    assert!(entries.iter().any(|finding| {
        finding["location"]["path"] == "src/view.tsx" && finding["location"]["lines"]["begin"] == 2
    }));
    assert!(!gitlab.to_string().contains("tooltip.example"));

    let hook = repo.peek(&["hook-stop", "--format", "codex"]);
    assert!(String::from_utf8_lossy(&hook.stderr).contains("[warn][ui-policy:ui-copy]"));
    assert_eq!(json(hook, true), serde_json::json!({}));

    repo.file(
        "src/invalid.tsx",
        "const x = <>\n{/* ui-copy-ok: reviewed hint */}\n<select/>\n{/* ui-ok: native control */}\n<select/>\n</>;\n",
    );
    let strict = json(repo.peek(&["sync", "--format", "json"]), false);
    assert_eq!(locations(&strict).len(), expected.len());
    let errors: Vec<_> = strict["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|issue| issue["severity"] == "error")
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["rule"], "forbid-raw-elements");
    assert_eq!(errors[0]["line"], 3);
    let hook = json(repo.peek(&["hook-stop", "--format", "codex"]), true);
    assert_eq!(hook["decision"], "block");
    let reason = hook["reason"].as_str().unwrap();
    assert!(reason.contains("forbid-raw-elements"));
    assert!(!reason.contains("ui-copy"));
    repo.file(
        ".peek.toml",
        &ENABLED.replace("max_violations = 0", "max_violations = 1"),
    );
    let within_budget = json(repo.peek(&["check", "--format", "json"]), true);
    assert_eq!(within_budget["count"], expected.len());
    assert_eq!(locations(&within_budget).len(), expected.len());
}

#[test]
fn ignores_same_line_neighbor_props_but_reports_copy_edits() {
    let repo = Repo::new("ui-copy-neighbor-props");
    repo.file(".peek.toml", ENABLED);
    repo.file(
        "src/view.tsx",
        r#"export const view = <>
  <Field size="small" description={t('help')} />
  <Field description="Legacy" />
  <Tooltip content="Help" size="small"><Icon /></Tooltip>
  <Hint className="old">Help</Hint>
  <Field size="small" description="Old" />
  <Field description={t('a', 'b')} />
  <Hint>Repeated</Hint>
  <Field helperText={/* ui-copy-ok: reviewed */ t('agreed')} />
  {/* ui-copy-ok: reviewed */}<Hint>Agreed</Hint>
  <Field description="Stable" element={<div />} />
  <Field description="Left insertion" />
  <Field description="Same" />
  <Tooltip content="Help" placement="top" />
</>;
"#,
    );
    repo.commit();
    repo.file(
        "src/view.tsx",
        r#"export const view = <>
  <Field size="medium" description={t('help')} />
  <Field description="Legacy" size="small" />
  <Tooltip content="Help" size="medium"><Icon /></Tooltip>
  <Hint className="new">Help</Hint>
  <Field size="medium" description="New" />
  <Field description={t('a', 'c')} />
  <Hint>Repeated</Hint><Hint>Repeated</Hint>
  <Field helperText={t('agreed')} />
  <Hint>Agreed</Hint>
  <Field description="Stable" element={<select />} />
  <Field data-size="large" description="Left insertion" />
  <Field description="Same" helperText="Same" />
  <Tooltip content="Help" placement="" />
</>;
"#,
    );
    let report = json(repo.peek(&["sync", "--format", "json"]), false);
    let lines: Vec<_> = locations(&report)
        .into_iter()
        .map(|(_, line)| line)
        .collect();
    assert_eq!(lines, [6, 7, 8, 8, 9, 10, 13], "{report}");
    let issues = report["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 8);
    assert!(issues.iter().any(|issue| {
        issue["rule"] == "forbid-raw-elements"
            && issue["severity"] == "error"
            && issue["line"] == 11
    }));
}

#[test]
fn ignores_neighbor_props_in_multiline_jsx_and_tsx() {
    let repo = Repo::new("ui-copy-multiline-props");
    repo.file(".peek.toml", ENABLED);
    let before = r#"const view = <>
  <Field
    size="small" description={t('help')} />
  <Field
    description="Right insertion" />
  <Field
    helperText="Left insertion" />
  <Field
    helperText={`Static template`} size="small" />
  <Tooltip
    content={t('tip', { count: 2 })} size="small"><Icon /></Tooltip>
  <Hint
    size="small">Direct text</Hint>
  <Field
    size="small"
    description="Adjacent line" />
</>;
"#;
    let after = before
        .replace("size=\"small\"", "size=\"medium\"")
        .replace(
            "\"Right insertion\" />",
            "\"Right insertion\" size=\"large\" />",
        )
        .replace(
            "helperText=\"Left insertion\"",
            "size=\"large\" helperText=\"Left insertion\"",
        );
    let files = ["src/view.jsx", "src/view.tsx"];
    for file in files {
        repo.file(file, before);
    }
    repo.commit();
    for file in files {
        repo.file(file, &after);
    }
    let report = json(repo.peek(&["sync", "--format", "json"]), true);
    assert!(locations(&report).is_empty(), "{report}");
}

#[test]
fn keeps_warnings_when_old_guidance_cannot_be_matched() {
    let repo = Repo::new("ui-copy-ambiguous");
    repo.file(".peek.toml", ENABLED);
    let original = r#"const view = <>
  <A.Field description="Matching value" />
  <Field description="Duplicate" />
  <Hint content="Repeated"><Icon /></Hint>
</>;
"#;
    repo.file("src/view.tsx", original);
    let valid = "const view = <Field size=\"small\" description=\"Uncertain\" />;\n";
    repo.file("src/syntax.jsx", &format!("{valid}const = ;\n"));
    repo.file("src/syntax.tsx", valid);
    repo.commit();

    let updated = original
        .replace("A.Field", "B.Field")
        .replace(
            "<Field description=\"Duplicate\" />",
            "<Field description=\"Duplicate\" />\n  <Field description=\"Duplicate\" />",
        )
        .replace(
            "<Hint content=\"Repeated\"><Icon /></Hint>",
            "<Hint size=\"small\" content=\"Repeated\"><Icon /></Hint><Hint content=\"Repeated\" />",
        );
    repo.file("src/view.tsx", &updated);
    let edited = valid.replace("small", "medium");
    repo.file("src/syntax.jsx", &edited);
    repo.file("src/syntax.tsx", &format!("{edited}const = ;\n"));
    repo.file(
        "src/other.tsx",
        "const view = <A.Field description=\"Matching value\" />;\n",
    );

    let report = json(repo.peek(&["sync", "--format", "json"]), true);
    assert_eq!(
        locations(&report),
        [
            ("src/other.tsx", 1),
            ("src/syntax.jsx", 1),
            ("src/syntax.tsx", 1),
            ("src/view.tsx", 2),
            ("src/view.tsx", 4),
            ("src/view.tsx", 5),
            ("src/view.tsx", 5),
        ],
        "{report}"
    );
}

#[test]
fn compares_same_line_props_across_base_staged_and_dirty_changes() {
    let repo = Repo::new("ui-copy-neighbor-base");
    repo.file(".peek.toml", ENABLED);
    let props = |size| format!("const x = <Field size=\"{size}\" description={{t('help')}} />;\n");
    let copy =
        |size, key| format!("const x = <Field size=\"{size}\" description={{t('{key}')}} />;\n");
    let approved = "const x = <>\n  {/* ui-copy-ok: reviewed */}\n  <Hint className=\"old\">Agreed</Hint>\n</>;\n";
    repo.file("src/props.tsx", &props("old"));
    repo.file("src/copy.tsx", &copy("old", "old"));
    repo.file("src/marker.tsx", approved);
    let base = repo.commit();
    repo.file("src/props.tsx", &props("committed"));
    repo.file("src/copy.tsx", &copy("old", "new"));
    let unapproved = approved.replace("  {/* ui-copy-ok: reviewed */}\n", "");
    repo.file("src/marker.tsx", &unapproved);
    assert!(repo.peek(&["codemap"]).status.success());
    repo.commit();

    let run = |args: &[&str]| json(repo.peek(args), true);
    assert!(locations(&run(&["check", "--format", "json"])).is_empty());
    let branch = ["check", "--format", "json", "--base", &base];
    assert_eq!(locations(&run(&branch)), [("src/copy.tsx", 1)]);

    repo.file("src/props.tsx", &props("staged"));
    repo.file("src/copy.tsx", &copy("staged", "new"));
    repo.file("src/staged.tsx", &props("new file"));
    repo.git(&["add", "src"]);
    repo.file("src/props.tsx", &props("dirty"));
    repo.file("src/copy.tsx", &copy("dirty", "new"));
    repo.file(
        "src/marker.tsx",
        &unapproved.replace("\"old\"", "\"dirty\""),
    );
    repo.file("src/untracked.tsx", &props("new file"));
    let local = run(&["check", "--format", "json"]);
    assert_eq!(
        locations(&local),
        [("src/staged.tsx", 1), ("src/untracked.tsx", 1)]
    );
    assert_eq!(
        locations(&run(&branch)),
        [
            ("src/copy.tsx", 1),
            ("src/marker.tsx", 2),
            ("src/staged.tsx", 1),
            ("src/untracked.tsx", 1),
        ]
    );
}

#[test]
fn selects_changed_text_lines_in_worktree_and_merge_base_diff() {
    let repo = Repo::new("ui-copy-changes");
    repo.file(".peek.toml", ENABLED);
    let original = r#"export const view = <>
  <Field
    name="before"
    helperText="Legacy helper"
    description={t(
      'legacy.description'
    )} />
  <TooltipContent>{`
    Legacy first line
    Legacy second line
  `}</TooltipContent>
</>;
"#;
    repo.file("src/view.tsx", original);
    let fork = repo.commit();
    repo.git(&["switch", "-qc", "target"]);
    repo.file(
        "src/view.tsx",
        &original.replace("Legacy helper", "Target helper"),
    );
    repo.file(
        "src/target.tsx",
        "export const x = <Hint>Target branch</Hint>;\n",
    );
    repo.commit();
    repo.git(&["switch", "-qc", "feature", &fork]);
    repo.file(
        "src/view.tsx",
        &original.replace("Legacy second line", "Added second line"),
    );
    repo.commit();
    repo.file("src/staged.tsx", "export const x = <Hint>Staged</Hint>;\n");
    let staged = original
        .replace("Legacy second line", "Added second line")
        .replace("legacy.description", "staged.description");
    repo.file("src/view.tsx", &staged);
    repo.git(&["add", "src/staged.tsx", "src/view.tsx"]);
    let local = staged.replace("name=\"before\"", "name=\"after\"");
    repo.file(
        "src/view.tsx",
        &local.replace("  <Field", "  <Hint>Local insertion</Hint>\n  <Field"),
    );
    repo.file(
        "src/untracked.tsx",
        "export const x = <Hint>Untracked</Hint>;\n",
    );
    let local_report = json(repo.peek(&["sync", "--format", "json"]), true);
    assert_eq!(
        locations(&local_report),
        [
            ("src/staged.tsx", 1),
            ("src/untracked.tsx", 1),
            ("src/view.tsx", 2),
            ("src/view.tsx", 7),
        ]
    );
    let branch = json(
        repo.peek(&["check", "--base", "target", "--format", "json"]),
        true,
    );
    assert_eq!(
        locations(&branch),
        [
            ("src/staged.tsx", 1),
            ("src/untracked.tsx", 1),
            ("src/view.tsx", 2),
            ("src/view.tsx", 7),
            ("src/view.tsx", 11),
        ]
    );

    let bad = json(
        repo.peek(&["check", "--base", "missing", "--format", "json"]),
        true,
    );
    assert!(locations(&bad).is_empty());
    assert_eq!(bad["issues"][0]["rule"], "ui-copy-scope");
    assert_eq!(bad["issues"][0]["severity"], "warn");

    fs::remove_dir_all(repo.0.join(".git")).unwrap();
    let no_git = json(repo.peek(&["check", "--format", "json"]), true);
    assert!(locations(&no_git).is_empty());
    assert_eq!(no_git["count"], 0);
    let no_base = json(
        repo.peek(&["check", "--base", &fork, "--format", "json"]),
        true,
    );
    assert_eq!(no_base["issues"][0]["rule"], "ui-copy-scope");
    assert!(locations(&no_base).is_empty());
}

#[test]
fn overlay_opt_in_can_be_overridden_and_copy_escape_leaves_i18n_enabled() {
    let repo = Repo::new("ui-copy-overlay");
    let config = "[project]\nname = 'fixture'\n[ui_policy]\nenabled = true\npolicy_file = 'policy.json'\n[i18n_lint]\nenabled = true\ntypography_preset = 'ru-basic'\n[i18n_lint.locales]\nru = 'src/ru.ts'\n";
    repo.file(".peek.toml", config);
    repo.file("policy.json", r#"{"warn_ui_copy": true}"#);
    repo.file(
        "src/view.tsx",
        "const x = <HelpText>Overlay opt-in</HelpText>;\n",
    );
    repo.file(
        "src/ru.ts",
        "export default {\n first: 'Два  пробела', // ui-copy-ok: unrelated\n second: 'Два  пробела', // i18n-ok: deliberate formatting\n};\n",
    );
    let on = json(repo.peek(&["sync", "--format", "json"]), false);
    assert_eq!(locations(&on), [("src/view.tsx", 1)]);
    let i18n: Vec<_> = on["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|issue| issue["source"] == "i18n-lint")
        .collect();
    assert_eq!(i18n.len(), 1, "{on}");
    assert_eq!(i18n[0]["line"], 2);
    repo.file(
        ".peek.toml",
        &config.replace(
            "enabled = true\npolicy_file",
            "enabled = true\nwarn_ui_copy = false\npolicy_file",
        ),
    );
    let off = json(repo.peek(&["check", "--format", "json"]), false);
    assert!(locations(&off).is_empty());
}
