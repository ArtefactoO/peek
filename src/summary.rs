mod output;

use crate::report::{JsonReport, Severity};
use clap::{Args, ValueEnum};
use output::{encode, print_json, write_stdout};
use serde::de::{value::MapAccessDeserializer, IntoDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::io;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_GROUPS: usize = 8;
const MAX_EXAMPLES: usize = 2;
const LABEL_BYTES: usize = 80;
const INVALID_REPORT: &str = "invalid peek JSON report";

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Args)]
pub struct Options {
    /// Saved peek report or diff.json
    #[arg(long)]
    report: PathBuf,
    #[arg(long, default_value = "text")]
    format: Format,
}

#[derive(Args)]
pub struct DiffOptions {
    /// Base report file or directory containing report.json
    #[arg(long)]
    base: PathBuf,
    /// Head report file or directory containing report.json
    #[arg(long)]
    head: PathBuf,
    /// Directory for an atomic diff.json
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long, default_value = "text")]
    format: Format,
}

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Issue {
    source: String,
    #[serde(deserialize_with = "string_enum")]
    severity: Severity,
    rule: String,
    file: String,
    line: usize,
    id: Option<String>,
    #[serde(default)]
    ambiguous: bool,
    detail: String,
    reason: String,
}

fn string_enum<'de, D: Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<T, D::Error> {
    T::deserialize(String::deserialize(input)?.into_deserializer())
}

// Derived structs accept positional sequences as well as maps.
#[derive(Default, Serialize)]
#[serde(transparent)]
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

type Saved = JsonReport<Vec<Object<Issue>>>;

fn read(path: &Path) -> Result<(PathBuf, Vec<u8>), String> {
    let read = || -> io::Result<_> {
        let path = path.canonicalize()?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        let bytes = crate::atomicfile::read_project(parent, Path::new(name))?;
        Ok((path, bytes))
    };
    read().map_err(|error| format!("cannot read report ({})", error.kind()))
}

fn parse_report(bytes: &[u8]) -> Result<Saved, &'static str> {
    let Object(report): Object<Saved> =
        serde_json::from_slice(bytes).map_err(|_| INVALID_REPORT)?;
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
        return Err(INVALID_REPORT);
    }
    Ok(report)
}

pub fn run(options: &Options) -> ExitCode {
    exit(summarize(options).map(|()| 0))
}

fn summarize(options: &Options) -> Result<(), String> {
    let path = &options.report;
    let (_, bytes) = read(path)?;
    let report = match parse_report(&bytes) {
        Ok(report) => report,
        Err(_) => {
            let Object(diff): Object<Comparison> =
                serde_json::from_slice(&bytes).map_err(|_| INVALID_REPORT)?;
            if !diff.valid() {
                return Err(INVALID_REPORT.into());
            }
            return diff.summarize(options.format, path);
        }
    };
    if matches!(options.format, Format::Json) {
        return print_json(&serde_json::json!({
            "kind": "peek_report_summary",
            "schema_version": 1,
            "summary": Counts::from_report(&report),
            "report": report_link(path),
        }));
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
    let counts = Counts::from_report(&report);
    let mut output = format!("Saved report: {state} ({counts})\n");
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
    write_stdout(&output)
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    errors: usize,
    warnings: usize,
}

impl Counts {
    fn from_report(report: &Saved) -> Self {
        Self {
            errors: report.count - report.warnings,
            warnings: report.warnings,
        }
    }

    fn add(&mut self, severity: Severity) {
        match severity {
            Severity::Error => self.errors += 1,
            Severity::Warn => self.warnings += 1,
        }
    }
}

impl fmt::Display for Counts {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} error(s), {} warning(s)",
            self.errors, self.warnings
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    source: String,
    rule: String,
    #[serde(deserialize_with = "string_enum")]
    severity: Severity,
    file: String,
    line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

impl From<&Issue> for Observation {
    fn from(issue: &Issue) -> Self {
        Self {
            source: label(&issue.source),
            rule: label(&issue.rule),
            severity: issue.severity,
            file: label(&issue.file),
            line: issue.line,
            id: issue.id.as_deref().map(label),
        }
    }
}

impl fmt::Display for Observation {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = match self.severity {
            Severity::Error => "error",
            Severity::Warn => "warn",
        };
        write!(
            out,
            "{level} {}/{} {}:{}",
            self.source, self.rule, self.file, self.line
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Change {
    base: Object<Observation>,
    head: Object<Observation>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    PeekDiff,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    Unknown,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    #[serde(deserialize_with = "string_enum")]
    kind: Kind,
    schema_version: u32,
    #[serde(deserialize_with = "string_enum")]
    coverage: Coverage,
    base_summary: Object<Counts>,
    head_summary: Object<Counts>,
    unchanged: Object<Counts>,
    added: Vec<Object<Observation>>,
    absent_from_head: Vec<Object<Observation>>,
    changed: Vec<Object<Change>>,
    ambiguous_base: Vec<Object<Observation>>,
    ambiguous_head: Vec<Object<Observation>>,
}

const COVERAGE_NOTE: &str =
    "Coverage is unknown. Absence from head describes the saved records only.";

impl Comparison {
    fn valid(&self) -> bool {
        self.schema_version == 1
            && self.changed.iter().all(|Object(change)| {
                let base = &change.base.0;
                let head = &change.head.0;
                base.id.as_ref().is_some_and(|id| !id.is_empty())
                    && base.id == head.id
                    && base.source == head.source
                    && base.rule == head.rule
            })
            && self.side_valid(
                self.base_summary.0,
                &self.absent_from_head,
                &self.ambiguous_base,
                self.changed.iter().map(|Object(change)| &change.base),
            )
            && self.side_valid(
                self.head_summary.0,
                &self.added,
                &self.ambiguous_head,
                self.changed.iter().map(|Object(change)| &change.head),
            )
    }

    fn side_valid<'a>(
        &self,
        totals: Counts,
        unmatched: &'a [Object<Observation>],
        ambiguous: &'a [Object<Observation>],
        changed: impl Iterator<Item = &'a Object<Observation>>,
    ) -> bool {
        let mut counted = Counts::default();
        for Object(issue) in unmatched.iter().chain(ambiguous).chain(changed) {
            counted.add(issue.severity);
        }
        totals.errors.checked_sub(counted.errors) == Some(self.unchanged.0.errors)
            && totals.warnings.checked_sub(counted.warnings) == Some(self.unchanged.0.warnings)
    }

    fn counts_text(&self) -> String {
        format!(
            "Base: {}\nHead: {}\nUnchanged: {}\nAdded: {}\nAbsent from head: {}\nChanged: {}\nAmbiguous: {} base, {} head\n{COVERAGE_NOTE}\n",
            self.base_summary.0, self.head_summary.0, self.unchanged.0, self.added.len(),
            self.absent_from_head.len(), self.changed.len(), self.ambiguous_base.len(),
            self.ambiguous_head.len()
        )
    }

    fn summarize(&self, format: Format, path: &Path) -> Result<(), String> {
        match format {
            Format::Text => write_stdout(&format!(
                "Saved diff:\n{}Full report: {}\nExit 0 means the report was read. No checks were run.\n",
                self.counts_text(),
                path_label(path)
            )),
            Format::Json => print_json(&serde_json::json!({
                "kind": "peek_diff_summary",
                "schema_version": 1,
                "base_summary": self.base_summary,
                "head_summary": self.head_summary,
                "unchanged": self.unchanged,
                "added": self.added.len(),
                "absent_from_head": self.absent_from_head.len(),
                "changed": self.changed.len(),
                "ambiguous_base": self.ambiguous_base.len(),
                "ambiguous_head": self.ambiguous_head.len(),
                "coverage": self.coverage,
                "report": report_link(path),
            })),
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Id(&'a str, &'a str, &'a str),
    Exact(&'a Issue),
}

fn compare(base: &Saved, head: &Saved) -> Comparison {
    let mut groups = BTreeMap::<_, [Vec<_>; 2]>::new();
    for (side, report) in [base, head].into_iter().enumerate() {
        for Object(issue) in &report.issues {
            let key = match issue.id.as_deref().filter(|id| !id.is_empty()) {
                Some(id) => Key::Id(&issue.source, &issue.rule, id),
                None => Key::Exact(issue),
            };
            groups.entry(key).or_default()[side].push(issue);
        }
    }
    let mut diff = Comparison {
        kind: Kind::PeekDiff,
        schema_version: 1,
        coverage: Coverage::Unknown,
        base_summary: Object(Counts::from_report(base)),
        head_summary: Object(Counts::from_report(head)),
        unchanged: Object::default(),
        added: Vec::new(),
        absent_from_head: Vec::new(),
        changed: Vec::new(),
        ambiguous_base: Vec::new(),
        ambiguous_head: Vec::new(),
    };
    let observation = |issue: &&Issue| Object(Observation::from(*issue));
    for (key, [mut base, mut head]) in groups {
        let with_id = matches!(key, Key::Id(..));
        if (with_id && (base.len() > 1 || head.len() > 1))
            || base.iter().chain(&head).any(|issue| issue.ambiguous)
        {
            base.sort_unstable();
            head.sort_unstable();
            diff.ambiguous_base.extend(base.iter().map(observation));
            diff.ambiguous_head.extend(head.iter().map(observation));
        } else {
            let shared = base.len().min(head.len());
            for (&before, &after) in base[..shared].iter().zip(&head[..shared]) {
                if before == after {
                    diff.unchanged.0.add(before.severity);
                } else {
                    diff.changed.push(Object(Change {
                        base: Object(before.into()),
                        head: Object(after.into()),
                    }));
                }
            }
            diff.absent_from_head
                .extend(base[shared..].iter().map(observation));
            diff.added.extend(head[shared..].iter().map(observation));
        }
    }
    diff
}

fn diff_input(path: &Path) -> Result<(PathBuf, Saved), String> {
    let report_path = if path.is_dir() {
        path.join("report.json")
    } else {
        path.to_owned()
    };
    let (path, bytes) = read(&report_path)?;
    Ok((path, parse_report(&bytes)?))
}

pub fn diff(options: &DiffOptions) -> ExitCode {
    exit(compare_files(options))
}

fn compare_files(options: &DiffOptions) -> Result<u8, String> {
    let (base_path, base) = diff_input(&options.base).map_err(|error| format!("base: {error}"))?;
    let (head_path, head) = diff_input(&options.head).map_err(|error| format!("head: {error}"))?;
    let diff = compare(&base, &head);
    let out = options.out.as_ref().map(|dir| dir.join("diff.json"));
    let destination = out
        .as_deref()
        .map(|path| output::destination(path, [&base_path, &head_path]))
        .transpose()?;
    let (rendered, file_json) = match options.format {
        Format::Json => (encode(&diff)?, None),
        Format::Text => {
            let mut text = diff.counts_text();
            for (heading, observations) in [
                ("Added", &diff.added),
                ("Absent from head", &diff.absent_from_head),
                ("Ambiguous base", &diff.ambiguous_base),
                ("Ambiguous head", &diff.ambiguous_head),
            ] {
                for Object(issue) in observations.iter().take(MAX_EXAMPLES) {
                    writeln!(text, "  {heading}: {issue}").unwrap();
                }
            }
            for Object(change) in diff.changed.iter().take(MAX_EXAMPLES) {
                writeln!(text, "  Changed: {} -> {}", change.base.0, change.head.0).unwrap();
            }
            if let Some(output) = &out {
                writeln!(text, "Full report: {}", path_label(output)).unwrap();
            }
            (
                text,
                destination.as_ref().map(|_| encode(&diff)).transpose()?,
            )
        }
    };
    write_stdout(&rendered)?;
    if let Some(path) = destination {
        let json = file_json.as_deref().unwrap_or(&rendered);
        crate::atomicfile::write_report(&path, json.as_bytes()).map_err(output::write_error)?;
    }
    Ok(u8::from(diff.head_summary.0.errors != 0))
}

fn exit(result: Result<u8, String>) -> ExitCode {
    match result {
        Ok(code) => code.into(),
        Err(error) => {
            eprintln!("peek: {error}");
            2.into()
        }
    }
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

fn report_link(path: &Path) -> String {
    let mut link = String::new();
    for ch in crate::seclint::redact(&path.to_string_lossy()).chars() {
        if ch.is_control() || (!ch.is_ascii() && ch.escape_debug().next() == Some('\\')) {
            link.extend(ch.escape_debug());
        } else {
            link.push(ch);
        }
    }
    link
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
