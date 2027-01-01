use super::Repo;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::process::Output;

const UI: &str = r#"
[project]
name = "fixture"
[codemap]
include_dirs = ["src"]
[ui_policy]
enabled = true
forbid_raw_elements = ["select"]
forbid_packages = ["legacy-ui"]
"#;
const VIEW: &str = "src/View.tsx";

fn checked(output: Output, code: i32) -> String {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run_report(repo: &Repo, format: &str) -> Value {
    serde_json::from_str(&checked(repo.peek(&["sync", "--format", format]), 1)).unwrap()
}

#[test]
fn findings_keep_ids_and_gitlab_fingerprints_when_lines_move_or_root_changes() {
    let first = Repo::new("findings-first");
    let second = Repo::new("findings-second");
    let source = "import 'legacy-ui';\nexport const View = () => (\n  <select id='filter' />\n);\n";
    for (repo, text) in [
        (&first, source.to_string()),
        (
            &second,
            source.replace("  <select", "  // explanation\n  <select"),
        ),
    ] {
        repo.file(".peek.toml", UI);
        repo.file(VIEW, &text);
    }

    let before = run_report(&first, "gitlab");
    let after = run_report(&second, "gitlab");
    assert_eq!(before[1]["location"]["lines"]["begin"], 3);
    assert_eq!(after[1]["location"]["lines"]["begin"], 4);
    assert_eq!(before[1]["fingerprint"], after[1]["fingerprint"]);
    assert_eq!(before[0], after[0]);
    assert_eq!(before[0]["fingerprint"], "99fa57f25c14c8d7");

    let original = run_report(&first, "json");
    let moved = run_report(&second, "json");
    assert!(original["issues"][0].get("id").is_none());
    let id = original["issues"][1]["id"].as_str().unwrap();
    assert_eq!(moved["issues"][1]["id"], id);
    assert_eq!(moved["issues"][1]["line"], 4);
    assert!(moved["issues"][1].get("ambiguous").is_none());

    first.file(
        VIEW,
        &source.replace("  <select", "  // explanation\n  <select"),
    );
    let shifted = run_report(&first, "json");
    assert_eq!(shifted["issues"][1], moved["issues"][1]);
    assert_eq!(run_report(&first, "gitlab"), after);
}

#[test]
fn findings_distinguish_components_and_addresses_and_keep_ambiguous_occurrences() {
    let repo = Repo::new("findings-distinct");
    repo.file(".peek.toml", UI);
    repo.file(
        VIEW,
        "export function First() { return <><select id='one' /><select id='two' /></>; }\n\
         export const Second = () => <select id='one' />;\n\
         export const Third = () => <><select /><select /></>;\n",
    );
    let report = run_report(&repo, "json");
    let issues = report["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 5);
    assert_eq!(
        issues
            .iter()
            .map(|issue| issue["id"].as_str().unwrap())
            .collect::<BTreeSet<_>>()
            .len(),
        5
    );
    for issue in &issues[..3] {
        assert!(issue.get("ambiguous").is_none());
    }
    for issue in &issues[3..] {
        assert_eq!(issue["ambiguous"], true);
        assert_eq!(issue["line"], 3);
    }

    let gitlab = run_report(&repo, "gitlab");
    for (entry, issue) in gitlab.as_array().unwrap().iter().zip(issues) {
        assert_eq!(entry["fingerprint"], issue["id"]);
        assert_eq!(
            entry["description"]
                .as_str()
                .unwrap()
                .contains("ambiguous identity"),
            issue["ambiguous"] == true
        );
    }
    assert_eq!(
        gitlab
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| issue["fingerprint"].as_str().unwrap())
            .collect::<BTreeSet<_>>()
            .len(),
        5
    );
    assert_eq!(gitlab, run_report(&repo, "gitlab"));

    repo.file(
        VIEW,
        "export function First() { return <><select id='two' /><select id='one' /></>; }\n\
         export const Second = () => <select id='one' />;\n",
    );
    let reordered = run_report(&repo, "json");
    for (actual, previous) in [1, 0, 2].into_iter().enumerate() {
        assert_eq!(reordered["issues"][actual]["id"], issues[previous]["id"]);
    }
}

#[test]
fn findings_hide_attribute_values_and_keep_redaction_in_existing_formats() {
    let repo = Repo::new("findings-redaction");
    let token = format!("ghp_{}", "Q".repeat(36));
    repo.file(".peek.toml", &UI.replace("legacy-ui", &token));
    let mut ids = Vec::new();
    for payload in ["synthetic password one", "synthetic password two"] {
        repo.file(
            VIEW,
            &format!("import '{token}';\nexport const View = () => <select id='private-address' data-token='{token}' value='{payload}' />;\n"),
        );
        for format in ["text", "github", "gitlab", "json"] {
            let output = repo.peek(&["sync", "--format", format]);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let text = checked(output, 1);
            for secret in [&token, payload, "private-address"] {
                assert!(
                    !text.contains(secret) && !stderr.contains(secret),
                    "{format}"
                );
            }
            assert!(
                text.contains("[REDACTED_SECRET]") || stderr.contains("[REDACTED_SECRET]"),
                "{format}"
            );
        }
        let report = run_report(&repo, "json");
        ids.push(report["issues"][1]["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(ids[0], ids[1]);
}

fn summary(repo: &Repo, path: &str) -> Output {
    repo.command(env!("CARGO_BIN_EXE_peek"))
        .args(["summary", "--report", path])
        .env("PATH", repo.0.join("empty-bin"))
        .output()
        .unwrap()
}

#[test]
fn findings_summary_reads_saved_report_after_project_removal() {
    let saved = Repo::new("findings-summary");
    let path = saved.0.join("full.json");
    {
        let project = Repo::new("findings-summary-producer");
        project.file(".peek.toml", UI);
        project.file(
            VIEW,
            &format!("const View = () => <>\n{}</>;\n", "<select />\n".repeat(30)),
        );
        checked(
            project.peek(&[
                "sync",
                "--format",
                "json",
                "--report-out",
                path.to_str().unwrap(),
            ]),
            1,
        );
    }
    fs::remove_dir_all(saved.0.join(".git")).unwrap();
    let full = fs::read_to_string(&path).unwrap();
    let text = checked(summary(&saved, "full.json"), 0);
    assert!(text.contains("30 error(s), 0 warning(s)"), "{text}");
    assert!(text.contains("ui-policy/forbid-raw-elements"), "{text}");
    assert!(text.contains("28 finding(s) without examples"), "{text}");
    let report: Value = serde_json::from_str(&full).unwrap();
    for issue in &report["issues"].as_array().unwrap()[..2] {
        assert!(text.contains(issue["id"].as_str().unwrap()), "{text}");
    }
    assert!(text.contains("src/View.tsx:2"), "{text}");
    assert!(text.contains("full.json"), "{text}");
    assert!(text.len() * 5 < full.len(), "{text}");
    assert_eq!(text, checked(summary(&saved, "full.json"), 0));
    assert_eq!(full, fs::read_to_string(path).unwrap());
    assert_eq!(fs::read_dir(&saved.0).unwrap().count(), 1);
}

#[test]
fn findings_summary_reads_all_producers_and_old_reports_with_mixed_levels() {
    let repo = Repo::new("findings-summary-formats");
    repo.file(".peek.toml", UI);
    for command in ["sync", "check", "doc-lint", "arch-lint"] {
        let full = checked(repo.peek(&[command, "--format", "json"]), 0);
        repo.file("report.json", &full);
        let text = checked(summary(&repo, "report.json"), 0);
        assert!(text.contains("0 error(s), 0 warning(s)"), "{text}");
        assert!(text.contains("no errors recorded"), "{text}");
    }

    let token = format!("ghp_{}", "Q".repeat(36));
    let mut issues = Vec::new();
    for n in 0..10 {
        issues.push(json!({
            "source": "arch",
            "rule": format!("rule-{n}"),
            "severity": if n >= 6 { "warn" } else { "error" },
            "file": format!("src/line\n\r\x1b\u{202e}-{token}-{}.ts", "x".repeat(300)),
            "line": n + 1,
            "detail": "private source snippet",
            "reason": "private diagnostic reason",
        }));
    }
    let mut warning = issues[0].clone();
    warning["severity"] = json!("warn");
    issues.push(warning);
    repo.file("report.json", &json!({
        "ok": false, "count": 11, "warnings": 5, "issues": issues, "statuses": ["private status"]
    }).to_string());
    let text = checked(summary(&repo, "report.json"), 0);
    assert!(text.contains("6 error(s), 5 warning(s)"), "{text}");
    assert!(text.contains("errors recorded"), "{text}");
    assert!(text.contains("error arch/rule-0"), "{text}");
    assert!(text.contains("warn arch/rule-0"), "{text}");
    assert!(
        text.contains(r"src/line\n\r\u{1b}\u{202e}-[REDACTED_SECRET]"),
        "{text}"
    );
    assert!(text.contains("3 finding(s) without examples"), "{text}");
    assert!(!text.contains("private") && !text.contains(&token) && !text.contains('\x1b'));
    assert!(text.lines().all(|line| line.chars().count() < 200));
}

#[test]
fn findings_summary_rejects_malformed_foreign_and_inconsistent_reports_without_echoing_input() {
    let repo = Repo::new("findings-summary-invalid");
    let noisy = "{ \"marker\": \"private input\",]";
    for input in [
        noisy,
        "[]",
        r#"{"status":"ok","schema_version":1}"#,
        r#"{"ok":true,"count":0,"warnings":0,"issues":[]}"#,
        r#"{"ok":false,"count":1,"warnings":0,"issues":[],"statuses":[]}"#,
        r#"{"ok":true,"count":1,"warnings":0,"issues":[{"severity":"error","source":"arch","rule":"test","file":"a.ts","line":1,"detail":"private input","reason":""}],"statuses":[]}"#,
    ] {
        repo.file("report.json", input);
        let output = summary(&repo, "report.json");
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("invalid peek JSON report"), "{error}");
        assert!(!error.contains("private input"), "{error}");
    }
    for path in ["missing.json", ".git"] {
        let output = summary(&repo, path);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8(output.stderr)
            .unwrap()
            .contains("cannot read report"));
    }
}

#[test]
fn findings_keep_literal_jsx_key_ids_across_neighbor_changes() {
    let repo = Repo::new("findings-literal-keys");
    repo.file(".peek.toml", UI);
    let mut ids = std::collections::BTreeMap::new();
    for keys in [
        vec!["1", "2", "`three`"],
        vec!["2", "-4", "`three`", "1"],
        vec!["`three`", "1"],
        vec!["2"],
    ] {
        let elements = keys
            .iter()
            .map(|key| format!("<select key={{{key}}}/>\n"))
            .collect::<String>();
        repo.file(
            VIEW,
            &format!("export const View = () => <>\n{elements}</>;\n"),
        );
        let json = run_report(&repo, "json");
        let gitlab = run_report(&repo, "gitlab");
        let issues = json["issues"].as_array().unwrap();
        assert_eq!(issues.len(), keys.len());
        for (i, key) in keys.into_iter().enumerate() {
            let id = issues[i]["id"].as_str().unwrap();
            assert!(issues[i].get("ambiguous").is_none(), "{json}");
            assert_eq!(gitlab[i]["fingerprint"], id);
            assert_eq!(issues[i]["line"], i + 2);
            assert_eq!(ids.entry(key).or_insert_with(|| id.to_owned()), id);
        }
    }
    assert_eq!(ids.values().collect::<BTreeSet<_>>().len(), ids.len());
    repo.file(
        VIEW,
        "export const View = () => <><select key={1+1}/><select key={`key-${value}`}/></>;\n",
    );
    let report = run_report(&repo, "json");
    let gitlab = run_report(&repo, "gitlab");
    for (i, issue) in report["issues"].as_array().unwrap().iter().enumerate() {
        assert_eq!(issue["ambiguous"], true);
        assert_eq!(issue["id"], gitlab[i]["fingerprint"]);
    }
}

#[test]
fn findings_summary_preserves_filenames_of_long_report_paths() {
    let repo = Repo::new("findings-summary-long-path");
    let dir = format!("{}/ревизия", "каталог/".repeat(15));
    for name in ["sync.json", "check.json", "safe\n\u{202e}.json"] {
        let file = format!("{dir}/{name}");
        repo.file(
            &file,
            r#"{"ok":true,"count":0,"warnings":0,"issues":[],"statuses":[]}"#,
        );
        let text = checked(summary(&repo, &file), 0);
        let address = text
            .lines()
            .find_map(|line| line.strip_prefix("Full report: "))
            .unwrap();
        let escaped: String = name.chars().flat_map(char::escape_debug).collect();
        assert!(address.ends_with(&format!("/ревизия/{escaped}")), "{text}");
        assert!(address.len() <= 83, "{address}");
    }
}

#[test]
fn findings_summary_rejects_duplicate_fields_and_positional_arrays() {
    let repo = Repo::new("findings-summary-duplicates");
    for invalid in [
        r#"{"ok":false,"count":1,"warnings":0,"issues":[{"source":"arch","rule":"private input","severity":"error","file":"a.ts","line":1,"detail":"","reason":""}],"statuses":[],"ok":true,"count":0,"issues":[]}"#,
        r#"{"ok":true,"count":1,"warnings":1,"issues":[{"source":"arch","rule":"r","severity":"error","file":"a.ts","line":1,"detail":"private input","reason":"","sever\u0069ty":"warn"}],"statuses":[]}"#,
        r#"[true,0,0,[],[]]"#,
        r#"{"ok":true,"count":1,"warnings":1,"issues":[["arch","warn","r","a.ts",1,null,false,"private input",""]],"statuses":[]}"#,
    ] {
        repo.file("report.json", invalid);
        let result = summary(&repo, "report.json");
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(
            String::from_utf8(result.stderr).unwrap().trim(),
            "peek: invalid peek JSON report"
        );
    }
}

#[test]
fn findings_signed_jsx_keys_ignore_trivia_between_ast_tokens() {
    let repo = Repo::new("findings-signed-keys");
    repo.file(".peek.toml", UI);
    let id_for = |key| {
        repo.file(
            VIEW,
            &format!("export const View = () => <select key={{{key}}}/>;\n"),
        );
        let report = run_report(&repo, "json");
        let issue = &report["issues"][0];
        assert_eq!(issue["id"], run_report(&repo, "gitlab")[0]["fingerprint"]);
        assert!(issue.get("ambiguous").is_none());
        issue["id"].clone()
    };
    let original = id_for("-4");
    for key in ["- /* note */ 4", "- 4", "-\n4"] {
        assert_eq!(id_for(key), original, "{key:?}");
    }
    assert_ne!(id_for("-5"), original);
    assert_eq!(id_for("-value"), id_for("-getValue()"));
    assert_ne!(id_for("-value"), original);
}
