//! Calls to hand over and capture started on scripted plans, for the capture task's tests.
// Shared by both test binaries, and each uses only part of it.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use rail_model::body::{BodyRead, ByteBudget, Unread};
use rail_model::keyed_hash::HashKey;
use rail_model::request::ObservedRequest;
use rail_runtime::{Capture, CaptureSender};
use serde_json::json;
use tokio::runtime::Handle;

use crate::call_record_center::Center;
use crate::capture_plans::{MINUTE, hash, ok, plan, start};
use crate::holder::TestClock;
use crate::scripted::{Answer, Script};

pub fn post(path: &str, body: BodyRead) -> ObservedRequest {
    ObservedRequest::new(
        b"api.github.com".to_vec(),
        b"POST".to_vec(),
        path.as_bytes().to_vec(),
        Vec::new(),
        body,
        0,
        &ByteBudget::new(usize::MAX),
    )
}

// A call no entry of the vectors' plan takes: the catch-all's.
pub fn to_catch_all() -> ObservedRequest {
    post("/a", BodyRead::Unread(Unread::NotSent))
}

// Capture under the plans `answers` gives, refetched every minute, reporting to `center`.
pub fn capture(
    clock: &TestClock,
    answers: impl Fn(usize) -> Answer + Send + Sync + 'static,
    center: &Center,
) -> (Capture, CaptureSender) {
    capture_every(clock, MINUTE, answers, center)
}

pub fn capture_every(
    clock: &TestClock,
    refresh_interval: Duration,
    answers: impl Fn(usize) -> Answer + Send + Sync + 'static,
    center: &Center,
) -> (Capture, CaptureSender) {
    let plans = start(&Script::new(clock, answers), refresh_interval);
    Capture::start(
        &Handle::current(),
        plans,
        center.start(clock),
        a_key(),
        clock.wall(),
        usize::MAX,
        ByteBudget::new(usize::MAX),
    )
}

// A key for these tests alone, public as it is.
pub fn a_key() -> Arc<HashKey> {
    Arc::new(HashKey::new([7; 32]))
}

// The vectors' plan, with 900 s windows.
pub fn a_plan() -> Answer {
    ok(&plan(&hash('a'), json!({})))
}
