use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("peek-report-diff-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn file(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn run(&self, args: &[&str], code: i32) -> (String, String) {
        let result = Command::new(env!("CARGO_BIN_EXE_peek"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(code), "{args:?}: {stderr}");
        (String::from_utf8(result.stdout).unwrap(), stderr)
    }

    fn diff(&self, head: &str, code: i32) -> (String, String) {
        self.run(
            &[
                "--config",
                "missing.toml",
                "diff",
                "--base",
                "base",
                "--head",
                head,
                "--out",
                "out",
                "--format",
                "json",
            ],
            code,
        )
    }

    fn summary(&self, report: &str, code: i32) -> (String, String) {
        self.run(&["summary", "--report", report, "--format", "json"], code)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn report(issues: &[Value]) -> String {
    let warnings = issues
        .iter()
        .filter(|issue| issue["severity"] == "warn")
        .count();
    json!({
        "ok": issues.len() == warnings,
        "count": issues.len(),
        "warnings": warnings,
        "issues": issues,
        "statuses": ["private status"],
    })
    .to_string()
}

fn issue(source: &str, rule: &str, line: usize, level: &str, id: Option<&str>) -> Value {
    json!({
        "source": source, "rule": rule, "file": "src/a\n\u{1b}\u{202e}.ts",
        "line": line, "severity": level, "id": id, "detail": "private detail", "reason": "private reason",
    })
}

#[test]
fn compares_two_actual_reports_after_removing_the_project() {
    let saved = Fixture::new("saved");
    {
        let project = Fixture::new("project");
        project.file(
            ".peek.toml",
            "[project]\nname = 'fixture'\n[codemap]\ninclude_dirs = ['src']\n[ui_policy]\nenabled = true\nforbid_raw_elements = ['select']\nforbid_packages = ['legacy-ui']\n",
        );
        let source =
            "import 'legacy-ui';\nexport const View = () => (\n  <select id='filter' />\n);\n";
        for (command, path, source) in [
            ("sync", "base/report.json", source.to_owned()),
            (
                "check",
                "head.json",
                source.replace("  <select", "  // shift\n  <select"),
            ),
        ] {
            project.file("src/View.tsx", source);
            let report_path = saved.0.join(path);
            project.run(
                &[
                    command,
                    "--format",
                    "json",
                    "--report-out",
                    report_path.to_str().unwrap(),
                ],
                1,
            );
            project.run(&[command], 1);
        }
    }

    let (stdout, _) = saved.diff("head.json", 1);
    let diff = parse(&stdout);
    assert_eq!(
        stdout,
        fs::read_to_string(saved.0.join("out/diff.json")).unwrap()
    );
    assert_eq!(diff["base_summary"], json!({"errors": 2, "warnings": 0}));
    assert_eq!(diff["head_summary"], diff["base_summary"]);
    assert_eq!(diff["coverage"], "unknown");
    assert_eq!(diff["unchanged"], json!({"errors": 1, "warnings": 0}));
    assert_eq!(diff["added"], json!([]));
    assert_eq!(diff["absent_from_head"], json!([]));
    assert_eq!(
        diff["changed"][0]["base"]["id"],
        diff["changed"][0]["head"]["id"]
    );
    assert!(diff["changed"][0]["base"]["id"].is_string());
    assert_eq!(diff["changed"][0]["base"]["line"], 3);
    assert_eq!(diff["changed"][0]["head"]["line"], 4);

    let summary = parse(&saved.summary("out/diff.json", 0).0);
    assert_eq!(summary["changed"], 1);
    assert_eq!(summary["head_summary"], diff["head_summary"]);
    assert_eq!(summary["report"], "out/diff.json");
    let summary = parse(&saved.summary("base/report.json", 0).0);
    assert_eq!(summary["summary"], diff["base_summary"]);
    let text = saved.run(&["summary", "--report", "out/diff.json"], 0).0;
    assert!(text.contains("Head: 2 error(s), 0 warning(s)"));
    assert!(text.contains("Coverage is unknown"));
}

#[test]
fn counts_duplicate_id_groups_and_exact_multiplicity_deterministically() {
    let repo = Fixture::new("matching");
    let legacy = issue("doc", "rule", 2, "warn", None);
    let common = issue("ui", "rule", 4, "error", Some("common"));
    let duplicate = issue("ui", "rule", 6, "warn", Some("collision"));
    let other_source = issue("arch", "rule", 8, "error", Some("common"));
    let other_rule = issue("ui", "other", 8, "warn", Some("common"));
    let mut flagged = issue("ui", "rule", 9, "error", Some("flagged"));
    flagged["ambiguous"] = json!(true);
    let mut shifted = common.clone();
    shifted["line"] = json!(5);
    shifted["severity"] = json!("warn");

    let mut base = vec![
        legacy.clone(),
        legacy.clone(),
        common,
        duplicate.clone(),
        duplicate.clone(),
        flagged.clone(),
    ];
    let mut head = vec![
        legacy,
        shifted,
        duplicate,
        other_source,
        other_rule,
        flagged,
    ];
    repo.file("base/report.json", report(&base));
    repo.file("head.json", report(&head));
    let (stdout, _) = repo.diff("head.json", 1);
    let diff = parse(&stdout);
    for (field, expected) in [
        ("added", 2),
        ("absent_from_head", 1),
        ("changed", 1),
        ("ambiguous_base", 3),
        ("ambiguous_head", 2),
    ] {
        assert_eq!(diff[field].as_array().unwrap().len(), expected, "{field}");
    }
    assert_eq!(diff["changed"][0]["base"]["severity"], "error");
    assert_eq!(diff["changed"][0]["head"]["severity"], "warn");
    assert_eq!(diff["unchanged"], json!({"errors": 0, "warnings": 1}));
    for forbidden in ["private", "\u{1b}", "\u{202e}"] {
        assert!(!stdout.contains(forbidden));
    }
    base.reverse();
    head.reverse();
    repo.file("base/report.json", report(&base));
    repo.file("head.json", report(&head));
    assert_eq!(repo.diff("head.json", 1).0, stdout);

    for (level, code) in [("error", 1), ("warn", 0)] {
        repo.file("same.json", report(&[issue("doc", "rule", 1, level, None)]));
        let diff = parse(
            &repo
                .run(
                    &[
                        "diff",
                        "--base",
                        "same.json",
                        "--head",
                        "same.json",
                        "--format",
                        "json",
                    ],
                    code,
                )
                .0,
        );
        assert_eq!(diff["added"], json!([]));
        assert_eq!(diff["absent_from_head"], json!([]));
        assert_eq!(diff["changed"], json!([]));
        assert_eq!(diff["ambiguous_base"], json!([]));
        assert_eq!(diff["ambiguous_head"], json!([]));
    }
}

#[test]
fn rejects_bad_inputs_and_protects_output_and_sources() {
    let repo = Fixture::new("bad");
    let clean = report(&[]);
    repo.file("base/report.json", &clean);
    repo.file("head.json", &clean);
    let (saved, _) = repo.diff("head.json", 0);
    for invalid in [
        r#"{"private input":"broken",]"#,
        r#"{"schema_version":1,"status":"ok"}"#,
        r#"[true,0,0,[],[]]"#,
        r#"{"ok":true,"count":3,"warnings":0,"issues":[],"statuses":[]}"#,
        r#"{"ok":true,"count":0,"warnings":0,"issues":[],"statuses":[],"ok":true}"#,
        r#"{"ok":true,"count":1,"warnings":1,"issues":[["arch","warn","r","a.ts",1,null,false,"",""]],"statuses":[]}"#,
    ] {
        for (side, path) in [("base", "base/report.json"), ("head", "head.json")] {
            repo.file(path, invalid);
            let (stdout, error) = repo.diff("head.json", 2);
            assert!(stdout.is_empty());
            assert_eq!(
                error.trim(),
                format!("peek: {side}: invalid peek JSON report")
            );
            assert_eq!(
                fs::read_to_string(repo.0.join("out/diff.json")).unwrap(),
                saved
            );
            repo.file(path, &clean);
        }
    }
    for altered in [
        saved.replace("\"unchanged\":{", "\"unchanged\":[{"),
        saved.replace(
            "\"head_summary\":{\"errors\":0",
            "\"head_summary\":{\"errors\":1",
        ),
        saved.replace("\"kind\":", "\"kind\":\"peek_diff\",\"kind\":"),
    ] {
        repo.file("bad-diff.json", altered);
        assert!(repo.summary("bad-diff.json", 2).0.is_empty());
    }
    repo.file("overlap/diff.json", &clean);
    let (_, error) = repo.run(
        &[
            "diff",
            "--base",
            "base",
            "--head",
            "overlap/../overlap/diff.json",
            "--out",
            "overlap",
        ],
        2,
    );
    assert!(error.contains("overlaps an input"));
    assert_eq!(
        fs::read_to_string(repo.0.join("overlap/diff.json")).unwrap(),
        clean
    );
    #[cfg(unix)]
    {
        fs::create_dir(repo.0.join("hard")).unwrap();
        fs::hard_link(repo.0.join("head.json"), repo.0.join("hard/diff.json")).unwrap();
        let (_, error) = repo.run(
            &[
                "diff",
                "--base",
                "base",
                "--head",
                "head.json",
                "--out",
                "hard",
            ],
            2,
        );
        assert!(error.contains("overlaps an input"));
        fs::create_dir(repo.0.join("symlink")).unwrap();
        std::os::unix::fs::symlink(
            repo.0.join("out/diff.json"),
            repo.0.join("symlink/diff.json"),
        )
        .unwrap();
        let (_, error) = repo.run(
            &[
                "diff",
                "--base",
                "base",
                "--head",
                "head.json",
                "--out",
                "symlink",
            ],
            2,
        );
        assert!(error.contains("cannot write diff.json"));
        assert_eq!(
            fs::read_to_string(repo.0.join("out/diff.json")).unwrap(),
            saved
        );
    }
}

#[test]
fn rejects_overlap_through_a_missing_output_directory_on_either_side() {
    let repo = Fixture::new("missing-parent");
    let errors = report(&[issue("arch", "rule", 1, "error", None)]);
    let clean = report(&[]);
    repo.file("A.json", &errors);
    repo.file("left/diff.json", &errors);
    for head in [&clean, &errors] {
        repo.file("C.json", head);
        repo.file("right/diff.json", head);
        for (base, head_path, out, dir) in [
            ("left/diff.json", "C.json", "left/missing/..", "left"),
            ("A.json", "right/diff.json", "right/missing/..", "right"),
        ] {
            for format in ["text", "json"] {
                let (stdout, stderr) = repo.run(
                    &[
                        "diff", "--base", base, "--head", head_path, "--out", out, "--format",
                        format,
                    ],
                    2,
                );
                assert!(stdout.is_empty());
                assert!(stderr.contains("parent traversal crosses a missing directory"));
                assert_eq!(fs::read_to_string(repo.0.join(base)).unwrap(), *errors);
                assert_eq!(fs::read_to_string(repo.0.join(head_path)).unwrap(), *head);
                assert!(!repo.0.join(dir).join("missing").exists());
            }
        }
    }

    let (stdout, stderr) = repo.run(
        &[
            "diff",
            "--base",
            "left/diff.json",
            "--head",
            "C.json",
            "--out",
            "right/../left",
        ],
        2,
    );
    assert!(stdout.is_empty() && stderr.contains("overlaps an input"));
    let (stdout, _) = repo.run(
        &[
            "diff",
            "--base",
            "A.json",
            "--head",
            "C.json",
            "--out",
            "left/../new/deep",
            "--format",
            "json",
        ],
        1,
    );
    assert_eq!(
        fs::read_to_string(repo.0.join("new/deep/diff.json")).unwrap(),
        stdout
    );
}

#[test]
fn report_enums_require_json_strings() {
    let repo = Fixture::new("enum-shapes");
    let errors = report(&[issue("arch", "rule", 1, "error", None)]);
    let clean = report(&[]);
    repo.file("base/report.json", &clean);
    repo.file("head.json", &errors);
    let (saved, _) = repo.diff("head.json", 1);
    for (field, value) in [
        ("kind", "peek_diff"),
        ("coverage", "unknown"),
        ("severity", "error"),
    ] {
        repo.file(
            "bad-diff.json",
            saved.replace(
                &format!("\"{field}\":\"{value}\""),
                &format!("\"{field}\":{{\"{value}\":null}}"),
            ),
        );
        assert!(repo.summary("bad-diff.json", 2).0.is_empty());
    }

    let invalid = errors.replace("\"severity\":\"error\"", "\"severity\":{\"error\":null}");
    for (base, head) in [(&invalid, &errors), (&clean, &invalid)] {
        repo.file("base/report.json", base);
        repo.file("head.json", head);
        let (stdout, error) = repo.diff("head.json", 2);
        assert!(stdout.is_empty() && error.contains("invalid peek JSON report"));
        assert_eq!(
            fs::read_to_string(repo.0.join("out/diff.json")).unwrap(),
            saved
        );
        let path = if base == &invalid {
            "base/report.json"
        } else {
            "head.json"
        };
        assert!(repo.summary(path, 2).0.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn closed_stdout_is_reported_before_replacing_a_saved_diff() {
    let repo = Fixture::new("closed-stdout");
    let errors = report(&[issue("arch", "rule", 1, "error", None)]);
    repo.file("base/report.json", report(&[]));
    repo.file("head.json", &errors);
    let (saved, _) = repo.diff("head.json", 1);
    let check = |args: &[&str]| {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let result = Command::new(env!("CARGO_BIN_EXE_peek"))
            .current_dir(&repo.0)
            .args(args)
            .stdout(writer)
            .output()
            .unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains("cannot write stdout") && !stderr.contains("panicked"));
    };
    for format in ["text", "json"] {
        check(&[
            "diff",
            "--base",
            "head.json",
            "--head",
            "base",
            "--out",
            "out",
            "--format",
            format,
        ]);
        assert_eq!(
            fs::read_to_string(repo.0.join("out/diff.json")).unwrap(),
            saved
        );
        for path in ["head.json", "out/diff.json"] {
            check(&["summary", "--report", path, "--format", format]);
        }
    }
}
