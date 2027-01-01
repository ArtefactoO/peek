use crate::{atomicfile, config, gitdiff};
use clap::{Args, ValueEnum};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Output};

const SCHEMA_VERSION: u8 = 1;

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Args)]
pub struct Options {
    /// Compare with the common ancestor of this local Git ref and HEAD
    #[arg(long)]
    base: Option<String>,
    /// Output format
    #[arg(long, value_enum, default_value = "text")]
    format: Format,
}

#[derive(Serialize)]
struct Project {
    name: String,
    root: String,
    config: Option<String>,
}

#[derive(Serialize)]
struct Head {
    branch: Option<String>,
    sha: Option<String>,
}

#[derive(Default, Serialize)]
struct WorkingTree {
    clean: bool,
    staged: Paths,
    unstaged: Paths,
    untracked: Paths,
    conflicts: Paths,
}

#[derive(Default, Serialize)]
struct Paths {
    count: usize,
    paths: BTreeSet<String>,
}

impl From<BTreeSet<String>> for Paths {
    fn from(paths: BTreeSet<String>) -> Self {
        Self {
            count: paths.len(),
            paths,
        }
    }
}

#[derive(Serialize)]
struct Base<'a> {
    requested: &'a str,
    sha: String,
    merge_base: String,
}

#[derive(Serialize)]
struct Status<'a> {
    schema_version: u8,
    status: &'static str,
    project: Project,
    head: Head,
    working_tree: WorkingTree,
    base: Option<Base<'a>>,
    committed: Option<Paths>,
    affected: Paths,
    instructions: Vec<String>,
    readiness: &'static str,
}

#[derive(Serialize)]
struct NextStep {
    action: &'static str,
    message: &'static str,
}

pub fn run(config: Option<&Path>, options: &Options) -> ExitCode {
    match collect(config, options.base.as_deref()) {
        Ok(status) => {
            let next_step = next_step(&status);
            match options.format {
                Format::Text => print_text(&status, &next_step),
                Format::Json => {
                    let mut json = serde_json::json!(status);
                    json["next_step"] = serde_json::json!(next_step);
                    println!("{json}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            match options.format {
                Format::Text => eprintln!("peek status: {error}"),
                Format::Json => println!(
                    "{}",
                    serde_json::json!({
                        "schema_version": SCHEMA_VERSION,
                        "status": "error",
                        "error": { "message": error },
                    })
                ),
            }
            ExitCode::FAILURE
        }
    }
}

fn collect<'a>(explicit: Option<&Path>, base: Option<&'a str>) -> Result<Status<'a>, String> {
    let (checkout, root, project) = project(explicit)?;
    let prefix = root
        .strip_prefix(&checkout)
        .map_err(|_| "config must be inside the Git working tree")?;
    let git = Git::new(&root)?;
    let state = git.read(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=all",
            "--",
            ".",
        ],
        "cannot collect complete Git working tree status",
    )?;
    let (mut head, mut working_tree) = local_status(&state, prefix)?;
    if head.branch.is_none() {
        // Porcelain also prints "(detached)" for a branch with that literal name.
        let output = git_command(&root)
            .args(["symbolic-ref", "-q", "HEAD"])
            .output()
            .map_err(|_| "cannot run Git")?;
        if output.status.success() {
            head.branch = Some("(detached)".to_owned());
        } else if output.status.code() != Some(1) {
            return Err("cannot read symbolic HEAD".into());
        }
    }

    // A cached diff includes staged gitlinks without traversing submodule worktrees.
    let mut staged = git.diff_paths(
        &["diff", "--cached"],
        prefix,
        "cannot read Git index changes",
    )?;
    staged.retain(|path| !working_tree.conflicts.paths.contains(path));
    working_tree.staged = staged.into();

    let (base, committed) = if let Some(requested) = base {
        let head = head
            .sha
            .as_deref()
            .ok_or("cannot compare before the first commit")?;
        let sha = git.line(
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{requested}^{{commit}}"),
            ],
            "cannot resolve --base to a local commit",
        )?;
        let merge_base = git.line(
            &["merge-base", &sha, head],
            "cannot find a common ancestor for --base and HEAD (unrelated or incomplete local history)",
        )?;
        let files = git.diff_paths(
            &["diff-tree", "-r", &merge_base, head],
            prefix,
            "cannot read committed paths from the common ancestor to HEAD",
        )?;
        let base = Base {
            requested,
            sha,
            merge_base,
        };
        (Some(base), Some(Paths::from(files)))
    } else {
        (None, None)
    };

    let local = [
        &working_tree.staged,
        &working_tree.unstaged,
        &working_tree.untracked,
        &working_tree.conflicts,
    ];
    working_tree.clean = local.iter().all(|group| group.paths.is_empty());
    let mut affected = BTreeSet::new();
    for group in local.into_iter().chain(&committed) {
        affected.extend(group.paths.iter().cloned());
    }
    let instructions = instructions(&root, &affected)?;
    Ok(Status {
        schema_version: SCHEMA_VERSION,
        status: "ok",
        project,
        head,
        working_tree,
        committed,
        base,
        affected: affected.into(),
        instructions,
        readiness: "unknown",
    })
}

fn next_step(status: &Status<'_>) -> NextStep {
    let (action, message) = if status.working_tree.conflicts.count > 0 {
        ("resolve_conflicts", "Resolve the Git conflicts first.")
    } else if status.project.config.is_none() {
        ("initialize_peek", "Review the project instructions, then consider running peek init from the project root.")
    } else if status.affected.paths.is_empty() {
        if status.head.sha.is_some() && status.base.is_none() {
            (
                "choose_base",
                "Pass a local --base to include changes already committed on this branch.",
            )
        } else {
            ("no_changes", "No affected paths.")
        }
    } else if !status.instructions.is_empty() {
        (
            "read_instructions",
            "Read the applicable AGENTS.md files before working on the affected paths.",
        )
    } else {
        (
            "inspect_impact",
            "Review the changes with peek impact --brief. Reuse the same --base if set.",
        )
    };
    NextStep { action, message }
}

fn project(explicit: Option<&Path>) -> Result<(PathBuf, PathBuf, Project), String> {
    let cwd = std::env::current_dir().map_err(|_| "cannot read current directory")?;
    let explicit = explicit
        .map(|path| {
            // Check the original path before entering its parent directory.
            let absolute = cwd.join(path);
            let mut checked = PathBuf::new();
            for part in absolute.components() {
                match part {
                    Component::ParentDir => {
                        checked.pop();
                    }
                    Component::Normal(_) => {
                        checked.push(part);
                        let metadata = fs::symlink_metadata(&checked)
                            .map_err(|_| "cannot open the explicit config path")?;
                        if metadata.is_symlink() {
                            return Err("the explicit config path contains a symlink");
                        }
                    }
                    _ => checked.push(part),
                }
            }
            Ok(checked)
        })
        .transpose()?;
    let start = explicit.as_deref().and_then(Path::parent).unwrap_or(&cwd);
    let output = git_read(
        git_command(start).args(["rev-parse", "--show-toplevel"]),
        "status requires a Git working tree",
    )?
    .stdout;
    let checkout = gitdiff::git_path(output.strip_suffix(b"\n").unwrap_or(&output))?
        .canonicalize()
        .map_err(|_| "cannot open Git working tree root")?;

    let config = match explicit {
        Some(path) => Some(path),
        None => {
            let mut found = None;
            for dir in start
                .ancestors()
                .take_while(|dir| dir.starts_with(&checkout))
            {
                let path = dir.join(".peek.toml");
                match fs::symlink_metadata(&path) {
                    Ok(_) => {
                        found = Some(path);
                        break;
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(_) => return Err("cannot inspect .peek.toml".into()),
                }
            }
            found
        }
    };
    let (root, name, config) = if let Some(path) = config {
        let root = path.parent().ok_or("expected a regular peek config file")?;
        let file = path
            .file_name()
            .ok_or("expected a regular peek config file")?;
        if !root.starts_with(&checkout) {
            return Err("config must be inside the Git working tree".into());
        }
        let raw = atomicfile::read_project(root, Path::new(file))
            .map_err(|_| "cannot read peek config (expected a regular file without symlinks)")?;
        let cfg = config::parse_config(utf8(&raw)?)
            .map_err(|_| "invalid peek config: check TOML syntax and supported settings")?;
        (
            root.to_owned(),
            cfg.project.name,
            Some(path_string(Path::new(file))?),
        )
    } else {
        let name = path_string(Path::new(
            checkout.file_name().unwrap_or(checkout.as_os_str()),
        ))?;
        (checkout.clone(), name, None)
    };
    let project = Project {
        name,
        root: path_string(&root)?,
        config,
    };
    Ok((checkout, root, project))
}

struct Git<'a> {
    root: &'a Path,
    filter_overrides: Vec<String>,
}

impl<'a> Git<'a> {
    fn new(root: &'a Path) -> Result<Self, String> {
        let keys = git_read(
            git_command(root).args(["config", "--null", "--name-only", "--list"]),
            "cannot read Git configuration keys",
        )?
        .stdout;
        let mut overrides = BTreeSet::new();
        for key in nul_records(&keys) {
            let key = utf8(key)?;
            if let Some((filter, field)) = key.rsplit_once('.') {
                if filter.starts_with("filter.")
                    && matches!(field, "clean" | "process" | "required")
                {
                    let value = if field == "required" { "false" } else { "" };
                    overrides.insert(format!("{key}={value}"));
                }
            }
        }
        Ok(Self {
            root,
            filter_overrides: overrides.into_iter().collect(),
        })
    }

    fn read(&self, args: &[&str], error: &str) -> Result<Vec<u8>, String> {
        let mut git = git_command(self.root);
        for value in &self.filter_overrides {
            git.args(["-c", value]);
        }
        let output = git_read(git.args(args), error)?;
        // Git status can emit partial results and exit successfully.
        if args.starts_with(&["status"]) && !output.stderr.is_empty() {
            return Err(error.into());
        }
        Ok(output.stdout)
    }

    fn line(&self, args: &[&str], error: &str) -> Result<String, String> {
        Ok(utf8(&self.read(args, error)?)?
            .trim_end_matches('\n')
            .to_owned())
    }

    fn diff_paths(
        &self,
        args: &[&str],
        prefix: &Path,
        error: &str,
    ) -> Result<BTreeSet<String>, String> {
        let mut args = args.to_vec();
        args.extend([
            "--name-only",
            "-z",
            "--no-relative",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--",
            ".",
        ]);
        paths(&self.read(&args, error)?, prefix)
    }
}

fn git_command(root: &Path) -> Command {
    let mut git = gitdiff::git_at_checkout(root);
    git.args(["--literal-pathspecs", "-c", "core.fsmonitor=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    git
}

fn git_read(git: &mut Command, error: &str) -> Result<Output, String> {
    let output = git.output().map_err(|_| "cannot run Git")?;
    if !output.status.success() {
        return Err(error.into());
    }
    Ok(output)
}

fn nul_records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty())
}

fn local_status(bytes: &[u8], prefix: &Path) -> Result<(Head, WorkingTree), String> {
    let mut branch = None;
    let mut sha = None;
    let mut unstaged = BTreeSet::new();
    let mut untracked = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    for entry in nul_records(bytes) {
        if let Some(value) = entry.strip_prefix(b"# branch.head ") {
            branch = Some(match value {
                b"(detached)" => None,
                _ => Some(utf8(value)?.to_owned()),
            });
        } else if let Some(value) = entry.strip_prefix(b"# branch.oid ") {
            sha = Some(match value {
                b"(initial)" => None,
                _ => Some(utf8(value)?.to_owned()),
            });
        } else if entry.starts_with(b"# ") {
            continue;
        } else if let Some(path) = entry.strip_prefix(b"? ") {
            untracked.insert(relative_path(path, prefix)?);
        } else if entry.starts_with(b"u ") {
            let path = entry
                .splitn(11, |&byte| byte == b' ')
                .nth(10)
                .ok_or("invalid Git conflict record")?;
            conflicts.insert(relative_path(path, prefix)?);
        } else if entry.starts_with(b"1 ") {
            let path = entry
                .splitn(9, |&byte| byte == b' ')
                .nth(8)
                .ok_or("invalid Git status record")?;
            if entry[3] != b'.' {
                unstaged.insert(relative_path(path, prefix)?);
            }
        } else {
            return Err("unexpected Git status record".into());
        }
    }
    let head = Head {
        branch: branch.ok_or("Git did not report the branch")?,
        sha: sha.ok_or("Git did not report HEAD")?,
    };
    let working_tree = WorkingTree {
        unstaged: unstaged.into(),
        untracked: untracked.into(),
        conflicts: conflicts.into(),
        ..WorkingTree::default()
    };
    Ok((head, working_tree))
}

fn paths(bytes: &[u8], prefix: &Path) -> Result<BTreeSet<String>, String> {
    nul_records(bytes)
        .map(|path| relative_path(path, prefix))
        .collect()
}

fn relative_path(bytes: &[u8], prefix: &Path) -> Result<String, String> {
    let relative = gitdiff::git_path(bytes)?
        .strip_prefix(prefix)
        .map_err(|_| "Git reported a path outside the project")?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Git reported an invalid project-relative path".into());
    }
    path_string(relative)
}

fn utf8(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes)
        .map_err(|_| "status requires UTF-8 repository paths and metadata".into())
}

fn path_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
        .ok_or_else(|| "status requires UTF-8 repository paths".into())
}

fn instructions(root: &Path, affected: &BTreeSet<String>) -> Result<Vec<String>, String> {
    let mut dirs = BTreeSet::from([Path::new("")]);
    for path in affected {
        dirs.extend(Path::new(path).ancestors().skip(1));
    }
    let mut safe = BTreeSet::from([Path::new("")]);
    let mut paths = Vec::new();
    for dir in dirs {
        if let Some(parent) = dir.parent() {
            if !safe.contains(parent) {
                continue;
            }
            match fs::symlink_metadata(root.join(dir)) {
                Ok(metadata) if metadata.is_dir() => {
                    safe.insert(dir);
                }
                Ok(_) => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return Err("cannot inspect a directory for AGENTS.md".into()),
            }
        }
        let path = dir.join("AGENTS.md");
        match fs::symlink_metadata(root.join(&path)) {
            Ok(metadata) if metadata.is_file() => paths.push(path_string(&path)?),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("cannot inspect AGENTS.md".into()),
        }
    }
    Ok(paths)
}

fn print_text(status: &Status<'_>, next_step: &NextStep) {
    let project = &status.project;
    println!("Project: {:?} ({:?})", project.name, project.root);
    match &project.config {
        Some(config) => println!("Peek config: {config:?}"),
        None => println!("Peek config: missing"),
    }
    let branch = status
        .head
        .branch
        .as_deref()
        .map_or_else(|| "detached".into(), |branch| format!("{branch:?}"));
    println!(
        "HEAD: {branch} ({})",
        status.head.sha.as_deref().unwrap_or("no commits yet")
    );
    if let (Some(base), Some(committed)) = (&status.base, &status.committed) {
        println!("Base: {:?} ({})", base.requested, base.sha);
        println!("Common ancestor: {}", base.merge_base);
        print_paths("Committed", committed.paths.iter());
    } else {
        println!("Scope: local changes");
    }
    let tree = &status.working_tree;
    let working_tree_state = if tree.clean { "clean" } else { "changed" };
    println!("Working tree: {working_tree_state}");
    print_paths("Staged", tree.staged.paths.iter());
    print_paths("Unstaged", tree.unstaged.paths.iter());
    print_paths("Untracked", tree.untracked.paths.iter());
    print_paths("Conflicts", tree.conflicts.paths.iter());
    print_paths("Affected", status.affected.paths.iter());
    print_paths("Instructions", status.instructions.iter());
    println!("Readiness: unknown (checks not run)");
    println!("Next: {}", next_step.message);
}

fn print_paths(label: &str, paths: impl ExactSizeIterator<Item = impl AsRef<str>>) {
    let count = paths.len();
    print!("{label}: {count}");
    for path in paths.take(3) {
        let path = path.as_ref();
        let short: String = path.chars().take(48).collect();
        let ellipsis = if short.len() < path.len() { "…" } else { "" };
        print!(" {short:?}{ellipsis}");
    }
    if count > 3 {
        print!(" (+{} more)", count - 3);
    }
    println!();
}
