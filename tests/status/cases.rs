use super::Repo;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Output;

const CONFIG: &str = "[project]\nname = 'status-fixture'\n";

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["status"], "ok");
    assert_eq!(json["readiness"], "unknown");
    json
}

fn status(repo: &Repo, args: &[&str]) -> Value {
    success(repo.peek(&[&["status", "--format", "json"][..], args].concat()))
}

fn failure(output: Output) -> String {
    assert!(!output.status.success());
    assert!(output.stderr.is_empty());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["status"], "error");
    assert!(json.get("working_tree").is_none());
    assert!(json.get("affected").is_none());
    json["error"]["message"].as_str().unwrap().to_owned()
}

fn path_list(paths: &[&str]) -> Value {
    json!({ "count": paths.len(), "paths": paths })
}

#[test]
fn status_unborn_without_config_then_clean_and_detached() {
    let repo = Repo::new("status-unborn");
    let branch = repo.git(&["symbolic-ref", "--short", "HEAD"]);
    let empty = status(&repo, &[]);
    assert_eq!(empty["project"]["config"], Value::Null);
    assert_eq!(empty["head"], json!({ "branch": branch, "sha": null }));
    assert_eq!(empty["working_tree"]["clean"], true);
    assert_eq!(empty["next_step"]["action"], "initialize_peek");
    assert!(
        failure(repo.peek(&["status", "--format", "json", "--base", "HEAD"]))
            .contains("first commit")
    );
    assert!(!repo.0.join(".peek.toml").exists());

    repo.file(".peek.toml", CONFIG);
    repo.file(".git/info/exclude", ".peek.toml\n");
    let configured = status(&repo, &[]);
    let text = repo.peek(&["status"]);
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert_eq!(configured["head"]["sha"], Value::Null);
    assert_eq!(configured["working_tree"]["clean"], true);
    assert_eq!(configured["affected"], path_list(&[]));
    assert_eq!(configured["next_step"]["action"], "no_changes", "{text}");
    assert!(text.contains("Next: No affected paths."));

    repo.file("new.ts", "export const x = 1;");
    repo.git(&["add", "new.ts"]);
    let staged = status(&repo, &[]);
    assert_eq!(staged["head"]["sha"], Value::Null);
    assert_eq!(staged["working_tree"]["staged"], path_list(&["new.ts"]));
    assert_eq!(staged["affected"], path_list(&["new.ts"]));

    repo.file("AGENTS.md", "root instructions");
    repo.file("src/AGENTS.md", "nested instructions");
    let head = repo.commit();
    let clean = status(&repo, &[]);
    assert_eq!(clean["project"]["name"], "status-fixture");
    assert_eq!(clean["project"]["config"], ".peek.toml");
    assert_eq!(clean["working_tree"]["clean"], true);
    assert_eq!(clean["affected"], path_list(&[]));
    assert_eq!(clean["instructions"], json!(["AGENTS.md"]));
    assert_eq!(clean["base"], Value::Null);
    assert_eq!(clean["committed"], Value::Null);
    assert_eq!(clean["next_step"]["action"], "choose_base");
    let text = repo.peek(&["status"]);
    assert!(text.status.success());
    assert!(String::from_utf8(text.stdout)
        .unwrap()
        .contains("Next: Pass a local --base"));

    repo.git(&["checkout", "--detach", &head]);
    let detached = status(&repo, &[]);
    assert_eq!(detached["head"], json!({ "branch": null, "sha": head }));
    repo.git(&["checkout", "-b", "(detached)"]);
    assert_eq!(status(&repo, &[])["head"]["branch"], "(detached)");
}

#[test]
fn status_git_categories_paths_and_read_only_output() {
    let repo = Repo::new("status-paths");
    repo.file(
        ".peek.toml",
        &format!(
            "{CONFIG}\n[arch_lint.file_size]\nmax_lines = 1\n\
             [[doctor.tools]]\nname = 'status-test-missing-tool'\nrequired = true\n"
        ),
    );
    repo.file(".gitignore", "*.ignored\n");
    repo.file("AGENTS.md", "private instruction text");
    repo.file("a/AGENTS.md", "nested instruction text");
    repo.file("a/new/AGENTS.md", "deep instruction text");
    repo.file("b/AGENTS.md", "other instruction text");
    repo.file("unused/AGENTS.md", "unrelated instruction text");
    repo.file("a/both.ts", "a\nb\n");
    repo.file("a/old name.ts", "will be renamed");
    repo.file("b/deleted.ts", "will be removed");
    repo.commit();
    repo.git(&["mv", "a/old name.ts", "a/new/name\nwith newline.ts"]);
    repo.file("a/both.ts", "staged contents\n");
    repo.git(&["add", "a/both.ts"]);
    repo.file("a/both.ts", "private working copy payload\n");
    fs::remove_file(repo.0.join("b/deleted.ts")).unwrap();
    repo.file("new file.ts", "untracked contents");
    repo.file("scratch.ignored", "ignored contents");

    let index = fs::read(repo.0.join(".git/index")).unwrap();
    let git_status = || {
        repo.command("git")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["status", "--porcelain=v1", "--no-renames", "-z", "-uall"])
            .output()
            .unwrap()
            .stdout
    };
    let expected_git = b"MM a/both.ts\0A  a/new/name\nwith newline.ts\0D  a/old name.ts\0 D b/deleted.ts\0?? new file.ts\0";
    assert_eq!(git_status(), expected_git);

    let data = success(
        repo.command(env!("CARGO_BIN_EXE_peek"))
            .current_dir(repo.0.join("a/new"))
            .args(["status", "--format", "json"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        data["working_tree"],
        json!({
            "clean": false,
            "staged": path_list(&["a/both.ts", "a/new/name\nwith newline.ts", "a/old name.ts"]),
            "unstaged": path_list(&["a/both.ts", "b/deleted.ts"]),
            "untracked": path_list(&["new file.ts"]),
            "conflicts": path_list(&[]),
        })
    );
    assert_eq!(
        data["affected"],
        path_list(&[
            "a/both.ts",
            "a/new/name\nwith newline.ts",
            "a/old name.ts",
            "b/deleted.ts",
            "new file.ts"
        ])
    );
    assert_eq!(
        data["instructions"],
        json!(["AGENTS.md", "a/AGENTS.md", "a/new/AGENTS.md", "b/AGENTS.md"])
    );
    assert_eq!(data, status(&repo, &[]));
    let text = repo.peek(&["status"]);
    assert!(text.status.success());
    assert!(text.stderr.is_empty());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("Affected: 5"));
    assert!(text.contains("(+2 more)"));
    assert!(text.contains(r"name\nwith newline.ts"));
    assert!(text.contains("Readiness: unknown (checks not run)"));
    assert!(!text.contains("private"));
    assert!(!data.to_string().contains("private"));
    assert!(!repo.0.join("docs/CODEMAP.md").exists());
    assert_eq!(fs::read(repo.0.join(".git/index")).unwrap(), index);
    assert_eq!(git_status(), expected_git);
    assert_eq!(
        fs::read_to_string(repo.0.join("a/both.ts")).unwrap(),
        "private working copy payload\n"
    );
}

#[test]
fn status_uses_the_common_ancestor_and_reports_conflicts() {
    let repo = Repo::new("status-base");
    repo.file(".peek.toml", CONFIG);
    repo.file("base.ts", "common");
    repo.file("old/renamed.ts", "committed rename");
    repo.file("old/AGENTS.md", "old instruction");
    repo.file("new/AGENTS.md", "new instruction");
    let ancestor = repo.commit();
    repo.git(&["branch", "target"]);
    repo.file("base.ts", "topic");
    repo.git(&["mv", "old/renamed.ts", "new/renamed.ts"]);
    repo.file("topic.ts", "topic only");
    let head = repo.commit();

    let linear = status(&repo, &["--base", &ancestor]);
    let changed = path_list(&["base.ts", "new/renamed.ts", "old/renamed.ts", "topic.ts"]);
    assert_eq!(linear["committed"], changed);
    assert_eq!(linear["affected"], changed);

    repo.git(&["checkout", "target"]);
    repo.file("base.ts", "target");
    repo.file("target-only.ts", "target only");
    let target = repo.commit();
    repo.git(&["checkout", "--detach", &head]);
    assert_eq!(status(&repo, &[])["affected"], path_list(&[]));
    let clean = status(&repo, &["--base", "target"]);
    assert_eq!(
        clean["base"],
        json!({ "requested": "target", "sha": target, "merge_base": ancestor })
    );
    assert_eq!(clean["working_tree"]["clean"], true);
    assert_eq!(clean["committed"], changed);
    assert_eq!(clean["affected"], changed);
    assert_eq!(clean["next_step"]["action"], "read_instructions");
    assert_eq!(
        clean["instructions"],
        json!(["new/AGENTS.md", "old/AGENTS.md"])
    );
    let git = repo.git_output(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        &ancestor,
        &head,
    ]);
    assert_eq!(
        git.stdout,
        b"base.ts\0new/renamed.ts\0old/renamed.ts\0topic.ts\0"
    );

    repo.file("local.ts", "untracked");
    repo.file("topic.ts", "modified after commit");
    let dirty = status(&repo, &["--base", "target"]);
    assert_eq!(dirty["working_tree"]["clean"], false);
    assert_eq!(dirty["working_tree"]["unstaged"], path_list(&["topic.ts"]));
    assert_eq!(
        dirty["affected"],
        path_list(&[
            "base.ts",
            "local.ts",
            "new/renamed.ts",
            "old/renamed.ts",
            "topic.ts"
        ])
    );
    assert!(!repo
        .git_output(&[
            "-c",
            "core.hooksPath=/dev/null",
            "merge",
            "--no-edit",
            "target"
        ])
        .status
        .success());
    let conflict = status(&repo, &["--base", "target"]);
    assert_eq!(
        conflict["working_tree"]["conflicts"],
        path_list(&["base.ts"])
    );
    assert_eq!(
        conflict["working_tree"]["staged"],
        path_list(&["target-only.ts"])
    );
    assert_eq!(
        conflict["working_tree"]["unstaged"],
        path_list(&["topic.ts"])
    );
    assert_eq!(conflict["next_step"]["action"], "resolve_conflicts");
    fs::remove_file(repo.0.join(".peek.toml")).unwrap();
    let unconfigured = status(&repo, &[]);
    assert_eq!(unconfigured["project"]["config"], Value::Null);
    assert_eq!(unconfigured["next_step"]["action"], "resolve_conflicts");

    let invalid = repo.peek(&["status", "--format", "json", "--base=--unknown"]);
    assert!(failure(invalid).contains("cannot resolve --base"));
    let invalid_text = repo.peek(&["status", "--base", "missing"]);
    assert!(!invalid_text.status.success());
    assert!(invalid_text.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid_text.stderr).contains("cannot resolve --base"));

    repo.file(".git/shallow", &format!("{head}\n{target}\n"));
    assert!(
        failure(repo.peek(&["status", "--format", "json", "--base", "target"]))
            .contains("common ancestor")
    );
}

#[test]
fn status_config_scope_and_errors() {
    let repo = Repo::new("status-config");
    repo.file(".peek.toml", CONFIG);
    repo.file("AGENTS.md", "outside the nested project");
    repo.file("packages/app/custom.toml", "[project]\nname = 'nested'\n");
    repo.file("packages/app/AGENTS.md", "inside the nested project");
    repo.file("packages/app/src/main.ts", "base");
    repo.file("outside.ts", "base");
    let base = repo.commit();
    repo.file("packages/app/src/committed.ts", "committed inside");
    repo.file("committed-outside.ts", "committed outside");
    repo.commit();
    repo.file("packages/app/src/main.ts", "modified inside");
    repo.file("outside.ts", "modified outside");
    let nested = status(
        &repo,
        &["--config", "packages/app/custom.toml", "--base", &base],
    );
    assert_eq!(nested["project"]["name"], "nested");
    assert_eq!(nested["project"]["config"], "custom.toml");
    assert_eq!(
        Path::new(nested["project"]["root"].as_str().unwrap()),
        repo.0.join("packages/app").canonicalize().unwrap()
    );
    assert_eq!(nested["instructions"], json!(["AGENTS.md"]));
    assert_eq!(nested["committed"], path_list(&["src/committed.ts"]));
    assert_eq!(
        nested["affected"],
        path_list(&["src/committed.ts", "src/main.ts"])
    );
    assert!(
        failure(repo.peek(&["--config", "absent.toml", "status", "--format", "json"]))
            .contains("explicit config")
    );
    repo.file("packages/app/.peek.toml", "sensitive configuration content");
    let broken = repo
        .command(env!("CARGO_BIN_EXE_peek"))
        .current_dir(repo.0.join("packages/app/src"))
        .args(["status", "--format", "json"])
        .output()
        .unwrap();
    let message = failure(broken);
    assert!(message.contains("invalid peek config"));
    assert!(!message.contains("sensitive"));
}

#[cfg(unix)]
#[test]
fn status_avoids_external_git_commands_submodule_worktrees_and_symlinks() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new("status-read-only");
    let outside = Repo::new("status-outside");
    outside.file("external.toml", CONFIG);
    outside.file("AGENTS.md", "outside instructions");
    repo.file(".peek.toml", CONFIG);
    repo.file(".gitattributes", "tracked.ts filter=witness diff=witness\n");
    repo.file("tracked.ts", "base");
    repo.file("old/contents.ts", "deleted");
    let head = repo.commit();
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},submodule"),
    ]);
    repo.git(&[
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "-qm",
        "add gitlink",
    ]);
    repo.file("submodule/.git", "gitdir: deliberately-invalid");
    repo.file("submodule/ignored.ts", "must not appear");
    repo.git(&[
        "update-index",
        "--cacheinfo",
        &format!("160000,{},submodule", repo.git(&["rev-parse", "HEAD"])),
    ]);
    repo.git(&["config", "core.fsmonitor", "touch monitor-ran"]);
    repo.git(&["config", "filter.witness.clean", "touch filter-ran; cat"]);
    repo.git(&[
        "config",
        "filter.witness.process",
        "touch process-ran; exit 1",
    ]);
    repo.git(&["config", "filter.witness.required", "true"]);
    repo.git(&["config", "diff.witness.command", "touch diff-ran"]);
    repo.git(&["config", "diff.witness.textconv", "touch textconv-ran"]);
    repo.git(&[
        "config",
        "remote.origin.url",
        "https://example.invalid/never-print",
    ]);
    repo.file("tracked.ts", "modified");
    fs::remove_dir_all(repo.0.join("old")).unwrap();
    symlink(&outside.0, repo.0.join("old")).unwrap();
    symlink(outside.0.join("AGENTS.md"), repo.0.join("AGENTS.md")).unwrap();
    symlink(outside.0.join("external.toml"), repo.0.join("linked.toml")).unwrap();

    let result = status(&repo, &["--base", &head]);
    assert_eq!(result["instructions"], json!([]));
    assert_eq!(result["committed"], path_list(&["submodule"]));
    assert_eq!(result["working_tree"]["staged"], path_list(&["submodule"]));
    assert_eq!(
        result["affected"],
        path_list(&[
            "AGENTS.md",
            "linked.toml",
            "old",
            "old/contents.ts",
            "submodule",
            "tracked.ts"
        ])
    );
    assert!(!result.to_string().contains("never-print"));
    for marker in [
        "monitor-ran",
        "filter-ran",
        "process-ran",
        "diff-ran",
        "textconv-ran",
    ] {
        assert!(!repo.0.join(marker).exists(), "Git executed {marker}");
    }
    assert!(
        failure(repo.peek(&["status", "--format", "json", "--config", "linked.toml"]))
            .contains("symlink")
    );
    assert!(failure(repo.peek(&[
        "status",
        "--format",
        "json",
        "--config",
        "old/external.toml"
    ]))
    .contains("symlink"));
    fs::remove_file(repo.0.join(".peek.toml")).unwrap();
    symlink(outside.0.join("external.toml"), repo.0.join(".peek.toml")).unwrap();
    assert!(failure(repo.peek(&["status", "--format", "json"])).contains("symlinks"));
}

#[cfg(unix)]
fn assert_incomplete_worktree(tracked: bool) {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePermissions<'a>(&'a Path, fs::Permissions);

    impl Drop for RestorePermissions<'_> {
        fn drop(&mut self) {
            fs::set_permissions(self.0, self.1.clone()).unwrap();
        }
    }

    let repo = Repo::new(if tracked {
        "status-unreadable-tracked"
    } else {
        "status-unreadable-untracked"
    });
    let relative = "locked-secret/hidden.ts";
    repo.file(".peek.toml", CONFIG);
    if tracked {
        repo.file(relative, "base\n");
    }
    repo.commit();
    repo.file(relative, "changed-private-content\n");
    let dir = repo.0.join("locked-secret");
    let no_base = &[][..];
    let with_base = &["--base", "HEAD"][..];
    let git_args = ["status", "--porcelain=v1", "--untracked-files=all", "-z"];

    for visible in [false, true] {
        if visible {
            repo.file("visible.ts", "also changed\n");
        }
        let (git, outputs) = {
            let _restore = RestorePermissions(&dir, fs::metadata(&dir).unwrap().permissions());
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::File::open(repo.0.join(relative)).is_ok() {
                eprintln!("Skipping permission fixture: a mode-000 directory remains accessible");
                return;
            }
            let git = repo.git_output(&git_args);
            let outputs = [no_base, with_base].map(|base| {
                [
                    repo.peek(&[&["status"][..], base].concat()),
                    repo.peek(&[&["status", "--format", "json"][..], base].concat()),
                ]
            });
            (git, outputs)
        };
        assert!(
            !git.stderr.is_empty(),
            "expected Git to report the incomplete scan"
        );
        if git.status.success() {
            let expected = if visible {
                &b"?? visible.ts\0"[..]
            } else {
                &[][..]
            };
            assert_eq!(git.stdout, expected);
        }
        for [text, json] in outputs {
            let diagnostic = "cannot collect complete Git working tree status";
            assert!(
                !text.status.success(),
                "unexpected text: {}",
                String::from_utf8_lossy(&text.stdout)
            );
            assert!(text.stdout.is_empty());
            assert_eq!(
                String::from_utf8(text.stderr).unwrap().trim_end(),
                format!("peek status: {diagnostic}")
            );
            assert_eq!(failure(json), diagnostic);
        }

        let restored = repo.git_output(&git_args);
        let mut expected = if tracked {
            format!(" M {relative}\0")
        } else {
            format!("?? {relative}\0")
        };
        if visible {
            expected.push_str("?? visible.ts\0");
        }
        assert!(restored.status.success());
        assert!(restored.stderr.is_empty());
        assert_eq!(restored.stdout, expected.as_bytes());

        for base in [no_base, with_base] {
            let restored = status(&repo, base);
            assert_eq!(restored["working_tree"]["clean"], false);
            let expected = if visible {
                vec![relative, "visible.ts"]
            } else {
                vec![relative]
            };
            assert_eq!(restored["affected"], path_list(&expected));
            let text = repo.peek(&[&["status"][..], base].concat());
            assert!(text.status.success());
            assert!(text.stderr.is_empty());
            let text = String::from_utf8(text.stdout).unwrap();
            assert!(text.contains("Working tree: changed"));
            assert!(text.contains(relative));
        }
    }
}

#[cfg(unix)]
#[test]
fn status_rejects_unreadable_tracked_changes() {
    assert_incomplete_worktree(true);
}

#[cfg(unix)]
#[test]
fn status_rejects_unreadable_untracked_changes() {
    assert_incomplete_worktree(false);
}
