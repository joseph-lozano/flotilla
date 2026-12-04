//! Subagents as the harness itself records them (`flotilla_core::lineage` reads Claude Code's,
//! on the server).

/// Whether `flotilla_core::lineage::read` understands this provider's records.
pub fn reads(provider: &str) -> bool {
    matches!(provider, "codex" | "claude-code" | "opencode")
}
