use super::Repo;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn latest_resolves_once_per_call_and_uses_the_release_cache() {
    let repo = Repo::new("wrapper-latest");
    let executable = |path: &str, body: &str| {
        repo.file(path, body);
        fs::set_permissions(repo.0.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    };
    executable(
        "bin/uname",
        "#!/bin/sh\ncase $1 in -s) echo Linux;; -m) echo x86_64;; esac\n",
    );
    executable(
        "bin/curl",
        r#"#!/bin/sh
printf '%s\n' "$@" >> curl.log
[ "$#" -eq 7 ] && [ "$2" = -fsSI ] && [ "$7" = https://github.com/Test/peek/releases/latest ] || exit 99
case "$REDIRECT" in offline) exit 7;; esac
printf '%s' "$REDIRECT"
"#,
    );
    for version in ["v0.1.0", "v0.2.0"] {
        executable(
            &format!("cache/peek/Test__peek/{version}/x86_64-unknown-linux-musl/peek"),
            &format!("#!/bin/sh\nprintf '%s %s\\n' {version} \"$1\"\n"),
        );
    }
    let invoke = |version: &str, redirect: &str| {
        repo.file("curl.log", "");
        let output = repo
            .command("sh")
            .args([
                concat!(env!("CARGO_MANIFEST_DIR"), "/wrapper/peek"),
                "--version",
            ])
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", repo.0.join("bin").display()),
            )
            .env("XDG_CACHE_HOME", repo.0.join("cache"))
            .env("PEEK_REPO", "Test/peek")
            .env("PEEK_VERSION", version)
            .env("REDIRECT", redirect)
            .output()
            .unwrap();
        let calls = fs::read_to_string(repo.0.join("curl.log")).unwrap();
        (output, calls)
    };
    let prefix = "https://github.com/Test/peek/releases/tag/";
    for version in ["v0.1.0", "v0.2.0", "v0.2.0"] {
        let (output, calls) = invoke("latest", &format!("{prefix}{version}"));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{version} --version\n").as_bytes());
        assert_eq!(calls.matches("https://").count(), 1);
    }
    let (output, calls) = invoke("v0.1.0", "offline");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"v0.1.0 --version\n");
    assert!(calls.is_empty());

    for redirect in [
        "offline".to_owned(),
        "https://github.com/Other/peek/releases/tag/v0.2.0".to_owned(),
        format!("{prefix}v0.2.0\n{prefix}v0.1.0"),
        format!("{prefix}v0.2.0\n"),
    ] {
        let (output, calls) = invoke("latest", &redirect);
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("latest"));
        assert_eq!(calls.matches("https://").count(), 1);
    }
    assert!(!repo.0.join("cache/peek/Test__peek/latest").exists());
}
