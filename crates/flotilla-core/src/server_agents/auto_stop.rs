//! A VM stays up while a turn on the server runs in it.
//!
//! boat moves a VM's auto-stop deadline only while a prompt runs on boat itself: "Your own jobs
//! do not move the deadline. Examples are `boat exec` commands" (docs.boat.dev, Auto-stop). An
//! agent on the server works in its VM only through boat's exec API, so nothing moved the
//! deadline during its turn, and a turn longer than the idle stop had its VM stop under it.
//!
//! So while a turn runs, the server renews the VM's auto-stop every [`RENEW_EVERY`]: it sets
//! the auto-stop the VM already has again, which boat counts from now. The renewal changes no
//! setting (the sync sees nothing to set back), never shortens a deadline, and leaves a VM with
//! no auto-stop (Keep running) alone. If the server quits mid-turn the renewals stop with it,
//! and the VM stops one auto-stop after the last: it's never left up for good.

use crate::boat::{BoatClient, Sandbox, Ttl};
use crate::error::BoatError;
use std::time::{Duration, Instant};

/// How often a running turn renews its VM's auto-stop: well inside the shortest idle stop
/// (`IDLE_MINUTE_CHOICES`, 5 minutes), so a renewal that fails once has time to try again.
pub const RENEW_EVERY: Duration = Duration::from_secs(120);
/// How soon a renewal that failed is tried again.
pub const RETRY_EVERY: Duration = Duration::from_secs(20);

/// Push a VM's auto-stop deadline out by its own auto-stop, counted from now. `None` when
/// there's nothing to push: the VM has no auto-stop, or isn't up.
pub fn renew(boat: &BoatClient, sandbox_id: &str) -> Result<Option<Sandbox>, BoatError> {
    let sb = boat.get_sandbox(sandbox_id)?;
    let Some(ttl) = sb.ttl_seconds.and_then(|s| u32::try_from(s).ok()) else {
        return Ok(None);
    };
    if !sb.is_up() {
        return Ok(None);
    }
    boat.update_sandbox(sandbox_id, Ttl::Seconds(ttl), None)
        .map(Some)
}

/// Renew a VM's auto-stop at once, then every `every`, for as long as `running` says its turn
/// runs. A renewal that fails is tried again sooner ([`RETRY_EVERY`]).
pub fn keep_up(boat: &BoatClient, sandbox_id: &str, every: Duration, running: impl Fn() -> bool) {
    let tick = Duration::from_millis(500).min(every);
    let mut next = Instant::now();
    while running() {
        if Instant::now() >= next {
            next = Instant::now()
                + match renew(boat, sandbox_id) {
                    Ok(_) => every,
                    Err(e) => {
                        eprintln!("[server-agents] couldn't renew {sandbox_id}'s auto-stop: {e}");
                        RETRY_EVERY.min(every)
                    }
                };
        }
        std::thread::sleep(tick);
    }
}
