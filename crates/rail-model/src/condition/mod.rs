//! Conditions: their grammar, their check against the authoring rules, and their evaluation.

mod check;
mod environment;
mod evaluate;
mod grammar;

pub use check::{
    ConditionProblem, LocationSegment, OperandShape, ProblemCode, ProblemScope, TicketClaimsSchema,
    check_condition,
};
pub use environment::Environment;
#[cfg(feature = "conformance")]
pub(crate) use evaluate::apply_condition;
pub(crate) use evaluate::resolve_path;
pub use evaluate::{
    BodyUnread, Budget, CompiledCondition, DEFAULT_STEP_LIMIT, Evaluation, Items, Lookup, Refusal,
    Verdict, compile_condition, evaluate_condition,
};
pub use grammar::{
    BodyPath, BodyStep, Condition, ConditionUse, Op, Path, Predicate, RequestPath, Scalar,
    TicketPath,
};
