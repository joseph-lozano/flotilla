//! What a thread's messages say in place of what boat doesn't keep (`flotilla_core::normalize`
//! turns boat's events into messages).

/// Shown in place of a turn's prompt when boat replaced it with its steer wrapper and this
/// machine didn't send it (decision a).
pub const PROMPT_NOT_KEPT: &str = "(original prompt not kept by boat)";

/// The status of a message boat never got.
pub const NOT_SENT: &str = "not sent";

/// A notice's status when the agent couldn't run because its sign-in on boat lapsed. The apps
/// offer [`BOAT_AGENTS_URL`] with it.
pub const SIGNIN_NOTICE: &str = "agent-signin";

/// boat's Agents page, where an agent's sign-in (a Claude or ChatGPT subscription) is renewed.
pub const BOAT_AGENTS_URL: &str = "https://boat.dev/dashboard?tab=agents";
