//! The capture plan: which calls the proxy records, and what of them; and the windows those calls
//! are counted in, one open at a time, each closed into a call record document.

mod call;
mod check;
mod compile;
mod document;
mod plan;
mod window;
mod windowing;

pub use call::{
    CapturedCall, KeptValue, MeasureReading, PathReading, RecordReading, Replacement, Taken,
    Untaken,
};
#[cfg(feature = "conformance")]
pub(crate) use call::{answer, capture_environment, read_record};
pub use check::{PlanCode, PlanProblem, PlanProblemCode, check_plan};
pub use compile::{CompiledEntry, CompiledPlan, EntryRefusal, compile_plan};

pub use document::{BodyUnreadReason, ClosedWindow, Document};
#[cfg(feature = "conformance")]
pub(crate) use plan::read_record_path;
pub use plan::{
    CatchAll, ContextKey, Entry, InvalidPlan, KeyFunction, Measure, MeasureFunction, OnMaxGroups,
    Plan, PlanBudget, Record, UnacceptedPlan, accept_plan, parse_plan,
};
pub use window::Window;
pub use windowing::{CallOutcome, Windowing};
