//! The gateway role started for a host: its holders and reporter on the Rail Center thread.

use std::sync::Arc;
use std::time::SystemTime;

use crate::bundle::{BundleSettings, RailCenterBundles};
use crate::bundle_holder::BundleHolder;
use crate::clock::Clock;
use crate::denial::{DenialReporter, RailCenterDenials};
use crate::gateway_call::{Gateway, GatewaySettings};
use crate::gather::new_memory_budget;
use crate::key_set::{KeySetHolder, RailCenterKeys};
use crate::rail_center::RailCenterSettings;
use crate::retry::Jitter;
use crate::role::{RoleStop, start_rail_center};

/// The gateway running: what its callouts judge with, and what stops it.
pub struct GatewayRole {
    pub gateway: Arc<Gateway>,
    pub stop: RoleStop,
}

// The bundle, the key set and the denial reports go through the Rail Center thread; calls only
// read what's held.
pub fn start_gateway(
    (rail_center, bundle): (RailCenterSettings, BundleSettings),
    settings: GatewaySettings,
) -> Result<GatewayRole, String> {
    let (client, thread) = start_rail_center(&rail_center)?;
    let runtime = thread.runtime();
    let bundles = Arc::new(BundleHolder::start(
        runtime,
        RailCenterBundles {
            client: client.clone(),
            gateway_slug: bundle.gateway_slug,
        },
        bundle.refresh_interval,
        Jitter::random(),
    ));
    let key_sets = Arc::new(KeySetHolder::start(
        runtime,
        RailCenterKeys {
            client: client.clone(),
        },
        Clock::system(),
        Jitter::random(),
    ));
    let reporter = Arc::new(DenialReporter::new(
        runtime,
        RailCenterDenials { client },
        Arc::new(SystemTime::now),
    ));
    let gateway = Gateway::new(
        bundles,
        key_sets,
        reporter,
        Arc::new(SystemTime::now),
        new_memory_budget(),
        settings,
    );
    Ok(GatewayRole {
        gateway: Arc::new(gateway),
        stop: RoleStop {
            capture: None,
            rail_center: thread,
        },
    })
}
