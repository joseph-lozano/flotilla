//! The shapes the server's agents take prompts in and give events back in: those of boat's
//! agent API, which Flotilla used before agents ran on the server, so the engine reads both the
//! same way (`normalize`, `sync`).

use crate::event::RawEvent;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRun {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub done: bool,
    pub conversation_id: Option<String>,
    pub error: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResponse {
    pub prompt_id: String,
    pub conversation_id: String,
    pub prompt_run: Option<PromptRun>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerResponse {
    /// The steer's own id (its events have `taskId` = this, `id` = `steer-<this>`).
    pub prompt_id: String,
    pub native: Option<bool>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub created_at: Option<String>,
    pub last_prompt_at: Option<String>,
    #[serde(default)]
    pub prompts: i64,
    #[serde(default)]
    pub running: bool,
    pub last_harness: Option<String>,
    pub last_model: Option<String>,
    pub last_prompt_preview: Option<String>,
    #[serde(default)]
    pub current: bool,
}

/// What a thread's settings send with every prompt. All four are locked at creation.
#[derive(Debug, Clone)]
pub struct PromptRequest<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub reasoning_effort: Option<&'a str>,
    pub fast: bool,
    /// `None` starts a new conversation (`new: true`).
    pub conversation_id: Option<&'a str>,
    pub prompt: &'a str,
    pub attachments: &'a [Attachment],
}

/// A file sent with a prompt, as boat takes it (not in the published OpenAPI file; boat's
/// CLI sends it, and its prompt events echo it back).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub filename: String,
    pub mime_type: String,
    pub base64_data: String,
}

#[derive(Debug, Clone)]
pub enum EventsPage {
    /// `304`: the page is unchanged since the `If-None-Match` tag.
    NotModified,
    Page {
        events: Vec<RawEvent>,
        next_cursor: Option<String>,
        has_more: bool,
        etag: Option<String>,
    },
}
