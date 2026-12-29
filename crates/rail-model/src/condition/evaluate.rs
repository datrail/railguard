use std::borrow::Cow;

use super::budget::{BYTES_PER_STEP, Budget, Stop};
use super::environment::Environment;
use super::grammar::{Condition, ConditionUse, Op, Predicate, RequestField, Scalar, Source, Test};
use super::path::resolve_path;
use super::value::{BodyUnread, Lookup, ValueMarker};

/// A condition in the form it is evaluated in.
#[derive(Debug)]
pub struct CompiledCondition(Result<Predicate, Undecided>);

impl CompiledCondition {
    /// Why this reader can't use it, whatever it's evaluated in, if it can't: its verdict.
    pub(crate) fn unusable(&self) -> Option<Undecided> {
        self.0.as_ref().err().copied()
    }

    /// Whether it reads the body, which a reader may hold only once the request is whole.
    pub(crate) fn reads_the_body(&self) -> bool {
        let Ok(Predicate { path, .. }) = &self.0 else {
            return false;
        };
        matches!(&path.source, Source::Request(field) if field.reads_the_body())
    }

    /// The host every call it holds for is to, where it requires one: an `eq` on a string at its
    /// top; a node implies none.
    pub(crate) fn implied_host(&self) -> Option<&str> {
        let Ok(Predicate { path, test }) = &self.0 else {
            return None;
        };
        if path.request_field() != Some(&RequestField::Host) {
            return None;
        }
        test.read_top_eq_text()
    }
}

/// `condition` as its `use_case` evaluates it: one this reader can't use is known here, but
/// `undecided` only where it's evaluated, so one never reached costs nothing.
pub fn compile_condition(condition: &Condition, use_case: ConditionUse) -> CompiledCondition {
    let predicate = match condition {
        Condition::Valid(predicate) => predicate,
        Condition::Unknown(_) => return CompiledCondition(Err(Undecided::UnknownOp)),
        Condition::Invalid(_) => return CompiledCondition(Err(Undecided::Invalid)),
    };
    if !use_case.reads(&predicate.path) {
        return CompiledCondition(Err(Undecided::NotForUse));
    }
    CompiledCondition(Ok(predicate.clone()))
}

/// What evaluating a condition found.
#[derive(Debug)]
pub struct Evaluation<'a> {
    /// What the condition's path resolved to, or `None` if none was: the condition can't be used,
    /// or the evaluation stopped first.
    pub resolved: Option<Lookup<'a>>,
    /// The verdict, or why the evaluation stopped before one.
    pub verdict: Result<Verdict, Stop>,
}

/// A condition's verdict, by three-valued logic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    True,
    False,
    /// Could be either.
    Undecided(Undecided),
}

/// Why a verdict is `undecided`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Undecided {
    /// The value read can't be told.
    Ambiguous,
    BodyUnread(BodyUnread),
    /// An op this reader doesn't know, which a newer Rail Center can publish.
    UnknownOp,
    /// Not a condition in this reader's grammar otherwise.
    Invalid,
    /// A path its use doesn't read.
    NotForUse,
}

impl Undecided {
    /// Its reason's snake-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ambiguous => "ambiguous",
            Self::BodyUnread(_) => "body_unread",
            Self::UnknownOp => "unknown_op",
            Self::Invalid => "invalid",
            Self::NotForUse => "not_for_use",
        }
    }
}

/// Why an evaluation gave neither `true` nor `false`: its verdict `undecided`, or it stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unanswered {
    Undecided(Undecided),
    Stopped(Stop),
}

impl Unanswered {
    /// The `undecided` reason's snake-case name; `None` for a stop.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Undecided(why) => Some(why.as_str()),
            Self::Stopped(_) => None,
        }
    }

    /// The snake-case name of the budget the evaluation stopped on; `None` for an `undecided`.
    pub fn stopped(&self) -> Option<&'static str> {
        match self {
            Self::Undecided(_) => None,
            Self::Stopped(stop) => Some(stop.as_str()),
        }
    }
}

/// An evaluation's outcome as a walk reads it: whether the condition holds, else why neither.
pub fn split_unanswered(evaluated: Result<Verdict, Stop>) -> Result<bool, Unanswered> {
    match evaluated {
        Ok(Verdict::True) => Ok(true),
        Ok(Verdict::False) => Ok(false),
        Ok(Verdict::Undecided(why)) => Err(Unanswered::Undecided(why)),
        Err(stop) => Err(Unanswered::Stopped(stop)),
    }
}

pub fn evaluate_condition<'a>(
    condition: &CompiledCondition,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Evaluation<'a> {
    let unresolved = |verdict| Evaluation {
        resolved: None,
        verdict,
    };
    // One step for the condition, whether or not this reader can use it.
    if let Err(stop) = budget.charge(1) {
        return unresolved(Err(stop));
    }
    let predicate = match &condition.0 {
        Ok(predicate) => predicate,
        Err(why) => return unresolved(Ok(Verdict::Undecided(*why))),
    };
    let value = match resolve_path(&predicate.path, environment, budget) {
        Ok((value, _)) => value,
        Err(stop) => return unresolved(Err(stop)),
    };
    let verdict = apply(&predicate.test, &value, budget);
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
) -> Result<Verdict, Stop> {
    budget.charge(1)?;
    match &condition.0 {
        Ok(predicate) => apply(&predicate.test, value, budget),
        Err(why) => Ok(Verdict::Undecided(*why)),
    }
}

// A comparing op reads the value its own way; `is_set` and the nodes read it as it is, so a
// path stopped before its end leaves them `undecided`.
fn apply(test: &Test, value: &Lookup, budget: &mut Budget) -> Result<Verdict, Stop> {
    match (test, read_stop_reason(value)) {
        (Test::Compare(op), _) => compare(op, value, budget),
        (_, Some(why)) => Ok(Verdict::Undecided(why)),
        (Test::IsSet, None) => Ok(build_verdict(is_set(value))),
        (Test::Not(child), None) => apply(child, value, budget).map(negate),
        (Test::Any(child), None) => apply_each(child, value, Logic::Or, budget),
        (Test::All(child), None) => apply_each(child, value, Logic::And, budget),
    }
}

// Something there, `null` and absent not: where the path reached its last step.
fn is_set(value: &Lookup) -> bool {
    !matches!(value, Lookup::Null) && !value.is_absent()
}

// Where the path stopped before its end, why what is there is unknown: past a stop, what's there
// can't be told; an unread body says why.
fn read_stop_reason(value: &Lookup) -> Option<Undecided> {
    match value {
        Lookup::Marker {
            marker,
            stopped: true,
        } => Some(read_undecided_reason(*marker).unwrap_or(Undecided::Ambiguous)),
        _ => None,
    }
}

// A marker standing for a value there that can't be told, or isn't read.
fn read_undecided_reason(marker: ValueMarker) -> Option<Undecided> {
    match marker {
        ValueMarker::Ambiguous => Some(Undecided::Ambiguous),
        ValueMarker::BodyUnread(why) => Some(Undecided::BodyUnread(why)),
        _ => None,
    }
}

fn negate(verdict: Verdict) -> Verdict {
    match verdict {
        Verdict::True => Verdict::False,
        Verdict::False => Verdict::True,
        undecided => undecided,
    }
}

// `child` on each item, a value not a list read as one; nothing there is `false`, before any item.
fn apply_each(
    child: &Test,
    value: &Lookup,
    logic: Logic,
    budget: &mut Budget,
) -> Result<Verdict, Stop> {
    if !is_set(value) {
        return Ok(Verdict::False);
    }
    let items = match value {
        Lookup::List(list) => list.iter(),
        value => Box::new(std::iter::once(value.clone())),
    };
    let verdicts = items.enumerate().map(|(position, item)| {
        // Charged as read, so a body's long list stops before it's held whole.
        budget.charge(1)?;
        Ok((position, apply(child, &item, budget)?))
    });
    combine_verdicts(verdicts, logic)
}

/// How verdicts combine.
#[derive(Clone, Copy)]
pub(crate) enum Logic {
    And,
    Or,
}

/// Verdicts by three-valued logic, each at its position: a deciding one (`false` for "and", `true`
/// for "or") ends it, an `undecided` doesn't; else the lowest position's `undecided`, else the
/// other verdict. A stop ends it.
pub(crate) fn combine_verdicts(
    verdicts: impl IntoIterator<Item = Result<(usize, Verdict), Stop>>,
    logic: Logic,
) -> Result<Verdict, Stop> {
    let deciding = match logic {
        Logic::And => Verdict::False,
        Logic::Or => Verdict::True,
    };
    let mut lowest: Option<(usize, Undecided)> = None;
    for verdict in verdicts {
        match verdict? {
            (_, verdict) if verdict == deciding => return Ok(deciding),
            (position, Verdict::Undecided(why)) if lowest.is_none_or(|(at, _)| position < at) => {
                lowest = Some((position, why));
            }
            _ => {}
        }
    }
    Ok(lowest.map_or(negate(deciding), |(_, why)| Verdict::Undecided(why)))
}

// What can't be told, or isn't read, is its own verdict whatever the comparing op. A list's items
// are read once, so the ops see them as values; one that can't be told makes the list so.
fn compare(op: &Op, value: &Lookup, budget: &mut Budget) -> Result<Verdict, Stop> {
    let value = &*read_for_ops(value);
    if let Some(why) = value.marker().and_then(read_undecided_reason) {
        return Ok(Verdict::Undecided(why));
    }
    let mut items = None;
    if let Lookup::List(list) = value {
        // Charged as read, so a body's long list stops before it's held whole.
        let read = list
            .iter()
            .map(|item| budget.charge(1).map(|()| item))
            .collect::<Result<Vec<_>, _>>()?;
        if read
            .iter()
            .any(|item| item.marker() == Some(ValueMarker::Ambiguous))
        {
            return Ok(Verdict::Undecided(Undecided::Ambiguous));
        }
        items = Some(read);
    }
    holds(op, value, items.as_deref(), budget).map(build_verdict)
}

fn build_verdict(holds: bool) -> Verdict {
    if holds { Verdict::True } else { Verdict::False }
}

// A comparing op reads `null` and `type_mismatch` as absent.
fn read_for_ops<'v, 'a>(value: &'v Lookup<'a>) -> Cow<'v, Lookup<'a>> {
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
) -> Result<bool, Stop> {
    Ok(match (op, value, items) {
        (Op::Eq { value: operand }, value, items) => equals_every(value, items, operand),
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
fn matches_glob(pattern: &str, value: &str, budget: &mut Budget) -> Result<bool, Stop> {
    // Charged with the pattern, since each literal searched costs its length too.
    budget.charge(1 + ((value.len() + pattern.len()) / BYTES_PER_STEP) as u64)?;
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
