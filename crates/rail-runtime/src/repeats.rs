//! A fault said at its level once, then at DEBUG while it lasts, and at its level again every 10
//! minutes with the count turned down since; its end is said once, at INFO.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use tracing::Level;

// Past the retry ceiling (320 s, jittered up to 384 s), so a long outage is said at most this often.
const REPEAT_WINDOW: Duration = Duration::from_secs(600);

/// Logs at a level chosen at run time: `tracing`'s macros take a constant one.
#[doc(hidden)]
#[macro_export]
macro_rules! log_at {
    ($level:expr, $($line:tt)+) => {
        match $level {
            $crate::__tracing::Level::ERROR => $crate::__tracing::error!($($line)+),
            $crate::__tracing::Level::WARN => $crate::__tracing::warn!($($line)+),
            $crate::__tracing::Level::INFO => $crate::__tracing::info!($($line)+),
            $crate::__tracing::Level::DEBUG => $crate::__tracing::debug!($($line)+),
            $crate::__tracing::Level::TRACE => $crate::__tracing::trace!($($line)+),
        }
    };
}
pub(crate) use crate::log_at;

/// Logs a call site's line through its `Gate`, at `level` or turned down, with its `repeats`.
#[macro_export]
macro_rules! log_gated {
    ($gate:expr, $level:expr, $($line:tt)+) => {{
        let said = $gate.said($level);
        $crate::log_at!(said.level, repeats = said.repeats, $($line)+)
    }};
}
pub(crate) use crate::log_gated;

/// How a line is said.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Said {
    pub(crate) level: Level,
    /// The repeats turned down to DEBUG since the fault was last said at its level; `None`, so
    /// left out of the line, when there were none.
    pub(crate) repeats: Option<u64>,
    /// Whether this ends a fault.
    pub(crate) recovered: bool,
}

/// One owner's fault, told apart by its cause `C`.
pub(crate) struct Repeats<C> {
    fault: Option<Fault<C>>,
}

struct Fault<C> {
    cause: C,
    said_at: Instant,
    repeats: u64,
}

impl<C: PartialEq> Repeats<C> {
    pub(crate) fn new() -> Self {
        Self { fault: None }
    }

    /// How to say a fault with `cause`: at `level` if it's another cause than the last, or 10
    /// minutes have passed since it was said at it; else at DEBUG.
    pub(crate) fn fault(&mut self, cause: C, level: Level) -> Said {
        let now = Instant::now();
        let (level, repeats) = match &mut self.fault {
            Some(fault) if fault.cause == cause && now - fault.said_at < REPEAT_WINDOW => {
                fault.repeats += 1;
                (Level::DEBUG, None)
            }
            Some(fault) if fault.cause == cause => {
                fault.said_at = now;
                let repeats = std::mem::take(&mut fault.repeats);
                (level, (repeats > 0).then_some(repeats))
            }
            _ => {
                self.fault = Some(Fault {
                    cause,
                    said_at: now,
                    repeats: 0,
                });
                (level, None)
            }
        };
        Said {
            level,
            repeats,
            recovered: false,
        }
    }

    /// How to say what's no fault: at INFO if it ends one, else at DEBUG.
    pub(crate) fn clear(&mut self) -> Said {
        let recovered = self.fault.take().is_some();
        Said {
            level: if recovered { Level::INFO } else { Level::DEBUG },
            repeats: None,
            recovered,
        }
    }
}

/// One call site's line, said at its level once, then at DEBUG for 10 minutes, and at its level
/// again with the count turned down since: a fault met by every call says it once.
pub struct Gate(Mutex<Repeats<()>>);

/// How a gated line is said: as `Said`, with no end to say.
#[derive(Clone, Copy, Debug)]
pub struct Gated {
    pub level: Level,
    pub repeats: Option<u64>,
}

impl Default for Gate {
    fn default() -> Self {
        Self(Mutex::new(Repeats::new()))
    }
}

impl Gate {
    /// How to say the site's line, whose level is `level`.
    pub fn said(&self, level: Level) -> Gated {
        let mut repeats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Said { level, repeats, .. } = repeats.fault((), level);
        Gated { level, repeats }
    }
}
