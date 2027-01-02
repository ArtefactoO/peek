use crate::config::Config;
use crate::{seclint, write_cli_line, OutputFormat};
use serde_json::json;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

#[derive(clap::Args)]
pub struct Options {
    #[arg(long)]
    format: Option<OutputFormat>,
    /// Emit JSON (short form of --format json)
    #[arg(long, conflicts_with = "format")]
    json: bool,
}

impl Options {
    pub fn format(&self) -> OutputFormat {
        if self.json {
            OutputFormat::Json
        } else {
            self.format.unwrap_or_default()
        }
    }

    pub fn run(&self, root: &Path, cfg: &Config) -> Result<u8, String> {
        let json = matches!(self.format(), OutputFormat::Json);
        let mut tools = Vec::new();
        let mut missing_required = 0;
        let mut execution_error = None;
        for tool in &cfg.doctor.tools {
            let mut command = Command::new(&tool.name);
            if tool.version_args.is_empty() {
                command.arg("--version");
            } else {
                command.args(&tool.version_args);
            }
            let output = command.output();
            let status = match &output {
                Ok(out) if out.status.success() => "ok",
                Ok(out) if out.status.code().is_some() => "failed",
                Err(err) if err.kind() == ErrorKind::NotFound => "missing",
                result => {
                    execution_error.get_or_insert_with(|| match result {
                        Err(err) => format!("doctor: cannot run {}: {err}", tool.name),
                        Ok(out) => format!("doctor: {} terminated: {}", tool.name, out.status),
                    });
                    "error"
                }
            };
            let ok = status == "ok";
            if !ok && tool.required {
                missing_required += 1;
            }
            if json {
                let name = tool
                    .name
                    .rsplit(['/', '\\'])
                    .next()
                    .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
                    .map(seclint::redact);
                tools.push(json!({"name": name, "required": tool.required, "status": status}));
            } else {
                let tag = if tool.required {
                    "required"
                } else {
                    "optional"
                };
                if let (true, Ok(out)) = (ok, output) {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let first_line = stdout
                        .lines()
                        .chain(stderr.lines())
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or("ok")
                        .trim();
                    write_cli_line(format_args!(
                        "  [OK]   {:<26} ({tag}) {first_line}",
                        tool.name
                    ))?;
                } else {
                    let hint = if tool.hint.is_empty() {
                        String::new()
                    } else {
                        format!(" — install: {}", tool.hint)
                    };
                    let status = if tool.required { "MISS" } else { "WARN" };
                    write_cli_line(format_args!("  [{status}] {:<26} ({tag}){hint}", tool.name))?;
                }
            }
        }

        if !json {
            if cfg.doctor.tools.is_empty() {
                write_cli_line("doctor: no tools configured in .peek.toml")?;
            } else if missing_required == 0 && execution_error.is_none() {
                write_cli_line("doctor: environment ready ✓")?;
            }
        }
        let (skills, missing_skills) = match &cfg.skills {
            Some(config) => config.inspect(root).doctor(json)?,
            None => (Vec::new(), 0),
        };
        let violation = missing_required > 0 || missing_skills > 0;
        if let Some(err) = &execution_error {
            eprintln!("peek: {}", seclint::redact(err));
        }
        if json {
            let status = if execution_error.is_some() {
                "error"
            } else if violation {
                "violation"
            } else {
                "ok"
            };
            write_cli_line(
                json!({"ok": status == "ok", "status": status, "tools": tools, "skills": skills}),
            )?;
        } else if missing_required > 0 {
            eprintln!("peek: doctor: {missing_required} required tool(s) missing");
        } else if missing_skills > 0 {
            eprintln!("peek: doctor: {missing_skills} required skill(s) missing or invalid");
        }
        Ok(if execution_error.is_some() {
            2
        } else {
            u8::from(violation)
        })
    }
}
