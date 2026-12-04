//! The policy bundle, the judge, and tickets with their key sets.

mod bundle;
mod judge;
mod ticket;

/// The largest whole number a double holds exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

pub use bundle::{
    Action, Binding, BindingMode, Bundle, EndpointKey, Enforcement, EnforcementMode, Fallback,
    Policy, TicketClaim, UnacceptedBundle, UnusableBundle, accept_bundle,
};
pub use judge::{
    ChainOutcome, CompiledBundle, Decision, FallbackDenial, JudgingEnd, JudgingMode, Outcome,
    PassedBudget, Tracer, compile_bundle, judge, judge_traced,
};
pub use ticket::{
    DecodedTicket, DroppedKey, ParsedKeySet, SignedTicket, SignedTicketConfig, Ticket, TicketState,
    decode_ticket, parse_key_set, parse_ticket,
};
