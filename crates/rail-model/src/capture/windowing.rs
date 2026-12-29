//! Capture's windows over time: one open at a time, under what's held, a plan or why there's none,
//! closed when its time ends, what's held changes, the clock steps back more than a minute, or
//! capture stops; the next opened by the next `hold` told what's held. Its time, and so its
//! windows, go back only when the clock steps back more than a minute.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::document::{BodyUnreadReason, ClosedWindow, Span};
use super::held::{Held, NotCapturing};
use super::window::{Window, end_of};
use crate::keyed_hash::HashKey;
use crate::request::ObservedRequest;
use crate::timestamp::Timestamp;

// A clock stepped back by up to this behind the latest time written is read as that time, so
// windows never overlap; further back, it's read as it is, else the open window would stay open
// until the clock caught up.
const ABSORBED_STEP_BACK: Duration = Duration::from_secs(60);

/// The open window, if anything is held; `hold` is told what's held and the time, and closes the
/// window when its time is over.
#[derive(Debug)]
pub struct Windowing {
    // Every window's.
    hash_key: Arc<HashKey>,
    state: State,
}

#[derive(Debug)]
enum State {
    // Nothing held: the last closed window's end, if one closed, the latest time written.
    Idle(Option<SystemTime>),
    // Boxed, as the idle state is far smaller.
    Open(Box<Window>),
    // No plan applied, capturing nothing: why, and when the window opened, its latest time.
    NotCapturing {
        held: Arc<NotCapturing>,
        start: SystemTime,
    },
}

/// What became of the call.
#[derive(Debug)]
pub enum CallOutcome {
    /// Counted in the open window; why its body's values weren't told, if an entry could have
    /// taken it.
    Counted {
        body_unread: Option<BodyUnreadReason>,
    },
    /// No plan is applied.
    Dropped,
}

impl Default for State {
    fn default() -> Self {
        Self::Idle(None)
    }
}

impl Windowing {
    /// With nothing held, each window it opens hashing under `hash_key` and naming it.
    pub fn new(hash_key: Arc<HashKey>) -> Self {
        Self {
            hash_key,
            state: State::default(),
        }
    }

    /// Whether a window capturing calls is open: a plan was applied at the last `hold`.
    pub fn is_capturing(&self) -> bool {
        matches!(self.state, State::Open(_))
    }

    /// When the open window ends, if one is and its end is a time: when to call `hold` next, if
    /// nothing comes sooner.
    pub fn end(&self) -> Option<SystemTime> {
        match &self.state {
            State::Open(open) => open.end(),
            State::NotCapturing { held, start } => end_of(*start, held.window_seconds),
            State::Idle(_) => None,
        }
    }

    /// What's held at `now`, `None` once capture stops, a new `Arc` being a change. The open window
    /// closes if what's held changed or went, or its time is over, at the time read or its end if
    /// sooner; then, while anything is held, the next opens at the time read. A window not
    /// capturing is given only once it reaches its end: one cut short, as at a restart by the first
    /// plan fetched, is dropped. A clock up to `ABSORBED_STEP_BACK` (60 s) behind the latest time
    /// written reads as that time; one further back reads as it is, closing the open window at its
    /// latest time written and opening the next then, overlapping it.
    #[must_use = "a window it closed is lost unless it's sent"]
    pub fn hold(&mut self, held: Option<Held>, now: SystemTime) -> Option<ClosedWindow> {
        let at = self.read(now);
        if self.keeps(held.as_ref(), at) {
            return None;
        }
        let end = self.end();
        let (closed, latest) = match std::mem::take(&mut self.state) {
            State::Open(open) => {
                let closed = open.close(end.map_or(at, |end| at.min(end)));
                let latest = Some(closed.end());
                (Some(closed), latest)
            }
            State::NotCapturing { held, start } => match end.filter(|end| *end <= at) {
                Some(end) => {
                    let window = Span {
                        start: Timestamp(start),
                        end: Timestamp(end),
                    };
                    let closed = ClosedWindow::not_capturing(&held, self.hash_key.id(), window);
                    (Some(closed), Some(end))
                }
                None => (None, Some(at)),
            },
            State::Idle(latest) => (None, latest),
        };
        self.state = match held {
            Some(Held::Plan(plan)) => {
                State::Open(Box::new(Window::open(plan, Arc::clone(&self.hash_key), at)))
            }
            Some(Held::NotCapturing(held)) => State::NotCapturing { held, start: at },
            None => State::Idle(latest),
        };
        closed
    }

    /// Counts `call`, received at `now`, in the open window, if one capturing is; `hold`, told
    /// what's held and the same time first, closes a window the call's time or plan is past.
    pub fn record(&mut self, call: &ObservedRequest, now: SystemTime) -> CallOutcome {
        // Read as `hold` reads it, so the time stamped is the one `hold` kept the window open for.
        let at = self.read(now);
        debug_assert!(
            !self.is_capturing() || self.is_before_end(at),
            "not held first"
        );
        match &mut self.state {
            State::Open(open) => CallOutcome::Counted {
                body_unread: open.record(call, at),
            },
            State::NotCapturing { .. } | State::Idle(_) => CallOutcome::Dropped,
        }
    }

    /// Counts calls lost before reaching the open window: told before each `hold` or `record`,
    /// they count in the window capturing until then; with none, they're no window's.
    pub fn count_dropped(&mut self, calls: u64) {
        if let State::Open(open) = &mut self.state {
            open.count_dropped(calls);
        }
    }

    // Whether the open window stays open under `held` at `at`: what's held unchanged, and `at`
    // within its span, no earlier than its latest time written.
    fn keeps(&self, held: Option<&Held>, at: SystemTime) -> bool {
        let same = match (&self.state, held) {
            (State::Open(open), Some(Held::Plan(plan))) => Arc::ptr_eq(open.plan(), plan),
            (State::NotCapturing { held: open, .. }, Some(Held::NotCapturing(held))) => {
                Arc::ptr_eq(open, held)
            }
            _ => false,
        };
        same && self.latest().is_some_and(|latest| latest <= at) && self.is_before_end(at)
    }

    // Whether `at` is before the open window's end, if it has one.
    fn is_before_end(&self, at: SystemTime) -> bool {
        self.end().is_none_or(|end| at < end)
    }

    // The latest time written: a window not capturing writes none past its start.
    fn latest(&self) -> Option<SystemTime> {
        match &self.state {
            State::Open(open) => Some(open.latest()),
            State::NotCapturing { start, .. } => Some(*start),
            State::Idle(latest) => *latest,
        }
    }

    // The windowing's time for the clock reading `now`.
    fn read(&self, now: SystemTime) -> SystemTime {
        match self.latest() {
            Some(latest)
                if now
                    .checked_add(ABSORBED_STEP_BACK)
                    .is_some_and(|limit| (now..=limit).contains(&latest)) =>
            {
                latest
            }
            _ => now,
        }
    }
}
