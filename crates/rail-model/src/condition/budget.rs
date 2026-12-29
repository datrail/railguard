//! The steps one judgement may take, and why an evaluation stops.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The steps one judgement may take, unless the caller sets its own.
pub const DEFAULT_STEP_LIMIT: u64 = 100_000;

/// One step per 64 bytes of text scanned or copied.
pub(super) const BYTES_PER_STEP: usize = 64;

/// Counts the work of one judgement, so a hostile input stops at the same step on every host.
#[derive(Debug)]
pub struct Budget {
    limit: u64,
    steps: u64,
    stop: Option<Arc<AtomicBool>>,
}

impl Budget {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            steps: 0,
            stop: None,
        }
    }

    /// Spent at once when `stop` is set: a caller that no longer wants the judgement ends it.
    pub fn stopped_by(self, stop: Arc<AtomicBool>) -> Self {
        Self {
            stop: Some(stop),
            ..self
        }
    }

    pub(crate) fn charge(&mut self, steps: u64) -> Result<(), Stop> {
        self.steps = self.steps.saturating_add(steps);
        let stopped = || {
            self.stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed))
        };
        if self.steps > self.limit || stopped() {
            return Err(Stop::Steps);
        }
        Ok(())
    }

    /// Charges for reading `bytes` of text.
    pub(crate) fn charge_text(&mut self, bytes: usize) -> Result<(), Stop> {
        self.charge(1 + (bytes / BYTES_PER_STEP) as u64)
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new(DEFAULT_STEP_LIMIT)
    }
}

/// Why an evaluation ended before a verdict: a budget its caller set, spent. Never a verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The step budget spent, or the evaluation stopped by its caller.
    Steps,
    /// What it reads would pass the byte budget.
    Bytes,
}

impl Stop {
    /// Its snake-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steps => "steps",
            Self::Bytes => "bytes",
        }
    }
}
