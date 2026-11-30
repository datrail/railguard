use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;

use super::environment::Environment;
use super::grammar::{
    BodyPath, BodyStep, Condition, ConditionUse, Path, Predicate, RequestPath, Scalar, TicketPath,
};
use crate::body::mcp::McpReading;
use crate::body::tree::{self, Kind, Member, Step};
use crate::body::{BodyRead, RequestBody, Unparsed, Unread};
use crate::endpoint::Endpoint;
use crate::redaction::REDACTED;
use crate::request_line::{Marker, RequestLine};

/// The steps one judgement may take, unless the caller sets its own.
pub const DEFAULT_STEP_LIMIT: u64 = 100_000;

/// Counts the work of one judgement, so a hostile input stops at the same step on every host.
#[derive(Debug)]
pub struct Budget {
    limit: u64,
    steps: u64,
    stop: Option<Arc<AtomicBool>>,
}

impl Budget {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            steps: 0,
            stop: None,
        }
    }

    /// Spent at once when `stop` is set: a caller that no longer wants the judgement ends it.
    pub fn stopped_by(self, stop: Arc<AtomicBool>) -> Self {
        Self {
            stop: Some(stop),
            ..self
        }
    }

    fn charge(&mut self, steps: u64) -> Result<(), Refusal> {
        self.steps = self.steps.saturating_add(steps);
        let stopped = || {
            self.stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed))
        };
        if self.steps > self.limit || stopped() {
            return Err(Refusal::BudgetExceeded);
        }
        Ok(())
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new(DEFAULT_STEP_LIMIT)
    }
}

/// Why a condition couldn't be evaluated, written as its snake-case name. Never a deny, and never
/// a condition that didn't hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// An op this reader doesn't know, which a newer Rail Center can publish.
    UnknownOp,
    /// Not a condition in this reader's grammar.
    Invalid,
    /// A path its use doesn't read.
    NotForUse,
    /// The step budget spent, or the evaluation stopped by its caller.
    BudgetExceeded,
    /// What it reads would pass the byte budget.
    PastBudget,
}

/// A condition in the form it is evaluated in.
#[derive(Debug)]
pub struct CompiledCondition(Node);

impl CompiledCondition {
    /// Why it's refused whatever it's evaluated in, if it is.
    pub(crate) fn refusal(&self) -> Option<Refusal> {
        match self.0 {
            Node::Refused(refusal) => Some(refusal),
            Node::Test(..) => None,
        }
    }

    /// Whether it reads the body, which a reader may hold only once the request is whole.
    pub(crate) fn reads_the_body(&self) -> bool {
        matches!(&self.0, Node::Test(Path::Request(path), _) if path.reads_the_body())
    }

    /// The host every call it holds for is to, where it requires one: an `eq` on a string.
    pub(crate) fn implied_host(&self) -> Option<&str> {
        match &self.0 {
            Node::Test(Path::Request(RequestPath::Host), Test::Eq(Scalar::String(host))) => {
                Some(host)
            }
            _ => None,
        }
    }
}

#[derive(Debug)]
enum Node {
    Refused(Refusal),
    Test(Path, Test),
}

#[derive(Debug)]
enum Test {
    Existing,
    NotExisting,
    Eq(Scalar),
    Ne(Scalar),
    Lt(f64),
    Lte(f64),
    Gt(f64),
    Gte(f64),
    /// Only the operand's strings and numbers: anything else is a member of nothing.
    In(Vec<Scalar>),
    Contains(Scalar),
    NotContains(Scalar),
    Matches(Glob),
}

/// What a path resolves to, borrowed from the environment where it can be.
#[derive(Clone, Debug)]
pub enum Lookup<'a> {
    /// Also a `null`, which a producer may write for a missing claim.
    Absent,
    /// Decoded where the body writes it with an escape.
    String(Cow<'a, str>),
    /// A body's number past a double saturated to ±inf.
    Number(f64),
    /// Never compared: `true == 1` in some languages and not in others.
    Bool(bool),
    /// A header or a query parameter with several values, or a list in the ticket or the body,
    /// which may hold anything.
    List(Items<'a>),
    Object,
    /// A body value that can't be told: readers differ on it.
    Ambiguous,
    BodyUnread(BodyUnread),
    /// The request line's value not told as sent, compared as its marker's spelling.
    Marker(Marker),
}

/// A list's items, from where it's read.
#[derive(Clone, Copy, Debug)]
pub enum Items<'a> {
    Values(&'a [Value]),
    Body(tree::Node<'a>),
}

impl<'a> Items<'a> {
    /// Each item as a path to it would resolve.
    pub fn iter(self) -> impl Iterator<Item = Lookup<'a>> {
        let (values, node) = match self {
            Self::Values(values) => (values, None),
            Self::Body(node) => (&[][..], Some(node)),
        };
        let items = node.into_iter().flat_map(|node| node.items());
        values.iter().map(read_value).chain(items.map(read_node))
    }
}

/// Why a body value isn't read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyUnread {
    /// The body isn't: not kept, not sent, or cut short.
    Unread(Unread),
    /// The body is, but not as a tree: not JSON, or its tree past the budget.
    Unparsed(Unparsed),
    /// A JSON-RPC batch, for `request.mcp`, which reads one MCP message.
    Batch,
}

/// `condition` as its `use_case` evaluates it: one this reader can't evaluate, or whose path
/// that use case doesn't read, is refused with its cause.
pub fn compile_condition(condition: &Condition, use_case: ConditionUse) -> CompiledCondition {
    let refused = |why| CompiledCondition(Node::Refused(why));
    let predicate = match condition {
        Condition::Valid(predicate) => predicate,
        Condition::Unknown(_) => return refused(Refusal::UnknownOp),
        Condition::Invalid(_) => return refused(Refusal::Invalid),
    };
    if !use_case.reads(predicate.path()) {
        return refused(Refusal::NotForUse);
    }
    let (path, test) = match predicate {
        Predicate::Existing { path } => (path, Test::Existing),
        Predicate::NotExisting { path } => (path, Test::NotExisting),
        Predicate::Eq { path, value } => (path, Test::Eq(value.clone())),
        Predicate::Ne { path, value } => (path, Test::Ne(value.clone())),
        Predicate::Lt { path, value } => (path, Test::Lt(*value)),
        Predicate::Lte { path, value } => (path, Test::Lte(*value)),
        Predicate::Gt { path, value } => (path, Test::Gt(*value)),
        Predicate::Gte { path, value } => (path, Test::Gte(*value)),
        Predicate::In { path, value } => (path, Test::In(read_scalars(value))),
        Predicate::Contains { path, value } => (path, Test::Contains(value.clone())),
        Predicate::NotContains { path, value } => (path, Test::NotContains(value.clone())),
        Predicate::Matches { path, value } => (path, Test::Matches(Glob::new(value))),
    };
    CompiledCondition(Node::Test(path.clone(), test))
}

/// What evaluating a condition found.
#[derive(Debug)]
pub struct Evaluation<'a> {
    /// What the condition's path resolved to, or `None` if none was: the condition can't be read,
    /// or the budget ran out first.
    pub resolved: Option<Lookup<'a>>,
    pub verdict: Verdict,
}

/// Whether a condition held. The others are neither, each for its own reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Holds,
    DoesNotHold,
    /// The value read can't be told.
    Ambiguous,
    BodyUnread(BodyUnread),
    Refused(Refusal),
}

impl From<Result<bool, Refusal>> for Verdict {
    fn from(result: Result<bool, Refusal>) -> Self {
        match result {
            Ok(true) => Self::Holds,
            Ok(false) => Self::DoesNotHold,
            Err(refusal) => Self::Refused(refusal),
        }
    }
}

pub fn evaluate_condition<'a>(
    condition: &CompiledCondition,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Evaluation<'a> {
    let refuse = |refusal| Evaluation {
        resolved: None,
        verdict: Verdict::Refused(refusal),
    };
    let (path, test) = match start(condition, budget) {
        Ok(started) => started,
        Err(refusal) => return refuse(refusal),
    };
    let value = match resolve(path, environment, budget) {
        Ok(value) => value,
        Err(refusal) => return refuse(refusal),
    };
    let verdict = apply(test, &value, budget);
    Evaluation {
        resolved: Some(value),
        verdict,
    }
}

/// `condition`'s verdict on `value`, as `evaluate_condition` gives it where its path resolves to
/// `value`, but for the steps resolving it charges.
#[cfg(feature = "conformance")]
pub(crate) fn apply_condition(
    condition: &CompiledCondition,
    value: &Lookup,
    budget: &mut Budget,
) -> Verdict {
    match start(condition, budget) {
        Ok((_, test)) => apply(test, value, budget),
        Err(refusal) => Verdict::Refused(refusal),
    }
}

// One step for the condition, then its path and test, or why it's refused.
fn start<'c>(
    condition: &'c CompiledCondition,
    budget: &mut Budget,
) -> Result<(&'c Path, &'c Test), Refusal> {
    budget.charge(1)?;
    match &condition.0 {
        Node::Refused(refusal) => Err(*refusal),
        Node::Test(path, test) => Ok((path, test)),
    }
}

fn read_scalars(items: &[Value]) -> Vec<Scalar> {
    items
        .iter()
        .filter_map(|item| match item {
            Value::String(text) => Some(Scalar::String(text.clone())),
            Value::Number(number) => number.as_f64().map(Scalar::Number),
            _ => None,
        })
        .collect()
}

fn resolve<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<Lookup<'a>, Refusal> {
    resolve_path(path, environment, budget).map(|(lookup, _)| lookup)
}

/// What `path` resolves to, with the body's node it was read from, if it was one: a record's
/// `size` reads a value's text as the body writes it.
pub(crate) fn resolve_path<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    match path {
        Path::Ticket(path) => resolve_ticket(path, environment).map(|lookup| (lookup, None)),
        Path::Request(path) => resolve_request(path, environment, budget),
    }
}

/// One key at a time, so a step that is missing, `null` or not an object resolves to absent.
fn resolve_ticket<'a>(
    path: &TicketPath,
    environment: &Environment<'a>,
) -> Result<Lookup<'a>, Refusal> {
    let Some(claims) = environment.ticket else {
        return Ok(Lookup::Absent);
    };
    let Some((first, rest)) = path.0.split_first() else {
        return Ok(Lookup::Object);
    };
    let mut value = claims.get(first);
    for key in rest {
        value = value
            .and_then(Value::as_object)
            .and_then(|object| object.get(key));
    }
    Ok(value.map_or(Lookup::Absent, read_value))
}

fn read_value(value: &Value) -> Lookup<'_> {
    match value {
        Value::Null => Lookup::Absent,
        Value::Bool(value) => Lookup::Bool(*value),
        // Always some double, since serde_json reads no number past one.
        Value::Number(number) => number.as_f64().map_or(Lookup::Absent, Lookup::Number),
        Value::String(text) => Lookup::String(Cow::Borrowed(text)),
        Value::Array(values) => Lookup::List(Items::Values(values)),
        Value::Object(_) => Lookup::Object,
    }
}

fn resolve_request<'a>(
    path: &RequestPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    // Built only for a path into it.
    let request_line = || environment.request_line();
    let text = |text: Option<&'a str>| {
        text.map_or(Lookup::Absent, |text| Lookup::String(Cow::Borrowed(text)))
    };
    let marked = |read: Option<Result<&'a str, Marker>>| match read {
        Some(Err(marker)) => Lookup::Marker(marker),
        Some(Ok(read)) => text(Some(read)),
        None => Lookup::Absent,
    };
    let lookup = match path {
        RequestPath::Whole | RequestPath::Headers => Lookup::Object,
        RequestPath::EndpointKey => match environment.endpoint() {
            Ok(Some(Endpoint::Resolved(key))) => Lookup::String(Cow::Borrowed(key.as_str())),
            Ok(_) => Lookup::Absent,
            Err(why) => Lookup::BodyUnread(BodyUnread::Unread(why)),
        },
        RequestPath::Header(name) => {
            match environment.headers().ok_or(Refusal::PastBudget)?.get(name) {
                None => Lookup::Absent,
                Some([value]) => read_value(value),
                Some(values) => Lookup::List(Items::Values(values)),
            }
        }
        RequestPath::Host => marked(request_line().map(RequestLine::host_or_marker)),
        RequestPath::Method => marked(request_line().map(RequestLine::method_or_marker)),
        RequestPath::Path(None) => text(request_line().map(RequestLine::path)),
        RequestPath::RedactedPath(None) => text(request_line().map(RequestLine::redacted_path)),
        RequestPath::Path(Some(index)) => {
            text(request_line().and_then(|line| line.path_segment(*index)))
        }
        // Only a segment the rule replaced holds just its marker: brackets in one are escaped.
        RequestPath::RedactedPath(Some(index)) => marked(
            request_line()
                .and_then(|line| line.redacted_path_segment(*index))
                .map(|segment| match segment {
                    REDACTED => Err(Marker::RedactedSegment),
                    segment => Ok(segment),
                }),
        ),
        RequestPath::Query { name, index } => match (
            request_line().map_or(&[][..], |line| line.query_values(name)),
            index,
        ) {
            (values, Some(index)) => values.get(*index).map_or(Lookup::Absent, read_value),
            ([], None) => Lookup::Absent,
            ([value], None) => read_value(value),
            (values, None) => Lookup::List(Items::Values(values)),
        },
        RequestPath::McpMethod => read_mcp(environment, McpReading::method)?,
        RequestPath::McpTool => read_mcp(environment, McpReading::tool)?,
        RequestPath::Body(path) => return resolve_body(path, environment, budget),
    };
    Ok((lookup, None))
}

// The body kept, or what any path into it resolves to.
fn read_body<'a>(
    environment: &Environment<'a>,
) -> Result<&'a RequestBody, Result<Lookup<'a>, Refusal>> {
    match environment.body() {
        BodyRead::Unread(why) => Err(Ok(Lookup::BodyUnread(BodyUnread::Unread(*why)))),
        BodyRead::Whole(body) => Ok(body),
    }
}

fn read_mcp<'a>(
    environment: &Environment<'a>,
    read: fn(&McpReading) -> Option<&str>,
) -> Result<Lookup<'a>, Refusal> {
    let body = match read_body(environment) {
        Ok(body) => body,
        Err(otherwise) => return otherwise,
    };
    Ok(match body.mcp() {
        McpReading::Unparsed(why) => Lookup::BodyUnread(BodyUnread::Unparsed(*why)),
        McpReading::Batch => Lookup::BodyUnread(BodyUnread::Batch),
        McpReading::Ambiguous => Lookup::Ambiguous,
        reading @ McpReading::Read { .. } => {
            read(reading).map_or(Lookup::Absent, |text| Lookup::String(Cow::Borrowed(text)))
        }
    })
}

/// A step at a time, an index charged one step for each item it passes.
fn resolve_body<'a>(
    path: &BodyPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<(Lookup<'a>, Option<tree::Node<'a>>), Refusal> {
    let body = match read_body(environment) {
        Ok(body) => body,
        Err(otherwise) => return otherwise.map(|lookup| (lookup, None)),
    };
    // An empty body, as an event stream's `GET` sends, holds nothing.
    if body.as_bytes().is_empty() {
        return Ok((Lookup::Absent, None));
    }
    let mut member = match body.json() {
        Ok(root) => Member::Found(root),
        Err(why) => return Ok((Lookup::BodyUnread(BodyUnread::Unparsed(why)), None)),
    };
    for step in &path.0 {
        let Member::Found(node) = member else {
            break;
        };
        member = match step {
            // Every member read, for a key repeated past the first.
            BodyStep::Key(key) => {
                budget.charge(node.members().count() as u64)?;
                node.walk(&[Step::Key(key)])
            }
            BodyStep::Index(index) => {
                let mut passed = 0;
                let found = node.items().inspect(|_| passed += 1).nth(*index);
                budget.charge(passed)?;
                found.map_or(Member::Absent, Member::Found)
            }
        };
    }
    Ok(match member {
        Member::Found(node) => (read_node(node), Some(node)),
        Member::Absent => (Lookup::Absent, None),
        Member::Ambiguous => (Lookup::Ambiguous, None),
    })
}

fn read_node(node: tree::Node<'_>) -> Lookup<'_> {
    match node.kind() {
        Kind::Null => Lookup::Absent,
        Kind::Bool(value) => Lookup::Bool(value),
        Kind::Number => std::str::from_utf8(node.raw())
            .ok()
            .and_then(|text| text.parse().ok())
            .map_or(Lookup::Ambiguous, Lookup::Number),
        // One that doesn't decode: readers differ on what it holds.
        Kind::String => node.text().map_or(Lookup::Ambiguous, Lookup::String),
        Kind::Array => Lookup::List(Items::Body(node)),
        Kind::Object => Lookup::Object,
    }
}

// What can't be told, or isn't read, is its own verdict whatever the op. A list's items are read
// once, so the tests see them as values; one that can't be told makes the list so.
fn apply(test: &Test, value: &Lookup, budget: &mut Budget) -> Verdict {
    let mut items = None;
    match value {
        Lookup::Ambiguous => return Verdict::Ambiguous,
        Lookup::BodyUnread(why) => return Verdict::BodyUnread(*why),
        Lookup::List(list) => {
            // Charged as read, so a body's long list is refused before it's held whole.
            let read = match list
                .iter()
                .map(|item| budget.charge(1).map(|()| item))
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(read) => read,
                Err(refusal) => return Verdict::Refused(refusal),
            };
            if read.iter().any(|item| matches!(item, Lookup::Ambiguous)) {
                return Verdict::Ambiguous;
            }
            items = Some(read);
        }
        _ => {}
    }
    holds(test, value, items.as_deref(), budget).into()
}

fn holds(
    test: &Test,
    value: &Lookup,
    items: Option<&[Lookup]>,
    budget: &mut Budget,
) -> Result<bool, Refusal> {
    Ok(match (test, value, items) {
        (Test::Existing, value, _) => !matches!(value, Lookup::Absent),
        (Test::NotExisting, value, _) => matches!(value, Lookup::Absent),
        // On a list, `eq` needs every value to equal, and `ne` any value to differ.
        (Test::Eq(operand), _, Some(items)) => {
            !items.is_empty() && items.iter().all(|item| equals(item, operand))
        }
        (Test::Eq(operand), value, None) => equals(value, operand),
        (Test::Ne(operand), _, Some(items)) => {
            !items.is_empty() && items.iter().any(|item| !equals(item, operand))
        }
        (Test::Ne(operand), value, None) => is_scalar(value) && !equals(value, operand),
        (Test::Lt(operand), Lookup::Number(number), _) => number < operand,
        (Test::Lte(operand), Lookup::Number(number), _) => number <= operand,
        (Test::Gt(operand), Lookup::Number(number), _) => number > operand,
        (Test::Gte(operand), Lookup::Number(number), _) => number >= operand,
        (Test::In(operand), _, Some(items)) => {
            budget.charge((items.len() as u64).saturating_mul(operand.len() as u64))?;
            items.iter().any(|item| is_member(item, operand))
        }
        (Test::In(operand), value, None) => {
            budget.charge(operand.len() as u64)?;
            is_member(value, operand)
        }
        (Test::Contains(operand), _, Some(items)) => items.iter().any(|item| equals(item, operand)),
        (Test::NotContains(operand), _, Some(items)) => {
            !items.iter().any(|item| equals(item, operand))
        }
        (Test::Matches(glob), _, Some(items)) => {
            for item in items {
                if let Lookup::String(text) = item
                    && glob.matches(text, budget)?
                {
                    return Ok(true);
                }
            }
            false
        }
        (Test::Matches(glob), value, None) => match spelling(value) {
            Some(text) => glob.matches(text, budget)?,
            None => false,
        },
        _ => false,
    })
}

/// A string or a number: the only kinds that compare, and only with their own kind.
fn is_scalar(value: &Lookup) -> bool {
    matches!(
        value,
        Lookup::String(_) | Lookup::Number(_) | Lookup::Marker(_)
    )
}

fn equals(value: &Lookup, operand: &Scalar) -> bool {
    match (value, operand) {
        (Lookup::Number(number), Scalar::Number(operand)) => number == operand,
        (value, Scalar::String(operand)) => spelling(value) == Some(operand.as_str()),
        _ => false,
    }
}

// A string, or the marker read in a value's place, as conditions compare it.
fn spelling<'v>(value: &'v Lookup) -> Option<&'v str> {
    match value {
        Lookup::String(text) => Some(text),
        Lookup::Marker(marker) => Some(marker.as_str()),
        _ => None,
    }
}

fn is_member(value: &Lookup, operand: &[Scalar]) -> bool {
    operand.iter().any(|item| equals(value, item))
}

/// A whole-string pattern where `*` is the only metacharacter.
#[derive(Debug)]
struct Glob {
    /// The literals between stars; one segment means no star.
    segments: Vec<String>,
    /// Charged with the value, since each literal searched costs its length too.
    pattern_len: usize,
}

impl Glob {
    fn new(pattern: &str) -> Self {
        Self {
            segments: pattern.split('*').map(str::to_string).collect(),
            pattern_len: pattern.len(),
        }
    }

    /// One left-to-right scan, never backtracking: each literal is matched at its earliest place.
    fn matches(&self, value: &str, budget: &mut Budget) -> Result<bool, Refusal> {
        budget.charge(1 + (value.len() + self.pattern_len) as u64 / 64)?;
        let [first, middle @ .., last] = self.segments.as_slice() else {
            return Ok(self.segments[0] == value);
        };
        if !value.starts_with(first.as_str()) || !value.ends_with(last.as_str()) {
            return Ok(false);
        }
        // The two ends can't share characters: `ab*ab` doesn't match `ab`.
        if first.len() + last.len() > value.len() {
            return Ok(false);
        }
        let mut rest = &value[first.len()..value.len() - last.len()];
        for literal in middle {
            match rest.find(literal.as_str()) {
                Some(found) => rest = &rest[found + literal.len()..],
                None => return Ok(false),
            }
        }
        Ok(true)
    }
}
