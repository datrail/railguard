//! The proxy role started for a host: its ticket, capture plan and call records on the Rail Center
//! thread, capture on its own.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rail_model::keyed_hash::HashKey;

use crate::call_record::{CallRecordReporter, RailCenterCallRecords};
use crate::capture::{Capture, CaptureSender, CaptureThread};
use crate::capture_plan::{RailCenterCapturePlans, read_capture_plan_refresh};
use crate::capture_plan_holder::CapturePlanHolder;
use crate::config::{Refused, Settings};
use crate::gather::new_memory_budget;
use crate::hash_key::read_hash_key;
use crate::rail_center::RailCenterSettings;
use crate::retry::Jitter;
use crate::role::{RoleStop, start_rail_center};
use crate::ticket::{RailCenterTickets, TicketSettings, read_ticket_settings};
use crate::ticket_holder::TicketHolder;

/// What the proxy reads from Rail Center, beside its settings.
#[derive(Debug)]
pub struct ProxySettings {
    pub ticket: TicketSettings,
    /// How often the capture plan is fetched again, before jitter.
    pub capture_plan_refresh: Duration,
    /// What a plan's keyed hashes are made under, and each call record document names.
    pub hash_key: HashKey,
}

/// The ticket's settings, the plan's refresh and the hash key, judged whether or not Rail Center is used, which
/// `required` says; `None` if the host or sandbox is missing.
pub fn read_proxy_settings(
    settings: &mut Settings,
    required: bool,
) -> Result<Option<ProxySettings>, Refused> {
    let ticket = read_ticket_settings(settings, required);
    let used = matches!(ticket, Ok(Some(_)));
    let capture_plan_refresh = read_capture_plan_refresh(settings, used);
    let hash_key = read_hash_key(settings, required);
    let (ticket, capture_plan_refresh, hash_key) = (ticket?, capture_plan_refresh?, hash_key?);
    Ok(ticket.map(|ticket| ProxySettings {
        ticket,
        capture_plan_refresh,
        hash_key,
    }))
}

/// The proxy running: what its callouts read.
#[derive(Clone)]
pub struct Proxy {
    pub tickets: Arc<TicketHolder>,
    pub capture: CaptureSender,
}

impl Proxy {
    /// Whether the proxy is ready, holding a valid ticket, and its state in readiness's words.
    pub fn readiness(&self) -> (bool, &'static str) {
        self.tickets.readiness()
    }
}

/// Starts the proxy's holders, reporter and capture, a body past `max_body_bytes` or the memory
/// budget captured unread, and what stops them; calls only read what's held and hand calls over.
pub fn start_proxy(
    (rail_center, proxy): (RailCenterSettings, ProxySettings),
    max_body_bytes: usize,
) -> Result<(Proxy, RoleStop), String> {
    let (client, thread) = start_rail_center(&rail_center)?;
    let capture_thread = CaptureThread::start()?;
    let runtime = thread.runtime();
    let agent = proxy.ticket.agent;
    let tickets = TicketHolder::start(
        runtime,
        RailCenterTickets {
            client: client.clone(),
            agent: agent.clone(),
        },
        proxy.ticket.refresh_interval,
        Arc::new(SystemTime::now),
        Jitter::random(),
    );
    let plans = CapturePlanHolder::start(
        runtime,
        RailCenterCapturePlans {
            client: client.clone(),
            agent,
        },
        proxy.capture_plan_refresh,
        Jitter::random(),
    );
    let reporter = CallRecordReporter::start(
        runtime,
        RailCenterCallRecords { client },
        Arc::new(SystemTime::now),
        Jitter::random(),
    );
    let (capture, sender) = Capture::start(
        capture_thread.runtime(),
        plans,
        reporter,
        Arc::new(proxy.hash_key),
        Arc::new(SystemTime::now),
        max_body_bytes,
        new_memory_budget(),
    );
    let proxy = Proxy {
        tickets: Arc::new(tickets),
        capture: sender,
    };
    let stop = RoleStop {
        capture: Some((capture, capture_thread)),
        rail_center: thread,
    };
    Ok((proxy, stop))
}
