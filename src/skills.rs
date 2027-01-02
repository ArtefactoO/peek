use crate::report::{ReportIssue, Severity};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    required: Vec<String>,
    dirs: Vec<String>,
    strict: bool,
}

pub struct Skills<'a> {
    strict: bool,
    entries: Vec<(&'a str, Option<PathBuf>)>,
}

impl Config {
    pub fn inspect(&self, root: &Path) -> Skills<'_> {
        let mut dirs: Vec<_> = if self.dirs.is_empty() {
            [
                ".agents/skills",
                "~/.agents/skills",
                "~/.codex/skills",
                "~/.claude/skills",
                "~/.gemini/config/skills",
            ]
            .into_iter()
            .filter_map(|dir| expand(root, dir))
            .collect()
        } else {
            self.dirs
                .iter()
                .filter_map(|dir| expand(root, dir))
                .collect()
        };
        if self.dirs.is_empty() {
            if let Some(home) = std::env::var_os("CODEX_HOME").filter(|home| !home.is_empty()) {
                dirs.push(root.join(home).join("skills"));
            }
        }
        let entries = self
            .required
            .iter()
            .map(|name| {
                let path = valid_name(name)
                    .then(|| {
                        dirs.iter()
                            .map(|dir| dir.join(name).join("SKILL.md"))
                            .find(|path| path.is_file())
                    })
                    .flatten();
                (name.as_str(), path)
            })
            .collect();
        Skills {
            strict: self.strict,
            entries,
        }
    }
}

fn expand(root: &Path, dir: &str) -> Option<PathBuf> {
    if let Some(relative) = dir.strip_prefix("~/") {
        return std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| root.join(home).join(relative));
    }
    Some(root.join(dir))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control())
}

impl Skills<'_> {
    pub fn summary(&self) -> String {
        let names = |found: bool| {
            let list = self
                .entries
                .iter()
                .filter(|(_, path)| path.is_some() == found)
                .map(|(name, _)| *name)
                .collect::<Vec<_>>();
            format!("{} [{}]", list.len(), list.join(", "))
        };
        format!("skills: found {}, missing {}", names(true), names(false))
    }

    pub fn issues(&self) -> Vec<ReportIssue> {
        self.entries
            .iter()
            .filter(|(_, path)| path.is_none())
            .map(|(name, _)| {
                let (rule, detail) = if valid_name(name) {
                    ("missing", format!("required skill {name} has no SKILL.md"))
                } else {
                    ("invalid-name", format!("invalid skill name {name:?}"))
                };
                crate::policy::issue(
                    "skills",
                    if self.strict {
                        Severity::Error
                    } else {
                        Severity::Warn
                    },
                    rule,
                    ".peek.toml",
                    1,
                    detail,
                )
            })
            .collect()
    }

    pub fn doctor(&self, json: bool) -> Result<(Vec<serde_json::Value>, usize), String> {
        let mut entries = Vec::new();
        let mut missing_required = 0;
        for (name, path) in &self.entries {
            if self.strict && path.is_none() {
                missing_required += 1;
            }
            if json {
                let name = valid_name(name).then(|| crate::seclint::redact(name));
                let status = if path.is_some() {
                    "ok"
                } else if name.is_some() {
                    "missing"
                } else {
                    "invalid-name"
                };
                entries.push(
                    serde_json::json!({"name": name, "required": self.strict, "status": status}),
                );
                continue;
            }
            let line = if let Some(path) = path {
                format!("  [OK]   {name} {}", path.display())
            } else {
                let tag = if self.strict { "MISS" } else { "WARN" };
                format!("  [{tag}] {name:?}")
            };
            crate::write_cli_line(crate::seclint::redact(&line))?;
        }
        Ok((entries, missing_required))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_names_are_single_portable_path_components() {
        for name in [
            "",
            ".",
            "..",
            "../test",
            "pkg/name",
            "pkg\\name",
            "C:test",
            "line\nbreak",
        ] {
            assert!(!valid_name(name), "{name:?}");
        }
        assert!(valid_name("review-code.v2"));
    }
}
