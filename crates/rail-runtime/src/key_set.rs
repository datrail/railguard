//! The keys signed tickets are verified against, held for at most 900 s after the last good fetch.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ed25519_dalek::VerifyingKey;
use rail_model::policy::{DroppedKey, ParsedKeySet, parse_key_set};
use tokio::runtime::Handle;
use tracing::Level;

use crate::client::{FetchError, Limits, RailCenterClient, Response, Unread, read_ok};
use crate::clock::{Clock, Stamp};
use crate::holder::{Attempt, Health, Holder, Kind, Step};
use crate::repeats::{Repeats, Said, log_at};
use crate::retry::Jitter;

const ROUTE: &str = "/v1/jwks.json";

// A tenant publishes a few keys of under 200 bytes each: past this a body is a fault.
const LIMITS: Limits = Limits {
    deadline: Duration::from_secs(10),
    silence: Duration::from_secs(5),
    max_bytes: 64 * 1024,
};

// Rail Center publishes a scheduled key at least this long before it signs with it.
const REFRESH_INTERVAL: Duration = Duration::from_secs(300);

// How long a withdrawn key verifies at a gateway cut off from Rail Center: three refreshes.
const MAX_AGE: Duration = Duration::from_secs(900);

// For the whole holder, not per `kid`, since each unknown one may be invented.
const UNKNOWN_KID_SPACING: Duration = Duration::from_secs(30);

/// Where key sets come from: Rail Center, or a test's script.
pub trait KeySource: Send + Sync + 'static {
    /// One fetch, whatever its status: what each means is the holder's.
    fn fetch(&self) -> impl Future<Output = Result<Response, FetchError>> + Send;
}

/// This tenant's key set, fetched from Rail Center.
pub struct RailCenterKeys {
    pub client: RailCenterClient,
}

impl KeySource for RailCenterKeys {
    async fn fetch(&self) -> Result<Response, FetchError> {
        self.client.get(ROUTE, &[], LIMITS).await
    }
}

/// A key set as fetched.
#[derive(Debug)]
pub struct KeySet {
    /// By `kid`.
    pub keys: HashMap<String, VerifyingKey>,
    fetched_at: Stamp,
}

/// Keeps Rail Center's key set, for 900 s at most after the last good fetch; dropping it stops
/// the refreshes.
pub struct KeySetHolder {
    holder: Holder<Option<Arc<KeySet>>>,
    clock: Clock,
}

impl KeySetHolder {
    /// Starts fetching at once, on `runtime`, and again every 300 s; after any answer without a
    /// usable set it backs off from 5 s up to that, since a set lapses. `clock` ages the set, and
    /// `jitter` scales every wait.
    pub fn start(runtime: &Handle, source: impl KeySource, clock: Clock, jitter: Jitter) -> Self {
        let kind = Keys {
            source,
            clock: clock.clone(),
            dropped: Mutex::new(Repeats::new()),
        };
        Self {
            holder: Holder::start(runtime, kind, None, REFRESH_INTERVAL, jitter),
            clock,
        }
    }

    /// The set to verify with, or `None` if none was fetched or it's past its age, never
    /// waiting. The age is judged here, as it's read.
    pub fn keys(&self) -> Option<Arc<KeySet>> {
        fresh(&self.holder.snapshot(), &self.clock).cloned()
    }

    /// The set, once it holds `kid`. A `kid` not held asks for a refetch now, unless one started
    /// in the last 30 s, and waits up to `limit` for it: a replacement key signs as soon as it's
    /// published. It returns the set as it then is, which may still not hold `kid`.
    pub async fn wait_for_kid(&self, kid: &str, limit: Duration) -> Option<Arc<KeySet>> {
        let holds_kid = |held: &Option<Arc<KeySet>>| {
            fresh(held, &self.clock).is_some_and(|set| set.keys.contains_key(kid))
        };
        if !holds_kid(&self.holder.snapshot()) {
            self.holder.refetch_now(UNKNOWN_KID_SPACING);
            self.holder.wait_until(holds_kid, limit).await;
        }
        self.keys()
    }
}

// The set held, while it's within its age.
fn fresh<'a>(held: &'a Option<Arc<KeySet>>, clock: &Clock) -> Option<&'a Arc<KeySet>> {
    held.as_ref()
        .filter(|set| clock.now().duration_since(set.fetched_at) <= MAX_AGE)
}

struct Keys<S> {
    source: S,
    clock: Clock,
    // The entries the last fetches dropped: a payload refused in part.
    dropped: Mutex<Repeats<Vec<DroppedKey>>>,
}

// What one answer did, and the entries meant as keys it dropped.
struct Outcome {
    // The set now held and whether its keys changed, or why none replaced the one held.
    read: Result<(Arc<KeySet>, bool), Unread>,
    dropped: Vec<DroppedKey>,
}

impl<S: KeySource> Kind for Keys<S> {
    type Held = Option<Arc<KeySet>>;
    type Answer = Result<Response, FetchError>;
    type Outcome = Outcome;

    const WHAT: &'static str = "signing key set";

    // What's held lapses, so it's replaced as soon as Rail Center can.
    fn refusal_backs_off(&self, _held: &Self::Held) -> bool {
        true
    }

    fn fetch(&self) -> impl Future<Output = Self::Answer> + Send {
        self.source.fetch()
    }

    fn step(&self, held: &Self::Held, answer: Self::Answer) -> Step<Self::Held, Outcome> {
        let (keys, dropped) = match read_answer(answer) {
            // Rail Center publishes none while it signs nothing: an answer, but never one that
            // erases a set held.
            Ok(ParsedKeySet { keys, dropped })
                if keys.is_empty()
                    && dropped.is_empty()
                    && fresh(held, &self.clock).is_none_or(|set| set.keys.is_empty()) =>
            {
                (Ok(keys), dropped)
            }
            Ok(ParsedKeySet { keys, dropped }) if keys.is_empty() => {
                let unread = Unread::refused("the set holds no usable key".to_owned());
                (Err(unread), dropped)
            }
            Ok(ParsedKeySet { keys, dropped }) => (Ok(keys), dropped),
            Err(unread) => (Err(unread), Vec::new()),
        };
        let attempt = keys
            .as_ref()
            .map_or_else(Attempt::of, |_| Attempt::Succeeded);
        let read = keys.map(|keys| {
            // A set aged out holds nothing, so the next one is news.
            let changed = fresh(held, &self.clock).is_none_or(|set| set.keys != keys);
            let set = KeySet {
                keys,
                fetched_at: self.clock.now(),
            };
            (Arc::new(set), changed)
        });
        let next = read.as_ref().ok().map(|(set, _)| Some(Arc::clone(set)));
        Step {
            next,
            attempt,
            outcome: Outcome { read, dropped },
        }
    }

    fn health(&self, outcome: &Outcome, held: &Self::Held) -> Health {
        match &outcome.read {
            Ok((_, changed)) => Health::Holding { changed: *changed },
            Err(unread) => Health::Failed {
                cause: unread.cause.clone(),
                holds: fresh(held, &self.clock).is_some(),
            },
        }
    }

    fn report(&self, outcome: Outcome, held: &Self::Held, said: Said, retry: u64) {
        // A fetch that brought no set says nothing of its keys.
        if outcome.read.is_ok() || !outcome.dropped.is_empty() {
            self.report_dropped(&outcome.dropped);
        }
        match outcome.read {
            Ok((set, true)) if set.keys.is_empty() => log_at!(
                said.level,
                "Rail Center publishes no signing keys, so a signed ticket reads bad_signature"
            ),
            Ok((set, true)) => log_at!(
                said.level,
                kids = %format_kids(&set.keys),
                "holding a signing key set"
            ),
            Ok((set, false)) if said.recovered => log_at!(
                said.level,
                kids = %format_kids(&set.keys),
                "signing key set fetched again, unchanged"
            ),
            Ok((set, false)) => log_at!(
                said.level,
                kids = %format_kids(&set.keys),
                "signing key set unchanged"
            ),
            Err(Unread { reason, .. }) => match fresh(held, &self.clock) {
                Some(set) => log_at!(
                    said.level,
                    reason = %reason,
                    kids = %format_kids(&set.keys),
                    retry,
                    repeats = said.repeats,
                    "signing key set fetch failed; keeping the one held"
                ),
                None => log_at!(
                    said.level,
                    reason = %reason,
                    retry,
                    repeats = said.repeats,
                    "signing key set fetch failed; none is held, so every signed ticket reads \
                     bad_signature"
                ),
            },
        }
    }
}

impl<S> Keys<S> {
    // Rail Center publishes none it can't use, so one is a fault, or not its answer.
    fn report_dropped(&self, dropped: &[DroppedKey]) {
        let mut repeats = self.dropped.lock().unwrap_or_else(PoisonError::into_inner);
        if dropped.is_empty() {
            if repeats.clear(false).recovered {
                tracing::info!("the fetched signing key set drops no key now");
            }
            return;
        }
        let said = repeats.fault(dropped.to_vec(), Level::ERROR);
        for DroppedKey { kid, reason } in dropped {
            log_at!(
                said.level,
                kid = kid.as_deref(),
                reason,
                repeats = said.repeats,
                "dropping a signing key the fetched set lists"
            );
        }
    }
}

// The set an answer brings, or why none.
fn read_answer(answer: Result<Response, FetchError>) -> Result<ParsedKeySet, Unread> {
    let body = read_ok(answer)?;
    parse_key_set(&body).ok_or_else(|| {
        Unread::refused("the set isn't an object of keys, or two entries share a kid".to_owned())
    })
}

// Sorted, so the same set reads the same in every line.
fn format_kids(keys: &HashMap<String, VerifyingKey>) -> String {
    let mut kids: Vec<&str> = keys.keys().map(String::as_str).collect();
    kids.sort_unstable();
    kids.join(", ")
}
