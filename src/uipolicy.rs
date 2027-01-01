mod identity;

use crate::config::CodemapConfig;
use crate::report::{ReportIssue, Severity};
use crate::sources::{children, descendants, Source};
use serde::Deserialize;
use std::path::Path;
use tree_sitter::Node;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    policy_file: Option<String>,
    standards_dir_env: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
    forbid_packages: Vec<String>,
    allowed_ui_packages: Vec<String>,
    forbid_raw_elements: Vec<String>,
    forbid_savebar_with_manual_actions: Option<bool>,
    forbid_button_in_column_def: Option<bool>,
    forbid_delete_in_drawer_footer: Option<bool>,
    severity: Severity,
    max_violations: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Rules {
    forbid_packages: Vec<String>,
    allowed_ui_packages: Vec<String>,
    forbid_raw_elements: Vec<String>,
    forbid_savebar_with_manual_actions: bool,
    forbid_button_in_column_def: bool,
    forbid_delete_in_drawer_footer: bool,
}

impl Config {
    fn rules(&self, root: &Path, env: Option<&str>) -> Result<Rules, String> {
        let mut rules = Rules::default();
        if let Some(file) = &self.policy_file {
            let bytes =
                crate::policy::standards(root, file, self.standards_dir_env.as_deref().or(env))
                    .map_err(|err| format!("cannot read UI policy {file}: {err}"))?;
            rules = serde_json::from_slice(&bytes)
                .map_err(|err| format!("invalid UI policy {file}: {err}"))?;
        }
        rules.forbid_packages.extend(self.forbid_packages.clone());
        rules
            .allowed_ui_packages
            .extend(self.allowed_ui_packages.clone());
        rules
            .forbid_raw_elements
            .extend(self.forbid_raw_elements.clone());
        rules.forbid_savebar_with_manual_actions = self
            .forbid_savebar_with_manual_actions
            .unwrap_or(rules.forbid_savebar_with_manual_actions);
        rules.forbid_button_in_column_def = self
            .forbid_button_in_column_def
            .unwrap_or(rules.forbid_button_in_column_def);
        rules.forbid_delete_in_drawer_footer = self
            .forbid_delete_in_drawer_footer
            .unwrap_or(rules.forbid_delete_in_drawer_footer);
        Ok(rules)
    }
}

pub fn check(
    root: &Path,
    cfg: &Config,
    codemap: &CodemapConfig,
    env: Option<&str>,
) -> Result<(Option<String>, Vec<ReportIssue>), String> {
    if !cfg.enabled {
        return Ok((None, Vec::new()));
    }
    let rules = match cfg.rules(root, env) {
        Ok(rules) => rules,
        Err(err) => {
            return Ok((
                None,
                vec![crate::policy::issue(
                    "ui-policy",
                    cfg.severity,
                    "policy-file",
                    cfg.policy_file.as_deref().unwrap_or(".peek.toml"),
                    1,
                    err,
                )],
            ))
        }
    };
    let include = crate::archlint::build_globset(&cfg.include)?;
    let exclude = crate::archlint::build_globset(&cfg.exclude)?;
    let mut issues = Vec::new();
    for file in crate::sources::files(root, &[".".into()]) {
        if !matches!(
            crate::sources::extension(&file),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs"
        ) || codemap.excludes(&file)
            || (!include.is_empty() && !include.is_match(&file))
            || exclude.is_match(&file)
        {
            continue;
        }
        let text = crate::policy::read_text(root, &file)
            .map_err(|err| format!("cannot read UI source {file}: {err}"))?;
        let source =
            Source::parse(&file, &text).ok_or_else(|| format!("cannot parse UI source {file}"))?;
        inspect(&source, &text, &rules, |node, rule, detail| {
            if !source.policy_escape(&text, node.start_byte(), "ui-ok:") {
                let mut issue = crate::policy::issue(
                    "ui-policy",
                    cfg.severity,
                    rule,
                    &file,
                    source.line(node.start_byte()),
                    detail,
                );
                if rule == identity::RULE {
                    issue.identity = Some(identity::for_element(&file, node, &text));
                }
                issues.push(issue);
            }
        });
    }
    let count = issues.len();
    let status = match cfg.max_violations {
        Some(limit) if count <= limit => {
            issues.clear();
            format!("ui-policy: {count} violation(s) within budget {limit}")
        }
        Some(limit) => {
            for issue in &mut issues {
                issue.severity = Severity::Error;
            }
            format!("ui-policy: {count} violation(s) exceed budget {limit}")
        }
        None => format!("ui-policy: {count} violation(s)"),
    };
    identity::mark_repeats(&mut issues);
    Ok((Some(status), issues))
}

fn inspect<'a>(
    source: &'a Source,
    text: &str,
    rules: &Rules,
    mut emit: impl FnMut(Node<'a>, &str, String),
) {
    let root = source.tree.root_node();
    let has_savebar = rules.forbid_savebar_with_manual_actions
        && descendants(root)
            .any(|node| tag(node, text).is_some_and(|name| component(name, "SaveBar")));
    for node in descendants(root) {
        if let Some(package) = import_path(node, text) {
            let package = crate::sources::strings::Literal::javascript(0, package).value;
            if matches_package(&rules.forbid_packages, &package)
                && !matches_package(&rules.allowed_ui_packages, &package)
            {
                emit(
                    node,
                    "forbid-packages",
                    format!("forbidden import: {package}"),
                );
            }
            continue;
        }
        let Some(name) = tag(node, text) else {
            continue;
        };
        if rules.forbid_raw_elements.iter().any(|raw| raw == name) {
            emit(node, identity::RULE, format!("raw JSX element <{name}>"));
        }
        let button = component(name, "Button") || name == "button";
        let words = if button {
            button_words(node, text)
        } else {
            Vec::new()
        };
        if has_savebar
            && !within_component(node, text, "SaveBar")
            && (attribute(node, text, "type") == Some("submit") && !component(name, "SaveBar")
                || button && has_word(&words, &["cancel"]))
        {
            emit(
                node,
                "savebar-manual-actions",
                "SaveBar and manual submit/cancel action".into(),
            );
        }
        if rules.forbid_button_in_column_def
            && component(name, "Button")
            && has_text_children(node, text)
            && column_renderer(node, text)
        {
            emit(
                node,
                "button-in-column-def",
                "text button in a column cell renderer".into(),
            );
        }
        if rules.forbid_delete_in_drawer_footer
            && button
            && has_word(&words, &["delete", "remove"])
            && drawer_footer(node, text)
            && !is_cancel_action(node, text)
        {
            emit(
                node,
                "delete-in-drawer-footer",
                "delete/remove button in a drawer footer".into(),
            );
        }
    }
}

fn raw<'a>(node: Node<'_>, text: &'a str) -> &'a str {
    &text[node.byte_range()]
}

fn literal<'a>(node: Node<'_>, text: &'a str) -> Option<&'a str> {
    match node.kind() {
        "string" => raw(node, text).get(1..node.byte_range().len().checked_sub(1)?),
        "jsx_expression" => literal(*children(node).first()?, text),
        _ => None,
    }
}

fn static_template<'a>(node: Node<'_>, text: &'a str) -> Option<&'a str> {
    if node.kind() == "template_string"
        && !children(node)
            .iter()
            .any(|child| child.kind() == "template_substitution")
    {
        return raw(node, text).strip_prefix('`')?.strip_suffix('`');
    }
    None
}

fn import_path<'a>(node: Node<'_>, text: &'a str) -> Option<&'a str> {
    match node.kind() {
        "import_statement" | "export_statement" => {
            literal(node.child_by_field_name("source")?, text)
        }
        "call_expression"
            if matches!(
                raw(node.child_by_field_name("function")?, text),
                "import" | "require"
            ) =>
        {
            let argument = *children(node.child_by_field_name("arguments")?).first()?;
            static_template(argument, text).or_else(|| literal(argument, text))
        }
        _ => None,
    }
}

fn matches_package(packages: &[String], name: &str) -> bool {
    packages.iter().any(|pkg| {
        name == pkg
            || name
                .strip_prefix(pkg)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn tag<'a>(node: Node<'_>, text: &'a str) -> Option<&'a str> {
    if !matches!(
        node.kind(),
        "jsx_opening_element" | "jsx_self_closing_element"
    ) {
        return None;
    }
    Some(raw(node.child_by_field_name("name")?, text))
}

fn component(name: &str, target: &str) -> bool {
    name.rsplit('.').next() == Some(target)
}

fn attribute<'a>(node: Node<'_>, text: &'a str, key: &str) -> Option<&'a str> {
    attribute_with(node, text, key, literal)
}

fn attribute_with<'a, T>(
    node: Node<'_>,
    text: &'a str,
    key: &str,
    read: impl Fn(Node<'_>, &'a str) -> Option<T>,
) -> Option<T> {
    children(node).into_iter().find_map(|attr| {
        if attr.kind() != "jsx_attribute" {
            return None;
        }
        let parts = children(attr);
        let [name, value] = parts.as_slice() else {
            return None;
        };
        (raw(*name, text) == key)
            .then(|| read(*value, text))
            .flatten()
    })
}

fn jsx_children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    node.parent()
        .filter(|parent| node.kind() == "jsx_opening_element" && parent.kind() == "jsx_element")
        .into_iter()
        .flat_map(children)
        .filter(|child| !matches!(child.kind(), "jsx_opening_element" | "jsx_closing_element"))
}

fn label_nodes(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut pending: Vec<_> = jsx_children(node).collect();
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            match node.kind() {
                "jsx_element" => pending.extend(children(node)),
                "jsx_text" | "jsx_expression" | "html_character_reference" => return Some(node),
                _ => {}
            }
        }
        None
    })
}

fn has_text_children(node: Node<'_>, text: &str) -> bool {
    label_nodes(node).any(|child| text_node(child, text))
}

fn text_node(node: Node<'_>, text: &str) -> bool {
    let node = crate::sources::unparenthesized(node);
    match node.kind() {
        "jsx_text" => !raw(node, text).trim().is_empty(),
        "jsx_expression" => children(node)
            .into_iter()
            .any(|child| text_node(child, text)),
        "jsx_element" | "jsx_self_closing_element" | "null" | "false" | "true" | "undefined" => {
            false
        }
        "ternary_expression" => ["consequence", "alternative"].iter().any(|part| {
            node.child_by_field_name(part)
                .is_some_and(|child| text_node(child, text))
        }),
        "binary_expression"
            if node
                .child_by_field_name("operator")
                .is_some_and(|operator| raw(operator, text) == "&&") =>
        {
            node.child_by_field_name("right")
                .is_some_and(|child| text_node(child, text))
        }
        _ => literal(node, text).is_none_or(|value| !value.trim().is_empty()),
    }
}

fn button_words<'a>(node: Node<'_>, text: &'a str) -> Vec<&'a str> {
    let attrs = ["aria-label", "title", "action", "name", "variant"]
        .into_iter()
        .filter_map(|key| attribute(node, text, key));
    let labels = label_nodes(node).flat_map(descendants).filter_map(|child| {
        if child.kind() == "jsx_text" {
            Some(raw(child, text))
        } else if child.kind() == "string" {
            literal(child, text)
        } else {
            None
        }
    });
    attrs
        .chain(labels)
        .chain(click_identifiers(node, text))
        .collect()
}

fn click_identifiers<'a, 'tree>(
    node: Node<'tree>,
    text: &'a str,
) -> impl Iterator<Item = &'a str> + use<'a, 'tree> {
    children(node)
        .into_iter()
        .filter(|attr| {
            attr.kind() == "jsx_attribute"
                && children(*attr)
                    .first()
                    .is_some_and(|name| raw(*name, text) == "onClick")
        })
        .flat_map(descendants)
        .filter(|child| matches!(child.kind(), "identifier" | "property_identifier"))
        .map(|child| raw(child, text))
}

fn is_cancel_action(node: Node<'_>, text: &str) -> bool {
    let actions: Vec<_> = ["action", "name"]
        .into_iter()
        .filter_map(|attr| attribute(node, text, attr))
        .chain(click_identifiers(node, text))
        .collect();
    let cancel = ["cancel", "dismiss"];
    if has_word(&actions, &["delete", "remove"]) {
        return false;
    }
    has_word(&actions, &cancel)
        || ["aria-label", "title"]
            .into_iter()
            .filter_map(|attr| attribute(node, text, attr))
            .chain(label_nodes(node).filter_map(|child| {
                if child.kind() == "jsx_text" {
                    Some(raw(child, text))
                } else {
                    literal(child, text)
                }
            }))
            .any(|label| {
                let first = label
                    .trim_start()
                    .split(|ch: char| !ch.is_alphanumeric())
                    .next();
                first.is_some_and(|word| {
                    cancel
                        .iter()
                        .any(|action| word.eq_ignore_ascii_case(action))
                })
            })
}

fn has_word(values: &[&str], words: &[&str]) -> bool {
    values
        .iter()
        .flat_map(|value| value.split(|ch: char| !ch.is_alphanumeric()))
        .any(|token| {
            words.iter().any(|word| {
                token.eq_ignore_ascii_case(word)
                    || ["on", "handle"].iter().any(|prefix| {
                        token
                            .strip_prefix(prefix)
                            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(word))
                    })
            })
        })
}

fn ancestors(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(node.parent(), |node| node.parent())
}

fn opening(node: Node<'_>) -> Option<Node<'_>> {
    node.child_by_field_name("open_tag")
        .or_else(|| (node.kind() == "jsx_self_closing_element").then_some(node))
}

fn within_component(node: Node<'_>, text: &str, target: &str) -> bool {
    ancestors(node)
        .filter_map(opening)
        .filter_map(|open| tag(open, text))
        .any(|name| component(name, target))
}

fn column_renderer(node: Node<'_>, text: &str) -> bool {
    let key = |node: Node<'_>| {
        let key = node
            .child_by_field_name("key")
            .or_else(|| node.child_by_field_name("name"))?;
        Some(literal(key, text).unwrap_or_else(|| raw(key, text)))
    };
    let mut cell = false;
    let mut returned = false;
    for ancestor in ancestors(node) {
        match ancestor.kind() {
            "pair" | "method_definition"
                if key(ancestor)
                    .is_some_and(|key| matches!(key, "cell" | "Cell" | "renderCell")) =>
            {
                cell = true
            }
            "pair" | "variable_declarator" if cell && key(ancestor) == Some("columns") => {
                return true
            }
            "variable_declarator" | "as_expression" | "satisfies_expression"
                if cell && has_column_type(ancestor, text) =>
            {
                return true
            }
            "return_statement" if cell => returned = true,
            "function_declaration"
            | "function_expression"
            | "generator_function"
            | "generator_function_declaration"
            | "arrow_function"
            | "method_definition"
                if cell =>
            {
                let implicit_return = ancestor.kind() == "arrow_function"
                    && ancestor
                        .child_by_field_name("body")
                        .is_some_and(|body| body.kind() != "statement_block");
                if (returned || implicit_return)
                    && ancestor
                        .child_by_field_name("return_type")
                        .is_some_and(|annotation| contains_column_type(annotation, text))
                {
                    return true;
                }
                returned = false;
            }
            _ => {}
        }
    }
    false
}

fn has_column_type(node: Node<'_>, text: &str) -> bool {
    children(node)
        .into_iter()
        .filter(|child| {
            matches!(
                child.kind(),
                "type_annotation"
                    | "array_type"
                    | "generic_type"
                    | "type_identifier"
                    | "readonly_type"
            )
        })
        .any(|annotation| contains_column_type(annotation, text))
}

fn contains_column_type(annotation: Node<'_>, text: &str) -> bool {
    descendants(annotation)
        .any(|part| part.kind() == "type_identifier" && raw(part, text) == "ColumnDef")
}

fn drawer_footer(node: Node<'_>, text: &str) -> bool {
    ancestors(node).any(|ancestor| {
        if opening(ancestor)
            .and_then(|open| tag(open, text))
            .is_some_and(|name| component(name, "DrawerFooter") || name.ends_with("Drawer.Footer"))
        {
            return true;
        }
        ancestor.kind() == "jsx_attribute"
            && children(ancestor)
                .first()
                .is_some_and(|attr| raw(*attr, text) == "footer")
            && ancestor
                .parent()
                .and_then(|parent| tag(parent, text))
                .is_some_and(|name| component(name, "Drawer"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_handler_and_translation_labels_but_ignores_conditional_icons() {
        let text = r#"
          const columns: ColumnDef<Row>[] = [
            { cell: () => <Button>{ok ? <YesIcon /> : <NoIcon />}</Button> },
            { cell: () => <Button>{ok && <YesIcon />}</Button> },
            { cell: () => <Button>{t('see.details')}</Button> },
          ];
          const view = <><SaveBar/><Button onClick={actions.onCancel} /><Drawer footer={
            <Button>{t('actions.delete')}</Button>
          } /></>;
        "#;
        let source = Source::parse("ui.tsx", text).unwrap();
        let rules = Rules {
            forbid_savebar_with_manual_actions: true,
            forbid_button_in_column_def: true,
            forbid_delete_in_drawer_footer: true,
            ..Rules::default()
        };
        let mut findings = Vec::new();
        inspect(&source, text, &rules, |_, rule, _| {
            findings.push(rule.to_owned())
        });
        assert_eq!(
            findings,
            [
                "button-in-column-def",
                "savebar-manual-actions",
                "delete-in-drawer-footer"
            ]
        );
    }
}
