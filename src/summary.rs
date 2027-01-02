use crate::report::{JsonReport, Severity};
use clap::{Args, ValueEnum};
use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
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
    print!("{output}");
    Ok(())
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
    kind: Kind,
    schema_version: u32,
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
            Format::Text => {
                print!("Saved diff:\n{}", self.counts_text());
                println!("Full report: {}", path_label(path));
                println!("Exit 0 means the report was read. No checks were run.");
                Ok(())
            }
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

fn overlaps(input: &Path, output: &Path) -> io::Result<bool> {
    let output_path = match output.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if input == output_path {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let input = fs::metadata(input)?;
        let output = fs::metadata(output_path)?;
        Ok((input.dev(), input.ino()) == (output.dev(), output.ino()))
    }
    #[cfg(not(unix))]
    Ok(false)
}

pub fn diff(options: &DiffOptions) -> ExitCode {
    exit(compare_files(options))
}

fn compare_files(options: &DiffOptions) -> Result<u8, String> {
    let (base_path, base) = diff_input(&options.base).map_err(|error| format!("base: {error}"))?;
    let (head_path, head) = diff_input(&options.head).map_err(|error| format!("head: {error}"))?;
    let diff = compare(&base, &head);
    let out = options.out.as_ref().map(|dir| dir.join("diff.json"));
    let output_error = |error: io::Error| format!("cannot write diff.json: {error}");
    if let Some(output) = &out {
        for input in [&base_path, &head_path] {
            if overlaps(input, output).map_err(output_error)? {
                return Err("diff.json destination overlaps an input report".into());
            }
        }
        let bytes = encode(&diff)?;
        crate::atomicfile::write_report(output, bytes.as_bytes()).map_err(output_error)?;
    }
    match options.format {
        Format::Json => print_json(&diff)?,
        Format::Text => {
            print!("{}", diff.counts_text());
            for (heading, observations) in [
                ("Added", &diff.added),
                ("Absent from head", &diff.absent_from_head),
                ("Ambiguous base", &diff.ambiguous_base),
                ("Ambiguous head", &diff.ambiguous_head),
            ] {
                for Object(issue) in observations.iter().take(MAX_EXAMPLES) {
                    println!("  {heading}: {issue}");
                }
            }
            for Object(change) in diff.changed.iter().take(MAX_EXAMPLES) {
                println!("  Changed: {} -> {}", change.base.0, change.head.0);
            }
            if let Some(output) = &out {
                println!("Full report: {}", path_label(output));
            }
        }
    }
    Ok(u8::from(diff.head_summary.0.errors != 0))
}

fn encode(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value)
        .map(|json| json + "\n")
        .map_err(|_| "cannot encode report JSON".into())
}

fn print_json(value: &impl Serialize) -> Result<(), String> {
    print!("{}", encode(value)?);
    Ok(())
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
