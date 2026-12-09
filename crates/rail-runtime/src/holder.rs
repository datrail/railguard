//! One shape for what Rail Center hands out: a value read lock-free, replaced by one refresh loop.

use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::{Arc, Weak};
use std::task::Poll;
use std::time::Duration;

use arc_swap::ArcSwap;
use rail_model::sanitize::sanitize;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::{Instant, timeout_at};
use tracing::Level;

use crate::client::{Cause, Unread};
use crate::repeats::{Repeats, Said, log_at};
use crate::retry::{Backoff, FLOOR, Jitter, round_to_seconds};

// A day: a ticket lives no longer, and a bundle polled less often is surely a mistake.
const MAX_REFRESH_INTERVAL: Duration = Duration::from_secs(86_400);

/// One kind of value: how it's fetched, and what an answer makes of what's held.
pub(crate) trait Kind: Send + Sync + 'static {
    type Held: Send + Sync + 'static;
    type Answer: Send;
    type Outcome: Send;

    /// Names the kind in the loop's own log lines.
    const WHAT: &'static str;

    fn fetch(&self) -> impl Future<Output = Self::Answer> + Send;

    /// What `answer` does to `held`. A panic here, or polling `fetch`, is a failed attempt.
    fn step(&self, held: &Self::Held, answer: Self::Answer) -> Step<Self::Held, Self::Outcome>;

    /// Whether a refusal, with `held` held, is asked again sooner, as a failure is; else after the
    /// period, since asking sooner can't change Rail Center's answer.
    fn refusal_backs_off(&self, held: &Self::Held) -> bool;

    /// A cap on the wait before the next attempt, from what's held, after a panic too.
    fn wait_at_most(&self, _held: &Self::Held) -> Option<Duration> {
        None
    }

    /// What `outcome` says of the kind's state, which decides how its line is said.
    fn health(&self, outcome: &Self::Outcome) -> Health;

    /// Whether `held` is usable: failing once it's lost is another fault than while it's kept.
    fn holds(&self, held: &Self::Held) -> bool;

    /// Logs what a step did as `said`, once the wait before the next attempt is known, in whole
    /// seconds.
    fn report(&self, outcome: Self::Outcome, held: &Self::Held, said: Said, retry: u64);
}

/// What an outcome says of a kind's state.
pub(crate) enum Health {
    /// An answer used; `changed` if another value is held: said at INFO, else at DEBUG.
    Holding { changed: bool },
    /// Rail Center holds none for this agent: said at WARN, its repeats turned down.
    Absent,
    /// No answer, an error status, or a payload refused: said at ERROR, its repeats turned down.
    Failed(Cause),
}

// A holder's faults, as its repeats are told.
#[derive(PartialEq)]
enum Fault {
    Absent,
    // `holds`: whether a usable value is kept through it.
    Failed { cause: Cause, holds: bool },
    Panicked,
}

/// What one attempt decided.
pub(crate) struct Step<T, O> {
    /// The value to hold from now on; `None` keeps the one held.
    pub(crate) next: Option<T>,
    pub(crate) attempt: Attempt,
    pub(crate) outcome: O,
}

/// What an attempt was, for the wait before the next.
#[derive(PartialEq)]
pub(crate) enum Attempt {
    Succeeded,
    /// Rail Center's answer, with nothing usable: it backs off only where the kind's
    /// `refusal_backs_off` says so.
    Refused,
    /// No answer, or one that may pass: backs off.
    Failed,
}

impl Attempt {
    /// An answer that brought nothing usable: a failure if it may pass, else a refusal.
    pub(crate) fn of(unread: &Unread) -> Self {
        if unread.transient {
            Self::Failed
        } else {
            Self::Refused
        }
    }
}

/// A refresh interval as set: whole seconds, from the 5 s floor to a day.
pub(crate) fn parse_refresh_interval(text: &str) -> Result<Duration, String> {
    match text.parse::<u64>().map(Duration::from_secs) {
        // The holder never refreshes faster, so a lower interval would be silently raised.
        Ok(interval) if (FLOOR..=MAX_REFRESH_INTERVAL).contains(&interval) => Ok(interval),
        _ => Err(format!(
            "must be a whole number of seconds, from {} to {}, got: {}",
            FLOOR.as_secs(),
            MAX_REFRESH_INTERVAL.as_secs(),
            sanitize(text)
        )),
    }
}

// Where the loop is, for a reader deciding whether waiting can bring anything.
#[derive(Clone, Copy)]
enum Progress {
    InFlight,
    // `started`: when the attempt that just ended began.
    NextAt { next: Instant, started: Instant },
}

/// A value fetched and refreshed on `runtime`; dropping it stops the refreshes.
pub(crate) struct Holder<T> {
    held: Arc<ArcSwap<T>>,
    // Marked each time another value is held.
    stored: watch::Receiver<()>,
    progress: watch::Receiver<Progress>,
    // Weak, so the sender goes with the loop and a waiter sees the loop is gone.
    publish: Weak<watch::Sender<Progress>>,
    refresh: AbortHandle,
}

impl<T: Send + Sync + 'static> Holder<T> {
    /// Holds `initial` and fetches at once, then again every `period` from the start of an attempt
    /// that doesn't back off; one that does waits 5 s, doubling, up to 320 s or the period.
    pub(crate) fn start<K: Kind<Held = T>>(
        runtime: &Handle,
        kind: K,
        initial: T,
        period: Duration,
        jitter: Jitter,
    ) -> Self {
        let held = Arc::new(ArcSwap::from_pointee(initial));
        let (store, stored) = watch::channel(());
        let (publish, progress) = watch::channel(Progress::InFlight);
        let publish = Arc::new(publish);
        let weak = Arc::downgrade(&publish);
        let refresh = runtime
            .spawn(run(kind, Arc::clone(&held), store, publish, period, jitter))
            .abort_handle();
        Self {
            held,
            stored,
            progress,
            publish: weak,
            refresh,
        }
    }

    /// What's held now, never waiting.
    pub(crate) fn snapshot(&self) -> Arc<T> {
        self.held.load_full()
    }

    /// Changes each time another value is held, so a reader can wait for one rather than poll;
    /// closed once the refreshes stop.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.stored.clone()
    }

    /// What's held once `holds` it, or once `limit` has passed, or at once if no attempt is in
    /// flight or due before then. It never starts a fetch, and is awaited on the caller's runtime.
    pub(crate) async fn wait_until(&self, holds: impl Fn(&T) -> bool, limit: Duration) -> Arc<T> {
        let deadline = Instant::now() + limit;
        let mut progress = self.progress.clone();
        loop {
            // Before what's held: the loop stores a value before it says the attempt ended.
            let at = *progress.borrow_and_update();
            let held = self.snapshot();
            let attempt_due = match at {
                Progress::InFlight => true,
                Progress::NextAt { next, .. } => next < deadline,
            };
            if holds(&held) || !attempt_due {
                return held;
            }
            // The limit passed, or the loop is gone.
            if !timeout_at(deadline, progress.changed())
                .await
                .is_ok_and(|changed| changed.is_ok())
            {
                return self.snapshot();
            }
        }
    }

    /// Brings the next attempt forward to now, unless one is in flight or the last started within
    /// `spacing`, the backoff notwithstanding. A reader then waits for it with `wait_until`.
    pub(crate) fn refetch_now(&self, spacing: Duration) {
        let Some(publish) = self.publish.upgrade() else {
            return;
        };
        let now = Instant::now();
        // Read and changed under the watch's lock, so concurrent callers bring one attempt.
        publish.send_if_modified(|progress| match progress {
            Progress::NextAt { next, started } if *next > now && now - *started >= spacing => {
                *next = now;
                true
            }
            _ => false,
        });
    }
}

impl<T> Drop for Holder<T> {
    fn drop(&mut self) {
        self.refresh.abort();
    }
}

// The one writer.
async fn run<K: Kind>(
    kind: K,
    held: Arc<ArcSwap<K::Held>>,
    store: watch::Sender<()>,
    publish: Arc<watch::Sender<Progress>>,
    period: Duration,
    jitter: Jitter,
) {
    let mut progress = publish.subscribe();
    let mut backoff = Backoff::new(jitter);
    let mut repeats = Repeats::new();
    loop {
        publish.send_replace(Progress::InFlight);
        let started = Instant::now();
        let step = attempt(&kind, &held).await;
        let took = started.elapsed();
        let (outcome, attempted) = match step {
            Some(step) => {
                if let Some(next) = step.next {
                    held.store(Arc::new(next));
                    store.send_replace(());
                }
                (Some(step.outcome), step.attempt)
            }
            None => {
                let said = repeats.fault(Fault::Panicked, Level::ERROR);
                // Not the panic's message, which may quote what Rail Center sent.
                log_at!(
                    said.level,
                    repeats = said.repeats,
                    "a {} refresh attempt panicked; keeping what's held",
                    K::WHAT
                );
                (None, Attempt::Failed)
            }
        };
        let current = held.load();
        let backs_off = match attempted {
            Attempt::Failed => true,
            Attempt::Refused => kind.refusal_backs_off(&current),
            Attempt::Succeeded => false,
        };
        let scheduled = if backs_off {
            backoff.count_failure();
            backoff.wait_at_most(period)
        } else {
            backoff.reset();
            // A period runs from the start of the attempt, so a slow fetch doesn't shift the
            // cadence.
            backoff.jittered(period).saturating_sub(took)
        };
        // The kind's cap after the jitter, so it's never exceeded; then the floor.
        let at_most = kind.wait_at_most(&current).unwrap_or(Duration::MAX);
        let wait = scheduled.min(at_most).max(FLOOR);
        if let Some(outcome) = outcome {
            let said = match kind.health(&outcome) {
                Health::Holding { changed } => repeats.clear(changed),
                Health::Absent => repeats.fault(Fault::Absent, Level::WARN),
                Health::Failed(cause) => {
                    let holds = kind.holds(&current);
                    repeats.fault(Fault::Failed { cause, holds }, Level::ERROR)
                }
            };
            kind.report(outcome, &current, said, round_to_seconds(wait));
        }
        // Not held across the sleep below.
        drop(current);
        publish.send_replace(Progress::NextAt {
            next: Instant::now() + wait,
            started,
        });
        sleep_until_due(&mut progress).await;
    }
}

// Until the next attempt is due, which `refetch_now` may bring forward.
async fn sleep_until_due(progress: &mut watch::Receiver<Progress>) {
    loop {
        let Progress::NextAt { next, .. } = *progress.borrow_and_update() else {
            return;
        };
        if timeout_at(next, progress.changed()).await.is_err() {
            return;
        }
    }
}

// One fetch and its step, `None` if either panicked.
async fn attempt<K: Kind>(kind: &K, held: &ArcSwap<K::Held>) -> Option<Step<K::Held, K::Outcome>> {
    let mut fetch = pin!(kind.fetch());
    // A panicking future is never polled again: it's dropped as soon as this returns.
    let answer =
        poll_fn(
            |context| match catch_unwind(AssertUnwindSafe(|| fetch.as_mut().poll(context))) {
                Ok(poll) => poll.map(Some),
                Err(_) => Poll::Ready(None),
            },
        )
        .await?;
    catch_unwind(AssertUnwindSafe(|| kind.step(&held.load(), answer))).ok()
}
