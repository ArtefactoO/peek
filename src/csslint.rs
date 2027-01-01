use crate::archlint::ArchViolation;
use crate::config::CodemapConfig;
use crate::report::Severity;
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    entry_files: Vec<String>,
    required_layer_order: Vec<String>,
    required_layer_imports: Vec<LayerImport>,
    forbid_data_slot_overrides: bool,
    allow_data_slot_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerImport {
    package: String,
    layer: String,
}

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)/\*.*?(?:\*/|\z)|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\\."#).unwrap()
});
static LAYERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^@layer\s+([\w.-]+(?:\s*,\s*[\w.-]+)*)$").unwrap());
static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)^@import\s+(?:url\(\s*)?(?:"([^"]+)"|'([^']+)')(?:\s*\))?\s+layer\(\s*([\w.-]+)\s*\)(?:\s|$)"#).unwrap()
});
static SLOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\[\s*data-slot\s*(?:\]|(?:[~|^$*])?=)").unwrap());

pub fn check(root: &Path, cfg: &Config, codemap: &CodemapConfig) -> Vec<ArchViolation> {
    let violation = |rule: &str, file: &str, line, detail| ArchViolation {
        severity: Severity::Error,
        rule: rule.into(),
        file: file.into(),
        line,
        detail,
        reason: String::new(),
    };
    let mut issues = Vec::new();
    let mut imports = Vec::new();
    for file in &cfg.entry_files {
        let css = match crate::policy::read_text(root, file) {
            Ok(css) => css,
            Err(err) => {
                issues.push(violation(
                    "css-entry-file",
                    file,
                    1,
                    format!("cannot read CSS entry: {err}"),
                ));
                continue;
            }
        };
        let source = Css::new(&css);
        let (layers, entry_imports) = source.layers_and_imports();
        imports.extend(
            entry_imports
                .into_iter()
                .map(|(package, layer)| (package.to_owned(), layer.to_owned())),
        );
        let mut layers = layers.into_iter();
        if !cfg
            .required_layer_order
            .iter()
            .all(|required| layers.any(|layer| layer == required))
        {
            issues.push(violation(
                "css-layer-order",
                file,
                1,
                format!(
                    "expected first declarations of CSS layers in this order: {}",
                    cfg.required_layer_order.join(", ")
                ),
            ));
        }
    }
    for required in &cfg.required_layer_imports {
        if !imports.iter().any(|(path, layer)| {
            let path = path.split(['?', '#']).next().unwrap_or(path);
            layer == &required.layer
                && (path == required.package
                    || path
                        .strip_suffix(&required.package)
                        .is_some_and(|prefix| prefix.ends_with('/')))
        }) {
            issues.push(violation(
                "css-layer-import",
                cfg.entry_files.first().map_or(".peek.toml", String::as_str),
                1,
                format!(
                    "missing @import for {} in layer({})",
                    required.package, required.layer
                ),
            ));
        }
    }
    if cfg.forbid_data_slot_overrides {
        for file in crate::sources::files(root, &[".".into()]) {
            if crate::sources::extension(&file) != "css"
                || codemap.excludes(&file)
                || cfg
                    .allow_data_slot_files
                    .iter()
                    .any(|allow| crate::gitdiff::repo_path(allow) == file)
            {
                continue;
            }
            let css = match crate::policy::read_text(root, &file) {
                Ok(css) => css,
                Err(err) => {
                    issues.push(violation(
                        "css-source-file",
                        &file,
                        1,
                        format!("cannot read CSS: {err}"),
                    ));
                    continue;
                }
            };
            let source = Css::new(&css);
            for offset in source.slot_overrides() {
                let line = source.line(offset);
                if !source.slot_allowed(&css, line) {
                    issues.push(violation(
                        "css-data-slot-override",
                        &file,
                        line,
                        "data-slot selector overrides a component style".into(),
                    ));
                }
            }
        }
    }
    issues
}

struct Statement {
    range: Range<usize>,
    depth: usize,
    terminator: u8,
}

struct Css {
    uncommented: String,
    code: String,
    statements: Vec<Statement>,
    comments: Vec<Range<usize>>,
    lines: Vec<usize>,
}

impl Css {
    fn new(css: &str) -> Self {
        let mut uncommented = css.as_bytes().to_vec();
        let mut code = uncommented.clone();
        let mut comments = Vec::new();
        for token in TOKENS.find_iter(css) {
            let range = token.range();
            let mask = |byte: &mut u8| {
                if !matches!(*byte, b'\r' | b'\n') {
                    *byte = b' ';
                }
            };
            code[range.clone()].iter_mut().for_each(mask);
            if token.as_str().starts_with("/*") {
                uncommented[range.clone()].iter_mut().for_each(mask);
                comments.push(range);
            }
        }
        let (mut depth, mut parentheses, mut brackets, mut start) = (0_usize, 0_usize, 0_usize, 0);
        let mut statements = Vec::new();
        for (index, byte) in code.iter().copied().enumerate() {
            match byte {
                b'(' => parentheses += 1,
                b')' => parentheses = parentheses.saturating_sub(1),
                b'[' => brackets += 1,
                b']' => brackets = brackets.saturating_sub(1),
                b'{' | b'}' | b';' if parentheses == 0 && brackets == 0 => {
                    statements.push(Statement {
                        range: start..index,
                        depth,
                        terminator: byte,
                    });
                    start = index + 1;
                    if byte == b'{' {
                        depth += 1;
                    } else if byte == b'}' {
                        depth = depth.saturating_sub(1);
                    }
                }
                _ => {}
            }
        }
        Self {
            uncommented: String::from_utf8(uncommented).unwrap(),
            code: String::from_utf8(code).unwrap(),
            statements,
            comments,
            lines: crate::sources::line_starts(css),
        }
    }

    fn line(&self, byte: usize) -> usize {
        self.lines.partition_point(|start| *start <= byte)
    }

    fn layers_and_imports(&self) -> (Vec<&str>, Vec<(&str, &str)>) {
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        let mut imports = Vec::new();
        let mut accept_imports = true;
        let mut declare_layer = |layer| {
            if seen.insert(layer) {
                order.push(layer);
            }
        };
        for statement in self
            .statements
            .iter()
            .filter(|statement| statement.depth == 0)
        {
            let code = self.uncommented[statement.range.clone()].trim();
            let at_rule = code.split_whitespace().next().unwrap_or("");
            if statement.terminator == b';' {
                if let Some(parts) = LAYERS.captures(code) {
                    for layer in parts.get(1).unwrap().as_str().split(',').map(str::trim) {
                        declare_layer(layer);
                    }
                    continue;
                }
                if at_rule.eq_ignore_ascii_case("@import") {
                    if accept_imports {
                        if let Some(parts) = IMPORT.captures(code) {
                            let package = parts.get(1).or_else(|| parts.get(2)).unwrap().as_str();
                            let layer = parts.get(3).unwrap().as_str();
                            declare_layer(layer);
                            imports.push((package, layer));
                        }
                    }
                    continue;
                }
                if at_rule.eq_ignore_ascii_case("@charset") {
                    continue;
                }
            }
            if statement.terminator == b'{' {
                if let Some(layer) = LAYERS.captures(code).and_then(|parts| parts.get(1)) {
                    if !layer.as_str().contains(',') {
                        declare_layer(layer.as_str());
                    }
                }
            }
            if !code.is_empty() || statement.terminator == b'{' {
                accept_imports = false;
            }
        }
        (order, imports)
    }

    fn slot_allowed(&self, css: &str, line: usize) -> bool {
        self.comments.iter().any(|comment| {
            self.line(comment.start) <= line
                && self.line(comment.end.saturating_sub(1)) + 1 >= line
                && crate::sources::policy_comment(&css[comment.clone()], "ui-slot-ok:")
        })
    }

    fn slot_overrides(&self) -> impl Iterator<Item = usize> + '_ {
        self.statements
            .iter()
            .filter(|statement| {
                statement.terminator == b'{'
                    && !self.code[statement.range.clone()]
                        .trim_start()
                        .starts_with('@')
            })
            .flat_map(|statement| {
                SLOT.find_iter(&self.code[statement.range.clone()])
                    .map(|hit| statement.range.start + hit.start())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_only_real_comments_and_supports_nested_selectors() {
        let css = r#"
            @supports selector([data-slot=x]) {
                .notice { content: '/* ui-slot-ok: string */'; }
                :is([data-slot=x]), [title="[data-slot=x]"] {}
                /* ui-slot-ok: needed */
                [data-slot|='name'] {}
            }
        "#;
        let source = Css::new(css);
        let offsets: Vec<_> = source.slot_overrides().collect();
        assert_eq!(offsets.len(), 2);
        assert!(!source.slot_allowed(css, source.line(offsets[0])));
        assert!(source.slot_allowed(css, source.line(offsets[1])));
    }
}
