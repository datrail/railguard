//! What both roles share once started: the Rail Center thread their holders run on, and stopping.

use crate::capture::{Capture, CaptureThread};
use crate::client::RailCenterClient;
use crate::rail_center::RailCenterSettings;
use crate::rail_center_thread::RailCenterThread;

/// Stops a role's capture, if it runs one, then its threads, once its server has drained.
pub struct RoleStop {
    pub(crate) capture: Option<(Capture, CaptureThread)>,
    pub(crate) rail_center: RailCenterThread,
}

impl RoleStop {
    /// Closes capture's open window and sends what's waiting, if the role captures, then stops
    /// the threads; it blocks, so it runs on a blocking thread.
    pub fn stop(self) {
        // The window's upload runs on Rail Center's thread, so that one stops last.
        if let Some((capture, capture_thread)) = self.capture {
            capture_thread.runtime().block_on(capture.stop());
            capture_thread.stop();
        }
        self.rail_center.stop();
    }
}

// The client every Rail Center call goes through, and the thread they run on.
pub(crate) fn start_rail_center(
    settings: &RailCenterSettings,
) -> Result<(RailCenterClient, RailCenterThread), String> {
    Ok((RailCenterClient::new(settings)?, RailCenterThread::start()?))
}
