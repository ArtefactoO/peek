use crate::report::{JsonReport, Severity};
use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::marker::PhantomData;
use std::path::Path;

const MAX_GROUPS: usize = 8;
const MAX_EXAMPLES: usize = 2;
const LABEL_BYTES: usize = 80;
const INVALID_REPORT: &str = "invalid peek JSON report";

#[derive(Deserialize)]
struct Issue {
    source: String,
    severity: Severity,
    rule: String,
    file: String,
    line: usize,
    id: Option<String>,
    #[serde(default)]
    ambiguous: bool,
    #[serde(rename = "detail")]
    _detail: String,
    #[serde(rename = "reason")]
    _reason: String,
}

// Derived structs accept positional sequences as well as maps.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

#[derive(Default)]
struct Group<'a> {
    count: usize,
    examples: Vec<&'a Issue>,
}

pub fn run(path: &Path) -> Result<(), String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read report ({})", error.kind()))?;
    let Object(report): Object<JsonReport<Vec<Object<Issue>>>> =
        serde_json::from_slice(&bytes).map_err(|_| INVALID_REPORT)?;
    let warnings = report
        .issues
        .iter()
        .filter(|Object(issue)| issue.severity == Severity::Warn)
        .count();
    let errors = report.issues.len() - warnings;
    if report.count != report.issues.len()
        || report.warnings != warnings
        || report.ok != (errors == 0)
    {
        return Err(INVALID_REPORT.into());
    }

    let mut groups = BTreeMap::<_, Group<'_>>::new();
    for Object(issue) in &report.issues {
        let group = groups
            .entry((issue.severity, &issue.source, &issue.rule))
            .or_default();
        group.count += 1;
        if group.examples.len() < MAX_EXAMPLES {
            group.examples.push(issue);
        }
    }

    let state = if report.ok {
        "no errors recorded"
    } else {
        "errors recorded"
    };
    let mut output = format!("Saved report: {state} ({errors} error(s), {warnings} warning(s))\n");
    let mut shown = 0;
    for ((severity, source, rule), group) in groups.iter().take(MAX_GROUPS) {
        let level = match severity {
            Severity::Error => "error",
            Severity::Warn => "warn",
        };
        writeln!(
            output,
            "  {level} {}/{}: {}",
            label(source),
            label(rule),
            group.count
        )
        .unwrap();
        for issue in &group.examples {
            write!(output, "    {}:{}", label(&issue.file), issue.line).unwrap();
            if let Some(id) = &issue.id {
                write!(output, " [{}]", label(id)).unwrap();
            }
            if issue.ambiguous {
                output.push_str(" (ambiguous)");
            }
            output.push('\n');
            shown += 1;
        }
    }
    writeln!(
        output,
        "{} finding(s) without examples, {} group(s) omitted",
        report.count - shown,
        groups.len().saturating_sub(MAX_GROUPS)
    )
    .unwrap();
    writeln!(output, "Full report: {}", path_label(path)).unwrap();
    output.push_str("Exit 0 means the report was read. No checks were run.\n");
    print!("{output}");
    Ok(())
}

fn label(value: &str) -> String {
    let mut output = String::new();
    for ch in crate::seclint::redact(value).chars() {
        let escaped = ch.escape_debug();
        if output.len() + escaped.clone().map(char::len_utf8).sum::<usize>() > LABEL_BYTES {
            output.push('…');
            break;
        }
        output.extend(escaped);
    }
    output
}

fn path_label(path: &Path) -> String {
    let mut tail = Vec::new();
    let mut bytes = 0;
    let mut prefix = "";
    for escaped in crate::seclint::redact(&path.to_string_lossy())
        .chars()
        .rev()
        .map(char::escape_debug)
    {
        bytes += escaped.clone().map(char::len_utf8).sum::<usize>();
        if bytes > LABEL_BYTES {
            prefix = "…";
            break;
        }
        tail.push(escaped);
    }
    prefix
        .chars()
        .chain(tail.into_iter().rev().flatten())
        .collect()
}
