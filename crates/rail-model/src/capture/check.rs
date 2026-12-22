//! Every problem with a capture plan: the proxy's refusal alone, if it refuses it; else each
//! entry's conditions and the authoring rules for what a plan holds, stricter than the proxy's.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::plan::{Entry, UnacceptedPlan, accept_plan};
use crate::condition::{
    Condition, ConditionUse, LocationSegment, Op, OperandShape, Path, Predicate, ProblemCode,
    ProblemScope, RequestField, Scalar, Source, Test, TicketClaimsSchema, check_condition,
    list_levels, read_test,
};
use crate::loc;
use crate::redaction::{normalise_path, redact_path};
use crate::sanitize::sanitize;

/// Something wrong with a plan, where, and who refuses it for that.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanProblem {
    /// Where in the plan, from its root; empty for the whole plan.
    pub location: Vec<LocationSegment>,
    pub code: PlanProblemCode,
    /// `Enforcement`: the proxy refuses the plan, or can't use the condition. `Authoring`: only the
    /// authoring rules refuse it.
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
    /// As `check_condition` finds it.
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
    /// A path condition's value with a segment normalising or redacting a path would change.
    RedactablePathValue,
}

/// Every problem with the plan `json`: the proxy's refusal (`accept_plan`) alone, if it refuses it;
/// else, entry by entry, each condition as `check_condition` reads it for a plan's match, and Rail
/// Center's own rules.
pub fn check_plan(json: &str) -> Vec<PlanProblem> {
    let plan = match accept_plan(json) {
        Ok(plan) => plan,
        Err(unaccepted) => {
            let code = match unaccepted {
                UnacceptedPlan::OtherMajor(_) => PlanCode::OtherMajor,
                UnacceptedPlan::Invalid(_) => PlanCode::InvalidPlan,
                UnacceptedPlan::OtherRedaction(_) => PlanCode::OtherRedaction,
            };
            return vec![build_problem(
                loc![],
                code,
                ProblemScope::Enforcement,
                unaccepted.to_string(),
            )];
        }
    };
    // `check_condition` reads a condition as written, which the plan read keeps only as parsed.
    let written: Written =
        serde_json::from_str(json).expect("an accepted plan's conditions read as written");
    let schema = TicketClaimsSchema::from_value(&Value::Object(Map::new()))
        .expect("an empty schema reads, and a plan's match reads no ticket");
    let mut problems = Vec::new();
    let mut endpoints = HashMap::new();
    for (index, (entry, written_entry)) in plan.entries.iter().zip(&written.entries).enumerate() {
        let at = loc!["entries", index];
        check_entry(
            entry,
            &written_entry.conditions,
            &at,
            &schema,
            &mut endpoints,
            &mut problems,
        );
    }
    problems
}

#[derive(Deserialize)]
struct Written {
    entries: Vec<WrittenEntry>,
}

#[derive(Deserialize)]
struct WrittenEntry {
    #[serde(rename = "match")]
    conditions: Vec<Box<RawValue>>,
}

// An entry's conditions, and the endpoint they pin, which no entry before it may pin.
fn check_entry(
    entry: &Entry,
    written: &[Box<RawValue>],
    at: &[LocationSegment],
    schema: &TicketClaimsSchema,
    endpoints: &mut HashMap<[String; 3], String>,
    problems: &mut Vec<PlanProblem>,
) {
    let request_path = Path::from(RequestField::Path(None));
    let predicates: Vec<&Predicate> = entry
        .conditions
        .iter()
        .filter_map(|condition| match condition {
            Condition::Valid(predicate) => Some(predicate),
            Condition::Unknown(_) | Condition::Invalid(_) => None,
        })
        .collect();
    for (index, (condition, text)) in entry.conditions.iter().zip(written).enumerate() {
        let condition_at = join(at, loc!["match", index]);
        for found in check_condition(text.get(), ConditionUse::CapturePlan, schema) {
            problems.push(PlanProblem {
                location: join(&condition_at, found.location),
                code: PlanProblemCode::Condition(found.code),
                scope: found.scope,
                expected_shape: found.expected_shape,
                message: found.message,
            });
        }
        let Condition::Valid(Predicate { path, .. }) = condition else {
            continue;
        };
        if let Source::Request(RequestField::Header(_) | RequestField::Headers) = path.source {
            problems.push(build_problem(
                join(&condition_at, loc!["path"]),
                PlanCode::HeaderCondition,
                ProblemScope::Authoring,
                "a header leaves the proxy only hashed, so no condition compares one".to_owned(),
            ));
        }
        if *path == request_path
            && let Some(depth) = find_redactable_value(text.get())
        {
            let value_at = [vec![LocationSegment::from("child"); depth], loc!["value"]].concat();
            problems.push(build_problem(
                join(&condition_at, value_at),
                PlanCode::RedactablePathValue,
                ProblemScope::Authoring,
                "a segment normalising or redacting a path would change: write it normalised, \
                 with no key in it"
                    .to_owned(),
            ));
        }
    }
    let read_eq = |field: RequestField| {
        let field = Path::from(field);
        predicates
            .iter()
            .find_map(|predicate| match &predicate.test {
                Test::Compare(Op::Eq {
                    value: Scalar::String(value),
                }) if predicate.path == field => Some(value.as_str()),
                _ => None,
            })
    };
    let host = read_eq(RequestField::Host);
    if host.is_none() {
        problems.push(build_problem(
            join(at, loc!["match"]),
            PlanCode::NoHostEq,
            ProblemScope::Authoring,
            "no eq on request.host".to_owned(),
        ));
    }
    let redacted_path = read_eq(RequestField::RedactedPath(None));
    let tool = read_eq(RequestField::McpTool);
    let pins_path = predicates.iter().any(|predicate| {
        predicate.path == request_path
            && matches!(
                predicate.test,
                Test::Compare(Op::Eq { .. } | Op::Matches { .. })
            )
    });
    let is_mcp = redacted_path.is_some() && tool.is_some();
    if !is_mcp && !(read_eq(RequestField::Method).is_some() && pins_path) {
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
            endpoints.insert(endpoint, entry.id.clone());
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

// How deep, as written, the comparing op is that takes a string a path changes, if one does.
fn find_redactable_value(text: &str) -> Option<usize> {
    let condition: Value = serde_json::from_str(text).ok()?;
    let levels = list_levels(&condition);
    let test = read_test(levels.last()?)?;
    let op = test.compared()?;
    let depth = levels.len() - 1;
    read_strings(op)
        .into_iter()
        .any(is_redactable)
        .then_some(depth)
}

// The strings a comparing op takes: its operand, or a list's.
fn read_strings(op: &Op) -> Vec<&str> {
    match op {
        Op::Eq { value } | Op::Contains { value } | Op::NotContains { value } => {
            read_text(value).into_iter().collect()
        }
        Op::In { value } => value.iter().filter_map(read_text).collect(),
        Op::Matches { value } => vec![value.as_str()],
        Op::Lt { .. } | Op::Lte { .. } | Op::Gt { .. } | Op::Gte { .. } => Vec::new(),
    }
}

fn read_text(value: &Scalar) -> Option<&str> {
    match value {
        Scalar::String(text) => Some(text),
        Scalar::Number(_) => None,
    }
}

// A path, or a glob of one, with a segment normalising or redacting it changes; a segment holding the
// glob's `*` is passed over, being no segment a call sends.
fn is_redactable(path: &str) -> bool {
    path.split('/')
        .filter(|segment| !segment.is_empty() && !segment.contains('*'))
        .any(|segment| redact_path(&normalise_path(segment)) != format!("/{segment}"))
}
