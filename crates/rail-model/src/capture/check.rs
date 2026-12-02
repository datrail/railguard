//! Every problem with a capture plan, as Rail Center checks one before publishing it: whether the
//! proxy applies it, each entry's conditions, and Rail Center's own rules for what a plan holds,
//! which the proxy doesn't check.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::plan::{UnacceptedPlan, accept_plan};
use crate::condition::{
    ConditionUse, LocationSegment, Op, OperandShape, Path, ProblemCode, ProblemScope, RequestPath,
    Scalar, TicketClaimsSchema, check_condition,
};
use crate::loc;
use crate::redaction::redact_path;
use crate::sanitize::sanitize;

// A context key's step that, letters and digits only and in lower case, names a value no record
// may carry.
const SENSITIVE_KEYS: [&str; 7] = [
    "ssn",
    "socialsecuritynumber",
    "cardnumber",
    "creditcard",
    "creditcardnumber",
    "ccnumber",
    "pan",
];

// The field types of those values.
const SENSITIVE_FIELD_TYPES: [&str; 2] = ["ssn", "credit_card"];

/// Something wrong with a plan, where, and who refuses it for that.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanProblem {
    /// Where in the plan, from its root; empty for the whole plan.
    pub location: Vec<LocationSegment>,
    pub code: PlanProblemCode,
    /// `Enforcement`: the proxy refuses the plan, or the entry. `Authoring`: only Rail Center does.
    pub scope: ProblemScope,
    /// The operand shape a condition's op takes, for its `OperandShape` only.
    pub expected_shape: Option<OperandShape>,
    pub message: String,
}

/// A plan's own problem, or one of its conditions', each written as its snake-case name.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PlanProblemCode {
    Plan(PlanCode),
    /// As `check_condition` finds it; `Unreadable` also for a plan that isn't JSON this reader
    /// holds.
    Condition(ProblemCode),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanCode {
    /// The proxy doesn't apply it, as `UnacceptedPlan::OtherMajor` says.
    OtherMajor,
    /// As `UnacceptedPlan::Invalid` says.
    InvalidPlan,
    /// As `UnacceptedPlan::OtherRedaction` says.
    OtherRedaction,
    /// An entry whose match has no `eq` on `["request", "host"]`.
    NoHostEq,
    /// An entry whose match pins no one endpoint: an MCP tool by `eq` on its redacted path and
    /// tool, or an HTTP operation by `eq` on its method and `eq` or `matches` on its path.
    NotOneEndpoint,
    /// An MCP entry pinning the host, redacted path and tool an entry before it pins.
    DuplicateEndpoint,
    /// A condition on a header, which leaves the proxy only hashed.
    HeaderCondition,
    /// A path condition's value with a segment the redaction rule would change.
    RedactablePathValue,
    /// A context key whose path passes through a key naming a social security or card number.
    SensitiveKey,
    /// A context key typed as one of those numbers.
    SensitiveFieldType,
}

/// Every problem with the plan `json`: whether the proxy applies it (`accept_plan`), then, entry by
/// entry and the catch-all last, each condition as `check_condition` reads it for a plan's match
/// and Rail Center's own rules. Those two read the plan as far as it's JSON, so they're found
/// however much of it the proxy refuses.
pub fn check_plan(json: &str) -> Vec<PlanProblem> {
    let mut problems = Vec::new();
    if let Err(unaccepted) = accept_plan(json) {
        let code = match unaccepted {
            UnacceptedPlan::OtherMajor(_) => PlanCode::OtherMajor,
            UnacceptedPlan::Invalid(_) => PlanCode::InvalidPlan,
            UnacceptedPlan::OtherRedaction(_) => PlanCode::OtherRedaction,
        };
        problems.push(build_problem(
            loc![],
            code,
            ProblemScope::Enforcement,
            unaccepted.to_string(),
        ));
    }
    let plan = match serde_json::from_str::<Value>(json) {
        Ok(plan) => plan,
        // Such as nesting past serde's limit, which a plan the proxy refuses can still hold.
        Err(error) => {
            problems.push(PlanProblem {
                location: loc![],
                code: PlanProblemCode::Condition(ProblemCode::Unreadable),
                scope: ProblemScope::Enforcement,
                expected_shape: None,
                message: format!(
                    "not JSON this reader can hold: {}",
                    sanitize(&error.to_string())
                ),
            });
            return problems;
        }
    };
    let schema = TicketClaimsSchema::from_value(&Value::Object(Map::new()))
        .expect("an empty schema reads, and a plan's match reads no ticket");
    let mut endpoints = HashMap::new();
    for (index, entry) in list(plan.get("entries")).iter().enumerate() {
        let at = loc!["entries", index];
        check_entry(entry, &at, &schema, &mut endpoints, &mut problems);
        let record_at = join(&at, loc!["record"]);
        check_record(entry.get("record"), &record_at, &mut problems);
    }
    let catch_all = plan
        .get("catch_all")
        .and_then(|catch_all| catch_all.get("record"));
    let catch_all_at = loc!["catch_all", "record"];
    check_record(catch_all, &catch_all_at, &mut problems);
    problems
}

// An entry's conditions, and the endpoint they pin, which no entry before it may pin.
fn check_entry(
    entry: &Value,
    at: &[LocationSegment],
    schema: &TicketClaimsSchema,
    endpoints: &mut HashMap<[String; 3], String>,
    problems: &mut Vec<PlanProblem>,
) {
    let conditions = list(entry.get("match"));
    // Each as a reader reads it: `None` for a path or an op it doesn't read.
    let read: Vec<(Option<Path>, Option<Op>)> = conditions
        .iter()
        .map(|condition| {
            let path = condition.get("path").and_then(Path::read);
            (path, Op::deserialize(condition).ok())
        })
        .collect();
    for (index, (condition, (path, op))) in conditions.iter().zip(&read).enumerate() {
        let condition_at = join(at, loc!["match", index]);
        for found in check_condition(&condition.to_string(), ConditionUse::CapturePlan, schema) {
            problems.push(PlanProblem {
                location: join(&condition_at, found.location),
                code: PlanProblemCode::Condition(found.code),
                scope: found.scope,
                expected_shape: found.expected_shape,
                message: found.message,
            });
        }
        if let Some(Path::Request(RequestPath::Header(_) | RequestPath::Headers)) = path {
            problems.push(build_problem(
                join(&condition_at, loc!["path"]),
                PlanCode::HeaderCondition,
                ProblemScope::Authoring,
                "a header leaves the proxy only hashed, so no condition compares one".to_owned(),
            ));
        }
        let is_path = *path == Some(Path::Request(RequestPath::Path(None)));
        if is_path
            && op
                .as_ref()
                .is_some_and(|op| read_strings(op).into_iter().any(is_redactable))
        {
            problems.push(build_problem(
                join(&condition_at, loc!["value"]),
                PlanCode::RedactablePathValue,
                ProblemScope::Authoring,
                "a segment the redaction rule would change, so no call's path holds it".to_owned(),
            ));
        }
    }
    let read_eq = |field: RequestPath| {
        let field = Some(Path::Request(field));
        read.iter().find_map(|(path, op)| match op {
            Some(Op::Eq {
                value: Scalar::String(value),
            }) if *path == field => Some(value.as_str()),
            _ => None,
        })
    };
    let host = read_eq(RequestPath::Host);
    if host.is_none() {
        problems.push(build_problem(
            join(at, loc!["match"]),
            PlanCode::NoHostEq,
            ProblemScope::Authoring,
            "no eq on request.host".to_owned(),
        ));
    }
    let redacted_path = read_eq(RequestPath::RedactedPath(None));
    let tool = read_eq(RequestPath::McpTool);
    let pins_path = read.iter().any(|(path, op)| {
        *path == Some(Path::Request(RequestPath::Path(None)))
            && matches!(op, Some(Op::Eq { .. } | Op::Matches { .. }))
    });
    let is_mcp = redacted_path.is_some() && tool.is_some();
    if !is_mcp && !(read_eq(RequestPath::Method).is_some() && pins_path) {
        problems.push(build_problem(
            join(at, loc!["match"]),
            PlanCode::NotOneEndpoint,
            ProblemScope::Authoring,
            "pins no one endpoint: eq on request.redacted_path and request.mcp.tool, or eq on \
             request.method and eq or matches on request.path"
                .to_owned(),
        ));
    }
    if let (Some(host), Some(redacted_path), Some(tool)) = (host, redacted_path, tool) {
        let endpoint = [host, redacted_path, tool].map(str::to_owned);
        if let Some(first) = endpoints.get(&endpoint) {
            problems.push(build_problem(
                at.to_vec(),
                PlanCode::DuplicateEndpoint,
                ProblemScope::Authoring,
                format!(
                    "pins the endpoint entry {} pins, which takes its calls",
                    sanitize(first)
                ),
            ));
        } else {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
            endpoints.insert(endpoint, id.to_owned());
        }
    }
}

// A record's context keys: none carrying a social security or card number.
fn check_record(record: Option<&Value>, at: &[LocationSegment], problems: &mut Vec<PlanProblem>) {
    let keys = list(record.and_then(|record| record.get("context_keys")));
    for (index, key) in keys.iter().enumerate() {
        let key_at = join(at, loc!["context_keys", index]);
        let steps = list(key.get("path"));
        if steps.iter().filter_map(Value::as_str).any(is_sensitive) {
            problems.push(build_problem(
                join(&key_at, loc!["path"]),
                PlanCode::SensitiveKey,
                ProblemScope::Authoring,
                "passes through a key naming a social security or card number".to_owned(),
            ));
        }
        let field_type = key.get("field_type").and_then(Value::as_str);
        if field_type.is_some_and(|field_type| SENSITIVE_FIELD_TYPES.contains(&field_type)) {
            problems.push(build_problem(
                join(&key_at, loc!["field_type"]),
                PlanCode::SensitiveFieldType,
                ProblemScope::Authoring,
                "a social security or card number, which no record carries".to_owned(),
            ));
        }
    }
}

fn build_problem(
    location: Vec<LocationSegment>,
    code: PlanCode,
    scope: ProblemScope,
    message: String,
) -> PlanProblem {
    PlanProblem {
        location,
        code: PlanProblemCode::Plan(code),
        scope,
        expected_shape: None,
        message,
    }
}

// A location within `at`.
fn join(at: &[LocationSegment], steps: Vec<LocationSegment>) -> Vec<LocationSegment> {
    [at.to_vec(), steps].concat()
}

// A field that's a list, else none.
fn list(field: Option<&Value>) -> &[Value] {
    field.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

// An op's strings: its operand, or a list's.
fn read_strings(op: &Op) -> Vec<&str> {
    match op {
        Op::Eq { value }
        | Op::Ne { value }
        | Op::Contains { value }
        | Op::NotContains { value } => read_text(value).into_iter().collect(),
        Op::In { value } => value.iter().filter_map(read_text).collect(),
        Op::Matches { value } => vec![value.as_str()],
        _ => Vec::new(),
    }
}

fn read_text(value: &Scalar) -> Option<&str> {
    match value {
        Scalar::String(text) => Some(text),
        Scalar::Number(_) => None,
    }
}

// A path, or a glob of one, with a segment the redaction rule changes; a segment holding the glob's
// `*` is passed over, being no segment a call sends.
fn is_redactable(path: &str) -> bool {
    path.split('/')
        .filter(|segment| !segment.is_empty() && !segment.contains('*'))
        .any(|segment| redact_path(segment) != format!("/{segment}"))
}

fn is_sensitive(step: &str) -> bool {
    let folded: String = step
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SENSITIVE_KEYS.contains(&folded.as_str())
}
