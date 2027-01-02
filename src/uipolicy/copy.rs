use super::{jsx_children, literal, raw, static_template, tag};
use crate::gitdiff::{self, Changes};
use crate::policy;
use crate::report::{ReportIssue, Severity};
use crate::sources::{
    children, descendants, policy_comment, strings::Literal, unparenthesized, Source,
};
use std::{collections::BTreeMap, path::Path};
use tree_sitter::Node;

const MARKER: &str = "ui-copy-ok:";

pub(super) struct Review {
    changes: Option<Changes>,
    pub(super) warnings: Vec<ReportIssue>,
}

type Key<'a> = (&'a str, &'a str, &'a str);

pub(super) struct Candidate<'a> {
    key: Key<'a>,
    form: usize,
    line: Option<usize>,
}

#[derive(Default)]
struct Occurrences {
    count: [usize; 2],
    unapproved: [bool; 2],
}

impl Occurrences {
    fn record(&mut self, form: usize, approved: bool) {
        self.count[form] += 1;
        self.unapproved[form] |= !approved;
    }
}

impl Review {
    pub(super) fn new(root: &Path, enabled: bool, base: Option<&str>) -> Self {
        let changes = if enabled {
            gitdiff::is_worktree(root).and_then(|in_git| match (in_git, base) {
                (true, _) => Changes::collect(root, base).map(Some),
                (false, Some(_)) => Err("base requires a Git worktree".into()),
                (false, None) => Ok(None),
            })
        } else {
            Ok(None)
        };
        match changes {
            Ok(changes) => Self {
                changes,
                warnings: Vec::new(),
            },
            Err(_) => Self {
                changes: None,
                warnings: vec![policy::issue(
                    "ui-policy",
                    Severity::Warn,
                    "ui-copy-scope",
                    ".peek.toml",
                    1,
                    "UI copy review skipped: cannot compare Git changes; check the worktree and base ref".into(),
                )],
            },
        }
    }

    pub(super) fn inspect<'a>(
        &self,
        file: &str,
        source: &Source,
        text: &'a str,
        node: Node<'_>,
        name: &'a str,
        candidates: &mut Vec<Candidate<'a>>,
    ) {
        let Some(changes) = self.changes.as_ref().filter(|c| c.files.contains(file)) else {
            return;
        };
        let changed_line = |byte| {
            let line = source.line(byte);
            changes.line_changed(file, line).then_some(line)
        };
        visit_values(text, node, name, |key, form, approved, value| {
            let line = if approved {
                None
            } else if let Some(value) = value {
                text_line(value, text, changed_line)
            } else {
                jsx_children(node).find_map(|value| text_line(value, text, changed_line))
            };
            candidates.push(Candidate { key, form, line });
        });
    }

    pub(super) fn finish(
        &mut self,
        root: &Path,
        file: &str,
        source: &Source,
        candidates: Vec<Candidate<'_>>,
    ) {
        if candidates.iter().all(|candidate| candidate.line.is_none()) {
            return;
        }
        let baseline = self.changes.as_ref().and_then(|c| c.baseline.as_deref());
        let before = baseline
            .filter(|_| !source.tree.root_node().has_error())
            .and_then(|commit| gitdiff::read_at_commit(root, commit, file).ok().flatten())
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let mut old = BTreeMap::<_, Occurrences>::new();
        if let Some(before) = &before {
            if let Some(parsed) =
                Source::parse(file, before).filter(|s| !s.tree.root_node().has_error())
            {
                for node in descendants(parsed.tree.root_node()) {
                    if let Some(name) = tag(node, before) {
                        visit_values(before, node, name, |key, form, approved, _| {
                            old.entry(key).or_default().record(form, approved);
                        });
                    }
                }
            }
        }
        let mut current = BTreeMap::<_, [usize; 2]>::new();
        for candidate in &candidates {
            current.entry(candidate.key).or_default()[candidate.form] += 1;
        }
        for Candidate { key, form, line } in candidates {
            let Some(line) = line else { continue };
            // Paired and self-closing tags can distinguish existing matches, but a new copy in either form still counts.
            if old.get(&key).is_some_and(|before| {
                before.count == current[&key] && before.count[form] == 1 && before.unapproved[form]
            }) {
                continue;
            }
            self.warnings.push(policy::issue(
                "ui-policy",
                Severity::Warn,
                "ui-copy",
                file,
                line,
                "Review added or changed JSX guidance".into(),
            ));
        }
    }
}

fn visit_values<'a, 'tree>(
    text: &'a str,
    tag: Node<'tree>,
    name: &'a str,
    mut visit: impl FnMut(Key<'a>, usize, bool, Option<Node<'tree>>),
) {
    let component = name.rsplit('.').next().unwrap_or(name).trim_start();
    if !component.starts_with(char::is_uppercase) {
        return;
    }
    let self_closing = tag.kind() == "jsx_self_closing_element";
    let form = usize::from(self_closing);
    let hint = matches!(
        component,
        "Tooltip" | "TooltipContent" | "Hint" | "HelpText"
    );
    let element = if self_closing {
        tag
    } else {
        tag.parent().unwrap_or(tag)
    };
    let approved_hint = hint && approved_element(element, text);
    for attr in children(tag)
        .into_iter()
        .filter(|child| child.kind() == "jsx_attribute")
    {
        let parts = children(attr);
        let [key, value] = parts.as_slice() else {
            continue;
        };
        let key = raw(*key, text);
        if !(matches!(key, "helperText" | "description") || key == "content" && hint) {
            continue;
        }
        let approved = key == "content" && approved_hint
            || value.kind() == "jsx_expression"
                && value
                    .named_child(0)
                    .is_some_and(|node| approved_comment(node, text));
        visit((name, key, raw(*value, text)), form, approved, Some(*value));
    }

    if hint && !self_closing {
        let end = element
            .child_by_field_name("close_tag")
            .map_or(element.end_byte(), |node| node.start_byte());
        let body = text.get(tag.end_byte()..end).unwrap_or_default();
        visit((name, "", body), form, approved_hint, None);
    }
}

fn approved_element(element: Node<'_>, text: &str) -> bool {
    let mut previous = element.prev_named_sibling();
    while let Some(node) =
        previous.filter(|n| n.kind() == "jsx_text" && raw(*n, text).trim().is_empty())
    {
        previous = node.prev_named_sibling();
    }
    previous.is_some_and(|node| {
        let gap = &text[node.end_byte()..element.start_byte()];
        node.kind() == "jsx_expression"
            && gap.trim().is_empty()
            && gap.bytes().filter(|byte| *byte == b'\n').count() <= 1
            && node.named_child_count() == 1
            && node
                .named_child(0)
                .is_some_and(|comment| approved_comment(comment, text))
    })
}

fn approved_comment(node: Node<'_>, text: &str) -> bool {
    node.kind() == "comment" && policy_comment(raw(node, text), MARKER)
}

fn text_line(
    node: Node<'_>,
    text: &str,
    changed_line: impl Fn(usize) -> Option<usize>,
) -> Option<usize> {
    match node.kind() {
        "jsx_text" | "html_character_reference" => jsx_literal_line(node, text, &changed_line),
        "string" => children(node)
            .into_iter()
            .find_map(|part| jsx_literal_line(part, text, &changed_line)),
        "jsx_expression" => {
            let parts = children(node);
            let [expression] = parts.as_slice() else {
                return None;
            };
            let mut value = unparenthesized(*expression);
            if value.kind() == "call_expression" {
                let function = value.child_by_field_name("function")?;
                if function.kind() != "identifier" || raw(function, text) != "t" {
                    return None;
                }
                let args = value.child_by_field_name("arguments")?;
                value = unparenthesized(*children(args).first()?);
            }
            let body = literal(value, text).or_else(|| static_template(value, text))?;
            changed_literal_line(
                Literal::javascript(value.start_byte() + 1, body),
                &changed_line,
            )
        }
        _ => None,
    }
}

fn jsx_literal_line(
    node: Node<'_>,
    text: &str,
    changed_line: &impl Fn(usize) -> Option<usize>,
) -> Option<usize> {
    let value = raw(node, text);
    if node.kind() == "html_character_reference" {
        let entity = value.strip_prefix('&')?.strip_suffix(';')?;
        let code = entity.strip_prefix('#').and_then(|number| {
            if let Some(hex) = number.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                number.parse().ok()
            }
        });
        if matches!(entity, "nbsp" | "ensp" | "emsp" | "thinsp")
            || code
                .and_then(char::from_u32)
                .is_some_and(char::is_whitespace)
        {
            return None;
        }
    }
    changed_literal_line(Literal::raw(node.start_byte(), value), changed_line)
}

fn changed_literal_line(
    literal: Literal<'_>,
    changed_line: &impl Fn(usize) -> Option<usize>,
) -> Option<usize> {
    literal
        .value
        .char_indices()
        .filter(|(_, ch)| !ch.is_whitespace())
        .find_map(|(offset, _)| changed_line(literal.source_byte(offset)))
}
