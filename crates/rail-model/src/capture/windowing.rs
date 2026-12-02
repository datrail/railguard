//! Capture's windows over time: one open at a time, under the plan held, closed when its time ends,
//! the plan changes or goes, the clock steps back more than a minute, or capture stops; the next
//! opened when it's next told the time, while a plan is held. Its time, and so its windows, go back
//! only when the clock steps back more than a minute.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::compile::CompiledPlan;
use super::window::{BodyUnreadReason, ClosedWindow, Window};
use crate::request::ObservedRequest;

// A clock stepped back by up to this behind the latest time written is read as that time, so
// windows never overlap; further back, it's read as it is, else the open window would stay open
// until the clock caught up.
const ABSORBED_STEP_BACK: Duration = Duration::from_secs(60);

/// The open window, if a plan is held; `hold` is told the plan held and the time, and closes the
/// window when its time is over.
#[derive(Debug)]
pub struct Windowing {
    state: State,
}

#[derive(Debug)]
enum State {
    /// No plan held: the last closed window's end, if one closed, the latest time written.
    Idle(Option<SystemTime>),
    // Boxed, as the idle state is far smaller.
    Open(Box<Window>),
}

impl Default for Windowing {
    fn default() -> Self {
        Self {
            state: State::Idle(None),
        }
    }
}

/// What became of the call.
#[derive(Debug)]
pub enum CallOutcome {
    /// Counted in the open window; why its body's values weren't told, if an entry could have
    /// taken it.
    Counted {
        body_unread: Option<BodyUnreadReason>,
    },
    /// No plan is held.
    Dropped,
}

impl Windowing {
    /// Whether a window is open: a plan was held when last told the time.
    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Open(_))
    }

    /// When the open window ends, if one is and its end is a time: when to call `hold` next, if
    /// nothing comes sooner.
    pub fn end(&self) -> Option<SystemTime> {
        match &self.state {
            State::Open(open) => open.end(),
            State::Idle(_) => None,
        }
    }

    /// The plan held at `now`, a new `Arc` being a new plan. The open window closes if the plan
    /// changed or went, or its time is over, at the time read or its end if sooner; then, while a
    /// plan is held, the next opens at the time read. A clock up to `ABSORBED_STEP_BACK` (60 s)
    /// behind the latest time written reads as that time; one further back reads as it is, closing
    /// the open window at its latest time written and opening the next then, overlapping it.
    #[must_use = "a window it closed is lost unless it's sent"]
    pub fn hold(
        &mut self,
        plan: Option<Arc<CompiledPlan>>,
        now: SystemTime,
    ) -> Option<ClosedWindow> {
        let at = self.read(now);
        let keep = match &self.state {
            State::Open(open) => {
                plan.as_ref()
                    .is_some_and(|plan| Arc::ptr_eq(open.plan(), plan))
                    && open.latest() <= at
                    && open.end().is_none_or(|end| at < end)
            }
            State::Idle(_) => false,
        };
        if keep {
            return None;
        }
        let (closed, latest) = match std::mem::replace(&mut self.state, State::Idle(None)) {
            State::Open(open) => {
                let end = open.end().map_or(at, |end| at.min(end));
                let closed = open.close(end);
                let latest = Some(closed.end());
                (Some(closed), latest)
            }
            State::Idle(latest) => (None, latest),
        };
        self.state = match plan {
            Some(plan) => State::Open(Box::new(Window::open(plan, at))),
            None => State::Idle(latest),
        };
        closed
    }

    /// Counts `call` in the open window, if one is, stamped at the time read: `hold`, told the
    /// same time first, closes a window whose time it's past.
    pub fn record(&mut self, call: &ObservedRequest, at: SystemTime) -> CallOutcome {
        let at = self.read(at);
        match &mut self.state {
            State::Open(open) => CallOutcome::Counted {
                body_unread: open.record(call, at),
            },
            State::Idle(_) => CallOutcome::Dropped,
        }
    }

    /// Counts calls lost before reaching the open window: told before each `hold` or `record`,
    /// they count in the window open until then; with none open, they're no window's.
    pub fn count_dropped(&mut self, calls: u64) {
        if let State::Open(open) = &mut self.state {
            open.count_dropped(calls);
        }
    }

    // The windowing's time for the clock reading `now`.
    fn read(&self, now: SystemTime) -> SystemTime {
        let latest = match &self.state {
            State::Open(open) => Some(open.latest()),
            State::Idle(latest) => *latest,
        };
        match latest {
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
