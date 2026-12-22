use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};

use super::grammar::{
    ConditionUse, NODE_OPS, OPS, Op, Path, RequestField, Source, Step, Transform, holds_child_path,
    holds_unknown_op, list_levels, read_level_test,
};
use crate::sanitize::sanitize;

/// The authoring rules nest a condition no deeper than this.
const MAX_AUTHORING_DEPTH: usize = 32;

/// Besides the nodes, whose child decides on the value or each item, ops that can hold for any kind.
const SET_OPS: [&str; 3] = ["is_set", "existing", "not_existing"];

/// Something wrong with a condition, and who refuses it for that.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConditionProblem {
    /// Where in the condition, from its root; empty for the whole condition.
    pub location: Vec<LocationSegment>,
    pub code: ProblemCode,
    pub scope: ProblemScope,
    /// The operand shape the op takes, for `ProblemCode::OperandShape` only.
    pub expected_shape: Option<OperandShape>,
    pub message: String,
}

/// One step into a condition: an object's key, or a list's index.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum LocationSegment {
    Key(String),
    Index(usize),
}

impl From<&str> for LocationSegment {
    fn from(key: &str) -> Self {
        Self::Key(key.to_string())
    }
}

impl From<usize> for LocationSegment {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// A location from keys and indexes: `loc!["value", 1]`.
#[macro_export]
macro_rules! loc {
    ($($segment:expr),* $(,)?) => {
        vec![$($crate::condition::LocationSegment::from($segment)),*]
    };
}

/// The checks' refusal codes, plus `Unreadable`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    NotAnObject,
    UnknownSource,
    UnknownOp,
    OperandShape,
    UnknownPath,
    OpNotForPath,
    TooDeep,
    /// Not JSON serde_json can hold: a number past a double, deep nesting, a lone surrogate.
    Unreadable,
}

/// `Enforcement`: no reader can use it, reading the condition as `Invalid` or compiling it so.
/// `Authoring`: only the writer does, since a reader may be on another version.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemScope {
    Enforcement,
    Authoring,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperandShape {
    Number,
    List,
    /// A string or a number.
    Scalar,
    String,
}

/// What a path holds, which decides the ops that can hold for it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    String,
    Number,
    Bool,
    List,
    /// A string, or a list of strings for a header sent with several values.
    Header,
    Object,
    /// A body's value, which can be any.
    Any,
}

/// The claims a ticket carries, which rules read: nested objects whose leaves are kinds.
#[derive(Debug)]
pub struct TicketClaimsSchema(BTreeMap<String, SchemaNode>);

#[derive(Debug)]
enum SchemaNode {
    Leaf(Kind),
    Branch(BTreeMap<String, SchemaNode>),
}

impl TicketClaimsSchema {
    /// From an object whose leaves are `"string"`, `"number"`, `"bool"` or `"list"`.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Value::Object(fields) = value else {
            return Err("a ticket claims schema is an object".to_string());
        };
        read_branch(fields).map(Self)
    }

    /// `None` where the schema has nothing at `keys`.
    fn get_kind(&self, keys: &[&str]) -> Option<Kind> {
        let mut nodes = &self.0;
        let mut kind = Kind::Object;
        for (i, key) in keys.iter().enumerate() {
            match nodes.get(*key)? {
                SchemaNode::Branch(next) => nodes = next,
                SchemaNode::Leaf(leaf) if i == keys.len() - 1 => kind = *leaf,
                SchemaNode::Leaf(_) => return None,
            }
        }
        Some(kind)
    }
}

fn read_branch(fields: &Map<String, Value>) -> Result<BTreeMap<String, SchemaNode>, String> {
    fields
        .iter()
        .map(|(key, value)| Ok((key.clone(), read_node(value)?)))
        .collect()
}

fn read_node(value: &Value) -> Result<SchemaNode, String> {
    match value {
        Value::Object(fields) => read_branch(fields).map(SchemaNode::Branch),
        Value::String(kind) => match kind.as_str() {
            "string" => Ok(SchemaNode::Leaf(Kind::String)),
            "number" => Ok(SchemaNode::Leaf(Kind::Number)),
            "bool" => Ok(SchemaNode::Leaf(Kind::Bool)),
            "list" => Ok(SchemaNode::Leaf(Kind::List)),
            _ => Err(format!(
                "kind \"{}\": not string, number, bool or list",
                sanitize(kind)
            )),
        },
        _ => Err("a ticket claims schema's leaves are kinds".to_string()),
    }
}

/// Every problem with a condition given as JSON text, for its `use_case`, in the order found:
/// first as every reader parses it, then against the authoring rules. None means every reader
/// reads it, and it keeps the authoring rules. Only a gateway policy reads `ticket_claims_schema`.
pub fn check_condition(
    text: &str,
    use_case: ConditionUse,
    ticket_claims_schema: &TicketClaimsSchema,
) -> Vec<ConditionProblem> {
    let condition: Value = match serde_json::from_str(text) {
        Ok(condition) => condition,
        Err(e) => {
            let message = format!(
                "not JSON this reader can hold: {}",
                sanitize(&e.to_string())
            );
            return vec![build_problem(
                loc![],
                ProblemCode::Unreadable,
                ProblemScope::Enforcement,
                message,
            )];
        }
    };
    if !condition.is_object() {
        let message = "not a JSON object".to_string();
        return vec![build_problem(
            loc![],
            ProblemCode::NotAnObject,
            ProblemScope::Enforcement,
            message,
        )];
    }
    let mut problems = Vec::new();
    let parsed = check_grammar(&condition, use_case, &mut problems);
    check_authoring(
        &condition,
        parsed,
        use_case,
        ticket_claims_schema,
        &mut problems,
    );
    problems
}

/// What a reader parsed, for the authoring rules' checks.
struct Parsed<'a> {
    /// Each level of the condition, from its top, with its location and its op, `None` where the
    /// op is missing or unknown.
    levels: Vec<Level<'a>>,
    /// With its text as sent, or `None` where it doesn't parse.
    path: Option<(String, Path)>,
}

/// One condition object down the `child` chain.
struct Level<'a> {
    location: Vec<LocationSegment>,
    object: &'a Value,
    op: Option<&'a str>,
}

/// As a reader parses and compiles a condition: at each level from its top, the op, then the path
/// at the top or none below, then the operand or the child.
fn check_grammar<'a>(
    condition: &'a Value,
    use_case: ConditionUse,
    problems: &mut Vec<ConditionProblem>,
) -> Parsed<'a> {
    let levels = list_levels(condition);
    // A reader reads an op it doesn't know, at any level, as `Unknown`, whatever the rest holds.
    let scope = if holds_unknown_op(&levels) {
        ProblemScope::Authoring
    } else {
        ProblemScope::Enforcement
    };
    let last = levels.len() - 1;
    let mut path = None;
    let mut parsed = Vec::new();
    for (depth, level) in levels.into_iter().enumerate() {
        let location = locate_level(depth);
        let op = check_op(level, join_key(&location, "op"), problems);
        if depth == 0 {
            path = check_path(level.get("path"), use_case, scope, problems);
        } else if holds_child_path(depth, level) {
            let message = "a child reads its node's value, not a path".to_string();
            problems.push(build_problem(
                join_key(&location, "path"),
                ProblemCode::UnknownPath,
                scope,
                message,
            ));
        }
        if let Some(op) = op {
            check_operand(level, op, depth == last, &location, problems);
        }
        parsed.push(Level {
            location,
            object: level,
            op,
        });
    }
    Parsed {
        levels: parsed,
        path,
    }
}

// The op, where it's one this reader knows.
fn check_op<'a>(
    level: &'a Value,
    location: Vec<LocationSegment>,
    problems: &mut Vec<ConditionProblem>,
) -> Option<&'a str> {
    match level.get("op").and_then(Value::as_str) {
        None => {
            problems.push(build_problem(
                location,
                ProblemCode::UnknownOp,
                ProblemScope::Enforcement,
                "not a string".to_string(),
            ));
            None
        }
        Some(op) if !OPS.contains(&op) => {
            problems.push(build_problem(
                location,
                ProblemCode::UnknownOp,
                ProblemScope::Authoring,
                format!("\"{}\": not an op this reader knows", sanitize(op)),
            ));
            None
        }
        Some(op) => Some(op),
    }
}

// Only the last level can fail here: higher levels are nodes with an object child. A failure reads
// as `Invalid`, so it's an enforcement problem.
fn check_operand(
    level: &Value,
    op: &str,
    is_last: bool,
    location: &[LocationSegment],
    problems: &mut Vec<ConditionProblem>,
) {
    if NODE_OPS.contains(&op) {
        // The walk stops at a node only where its child isn't an object.
        if is_last {
            let message = format!("{op} takes a child, a condition as an object");
            problems.push(build_problem(
                join_key(location, "child"),
                ProblemCode::NotAnObject,
                ProblemScope::Enforcement,
                message,
            ));
        }
    } else if let Some(expected) = get_operand_shape(op)
        && read_level_test(level).is_none()
    {
        problems.push(ConditionProblem {
            expected_shape: Some(expected),
            ..build_problem(
                join_key(location, "value"),
                ProblemCode::OperandShape,
                ProblemScope::Enforcement,
                format!("{op} takes a {}", format_shape(expected)),
            )
        });
    }
}

// As a reader reads it: a dotted string, or a list.
fn check_path(
    path: Option<&Value>,
    use_case: ConditionUse,
    scope: ProblemScope,
    problems: &mut Vec<ConditionProblem>,
) -> Option<(String, Path)> {
    let (text, source) = match path {
        Some(Value::String(text)) => (text.clone(), text.split('.').next()),
        Some(steps @ Value::Array(list)) => {
            (steps.to_string(), list.first().and_then(Value::as_str))
        }
        _ => {
            let message = "not a string or a list".to_string();
            problems.push(build_problem(
                loc!["path"],
                ProblemCode::UnknownSource,
                scope,
                message,
            ));
            return None;
        }
    };
    let sources = use_case.sources();
    let under_a_source = source.is_some_and(|source| sources.contains(&source));
    let read = path.and_then(Path::read);
    if under_a_source && let Some(path) = read.filter(|path| use_case.reads(path)) {
        return Some((text, path));
    }
    let shown = sanitize(&text);
    let (code, message) = if under_a_source {
        // A `ticket` path fails only on a step; a `request` path on its field or its use too.
        let why = match (source, use_case) {
            (Some("ticket"), _) => "a step this reader doesn't know",
            (_, ConditionUse::GatewayPolicy) => "names nothing a request carries",
            (_, ConditionUse::CapturePlan) => "names nothing a plan's match reads",
        };
        (ProblemCode::UnknownPath, format!("\"{shown}\": {why}"))
    } else {
        (
            ProblemCode::UnknownSource,
            format!("\"{shown}\": not under {}", sources.join(" or ")),
        )
    };
    problems.push(build_problem(loc!["path"], code, scope, message));
    None
}

/// What only the authoring rules refuse: a path the schema doesn't hold, an op that can't hold
/// for the path, an empty `in` in a capture plan, and deep nesting.
fn check_authoring(
    condition: &Value,
    parsed: Parsed,
    use_case: ConditionUse,
    ticket_claims_schema: &TicketClaimsSchema,
    problems: &mut Vec<ConditionProblem>,
) {
    let top_op = parsed.levels.first().and_then(|level| level.op);
    // The path's kind decides only the top's op: a child's kind is a node's to give.
    if let Some((text, path)) = &parsed.path {
        match get_path_kind(text, path, ticket_claims_schema) {
            Ok(kind) => {
                if let Some(op) = top_op
                    && !is_op_for(kind, op)
                {
                    problems.push(build_problem(
                        loc!["op"],
                        ProblemCode::OpNotForPath,
                        ProblemScope::Authoring,
                        format!("{op} can't hold for {}", format_kind(kind)),
                    ));
                }
            }
            Err(message) => problems.push(build_problem(
                loc!["path"],
                ProblemCode::UnknownPath,
                ProblemScope::Authoring,
                message,
            )),
        }
    }
    // An empty list holds for nothing: a reader evaluates it, but the authoring rules refuse it.
    for level in &parsed.levels {
        if level.op == Some("in")
            && use_case == ConditionUse::CapturePlan
            && level.object["value"].as_array().is_some_and(Vec::is_empty)
        {
            problems.push(ConditionProblem {
                expected_shape: Some(OperandShape::List),
                ..build_problem(
                    join_key(&level.location, "value"),
                    ProblemCode::OperandShape,
                    ProblemScope::Authoring,
                    "in takes at least one value in a plan's match".to_string(),
                )
            });
        }
    }
    if get_depth(condition) > MAX_AUTHORING_DEPTH {
        let message = format!("nested deeper than {MAX_AUTHORING_DEPTH} levels");
        problems.push(build_problem(
            loc![],
            ProblemCode::TooDeep,
            ProblemScope::Authoring,
            message,
        ));
    }
}

/// The path's kind, or why the authoring rules refuse the path: read up to its first index or
/// transform; past that, what a final transform gives, else any kind.
fn get_path_kind(
    text: &str,
    path: &Path,
    ticket_claims_schema: &TicketClaimsSchema,
) -> Result<Kind, String> {
    let shown = sanitize(text);
    let keys: Vec<&str> = path
        .steps
        .iter()
        .map_while(|step| match step {
            Step::Field(key) => Some(key.as_str()),
            Step::Claim(key) => Some(key.as_str()),
            Step::Index(_) | Step::Transform(_) => None,
        })
        .collect();
    let kind = match &path.source {
        Source::Ticket => ticket_claims_schema
            .get_kind(&keys)
            .ok_or_else(|| format!("\"{shown}\": names nothing a ticket carries"))?,
        // No header has an empty name.
        Source::Request(RequestField::Header(name)) if name.as_str().is_empty() => {
            return Err(format!("\"{shown}\": a header name is not empty"));
        }
        Source::Request(RequestField::Whole | RequestField::Headers) => Kind::Object,
        Source::Request(
            RequestField::EndpointKey
            | RequestField::Host
            | RequestField::Method
            | RequestField::Path(_)
            | RequestField::RedactedPath(_)
            | RequestField::Query { index: Some(_), .. }
            | RequestField::McpMethod
            | RequestField::McpTool,
        ) => Kind::String,
        Source::Request(RequestField::Query { index: None, .. }) => Kind::List,
        Source::Request(RequestField::Header(_)) => Kind::Header,
        Source::Request(RequestField::Body) => Kind::Any,
    };
    Ok(match &path.steps[keys.len()..] {
        [] => kind,
        [.., Step::Transform(Transform::Split { .. })] => Kind::List,
        [.., Step::Transform(Transform::Join { .. })] => Kind::String,
        _ => Kind::Any,
    })
}

// Where the level at `depth` is: down each node's `child`.
fn locate_level(depth: usize) -> Vec<LocationSegment> {
    vec![LocationSegment::from("child"); depth]
}

/// The comparing op a condition as written ends on, below any nodes, with where its `value` is
/// written; for an old-form `ne`, the `eq` it's read as, located at the `ne`'s own `value`. `None`
/// for a condition no reader parses, or one ending on no comparing op.
pub(crate) fn find_compared_op(text: &str) -> Option<(Op, Vec<LocationSegment>)> {
    let condition: Value = serde_json::from_str(text).ok()?;
    let levels = list_levels(&condition);
    let test = read_level_test(levels.last()?)?;
    let op = test.read_innermost_compared()?.clone();
    Some((op, join_key(&locate_level(levels.len() - 1), "value")))
}

// A key within the level at `location`.
fn join_key(location: &[LocationSegment], key: &str) -> Vec<LocationSegment> {
    [location, &[LocationSegment::from(key)]].concat()
}

fn build_problem(
    location: Vec<LocationSegment>,
    code: ProblemCode,
    scope: ProblemScope,
    message: String,
) -> ConditionProblem {
    ConditionProblem {
        location,
        code,
        scope,
        expected_shape: None,
        message,
    }
}

/// As a comparing op, or `ne` through its rewrite, reads `value`.
fn get_operand_shape(op: &str) -> Option<OperandShape> {
    match op {
        "eq" | "ne" | "contains" | "not_contains" => Some(OperandShape::Scalar),
        "lt" | "lte" | "gt" | "gte" => Some(OperandShape::Number),
        "in" => Some(OperandShape::List),
        "matches" => Some(OperandShape::String),
        _ => None,
    }
}

/// Any other op on a kind is a rule that can never hold.
fn is_op_for(kind: Kind, op: &str) -> bool {
    let ops: &[&str] = match kind {
        Kind::Object | Kind::Bool => &[],
        Kind::String => &["eq", "ne", "in", "matches"],
        Kind::Number => &["eq", "ne", "lt", "lte", "gt", "gte", "in"],
        Kind::List | Kind::Header => &["eq", "ne", "in", "matches", "contains", "not_contains"],
        Kind::Any => return true,
    };
    NODE_OPS.contains(&op) || SET_OPS.contains(&op) || ops.contains(&op)
}

fn format_shape(shape: OperandShape) -> &'static str {
    match shape {
        OperandShape::Number => "number",
        OperandShape::List => "list",
        OperandShape::Scalar => "string or number",
        OperandShape::String => "string",
    }
}

fn format_kind(kind: Kind) -> &'static str {
    match kind {
        Kind::String => "a string",
        Kind::Number => "a number",
        Kind::Bool => "a boolean",
        Kind::List => "a list",
        Kind::Header => "a header",
        Kind::Object => "an object",
        // Never: any op can hold for it.
        Kind::Any => "any value",
    }
}

/// The authoring rules' count: the condition is level 1. Iterative, since depth is the point.
fn get_depth(condition: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(condition, 1)];
    while let Some((value, level)) = stack.pop() {
        deepest = deepest.max(level);
        match value {
            Value::Object(fields) => stack.extend(fields.values().map(|v| (v, level + 1))),
            Value::Array(items) => stack.extend(items.iter().map(|v| (v, level + 1))),
            _ => {}
        }
    }
    deepest
}
