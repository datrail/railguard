use std::sync::Arc;
use std::time::Duration;

use rail_model::policy::{
    CompiledBundle, EnforcementMode, Fallback, TicketClaim, accept_bundle, compile_bundle,
};
use rail_model::schema_version::SchemaVersion;
use serde::Deserialize;
use serde_json::Value;
use tokio::runtime::Handle;

use crate::bundle::BundleSource;
use crate::client::{Cause, FetchError, Response, Unread, read_ok};
use crate::holder::{Attempt, Health, Holder, Kind, Step};
use crate::peek::{peek, text};
use crate::repeats::{Said, log_at};
use crate::retry::Jitter;

/// A bundle that passed every check, compiled for judging.
#[derive(Debug)]
pub struct HeldBundle {
    pub compiled: CompiledBundle,
    /// Tells a changed bundle from the same one; it orders nothing.
    pub content_hash: String,
    pub schema_version: SchemaVersion,
    pub posture: Posture,
    /// The `iss` a signed ticket for this tenant carries: without it and `ticket_audience`, none
    /// is accepted.
    pub ticket_issuer: Option<String>,
    /// The `aud` a signed ticket for this tenant carries.
    pub ticket_audience: Option<String>,
}

/// How much of a verdict is acted on, and what the fallbacks decide, as the bundle says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Posture {
    pub mode: EnforcementMode,
    pub binding_fallback: Fallback,
    pub ticket_fallback: Fallback,
    /// For a call no verdict was reached for, acted on at `enforce`. Rail Center doesn't publish
    /// it yet, so it's `block`, as for a refusal.
    pub judge_fallback: Fallback,
}

impl Posture {
    // As the log tells it: the fallbacks only where they're acted on, at `enforce`.
    fn as_logged(self) -> (EnforcementMode, Option<(Fallback, Fallback)>) {
        let fallbacks = (self.mode == EnforcementMode::Enforce)
            .then_some((self.binding_fallback, self.ticket_fallback));
        (self.mode, fallbacks)
    }
}

// The last usable bundle; a failed fetch or a refused bundle never clears it.
type Held = Option<Arc<HeldBundle>>;

/// Keeps the last usable policy bundle through Rail Center failures, for ever; dropping it stops
/// the refreshes.
///
/// No bundle held is not an empty one, which would allow every call: it's that Rail Center hasn't
/// said what to enforce yet.
pub struct BundleHolder {
    holder: Holder<Held>,
}

impl BundleHolder {
    /// Starts fetching at once, on `runtime`, and again every `refresh_interval`; after a failure
    /// that may pass, or a refusal while none is held, it backs off from 5 s up to 320 s or the
    /// interval, if shorter. `jitter` scales every wait.
    pub fn start(
        runtime: &Handle,
        source: impl BundleSource,
        refresh_interval: Duration,
        jitter: Jitter,
    ) -> Self {
        let kind = Bundles { source };
        Self {
            holder: Holder::start(runtime, kind, None, refresh_interval, jitter),
        }
    }

    /// The bundle held, or `None` if none was ever usable, never waiting.
    pub fn snapshot(&self) -> Option<Arc<HeldBundle>> {
        self.holder.snapshot().as_ref().clone()
    }

    /// The bundle held, waiting up to `limit` while none is, if an attempt is in flight or due
    /// within it. It never starts a fetch.
    pub async fn wait_for_bundle(&self, limit: Duration) -> Option<Arc<HeldBundle>> {
        self.holder
            .wait_until(Option::is_some, limit)
            .await
            .as_ref()
            .clone()
    }
}

struct Bundles<S> {
    source: S,
}

// What one answer is: `Refused` blames the bundle Rail Center sent, `Failed` the fetch or its body.
enum Outcome {
    // The bundle held: an answer is only unchanged against one.
    Unchanged(Arc<HeldBundle>),
    Replaced {
        bundle: Arc<HeldBundle>,
        enabled_policies: usize,
        bindings: usize,
        // On a change only: most polls say what the last one said.
        posture_moved: bool,
        // The fields naming a ticket's `iss` or `aud` that aren't strings, held as unset.
        not_strings: Vec<&'static str>,
    },
    Refused(String),
    Failed(Unread),
}

impl<S: BundleSource> Kind for Bundles<S> {
    type Held = Held;
    type Answer = Result<Response, FetchError>;
    type Outcome = Outcome;

    const WHAT: &'static str = "policy bundle";
    // It doesn't lapse, so only with none held, at start, is one sought sooner.
    fn refusal_backs_off(&self, held: &Held) -> bool {
        held.is_none()
    }

    fn fetch(&self) -> impl Future<Output = Self::Answer> + Send {
        self.source.fetch()
    }

    fn step(&self, held: &Held, answer: Self::Answer) -> Step<Held, Outcome> {
        let outcome = read_answer(held.as_ref(), answer);
        let (next, attempt) = match &outcome {
            Outcome::Replaced { bundle, .. } => {
                (Some(Some(Arc::clone(bundle))), Attempt::Succeeded)
            }
            Outcome::Unchanged(_) => (None, Attempt::Succeeded),
            Outcome::Refused(_) => (None, Attempt::Refused),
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
            Outcome::Replaced { .. } => Health::Holding { changed: true },
            Outcome::Refused(reason) => Health::Failed(Cause::Refused(reason.clone())),
            Outcome::Failed(unread) => Health::Failed(unread.cause.clone()),
        }
    }

    fn holds(&self, held: &Held) -> bool {
        held.is_some()
    }

    fn report(&self, outcome: Outcome, held: &Held, said: Said, retry: u64) {
        let current = held.as_ref();
        match outcome {
            // Said once, so a recovery shows without a line every poll.
            Outcome::Unchanged(bundle) if said.recovered => log_at!(
                said.level,
                content_hash = %bundle.content_hash,
                "policy bundle fetched again, unchanged"
            ),
            Outcome::Unchanged(bundle) => log_at!(
                said.level,
                content_hash = %bundle.content_hash,
                "policy bundle unchanged"
            ),
            Outcome::Replaced {
                bundle,
                enabled_policies,
                bindings,
                posture_moved,
                not_strings,
            } => {
                let version = &bundle.schema_version;
                log_at!(
                    said.level,
                    content_hash = %bundle.content_hash,
                    schema_version = %format_args!("{}.{}", version.major, version.minor),
                    enabled_policies,
                    bindings,
                    "holding a policy bundle"
                );
                if posture_moved {
                    log_posture(bundle.posture);
                }
                for field in not_strings {
                    tracing::error!(
                        field,
                        "the policy bundle's field isn't a string; held as unset, so every signed \
                         ticket that verifies reads wrong_audience"
                    );
                }
            }
            Outcome::Refused(reason) => log_refused(current, &reason, said, retry),
            Outcome::Failed(Unread { reason, .. }) => {
                log_fetch_failed(current, &reason, said, retry);
            }
        }
    }
}

fn log_refused(current: Option<&Arc<HeldBundle>>, reason: &str, said: Said, retry: u64) {
    match current {
        Some(current) => log_at!(
            said.level,
            reason = %reason,
            content_hash = %current.content_hash,
            retry,
            repeats = said.repeats,
            "refusing the fetched policy bundle; keeping the one held"
        ),
        None => log_at!(
            said.level,
            reason = %reason,
            retry,
            repeats = said.repeats,
            "refusing the fetched policy bundle; none is held"
        ),
    }
}

fn log_fetch_failed(current: Option<&Arc<HeldBundle>>, reason: &str, said: Said, retry: u64) {
    match current {
        Some(current) => log_at!(
            said.level,
            reason = %reason,
            content_hash = %current.content_hash,
            retry,
            repeats = said.repeats,
            "policy bundle fetch failed; keeping the one held"
        ),
        None => log_at!(
            said.level,
            reason = %reason,
            retry,
            repeats = said.repeats,
            "policy bundle fetch failed; none is held"
        ),
    }
}

// What traffic now meets; what isn't held isn't said, since the holder doesn't know the caller's.
fn log_posture(posture: Posture) {
    match posture.mode {
        EnforcementMode::None => tracing::info!(
            enforcement = "none",
            "posture: Rail Center says judge nothing; every request is forwarded unjudged, and \
             polling goes on"
        ),
        EnforcementMode::Observe => tracing::info!(
            enforcement = "observe",
            "posture: every request is judged and its verdict logged; nothing is refused"
        ),
        EnforcementMode::Enforce => tracing::info!(
            enforcement = "enforce",
            binding_fallback = format_fallback(posture.binding_fallback),
            ticket_fallback = format_fallback(posture.ticket_fallback),
            "posture: every request is judged, and one denied is refused"
        ),
    }
}

fn format_fallback(fallback: Fallback) -> &'static str {
    match fallback {
        Fallback::Pass => "pass",
        Fallback::Block => "block",
    }
}

// The field read before the bundle is.
#[derive(Default, Deserialize)]
struct Peek {
    content_hash: Option<Value>,
}

fn read_answer(held: Option<&Arc<HeldBundle>>, answer: Result<Response, FetchError>) -> Outcome {
    let body = match read_ok(answer) {
        Ok(body) => body,
        Err(reason) => return Outcome::Failed(reason),
    };
    let (json, peek) = match peek::<Peek>(&body) {
        // An object whose peek isn't read: `accept_bundle` says what's wrong.
        Ok((json, peek)) => (json, peek.unwrap_or_default()),
        Err(reason) => return Outcome::Failed(Unread::refused(reason)),
    };
    // The hash covers every field that changes behaviour, so the same one is the bundle held.
    if let Some(held) = held
        && text(peek.content_hash.as_ref()) == Some(held.content_hash.as_str())
    {
        return Outcome::Unchanged(Arc::clone(held));
    }
    let bundle = match accept_bundle(json) {
        Ok(bundle) => bundle,
        Err(unaccepted) => return Outcome::Refused(unaccepted.to_string()),
    };
    let enabled_policies = bundle
        .policies
        .iter()
        .filter(|policy| policy.enabled)
        .count();
    let bindings = bundle.bindings.len();
    let not_strings = [
        ("ticket_issuer", &bundle.ticket_issuer),
        ("ticket_audience", &bundle.ticket_audience),
    ]
    .into_iter()
    .filter_map(|(field, claim)| (*claim == TicketClaim::NotAString).then_some(field))
    .collect();
    let posture = Posture {
        mode: bundle.enforcement.mode,
        binding_fallback: bundle.binding_fallback,
        ticket_fallback: bundle.ticket_fallback,
        judge_fallback: Fallback::Block,
    };
    Outcome::Replaced {
        bundle: Arc::new(HeldBundle {
            compiled: compile_bundle(&bundle),
            content_hash: bundle.content_hash,
            schema_version: bundle.schema_version,
            posture,
            ticket_issuer: bundle.ticket_issuer.as_str().map(str::to_owned),
            ticket_audience: bundle.ticket_audience.as_str().map(str::to_owned),
        }),
        enabled_policies,
        bindings,
        posture_moved: held.is_none_or(|held| held.posture.as_logged() != posture.as_logged()),
        not_strings,
    }
}
