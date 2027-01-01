use super::{ancestors, attribute_with, literal, raw, static_template, tag};
use crate::report::{fingerprint, FindingId, ReportIssue};
use crate::seclint::redact;
use crate::sources::{children, unparenthesized};
use std::borrow::Cow;
use std::collections::BTreeMap;
use tree_sitter::Node;

pub(super) const RULE: &str = "forbid-raw-elements";

pub(super) fn for_element(file: &str, node: Node<'_>, text: &str) -> FindingId {
    let context: Vec<_> = ancestors(node)
        .filter_map(|ancestor| {
            let field = match ancestor.kind() {
                "pair" => "key",
                "class"
                | "class_declaration"
                | "function_declaration"
                | "function_expression"
                | "generator_function"
                | "generator_function_declaration"
                | "method_definition"
                | "public_field_definition"
                | "variable_declarator" => "name",
                _ => return None,
            };
            let name = ancestor.child_by_field_name(field)?;
            let name = match name.kind() {
                "identifier"
                | "property_identifier"
                | "private_property_identifier"
                | "type_identifier" => raw(name, text),
                "string" => literal(name, text)?,
                _ => return None,
            };
            Some((ancestor.kind(), redact(name)))
        })
        .collect();
    let address: Vec<_> = [
        "id",
        "name",
        "key",
        "data-testid",
        "data-test",
        "data-qa",
        "data-slot",
        "data-tour",
    ]
    .into_iter()
    .filter_map(|key| {
        let value = if key == "key" {
            let value = attribute_with(node, text, key, literal_key)?;
            Cow::Owned(redact(&value).into_owned())
        } else {
            redact(attribute_with(node, text, key, literal)?)
        };
        Some((key, value))
    })
    .collect();
    let key = serde_json::to_string(&("ui-policy", RULE, file, context, tag(node, text), address))
        .expect("identity consists of strings");
    FindingId {
        id: format!("ui1-{}", fingerprint(&key)),
        ambiguous: false,
    }
}

fn literal_key<'a>(value: Node<'_>, text: &'a str) -> Option<Cow<'a, str>> {
    if let Some(string) = literal(value, text) {
        return Some(Cow::Borrowed(string));
    }
    if value.kind() != "jsx_expression" || value.has_error() {
        return None;
    }
    let parts = children(value);
    let [expression] = parts.as_slice() else {
        return None;
    };
    let expression = unparenthesized(*expression);
    match expression.kind() {
        "number" => Some(Cow::Borrowed(raw(expression, text))),
        "unary_expression" => {
            let sign = expression.child_by_field_name("operator")?;
            let number = expression.child_by_field_name("argument")?;
            (matches!(sign.kind(), "+" | "-") && number.kind() == "number")
                .then(|| Cow::Owned(format!("{}{}", raw(sign, text), raw(number, text))))
        }
        _ => static_template(expression, text).map(Cow::Borrowed),
    }
}

pub(super) fn mark_repeats(issues: &mut [ReportIssue]) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for identity in issues
        .iter_mut()
        .filter_map(|issue| issue.identity.as_mut())
    {
        groups
            .entry(identity.id.clone())
            .or_default()
            .push(identity);
    }
    for group in groups.into_values().filter(|group| group.len() > 1) {
        // Occurrence suffixes are unique within this report, with no cross-report pairing.
        for (index, identity) in group.into_iter().enumerate() {
            identity.id.push_str(&format!("-{}", index + 1));
            identity.ambiguous = true;
        }
    }
}
