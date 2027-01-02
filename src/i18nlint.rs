use crate::policy::{issue, standards};
use crate::report::{ReportIssue, Severity};
use crate::sources::{children, unparenthesized, Source};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;
use tree_sitter::Node;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    check_key_symmetry: bool,
    check_placeholders: bool,
    forbid_cyrillic_locales: Vec<String>,
    typography_preset: Option<String>,
    glossary_file: Option<String>,
    pub standards_dir_env: Option<String>,
    ignore_keys: Vec<String>,
    severity: Severity,
    locales: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Glossary {
    terms: Vec<Term>,
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Term {
    forbid: String,
    prefer: String,
    #[serde(default)]
    locales: Vec<String>,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    pattern: String,
    message: String,
    #[serde(default)]
    locales: Vec<String>,
}

struct GlossaryRule {
    pattern: Regex,
    message: String,
    locales: Vec<String>,
    kind: &'static str,
}

impl Glossary {
    fn load(root: &Path, file: &str, env: Option<&str>) -> Result<Self, String> {
        let bytes = standards(root, file, env)
            .map_err(|err| format!("cannot read glossary {file}: {err}"))?;
        let text =
            std::str::from_utf8(&bytes).map_err(|err| format!("invalid glossary UTF-8: {err}"))?;
        toml::from_str(text).map_err(|err| format!("invalid glossary {file}: {err}"))
    }

    fn compile(self) -> Result<Vec<GlossaryRule>, String> {
        let terms = self.terms.into_iter().map(|term| {
            let word = |ch: char| ch.is_alphanumeric() || ch == '_';
            let forbid = term.forbid.trim();
            if forbid.is_empty() {
                return Err("glossary term forbid must be non-empty".into());
            }
            let start = if forbid.starts_with(word) { r"\b" } else { "" };
            let end = if forbid.ends_with(word) { r"\b" } else { "" };
            let pattern = format!("(?i){start}{}{end}", regex::escape(forbid));
            let message = if term.note.is_empty() {
                format!("use {:?} in place of {:?}", term.prefer, forbid)
            } else {
                format!(
                    "use {:?} in place of {:?}. {}",
                    term.prefer, forbid, term.note
                )
            };
            compile_rule(pattern, message, term.locales, "glossary-term")
        });
        let rules = self
            .rules
            .into_iter()
            .map(|rule| compile_rule(rule.pattern, rule.message, rule.locales, "glossary-rule"));
        terms.chain(rules).collect()
    }
}

fn compile_rule(
    pattern: String,
    message: String,
    locales: Vec<String>,
    kind: &'static str,
) -> Result<GlossaryRule, String> {
    let pattern = Regex::new(&pattern).map_err(|err| format!("invalid glossary pattern: {err}"))?;
    Ok(GlossaryRule {
        pattern,
        message,
        locales,
        kind,
    })
}

struct Entry {
    value: String,
    line: usize,
    escaped: bool,
}

type Dictionary = BTreeMap<String, Entry>;

pub fn check(scan: &crate::scan::Scan<'_>, cfg: &Config, env: Option<&str>) -> Vec<ReportIssue> {
    if !cfg.enabled {
        return Vec::new();
    }
    let diagnostic = |rule: &str, file: &str, line, detail| {
        issue("i18n-lint", cfg.severity, rule, file, line, detail)
    };
    let mut issues = Vec::new();
    let mut glossary = Vec::new();
    if let Some(file) = &cfg.glossary_file {
        let env = cfg.standards_dir_env.as_deref().or(env);
        match Glossary::load(scan.root, file, env).and_then(Glossary::compile) {
            Ok(rules) => glossary = rules,
            Err(err) => issues.push(diagnostic("glossary-file", file, 1, err)),
        }
    }
    if let Some(preset) = &cfg.typography_preset {
        if preset != "ru-basic" {
            issues.push(diagnostic(
                "typography-preset",
                ".peek.toml",
                1,
                format!("unknown typography preset {preset:?}"),
            ));
        }
    }

    let mut dictionaries = BTreeMap::new();
    for (locale, path) in &cfg.locales {
        match scan
            .safe_read(path)
            .map_err(|err| format!("cannot read locale {locale}: {err}"))
            .and_then(|current| parse(path, &current))
        {
            Ok(dict) => {
                dictionaries.insert(locale, dict);
            }
            Err(err) => issues.push(diagnostic("locale-file", path, 1, err)),
        }
    }

    let keys: BTreeSet<_> = dictionaries.values().flat_map(BTreeMap::keys).collect();
    for key in keys {
        if cfg.ignore_keys.contains(key) {
            continue;
        }
        let expected = cfg
            .check_placeholders
            .then(|| {
                dictionaries.iter().find_map(|(locale, dict)| {
                    let entry = dict.get(key).filter(|entry| !entry.escaped)?;
                    Some((*locale, placeholders(&entry.value)))
                })
            })
            .flatten();
        for (&locale, dict) in &dictionaries {
            let path = &cfg.locales[locale];
            let Some(entry) = dict.get(key) else {
                if cfg.check_key_symmetry {
                    issues.push(diagnostic(
                        "missing-key",
                        path,
                        1,
                        format!("{locale}: missing key {key}"),
                    ));
                }
                continue;
            };
            if entry.escaped {
                continue;
            }
            let mut add = |rule: &str, msg| {
                issues.push(diagnostic(
                    rule,
                    path,
                    entry.line,
                    format!("{locale}: {key}: {msg}"),
                ));
            };
            if let Some((reference, expected)) = &expected {
                let actual = placeholders(&entry.value);
                if &actual != expected {
                    add(
                        "placeholders",
                        format!("expected {expected:?} (from {reference}), found {actual:?}"),
                    );
                }
            }
            if cfg.forbid_cyrillic_locales.contains(locale)
                && entry.value.chars().any(|ch| {
                    matches!(ch,
                        '\u{0400}'..='\u{052f}' | '\u{2de0}'..='\u{2dff}' | '\u{a640}'..='\u{a69f}'
                    )
                })
            {
                add("cyrillic", "contains Cyrillic characters".into());
            }
            if cfg.typography_preset.as_deref() == Some("ru-basic")
                && locale == "ru"
                && bad_spacing(&entry.value)
            {
                add(
                    "typography",
                    "unexpected repeated space or space before punctuation".into(),
                );
            }
            for rule in &glossary {
                if (rule.locales.is_empty() || rule.locales.contains(locale))
                    && rule.pattern.is_match(&entry.value)
                {
                    add(rule.kind, rule.message.clone());
                }
            }
        }
    }
    issues
}

fn placeholders(value: &str) -> BTreeSet<&str> {
    static PLACEHOLDER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{\s*([\w.-]+)\s*\}\}|\{\s*([\w.-]+)\s*\}").unwrap());
    PLACEHOLDER
        .captures_iter(value)
        .filter_map(|m| m.get(1).or_else(|| m.get(2)).map(|name| name.as_str()))
        .collect()
}

fn bad_spacing(value: &str) -> bool {
    static SPACING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\S {2,}\S|\S +[,.:;!?]").unwrap());
    SPACING.is_match(value)
}

fn parse(path: &str, current: &crate::scan::ScannedFile) -> Result<Dictionary, String> {
    let text = current.text.as_str();
    let mut dict = Dictionary::new();
    match crate::sources::extension(path) {
        "json" => {
            let value: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
            json_entries(
                value.as_object().ok_or("expected a JSON object")?,
                "",
                &mut dict,
            )?;
        }
        "ts" | "js" | "mts" | "cts" | "mjs" | "cjs" => {
            // Module suffixes use the same object-literal grammar as TypeScript.
            let source = current.source("ts").ok_or("cannot parse dictionary")?;
            let root = source.tree.root_node();
            if root.has_error() {
                return Err("invalid TypeScript/JavaScript dictionary syntax".into());
            }
            let objects = exported_objects(root, text);
            if objects.is_empty() {
                return Err("expected an exported object literal".into());
            }
            for object in objects {
                ts_entries(object, &source, text, "", &mut dict)?;
            }
        }
        _ => return Err("expected a JSON, TypeScript or JavaScript dictionary".into()),
    }
    Ok(dict)
}

fn insert(dict: &mut Dictionary, key: String, entry: Entry) -> Result<(), String> {
    if dict.contains_key(&key) {
        return Err(format!("duplicate flattened key {key}"));
    }
    dict.insert(key, entry);
    Ok(())
}

fn joined(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn json_entries(
    obj: &serde_json::Map<String, Value>,
    prefix: &str,
    dict: &mut Dictionary,
) -> Result<(), String> {
    for (key, value) in obj {
        let key = joined(prefix, key);
        match value {
            Value::Object(obj) => json_entries(obj, &key, dict)?,
            Value::String(value) => insert(
                dict,
                key,
                Entry {
                    value: value.clone(),
                    line: 1,
                    escaped: false,
                },
            )?,
            _ => return Err(format!("expected a string or nested object at {key}")),
        }
    }
    Ok(())
}

fn expression(mut node: Node<'_>) -> Node<'_> {
    loop {
        node = unparenthesized(node);
        if !matches!(
            node.kind(),
            "as_expression" | "satisfies_expression" | "non_null_expression"
        ) {
            return node;
        }
        let Some(child) = children(node).first().copied() else {
            return node;
        };
        node = child;
    }
}

fn exported_objects<'a>(root: Node<'a>, text: &str) -> Vec<Node<'a>> {
    let mut variables = BTreeMap::new();
    let mut exported = Vec::new();
    let mut expressions = Vec::new();
    for node in children(root) {
        let declaration = if node.kind() == "export_statement" {
            expressions.extend(node.child_by_field_name("value"));
            if node.child_by_field_name("source").is_none() {
                for clause in children(node)
                    .into_iter()
                    .filter(|child| child.kind() == "export_clause")
                {
                    expressions.extend(
                        children(clause)
                            .into_iter()
                            .filter_map(|spec| spec.child_by_field_name("name")),
                    );
                }
            }
            node.child_by_field_name("declaration")
        } else {
            Some(node)
        };
        for decl in declaration
            .into_iter()
            .flat_map(children)
            .filter(|decl| decl.kind() == "variable_declarator")
        {
            if let (Some(name), Some(value)) = (
                decl.child_by_field_name("name"),
                decl.child_by_field_name("value"),
            ) {
                let value = expression(value);
                if value.kind() == "object" {
                    variables.insert(&text[name.byte_range()], value);
                    if node.kind() == "export_statement" {
                        exported.push(value);
                    }
                }
            }
        }
    }
    for value in expressions.into_iter().map(expression) {
        if value.kind() == "object" {
            exported.push(value);
        } else if let Some(value) = variables.get(&text[value.byte_range()]) {
            exported.push(*value);
        }
    }
    exported.sort_by_key(Node::start_byte);
    exported.dedup();
    exported
}

fn ts_entries(
    obj: Node<'_>,
    source: &Source,
    text: &str,
    prefix: &str,
    dict: &mut Dictionary,
) -> Result<(), String> {
    for pair in children(obj) {
        let key = pair
            .child_by_field_name("key")
            .ok_or("expected a literal dictionary property")?;
        let name = match key.kind() {
            "property_identifier" | "number" => text[key.byte_range()].to_owned(),
            "string" => js_string(&text[key.byte_range()]),
            _ => return Err("expected a static dictionary key".into()),
        };
        let name = joined(prefix, &name);
        let value = expression(
            pair.child_by_field_name("value")
                .ok_or("missing dictionary value")?,
        );
        match value.kind() {
            "object" => ts_entries(value, source, text, &name, dict)?,
            "string" | "template_string"
                if !children(value)
                    .iter()
                    .any(|child| child.kind() == "template_substitution") =>
            {
                let escaped = [
                    key.start_byte(),
                    value.start_byte(),
                    value.end_byte().saturating_sub(1),
                ]
                .into_iter()
                .any(|offset| source.policy_escape(text, offset, "i18n-ok:"));
                insert(
                    dict,
                    name,
                    Entry {
                        value: js_string(&text[value.byte_range()]),
                        line: source.line(key.start_byte()),
                        escaped,
                    },
                )?;
            }
            _ => return Err(format!("expected a static string or object at {name}")),
        }
    }
    Ok(())
}

fn js_string(raw: &str) -> String {
    crate::sources::strings::Literal::javascript(0, &raw[1..raw.len() - 1])
        .value
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_strings_have_their_runtime_values() {
        assert_eq!(js_string(r#"'\u0410\x42\u{1f600}\uD83D\uDE00'"#), "АB😀😀");
    }

    #[test]
    fn flattened_keys_cannot_silently_overwrite() {
        let file =
            crate::scan::ScannedFile::new(r#"{"a.b":"flat", "a":{"b":"nested"}}"#.into(), None);
        assert!(parse("locale.json", &file).is_err());
    }
}
