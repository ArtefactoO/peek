use crate::report::{ReportIssue, Severity};
use std::io::{self, ErrorKind};
use std::path::Path;

pub fn standards(root: &Path, file: &str, env: Option<&str>) -> io::Result<Vec<u8>> {
    let path = Path::new(file);
    if path.is_absolute() {
        return crate::atomicfile::read_project(
            path.parent().ok_or(ErrorKind::InvalidInput)?,
            Path::new(path.file_name().ok_or(ErrorKind::InvalidInput)?),
        );
    }

    match crate::atomicfile::read_project(root, path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if let Some((name, dir)) = env.and_then(|name| {
                std::env::var_os(name)
                    .filter(|dir| !dir.is_empty())
                    .map(|dir| (name, dir))
            }) {
                return crate::atomicfile::read_project(&root.join(dir), path).map_err(|err| {
                    io::Error::new(
                        err.kind(),
                        format!(
                            "local file missing and {file} could not be read under {name}: {err}"
                        ),
                    )
                });
            }
            Err(err)
        }
        result => result,
    }
}

pub fn issue(
    source: &'static str,
    severity: Severity,
    rule: &str,
    file: &str,
    line: usize,
    detail: String,
) -> ReportIssue {
    ReportIssue {
        source,
        severity,
        rule: rule.into(),
        file: file.into(),
        line,
        detail,
        reason: String::new(),
        identity: None,
    }
}

pub fn read_text(root: &Path, path: &str) -> io::Result<String> {
    String::from_utf8(crate::atomicfile::read_project(root, Path::new(path))?)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
}

pub fn check_ui_and_i18n(
    scan: &crate::scan::Scan<'_>,
    cfg: &crate::config::Config,
    base: Option<&str>,
) -> Result<(Option<String>, Vec<ReportIssue>), String> {
    let (ui_status, mut issues) = crate::uipolicy::check(
        scan,
        &cfg.ui_policy,
        &cfg.codemap,
        cfg.standards_dir_env.as_deref(),
        base,
    )?;
    issues.extend(crate::i18nlint::check(
        scan,
        &cfg.i18n_lint,
        cfg.standards_dir_env.as_deref(),
    ));
    Ok((ui_status, issues))
}

pub fn check(
    scan: &crate::scan::Scan<'_>,
    cfg: &crate::config::Config,
    base: Option<&str>,
) -> Result<(Vec<String>, Vec<ReportIssue>), String> {
    let (ui_status, mut issues) = check_ui_and_i18n(scan, cfg, base)?;
    let mut statuses: Vec<_> = ui_status.into_iter().collect();
    if let Some(skills) = &cfg.skills {
        let skills = skills.inspect(scan.root);
        statuses.push(skills.summary());
        issues.extend(skills.issues());
    }
    Ok((statuses, issues))
}
