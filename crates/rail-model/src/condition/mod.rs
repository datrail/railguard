//! Conditions: their grammar, their check against the authoring rules, and their evaluation.

mod budget;
mod check;
mod environment;
mod evaluate;
mod grammar;
mod path;
mod request_fields;
mod value;

pub use budget::{Budget, DEFAULT_STEP_LIMIT, Refusal};
pub use check::{
    ConditionProblem, LocationSegment, OperandShape, ProblemCode, ProblemScope, TicketClaimsSchema,
    check_condition,
};
pub use environment::Environment;
#[cfg(feature = "conformance")]
pub(crate) use evaluate::apply_condition;
pub use evaluate::{CompiledCondition, Evaluation, Verdict, compile_condition, evaluate_condition};
pub use grammar::{
    BodyPath, BodyStep, Condition, ConditionUse, Op, Path, Predicate, RequestPath, Scalar,
    TicketPath,
};
pub(crate) use path::resolve_path;
pub(crate) use value::Resolved;
#[cfg(feature = "conformance")]
pub(crate) use value::read_node;
pub use value::{BodyUnread, Fields, Items, Lookup, ValueMarker};
