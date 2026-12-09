use std::sync::Arc;
use std::time::Duration;

use rail_model::agent::AgentId;
use rail_model::capture::{
    CompiledEntry, CompiledPlan, EntryRefusal, Held, NotApplied, NotCapturing, UnacceptedPlan,
    accept_plan, compile_plan,
};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::capture_plan::CapturePlanSource;
use crate::client::{Cause, FetchError, Response, Unread, read_ok};
use crate::holder::{Attempt, Health, Holder, Kind, Step};
use crate::peek::{peek, text};
use crate::repeats::{Said, log_at};
use crate::retry::Jitter;

const HASH_PREFIX: &str = "sha256:";
const HASH_HEX_DIGITS: usize = 64;

// The windows' length while no plan was ever applied, as the field reference has it.
const NO_PLAN_WINDOW_SECONDS: u32 = 900;

/// Keeps the capture plan applied through Rail Center failures and plans refused, for ever, until
/// Rail Center sends another it applies or says there's none; while none is applied, it holds why:
/// none yet or a 204, or the last plan refused. Dropping it stops the refreshes.
pub struct CapturePlanHolder {
    holder: Holder<Held>,
}

impl CapturePlanHolder {
    /// Starts fetching the source's agent's plan at once, on `runtime`, and again every
    /// `refresh_interval`; after a failure that may pass, or a refusal while none is applied, it backs
    /// off from 5 s up to 320 s or the interval, if shorter. `jitter` scales every wait.
    pub fn start(
        runtime: &Handle,
        source: impl CapturePlanSource,
        refresh_interval: Duration,
        jitter: Jitter,
    ) -> Self {
        let initial = Held::NotCapturing(Arc::new(NotCapturing {
            agent: source.agent().clone(),
            why: NotApplied::NoPlan,
            window_seconds: NO_PLAN_WINDOW_SECONDS,
        }));
        let kind = CapturePlans { source };
        Self {
            holder: Holder::start(runtime, kind, initial, refresh_interval, jitter),
        }
    }

    /// The plan to capture under, or why none is, never waiting; a new `Arc` only when it changes,
    /// so `Windowing` tells a change by pointer.
    pub fn snapshot(&self) -> Held {
        self.holder.snapshot().as_ref().clone()
    }

    /// Changes each time something else comes to be held; closed once the refreshes stop.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.holder.changes()
    }
}

struct CapturePlans<S> {
    source: S,
}

// What one answer is: `Refused` blames the plan Rail Center sent, `Failed` the fetch or its body.
enum Outcome {
    // The plan held: an answer is only unchanged against one.
    Unchanged(Arc<CompiledPlan>),
    Replaced(Arc<CompiledPlan>),
    NoPlan,
    Refused {
        unaccepted: UnacceptedPlan,
        refused_hash: String,
    },
    Failed(Unread),
}

impl<S: CapturePlanSource> Kind for CapturePlans<S> {
    type Held = Held;
    type Answer = Result<Response, FetchError>;
    type Outcome = Outcome;

    const WHAT: &'static str = "capture plan";
    // It doesn't lapse, so only with none applied is one sought sooner: at start, or after a 204.
    fn refusal_backs_off(&self, held: &Held) -> bool {
        held.plan().is_none()
    }

    fn fetch(&self) -> impl Future<Output = Self::Answer> + Send {
        self.source.fetch()
    }

    fn step(&self, held: &Held, answer: Self::Answer) -> Step<Held, Outcome> {
        let agent = self.source.agent();
        let outcome = read_answer(held.plan(), agent, answer);
        let (next, attempt) = match &outcome {
            Outcome::Replaced(plan) => (Some(Held::Plan(Arc::clone(plan))), Attempt::Succeeded),
            Outcome::NoPlan => (
                not_capturing(held, agent, NotApplied::NoPlan),
                Attempt::Succeeded,
            ),
            Outcome::Unchanged(_) => (None, Attempt::Succeeded),
            // A plan applied keeps capturing: the refusal is only said.
            Outcome::Refused { .. } if held.plan().is_some() => (None, Attempt::Refused),
            Outcome::Refused {
                unaccepted,
                refused_hash,
            } => {
                let why = unaccepted.not_applied(refused_hash.clone());
                (not_capturing(held, agent, why), Attempt::Refused)
            }
            Outcome::Failed(unread) => (None, Attempt::of(unread)),
        };
        Step {
            next,
            attempt,
            outcome,
        }
    }

    fn health(&self, outcome: &Outcome) -> Health {
        match outcome {
            Outcome::Unchanged(_) => Health::Holding { changed: false },
            Outcome::Replaced(_) => Health::Holding { changed: true },
            Outcome::NoPlan => Health::Absent,
            Outcome::Refused { unaccepted, .. } => {
                Health::Failed(Cause::Refused(unaccepted.to_string()))
            }
            Outcome::Failed(unread) => Health::Failed(unread.cause.clone()),
        }
    }

    fn holds(&self, held: &Held) -> bool {
        held.plan().is_some()
    }

    fn report(&self, outcome: Outcome, held: &Held, said: Said, retry: u64) {
        let current = held.plan();
        match outcome {
            // Said once, so a recovery shows without a line every poll.
            Outcome::Unchanged(plan) if said.recovered => log_at!(
                said.level,
                content_hash = %plan.plan().content_hash,
                "capture plan fetched again, unchanged"
            ),
            Outcome::Unchanged(plan) => log_at!(
                said.level,
                content_hash = %plan.plan().content_hash,
                "capture plan unchanged"
            ),
            Outcome::Replaced(plan) => {
                let read = plan.plan();
                log_at!(
                    said.level,
                    content_hash = %read.content_hash,
                    plan_version = read.plan_version,
                    window_seconds = read.window_seconds,
                    entries = read.entries.len(),
                    refused_entries = plan.refused().count(),
                    entries_skipped = plan.entries_skipped(),
                    "holding a capture plan"
                );
                // Once per plan: each calls for its own fix in the plan.
                for (entry, refused) in plan.refused() {
                    log_refused_entry(entry, refused);
                }
            }
            Outcome::NoPlan => log_at!(
                said.level,
                repeats = said.repeats,
                "Rail Center holds no capture plan for this agent; capturing nothing"
            ),
            Outcome::Refused {
                unaccepted,
                refused_hash,
            } => log_refused(current, &unaccepted.to_string(), &refused_hash, said, retry),
            Outcome::Failed(Unread { reason, .. }) => {
                log_fetch_failed(current, &reason, said, retry);
            }
        }
    }
}

// Held instead of `held` for `why`, in windows of the last plan applied's length; `None` for no change.
fn not_capturing(held: &Held, agent: &AgentId, why: NotApplied) -> Option<Held> {
    let window_seconds = match held {
        Held::Plan(plan) => plan.plan().window_seconds,
        Held::NotCapturing(held) if held.why == why => return None,
        Held::NotCapturing(held) => held.window_seconds,
    };
    Some(Held::NotCapturing(Arc::new(NotCapturing {
        agent: agent.clone(),
        why,
        window_seconds,
    })))
}

// Where in its `match` and why, as a plan writes them: the location a list, the refusal its name.
fn log_refused_entry(entry: &CompiledEntry, refused: &EntryRefusal) {
    let location = serde_json::to_string(&refused.location).unwrap_or_default();
    let refusal = serde_json::to_value(refused.refusal).unwrap_or_default();
    tracing::error!(
        entry_id = entry.id(),
        location,
        refusal = refusal.as_str().unwrap_or_default(),
        "a capture plan entry takes no call: a condition in it can't be evaluated"
    );
}

fn log_refused(
    current: Option<&Arc<CompiledPlan>>,
    reason: &str,
    refused_hash: &str,
    said: Said,
    retry: u64,
) {
    match current {
        Some(current) => log_at!(
            said.level,
            reason,
            refused_hash,
            content_hash = %current.plan().content_hash,
            retry,
            repeats = said.repeats,
            "refusing the fetched capture plan; keeping the one held"
        ),
        None => log_at!(
            said.level,
            reason,
            refused_hash,
            retry,
            repeats = said.repeats,
            "refusing the fetched capture plan; none is applied"
        ),
    }
}

fn log_fetch_failed(current: Option<&Arc<CompiledPlan>>, reason: &str, said: Said, retry: u64) {
    match current {
        Some(current) => log_at!(
            said.level,
            reason,
            content_hash = %current.plan().content_hash,
            retry,
            repeats = said.repeats,
            "capture plan fetch failed; keeping the one held"
        ),
        None => log_at!(
            said.level,
            reason,
            retry,
            repeats = said.repeats,
            "capture plan fetch failed; none is applied"
        ),
    }
}

// The fields read before the plan is, each as found, since a plan of another shape may hold any of
// them as anything.
#[derive(Deserialize)]
struct Peek {
    content_hash: Option<Value>,
    agent: Option<Value>,
}

fn read_answer(
    held: Option<&Arc<CompiledPlan>>,
    agent: &AgentId,
    answer: Result<Response, FetchError>,
) -> Outcome {
    if let Ok(Response {
        status: StatusCode::NO_CONTENT,
        ..
    }) = answer
    {
        return Outcome::NoPlan;
    }
    let body = match read_ok(answer) {
        Ok(body) => body,
        Err(unread) => return Outcome::Failed(unread),
    };
    let failed = |reason| Outcome::Failed(Unread::refused(reason));
    let not_a_plan = |reason| {
        failed(format!(
            "the capture plan isn't an object with one of each field read before it is ({reason})"
        ))
    };
    let (json, peek) = match peek::<Peek>(&body) {
        Ok((json, Ok(peek))) => (json, peek),
        Ok((_, Err(reason))) => return not_a_plan(reason),
        Err(reason) => return failed(reason),
    };
    // Every reading of a plan is told by its hash, so one without a readable hash is a failed fetch.
    let Some(content_hash) = text(peek.content_hash.as_ref()).filter(|hash| is_content_hash(hash))
    else {
        return failed(format!(
            "the capture plan's content_hash isn't {HASH_PREFIX} and {HASH_HEX_DIGITS} lower-case \
             hex digits"
        ));
    };
    // The hash covers every field, so the same one is the plan held, whatever it was read as.
    if let Some(held) = held
        && held.plan().content_hash == content_hash
    {
        return Outcome::Unchanged(Arc::clone(held));
    }
    let named = peek
        .agent
        .as_ref()
        .and_then(|agent| AgentId::deserialize(agent).ok());
    if named.is_some_and(|named| named != *agent) {
        return failed(format!(
            "the capture plan names another agent than host_id {} and sandbox_name {}",
            agent.host_id, agent.sandbox_name
        ));
    }
    match accept_plan(json) {
        Ok(plan) => Outcome::Replaced(Arc::new(compile_plan(plan))),
        Err(unaccepted) => Outcome::Refused {
            unaccepted,
            refused_hash: content_hash.to_owned(),
        },
    }
}

fn is_content_hash(text: &str) -> bool {
    text.strip_prefix(HASH_PREFIX).is_some_and(|hex| {
        hex.len() == HASH_HEX_DIGITS
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}
