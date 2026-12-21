use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use super::environment::Environment;
use super::grammar::{Condition, ConditionUse, Op, Path, Predicate, RequestPath, Scalar};
use super::path::resolve_path;
use super::value::{BodyUnread, Lookup, ValueMarker};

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

    pub(super) fn charge(&mut self, steps: u64) -> Result<(), Refusal> {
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
pub struct CompiledCondition(Result<Predicate, Refusal>);

impl CompiledCondition {
    /// Why it's refused whatever it's evaluated in, if it is.
    pub(crate) fn refusal(&self) -> Option<Refusal> {
        self.0.as_ref().err().copied()
    }

    /// Whether it reads the body, which a reader may hold only once the request is whole.
    pub(crate) fn reads_the_body(&self) -> bool {
        matches!(&self.0, Ok(Predicate { path: Path::Request(path), .. }) if path.reads_the_body())
    }

    /// The host every call it holds for is to, where it requires one: an `eq` on a string.
    pub(crate) fn implied_host(&self) -> Option<&str> {
        match &self.0 {
            Ok(Predicate {
                path: Path::Request(RequestPath::Host),
                op: Op::Eq {
                    value: Scalar::String(host),
                },
            }) => Some(host),
            _ => None,
        }
    }
}

/// `condition` as its `use_case` evaluates it: one this reader can't evaluate, or whose path
/// that use case doesn't read, is refused with its cause.
pub fn compile_condition(condition: &Condition, use_case: ConditionUse) -> CompiledCondition {
    let refused = |why| CompiledCondition(Err(why));
    let predicate = match condition {
        Condition::Valid(predicate) => predicate,
        Condition::Unknown(_) => return refused(Refusal::UnknownOp),
        Condition::Invalid(_) => return refused(Refusal::Invalid),
    };
    if !use_case.reads(&predicate.path) {
        return refused(Refusal::NotForUse);
    }
    CompiledCondition(Ok(predicate.clone()))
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
    let predicate = match start(condition, budget) {
        Ok(predicate) => predicate,
        Err(refusal) => return refuse(refusal),
    };
    let value = match resolve_path(&predicate.path, environment, budget) {
        Ok((value, _)) => value,
        Err(refusal) => return refuse(refusal),
    };
    let verdict = apply(&predicate.op, &value, budget);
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
        Ok(predicate) => apply(&predicate.op, value, budget),
        Err(refusal) => Verdict::Refused(refusal),
    }
}

// One step for the condition, then its predicate, or why it's refused.
fn start<'c>(
    condition: &'c CompiledCondition,
    budget: &mut Budget,
) -> Result<&'c Predicate, Refusal> {
    budget.charge(1)?;
    condition.0.as_ref().map_err(|refusal| *refusal)
}

// What can't be told, or isn't read, is its own verdict whatever the op. A list's items are read
// once, so the ops see them as values; one that can't be told makes the list so.
fn apply(op: &Op, value: &Lookup, budget: &mut Budget) -> Verdict {
    let value = &*read_as_today(value);
    let mut items = None;
    match (value.marker(), value) {
        (Some(ValueMarker::Ambiguous), _) => return Verdict::Ambiguous,
        (Some(ValueMarker::BodyUnread(why)), _) => return Verdict::BodyUnread(why),
        (_, Lookup::List(list)) => {
            // Charged as read, so a body's long list is refused before it's held whole.
            let read = match list
                .iter()
                .map(|item| budget.charge(1).map(|()| item))
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(read) => read,
                Err(refusal) => return Verdict::Refused(refusal),
            };
            if read
                .iter()
                .any(|item| item.marker() == Some(ValueMarker::Ambiguous))
            {
                return Verdict::Ambiguous;
            }
            items = Some(read);
        }
        _ => {}
    }
    holds(op, value, items.as_deref(), budget).into()
}

// Until verdicts tell them apart, `null` and `type_mismatch` read as nothing there.
fn read_as_today<'v, 'a>(value: &'v Lookup<'a>) -> Cow<'v, Lookup<'a>> {
    if matches!(value, Lookup::Null) || value.marker() == Some(ValueMarker::TypeMismatch) {
        return Cow::Owned(Lookup::ABSENT);
    }
    Cow::Borrowed(value)
}

fn holds(
    op: &Op,
    value: &Lookup,
    items: Option<&[Lookup]>,
    budget: &mut Budget,
) -> Result<bool, Refusal> {
    Ok(match (op, value, items) {
        (Op::Existing, value, _) => !value.is_absent(),
        (Op::NotExisting, value, _) => value.is_absent(),
        (Op::Eq { value: operand }, value, items) => equals_every(value, items, operand),
        // Where `eq` compares the value, and doesn't hold.
        (Op::Ne { value: operand }, value, items) => {
            let compares = items.map_or(is_scalar(value), |items| !items.is_empty());
            compares && !equals_every(value, items, operand)
        }
        (Op::Lt { value: operand }, Lookup::Number(number), _) => number < operand,
        (Op::Lte { value: operand }, Lookup::Number(number), _) => number <= operand,
        (Op::Gt { value: operand }, Lookup::Number(number), _) => number > operand,
        (Op::Gte { value: operand }, Lookup::Number(number), _) => number >= operand,
        (Op::In { value: operand }, _, Some(items)) => {
            budget.charge((items.len() as u64).saturating_mul(operand.len() as u64))?;
            items.iter().any(|item| is_member(item, operand))
        }
        (Op::In { value: operand }, value, None) => {
            budget.charge(operand.len() as u64)?;
            is_member(value, operand)
        }
        (Op::Contains { value: operand }, _, Some(items)) => {
            items.iter().any(|item| equals(item, operand))
        }
        (Op::NotContains { value: operand }, _, Some(items)) => {
            !items.iter().any(|item| equals(item, operand))
        }
        (Op::Matches { value: pattern }, _, Some(items)) => {
            for item in items {
                if let Lookup::String(text) = item
                    && matches_glob(pattern, text, budget)?
                {
                    return Ok(true);
                }
            }
            false
        }
        (Op::Matches { value: pattern }, value, None) => match spelling(value) {
            Some(text) => matches_glob(pattern, text, budget)?,
            None => false,
        },
        _ => false,
    })
}

// On a list, every value, of which there's at least one.
fn equals_every(value: &Lookup, items: Option<&[Lookup]>, operand: &Scalar) -> bool {
    match items {
        Some(items) => !items.is_empty() && items.iter().all(|item| equals(item, operand)),
        None => equals(value, operand),
    }
}

/// A string, a number or a marker: the only kinds that compare, a marker as its spelling.
fn is_scalar(value: &Lookup) -> bool {
    matches!(value, Lookup::String(_) | Lookup::Number(_)) || spelling(value).is_some()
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
        _ => match value.marker() {
            Some(ValueMarker::RequestLine(marker)) => Some(marker.as_str()),
            _ => None,
        },
    }
}

fn is_member(value: &Lookup, operand: &[Scalar]) -> bool {
    operand.iter().any(|item| equals(value, item))
}

/// `pattern` against `value`, in one left-to-right scan, never backtracking: each literal between
/// stars is matched at its earliest place.
fn matches_glob(pattern: &str, value: &str, budget: &mut Budget) -> Result<bool, Refusal> {
    // Charged with the pattern, since each literal searched costs its length too.
    budget.charge(1 + (value.len() + pattern.len()) as u64 / 64)?;
    let Some((first, rest)) = pattern.split_once('*') else {
        return Ok(pattern == value);
    };
    let (middle, last) = rest.rsplit_once('*').unwrap_or(("", rest));
    if !value.starts_with(first) || !value.ends_with(last) {
        return Ok(false);
    }
    // The two ends can't share characters: `ab*ab` doesn't match `ab`.
    if first.len() + last.len() > value.len() {
        return Ok(false);
    }
    let mut rest = &value[first.len()..value.len() - last.len()];
    for literal in middle.split('*') {
        match rest.find(literal) {
            Some(found) => rest = &rest[found + literal.len()..],
            None => return Ok(false),
        }
    }
    Ok(true)
}
