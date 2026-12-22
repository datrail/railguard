//! Conditions: their grammar, their check against the authoring rules, and their evaluation.

mod budget;
mod check;
mod environment;
mod evaluate;
mod grammar;
mod path;
mod request_fields;
mod transform;
mod value;

pub use budget::{Budget, DEFAULT_STEP_LIMIT, Stop};
pub(crate) use check::find_compared_op;
pub use check::{
    ConditionProblem, LocationSegment, OperandShape, ProblemCode, ProblemScope, TicketClaimsSchema,
    check_condition,
};
pub use environment::Environment;
#[cfg(feature = "conformance")]
pub(crate) use evaluate::apply_condition;
pub use evaluate::{
    CompiledCondition, Evaluation, Unanswered, Undecided, Verdict, compile_condition,
    evaluate_condition, split_unanswered,
};
pub(crate) use evaluate::{Logic, combine_verdicts};
pub use grammar::{
    Condition, ConditionUse, Op, Path, Predicate, RequestField, Scalar, Source, Step, Test,
    Transform,
};
pub(crate) use path::resolve_path;
pub(crate) use value::Resolved;
#[cfg(feature = "conformance")]
pub(crate) use value::read_node;
pub use value::{BodyUnread, Fields, Items, Lookup, ValueMarker};

pub use crate::case::FoldedKey;
