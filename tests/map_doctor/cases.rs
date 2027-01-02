use super::{fs, Output, Repo};
use serde_json::{json, Value};

fn expect_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn json_output(output: Output, code: i32) -> Value {
    expect_exit(&output, code);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.stdout, format!("{value}\n").as_bytes());
    value
}

#[test]
fn map_alias_and_outputs_share_the_generator_and_check_without_writing() {
    let repo = Repo::new("map-interface");
    repo.file("custom.toml", "[project]\nname = 'map interface'\n");
    repo.file("src/lib.rs", "pub fn example() {}\n");
    let help = repo.peek(&["--help"]);
    expect_exit(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("[alias: codemap]"));

    let old = repo.peek(&["--config", "custom.toml", "codemap", "--output", "map.md"]);
    let new = repo.peek(&["map", "--output", "map.md", "--config", "custom.toml"]);
    expect_exit(&old, 0);
    expect_exit(&new, 0);
    assert_eq!(new.stdout, old.stdout);

    let args = [
        "--config",
        "custom.toml",
        "map",
        "--out",
        "maps",
        "--format",
        "json",
    ];
    let result = json_output(repo.peek(&args), 0);
    assert_eq!(
        result,
        json!({"action": "write", "path": "maps/CODEMAP.md", "ok": true, "status": "written"})
    );
    let path = repo.0.join("maps/CODEMAP.md");
    assert_eq!(
        fs::read(&path).unwrap(),
        fs::read(repo.0.join("map.md")).unwrap()
    );

    let check = [
        "codemap",
        "--format",
        "json",
        "--out",
        "maps",
        "--check",
        "--config",
        "custom.toml",
    ];
    assert_eq!(json_output(repo.peek(&check), 0)["status"], "up-to-date");
    repo.file("maps/CODEMAP.md", "handwritten\n");
    assert_eq!(json_output(repo.peek(&check), 1)["status"], "stale");
    assert_eq!(fs::read_to_string(path).unwrap(), "handwritten\n");

    expect_exit(
        &repo.peek(&["map", "--out", "maps", "--output", "map.md"]),
        2,
    );
    expect_exit(
        &repo.peek(&["map", "--config", "custom.toml", "--out", "../outside"]),
        2,
    );
    expect_exit(
        &repo.peek(&[
            "map",
            "--config",
            "custom.toml",
            "--out",
            "uncreated",
            "--check",
        ]),
        1,
    );
    assert!(!repo.0.join("uncreated").exists());
    expect_exit(
        &repo.peek(&[
            "codemap",
            "--config",
            "custom.toml",
            "--output",
            "maps",
            "--check",
        ]),
        2,
    );
}

#[test]
fn doctor_reports_required_and_optional_findings_without_paths() {
    let repo = Repo::new("doctor-interface");
    repo.file("fixtures/present/SKILL.md", "# present");
    let config = r#"
[project]
name = 'doctor interface'

[skills]
required = ['present', 'absent', '../private']
dirs = ['fixtures']
strict = false

[[doctor.tools]]
name = 'peek-fixture-missing-binary'
hint = 'PRIVATE_INSTALL_HINT'
"#;
    repo.file(".peek.toml", config);
    let output = repo.peek(&["doctor", "--json"]);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("PRIVATE_INSTALL_HINT"));
    let report = json_output(output, 0);
    assert_eq!(report["ok"], true);
    assert_eq!(report["tools"][0]["status"], "missing");
    assert_eq!(
        report["skills"][0],
        json!({"name": "present", "required": false, "status": "ok"})
    );
    assert_eq!(report["skills"][1]["status"], "missing");
    assert_eq!(report["skills"][2]["name"], Value::Null);

    repo.file(
        ".peek.toml",
        &config.replace("strict = false", "strict = true"),
    );
    let report = json_output(repo.peek(&["doctor", "--format", "json"]), 1);
    assert_eq!(report["ok"], false);
    assert_eq!(report["skills"][1]["required"], true);
    let text = repo.peek(&["doctor", "--format", "text"]);
    expect_exit(&text, 1);
    assert!(String::from_utf8_lossy(&text.stdout).contains("  [MISS] \"absent\""));
    assert!(
        String::from_utf8_lossy(&text.stderr).contains("2 required skill(s) missing or invalid")
    );

    repo.file(".peek.toml", &format!("{config}\nrequired = true\n"));
    let report = json_output(repo.peek(&["doctor", "--json"]), 1);
    assert_eq!(report["tools"][0]["required"], true);
    assert_eq!(report["status"], "violation");

    expect_exit(&repo.peek(&["doctor", "--json", "--format", "text"]), 2);
    repo.file("corrupt.toml", "[project\n");
    for args in [
        ["--config", "corrupt.toml", "doctor", "--json"],
        ["doctor", "--json", "--config", "corrupt.toml"],
        ["--config", "corrupt.toml", "map", "--check"],
        ["map", "--check", "--config", "corrupt.toml"],
    ] {
        let output = repo.peek(&args);
        expect_exit(&output, 2);
        assert!(String::from_utf8_lossy(&output.stderr).contains("failed to parse"));
    }
}

#[cfg(unix)]
#[test]
fn doctor_probes_once_per_tool_and_keeps_version_output_out_of_json() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new("doctor-probe");
    repo.file("bin/version", "#!/bin/sh\n[ \"$1\" = --version ] || exit 3\necho run >> calls\necho PRIVATE_STDOUT\necho PRIVATE_STDERR >&2\n");
    let program = repo.0.join("bin/version");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    repo.file(
        ".peek.toml",
        &format!(
            "[project]\nname = 'doctor probe'\n[[doctor.tools]]\nname = '{}'\nrequired = true\n",
            program.display()
        ),
    );

    let output = repo.peek(&["doctor", "--json"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for private in ["PRIVATE_STDOUT", "PRIVATE_STDERR", "bin/"] {
        assert!(!stdout.contains(private), "{stdout}");
    }
    let report = json_output(output, 0);
    assert_eq!(
        report["tools"][0],
        json!({"name": "version", "required": true, "status": "ok"})
    );
    assert_eq!(fs::read_to_string(repo.0.join("calls")).unwrap(), "run\n");

    let text = repo.peek(&["doctor"]);
    expect_exit(&text, 0);
    assert!(String::from_utf8_lossy(&text.stdout).contains("PRIVATE_STDOUT"));
    assert_eq!(
        fs::read_to_string(repo.0.join("calls")).unwrap(),
        "run\nrun\n"
    );

    fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
    let report = json_output(repo.peek(&["doctor", "--json"]), 2);
    assert_eq!(report["ok"], false);
    assert_eq!(report["tools"][0]["status"], "error");
}

#[cfg(unix)]
#[test]
fn map_out_rejects_symlink_destinations() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new("map-symlink");
    repo.file(".peek.toml", "[project]\nname = 'map'\n");
    repo.file("protected/CODEMAP.md", "original\n");
    symlink("protected", repo.0.join("linked-dir")).unwrap();
    symlink("../protected/CODEMAP.md", repo.0.join("linked-file")).unwrap();
    fs::create_dir(repo.0.join("dest")).unwrap();
    fs::rename(repo.0.join("linked-file"), repo.0.join("dest/CODEMAP.md")).unwrap();
    for dir in ["linked-dir", "dest"] {
        expect_exit(&repo.peek(&["map", "--out", dir]), 2);
        expect_exit(&repo.peek(&["codemap", "--out", dir, "--check"]), 2);
    }
    assert_eq!(
        fs::read_to_string(repo.0.join("protected/CODEMAP.md")).unwrap(),
        "original\n"
    );
}
