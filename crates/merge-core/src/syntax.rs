//! Template tag parsing, AST construction, example synthesis, and strict render-time validation.
//!
//! Supported template subset:
//! - Scalar value paths: `{{field}}`, `{{nested.field}}`
//! - Conditionals: `{% if path %}`, `{% elif path %}`, `{% else %}`, `{% endif %}`
//! - Loops: `{% for alias in path %}`, `{% endfor %}` (paragraph or table-row loops)
//! - Standalone signing targets in `word/document.xml` outside loops and text boxes:
//!   `{% signature role [width=N] [height=N] %}`, `{% date role ... %}`,
//!   `{% name role ... %}`, `{% initials role ... %}`
//!
//! Failure scenarios guarded here:
//! - Incomplete or nested delimiters (`{{`, `{%`)
//! - Unsupported expressions (filters, arithmetic, comparisons, unknown directives)
//! - Unclosed, mismatched, or overly deep (`> 8`) control blocks; duplicate loop aliases
//! - Cross-part control blocks (opening in one XML part, closing in another)
//! - Schema type conflicts (same path used as both scalar and boolean/list/object)
//! - Direct use of a loop alias without a named property (`{{row}}`)
//! - Signing targets outside `word/document.xml`, inline with text, inside loops, or in text boxes
//! - Signing target dimensions outside `35..=480` pt width or `15..=100` pt height
//! - Non-object render data, missing required values, wrong JSON types, empty/whitespace scalars
//! - Reserved markup (`{{`, `{%`) or disallowed control chars in values, newlines in text-box values
//! - Excessive expansion (> 1,000 loop rows, > 15,000 evaluated nodes, > 8,192 char values)

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::Target;
use crate::error::Error;
use crate::limits::{
    MAX_EXPANDED_NODES, MAX_LOOP_ROWS, MAX_NESTING_DEPTH, MAX_TARGET_HEIGHT_PT,
    MAX_TARGET_WIDTH_PT, MAX_TARGETS, MAX_VALUE_CHARS, MIN_TARGET_HEIGHT_PT, MIN_TARGET_WIDTH_PT,
};
use crate::package::TaggedParagraph;

/// Compiled AST, synthesized example JSON, and signing target metadata.
#[derive(Debug, Clone)]
pub(crate) struct CompiledPlan {
    pub part_nodes: Vec<Vec<Node>>,
    pub example: Value,
    pub targets: Vec<TargetSpec>,
    pub target_by_key: HashMap<[u8; 12], usize>,
    pub has_textbox_tags: bool,
}

/// Internal specification of a declared signing target.
#[derive(Debug, Clone)]
pub(crate) struct TargetSpec {
    pub key: [u8; 12],
    pub role: String,
    pub kind: TargetKind,
    pub width_pt: u16,
    pub height_pt: u16,
    pub para_range: Range<usize>,
    pub ppr_range: Option<Range<usize>>,
    pub spacing_range: Option<Range<usize>>,
    pub w_prefix: String,
}

impl TargetSpec {
    pub(crate) fn to_public(&self) -> Target {
        Target {
            role: self.role.clone(),
            kind: self.kind.as_upper().to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetKind {
    Signature,
    Date,
    Name,
    Initials,
}

impl TargetKind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "signature" => Some(Self::Signature),
            "date" => Some(Self::Date),
            "name" => Some(Self::Name),
            "initials" => Some(Self::Initials),
            _ => None,
        }
    }

    pub(crate) fn as_upper(self) -> &'static str {
        match self {
            Self::Signature => "SIGNATURE",
            Self::Date => "DATE",
            Self::Name => "NAME",
            Self::Initials => "INITIALS",
        }
    }

    fn default_size_pt(self) -> (u16, u16) {
        match self {
            Self::Signature => (196, 40),
            Self::Date => (116, 21),
            Self::Initials => (64, 25),
            Self::Name => (190, 22),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Value {
        path: String,
        in_textbox: bool,
    },
    Target {
        key: [u8; 12],
    },
    If {
        branches: Vec<(Option<String>, Vec<Node>)>,
    },
    For {
        path: String,
        alias: String,
        body: Vec<Node>,
    },
}

/// Active targets and resolved text-box values produced by validating render `data`.
#[derive(Debug)]
pub(crate) struct EvaluatedRender {
    pub active_targets: HashMap<[u8; 12], usize>,
    pub textbox_values: HashMap<String, String>,
}

#[derive(Debug)]
enum Token {
    Value(String),
    If(String),
    Elif(String),
    Else,
    EndIf,
    For {
        alias: String,
        path: String,
    },
    EndFor,
    Target {
        kind: TargetKind,
        role: String,
        width_pt: u16,
        height_pt: u16,
    },
}

/// Schema tree used to detect field type conflicts and build `Template::example()`.
#[derive(Debug, Clone)]
enum SchemaNode {
    Scalar,
    Bool,
    Object(BTreeMap<String, SchemaNode>),
    List(Box<SchemaNode>),
}

impl SchemaNode {
    fn to_example_json(&self) -> Value {
        match self {
            Self::Scalar => Value::String("Example".to_owned()),
            Self::Bool => Value::Bool(true),
            Self::Object(map) => {
                let mut out = Map::new();
                for (k, v) in map {
                    out.insert(k.clone(), v.to_example_json());
                }
                Value::Object(out)
            }
            Self::List(item) => Value::Array(vec![item.to_example_json()]),
        }
    }
}

/// Maps a loop alias to the sequence of path segments from root to its list-item schema node.
/// Each segment is either a map key (`PathStep::Key`) or descending into a list's item (`PathStep::ListItem`).
#[derive(Debug, Clone)]
enum PathStep {
    Key(String),
    ListItem,
}

enum OpenFrame {
    If {
        parent_nodes: Vec<Node>,
        branches: Vec<(Option<String>, Vec<Node>)>,
        current_cond: Option<String>,
        saw_else: bool,
    },
    For {
        parent_nodes: Vec<Node>,
        path: String,
        alias: String,
    },
}

pub(crate) fn compile_plan(
    source_hash_hex: &str,
    paragraphs: &[TaggedParagraph],
) -> Result<CompiledPlan, Error> {
    let mut schema = SchemaNode::Object(BTreeMap::new());
    let mut targets: Vec<TargetSpec> = Vec::new();
    let mut target_by_key: HashMap<[u8; 12], usize> = HashMap::new();
    let mut has_textbox_tags = false;

    // Group paragraphs by part while preserving order so block stacks never cross parts.
    let mut grouped: Vec<(&str, Vec<&TaggedParagraph>)> = Vec::new();
    for para in paragraphs {
        if let Some((last_part, list)) = grouped.last_mut()
            && *last_part == para.part.as_str()
        {
            list.push(para);
        } else {
            grouped.push((para.part.as_str(), vec![para]));
        }
    }

    let mut part_nodes = Vec::with_capacity(grouped.len());

    for (part_name, part_paras) in grouped {
        let mut frame: Vec<Node> = Vec::new();
        let mut stack: Vec<OpenFrame> = Vec::new();
        let mut scopes: HashMap<String, Vec<PathStep>> = HashMap::new();

        for para in part_paras {
            let tokens = tokenize_paragraph(para, part_name)?;
            let mut control_count_in_para = 0usize;

            for token in tokens {
                if stack.len() > MAX_NESTING_DEPTH {
                    return Err(Error::invalid_template(
                        "Template control blocks are nested too deeply.",
                    ));
                }

                match token {
                    Token::Value(path) => {
                        if para.in_textbox {
                            if !scopes.is_empty() {
                                return Err(Error::invalid_template(
                                    "Floating text boxes cannot be placed inside loops.",
                                ));
                            }
                            has_textbox_tags = true;
                        }
                        declare_schema(&mut schema, &scopes, &path, SchemaLeaf::Scalar)?;
                        frame.push(Node::Value {
                            path,
                            in_textbox: para.in_textbox,
                        });
                    }
                    Token::Target {
                        kind,
                        role,
                        width_pt,
                        height_pt,
                    } => {
                        if !scopes.is_empty() {
                            return Err(Error::invalid_template(
                                "Signing targets cannot be placed inside loops.",
                            ));
                        }
                        if targets.len() >= MAX_TARGETS {
                            return Err(Error::invalid_template(
                                "Template exceeds the maximum number of signing targets.",
                            ));
                        }
                        let idx = targets.len();
                        let key = derive_target_key(source_hash_hex, idx);
                        target_by_key.insert(key, idx);
                        targets.push(TargetSpec {
                            key,
                            role,
                            kind,
                            width_pt,
                            height_pt,
                            para_range: para.para_range.clone(),
                            ppr_range: para.ppr_range.clone(),
                            spacing_range: para.spacing_range.clone(),
                            w_prefix: para.w_prefix.clone(),
                        });
                        frame.push(Node::Target { key });
                    }
                    Token::If(path) => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        declare_schema(&mut schema, &scopes, &path, SchemaLeaf::Bool)?;
                        let parent_nodes = std::mem::take(&mut frame);
                        stack.push(OpenFrame::If {
                            parent_nodes,
                            branches: Vec::new(),
                            current_cond: Some(path),
                            saw_else: false,
                        });
                    }
                    Token::Elif(path) => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        let Some(OpenFrame::If {
                            branches,
                            current_cond,
                            saw_else,
                            ..
                        }) = stack.last_mut()
                        else {
                            return Err(Error::invalid_template("Unexpected {% elif %}."));
                        };
                        if *saw_else {
                            return Err(Error::invalid_template(
                                "Unexpected {% elif %} after {% else %}.",
                            ));
                        }
                        declare_schema(&mut schema, &scopes, &path, SchemaLeaf::Bool)?;
                        let prev_body = std::mem::take(&mut frame);
                        let prev_cond = current_cond.take();
                        branches.push((prev_cond, prev_body));
                        *current_cond = Some(path);
                    }
                    Token::Else => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        let Some(OpenFrame::If {
                            branches,
                            current_cond,
                            saw_else,
                            ..
                        }) = stack.last_mut()
                        else {
                            return Err(Error::invalid_template("Unexpected {% else %}."));
                        };
                        if *saw_else {
                            return Err(Error::invalid_template(
                                "Duplicate {% else %} in the same conditional block.",
                            ));
                        }
                        let prev_body = std::mem::take(&mut frame);
                        let prev_cond = current_cond.take();
                        branches.push((prev_cond, prev_body));
                        *saw_else = true;
                    }
                    Token::EndIf => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        let Some(OpenFrame::If {
                            mut parent_nodes,
                            mut branches,
                            current_cond,
                            ..
                        }) = stack.pop()
                        else {
                            return Err(Error::invalid_template("Unexpected {% endif %}."));
                        };
                        let last_body = std::mem::take(&mut frame);
                        branches.push((current_cond, last_body));
                        parent_nodes.push(Node::If { branches });
                        frame = parent_nodes;
                    }
                    Token::For { alias, path } => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        if scopes.contains_key(&alias) {
                            return Err(Error::invalid_template(format!(
                                "Loop variable '{alias}' is already in use by an outer loop."
                            )));
                        }
                        let item_steps =
                            declare_schema(&mut schema, &scopes, &path, SchemaLeaf::List)?;
                        scopes.insert(alias.clone(), item_steps);
                        let parent_nodes = std::mem::take(&mut frame);
                        stack.push(OpenFrame::For {
                            parent_nodes,
                            path,
                            alias,
                        });
                    }
                    Token::EndFor => {
                        control_count_in_para += 1;
                        if control_count_in_para > 1 {
                            return Err(Error::invalid_template(
                                "Place each control directive on its own paragraph.",
                            ));
                        }
                        let Some(OpenFrame::For {
                            mut parent_nodes,
                            path,
                            alias,
                        }) = stack.pop()
                        else {
                            return Err(Error::invalid_template("Unexpected {% endfor %}."));
                        };
                        scopes.remove(&alias);
                        let body = std::mem::take(&mut frame);
                        parent_nodes.push(Node::For { path, alias, body });
                        frame = parent_nodes;
                    }
                }
            }
        }

        if let Some(unclosed) = stack.last() {
            let expected = match unclosed {
                OpenFrame::If { .. } => "endif",
                OpenFrame::For { .. } => "endfor",
            };
            return Err(Error::invalid_template(format!(
                "Missing {{% {expected} %}}."
            )));
        }

        part_nodes.push(frame);
    }

    let example = schema.to_example_json();

    Ok(CompiledPlan {
        part_nodes,
        example,
        targets,
        target_by_key,
        has_textbox_tags,
    })
}

#[derive(Clone, Copy)]
enum SchemaLeaf {
    Scalar,
    Bool,
    List,
}

fn declare_schema(
    root: &mut SchemaNode,
    scopes: &HashMap<String, Vec<PathStep>>,
    path: &str,
    leaf: SchemaLeaf,
) -> Result<Vec<PathStep>, Error> {
    let segments: Vec<&str> = path.split('.').collect();
    let Some((&first, tail)) = segments.split_first() else {
        return Err(Error::invalid_template("Empty field path."));
    };

    let mut full_steps: Vec<PathStep> = if let Some(prefix) = scopes.get(first) {
        if tail.is_empty() {
            return Err(Error::invalid_template(
                "Loop values need named properties, for example {{row.name}}.",
            ));
        }
        let mut steps = prefix.clone();
        steps.extend(tail.iter().map(|s| PathStep::Key((*s).to_owned())));
        steps
    } else {
        segments
            .iter()
            .map(|s| PathStep::Key((*s).to_owned()))
            .collect()
    };

    let Some(PathStep::Key(last_key)) = full_steps.pop() else {
        return Err(Error::invalid_template("Invalid field path."));
    };

    let mut current = root;
    for step in &full_steps {
        match step {
            PathStep::Key(k) => {
                let SchemaNode::Object(map) = current else {
                    return Err(Error::invalid_template(format!(
                        "Field '{path}' has conflicting types."
                    )));
                };
                current = map
                    .entry(k.clone())
                    .or_insert_with(|| SchemaNode::Object(BTreeMap::new()));
            }
            PathStep::ListItem => {
                let SchemaNode::List(item) = current else {
                    return Err(Error::invalid_template(format!(
                        "Field '{path}' has conflicting types."
                    )));
                };
                current = item.as_mut();
            }
        }
    }

    let SchemaNode::Object(map) = current else {
        return Err(Error::invalid_template(format!(
            "Field '{path}' has conflicting types."
        )));
    };

    match map.get(&last_key) {
        Some(existing) => {
            let matches = matches!(
                (existing, leaf),
                (SchemaNode::Scalar, SchemaLeaf::Scalar)
                    | (SchemaNode::Bool, SchemaLeaf::Bool)
                    | (SchemaNode::List(_), SchemaLeaf::List)
            );
            if !matches {
                return Err(Error::invalid_template(format!(
                    "Field '{path}' has conflicting types."
                )));
            }
        }
        None => {
            let node = match leaf {
                SchemaLeaf::Scalar => SchemaNode::Scalar,
                SchemaLeaf::Bool => SchemaNode::Bool,
                SchemaLeaf::List => SchemaNode::List(Box::new(SchemaNode::Object(BTreeMap::new()))),
            };
            map.insert(last_key.clone(), node);
        }
    }

    full_steps.push(PathStep::Key(last_key));
    if matches!(leaf, SchemaLeaf::List) {
        full_steps.push(PathStep::ListItem);
    }
    Ok(full_steps)
}

fn tokenize_paragraph(para: &TaggedParagraph, part_name: &str) -> Result<Vec<Token>, Error> {
    let text = para.text.as_str();
    let trimmed = text.trim();
    let mut tokens = Vec::new();
    let mut pos = 0usize;

    while pos < text.len() {
        let rest = &text[pos..];
        let next_var = rest.find("{{");
        let next_ctrl = rest.find("{%");

        let (start_rel, is_var) = match (next_var, next_ctrl) {
            (Some(v), Some(c)) => {
                if v < c {
                    (v, true)
                } else {
                    (c, false)
                }
            }
            (Some(v), None) => (v, true),
            (None, Some(c)) => (c, false),
            (None, None) => break,
        };

        let tag_start = pos + start_rel;
        let inner_start = tag_start + 2;
        let close_delim = if is_var { "}}" } else { "%}" };

        let Some(close_rel) = text[inner_start..].find(close_delim) else {
            return Err(Error::invalid_template(format!(
                "Incomplete template tag in {part_name}."
            )));
        };

        let inner = &text[inner_start..inner_start + close_rel];
        let tag_end = inner_start + close_rel + 2;

        if inner.contains("{{")
            || inner.contains("{%")
            || inner.contains("}}")
            || inner.contains("%}")
        {
            return Err(Error::invalid_template(format!(
                "Nested or malformed template tag in {part_name}."
            )));
        }

        if is_var {
            let path = inner.trim();
            if !is_valid_path(path) {
                return Err(Error::invalid_template(
                    "Unsupported tag construct. Use a plain or dotted field path such as {{investor.name}}.",
                ));
            }
            tokens.push(Token::Value(path.to_owned()));
        } else {
            if para.in_textbox {
                return Err(Error::invalid_template(
                    "Floating text boxes support simple scalar {{field}} tags only.",
                ));
            }
            let full_match = &text[tag_start..tag_end];
            let token = parse_directive(inner, part_name, full_match == trimmed)?;
            tokens.push(token);
        }

        pos = tag_end;
    }

    Ok(tokens)
}

fn parse_directive(inner: &str, part_name: &str, is_standalone: bool) -> Result<Token, Error> {
    let words: Vec<&str> = inner.split_whitespace().collect();
    if words.is_empty() {
        return Err(Error::invalid_template("Empty template directive."));
    }

    match words.as_slice() {
        ["if", path] if is_valid_path(path) => Ok(Token::If((*path).to_owned())),
        ["elif", path] if is_valid_path(path) => Ok(Token::Elif((*path).to_owned())),
        ["else"] => Ok(Token::Else),
        ["endif"] => Ok(Token::EndIf),
        ["for", alias, "in", path] if is_valid_ident(alias) && is_valid_path(path) => {
            Ok(Token::For {
                alias: (*alias).to_owned(),
                path: (*path).to_owned(),
            })
        }
        ["endfor"] => Ok(Token::EndFor),
        [kind_str, role, rest @ ..] if TargetKind::parse(kind_str).is_some() => {
            if part_name != "word/document.xml" || !is_standalone {
                return Err(Error::invalid_template(
                    "Each signing directive must occupy its own body paragraph or table cell.",
                ));
            }
            if !is_valid_ident(role) {
                return Err(Error::invalid_template(
                    "Signing role names must use letters, digits, and underscores.",
                ));
            }
            let kind = TargetKind::parse(kind_str).unwrap_or(TargetKind::Signature);
            let (default_w, default_h) = kind.default_size_pt();
            let mut width_opt: Option<u16> = None;
            let mut height_opt: Option<u16> = None;

            for opt in rest {
                if let Some(val) = opt.strip_prefix("width=") {
                    if width_opt.is_some() {
                        return Err(Error::invalid_template(
                            "Duplicate width option on signing directive.",
                        ));
                    }
                    width_opt = Some(parse_target_dim(val, "width")?);
                } else if let Some(val) = opt.strip_prefix("height=") {
                    if height_opt.is_some() {
                        return Err(Error::invalid_template(
                            "Duplicate height option on signing directive.",
                        ));
                    }
                    height_opt = Some(parse_target_dim(val, "height")?);
                } else {
                    return Err(Error::invalid_template(
                        "Unsupported option on signing directive.",
                    ));
                }
            }

            let width_pt = width_opt.unwrap_or(default_w);
            let height_pt = height_opt.unwrap_or(default_h);
            if !(MIN_TARGET_WIDTH_PT..=MAX_TARGET_WIDTH_PT).contains(&width_pt)
                || !(MIN_TARGET_HEIGHT_PT..=MAX_TARGET_HEIGHT_PT).contains(&height_pt)
            {
                return Err(Error::invalid_template(
                    "Signing target dimensions must be 35-480 pt wide and 15-100 pt high.",
                ));
            }

            Ok(Token::Target {
                kind,
                role: (*role).to_owned(),
                width_pt,
                height_pt,
            })
        }
        _ => {
            let preview: String = words.join(" ").chars().take(60).collect();
            Err(Error::invalid_template(format!(
                "Unsupported template directive '{preview}'."
            )))
        }
    }
}

fn parse_target_dim(raw: &str, label: &str) -> Result<u16, Error> {
    if raw.is_empty() || raw.len() > 3 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::invalid_template(format!(
            "Invalid {label} value on signing directive."
        )));
    }
    raw.parse::<u16>().map_err(|_| {
        Error::invalid_template(format!("Invalid {label} value on signing directive."))
    })
}

pub(crate) fn is_valid_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn is_valid_path(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(is_valid_ident)
}

fn derive_target_key(source_hash_hex: &str, index: usize) -> [u8; 12] {
    let mut hasher = Sha256::new();
    hasher.update(source_hash_hex.as_bytes());
    hasher.update(b":");
    hasher.update(index.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 12];
    key.copy_from_slice(&digest[..12]);
    key
}

/// Validates render `data` against the compiled AST, enforces expansion limits,
/// collects active signing targets, and resolves floating text-box scalar values.
pub(crate) fn evaluate_plan(plan: &CompiledPlan, data: &Value) -> Result<EvaluatedRender, Error> {
    let Some(root_obj) = data.as_object() else {
        return Err(Error::invalid_data("Merge data must be a JSON object."));
    };

    let mut remaining = MAX_EXPANDED_NODES;
    let mut active_targets = HashMap::new();
    let mut textbox_values = HashMap::new();
    let mut loop_bindings: Vec<(&str, &Map<String, Value>)> = Vec::new();

    for nodes in &plan.part_nodes {
        walk_nodes(
            nodes,
            root_obj,
            &mut loop_bindings,
            plan,
            &mut remaining,
            &mut active_targets,
            &mut textbox_values,
        )?;
    }

    Ok(EvaluatedRender {
        active_targets,
        textbox_values,
    })
}

fn walk_nodes<'a>(
    nodes: &'a [Node],
    root: &'a Map<String, Value>,
    loop_bindings: &mut Vec<(&'a str, &'a Map<String, Value>)>,
    plan: &CompiledPlan,
    remaining: &mut usize,
    active_targets: &mut HashMap<[u8; 12], usize>,
    textbox_values: &mut HashMap<String, String>,
) -> Result<(), Error> {
    for node in nodes {
        if *remaining == 0 {
            return Err(Error::invalid_data(
                "Template expansion exceeded the maximum field limit.",
            ));
        }
        *remaining -= 1;

        match node {
            Node::Value { path, in_textbox } => {
                let value = resolve_path(path, root, loop_bindings)?;
                let formatted = validate_scalar_value(path, value, *in_textbox)?;
                if *in_textbox {
                    textbox_values.insert(path.clone(), formatted);
                }
            }
            Node::Target { key } => {
                if let Some(&idx) = plan.target_by_key.get(key) {
                    active_targets.insert(*key, idx);
                }
            }
            Node::If { branches } => {
                for (cond, body) in branches {
                    let take = match cond {
                        Some(path) => {
                            let val = resolve_path(path, root, loop_bindings)?;
                            val.as_bool().ok_or_else(|| {
                                Error::invalid_data(format!(
                                    "Field '{path}' must be true or false."
                                ))
                            })?
                        }
                        None => true,
                    };
                    if take {
                        walk_nodes(
                            body,
                            root,
                            loop_bindings,
                            plan,
                            remaining,
                            active_targets,
                            textbox_values,
                        )?;
                        break;
                    }
                }
            }
            Node::For { path, alias, body } => {
                let val = resolve_path(path, root, loop_bindings)?;
                let Some(rows) = val.as_array() else {
                    return Err(Error::invalid_data(format!(
                        "Field '{path}' must be a JSON array."
                    )));
                };
                if rows.len() > MAX_LOOP_ROWS {
                    return Err(Error::invalid_data(format!(
                        "Field '{path}' exceeds the maximum of {MAX_LOOP_ROWS} entries."
                    )));
                }
                for row in rows {
                    let Some(row_obj) = row.as_object() else {
                        return Err(Error::invalid_data(format!(
                            "Field '{path}' must contain JSON objects."
                        )));
                    };
                    loop_bindings.push((alias.as_str(), row_obj));
                    let res = walk_nodes(
                        body,
                        root,
                        loop_bindings,
                        plan,
                        remaining,
                        active_targets,
                        textbox_values,
                    );
                    loop_bindings.pop();
                    res?;
                }
            }
        }
    }
    Ok(())
}

fn resolve_path<'a>(
    path: &str,
    root: &'a Map<String, Value>,
    loop_bindings: &[(&str, &'a Map<String, Value>)],
) -> Result<&'a Value, Error> {
    let mut parts = path.split('.');
    let Some(first) = parts.next() else {
        return Err(Error::invalid_data(format!(
            "Missing required value '{path}'."
        )));
    };

    // Check active loop scopes from innermost to outermost first.
    let mut current_obj: Option<&Map<String, Value>> = None;
    for &(alias, obj) in loop_bindings.iter().rev() {
        if alias == first {
            current_obj = Some(obj);
            break;
        }
    }

    let mut current: &Value = if let Some(scoped_obj) = current_obj {
        let Some(next_key) = parts.next() else {
            return Err(Error::invalid_data(format!(
                "Loop variable '{path}' must reference a property."
            )));
        };
        scoped_obj
            .get(next_key)
            .filter(|v| !v.is_null())
            .ok_or_else(|| Error::invalid_data(format!("Missing required value '{path}'.")))?
    } else {
        root.get(first)
            .filter(|v| !v.is_null())
            .ok_or_else(|| Error::invalid_data(format!("Missing required value '{path}'.")))?
    };

    for seg in parts {
        let Some(obj) = current.as_object() else {
            return Err(Error::invalid_data(format!(
                "Missing required value '{path}'."
            )));
        };
        current = obj
            .get(seg)
            .filter(|v| !v.is_null())
            .ok_or_else(|| Error::invalid_data(format!("Missing required value '{path}'.")))?;
    }

    Ok(current)
}

fn validate_scalar_value(path: &str, value: &Value, single_line: bool) -> Result<String, Error> {
    let formatted = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => {
            return Err(Error::invalid_data(format!(
                "Field '{path}' requires a nonempty string or number."
            )));
        }
    };

    if formatted.trim().is_empty() {
        return Err(Error::invalid_data(format!(
            "Field '{path}' requires a nonempty string or number."
        )));
    }
    if formatted.chars().count() > MAX_VALUE_CHARS {
        return Err(Error::invalid_data(format!(
            "Field '{path}' exceeds the maximum length of {MAX_VALUE_CHARS} characters."
        )));
    }
    if formatted.contains("{{") || formatted.contains("{%") {
        return Err(Error::invalid_data(format!(
            "Field '{path}' cannot contain reserved template delimiters."
        )));
    }
    if formatted.bytes().any(|b| {
        matches!(b, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F)
            || (single_line && matches!(b, b'\n' | b'\r'))
    }) {
        return Err(Error::invalid_data(format!(
            "Field '{path}' contains disallowed control characters."
        )));
    }

    Ok(formatted)
}
