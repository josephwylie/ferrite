//! Ferrite's shared side: the protocol and the types a window and a Server
//! both hold (ADR 0049). The Engine is `ferrite-engine`'s, and the window
//! model `ferrite-client`'s.
//!
//! This crate must stay UI-free and headless-testable (ADR-0001: the renderer
//! is swappable at exactly this seam).

#[cfg(test)]
mod test_temp;

pub mod account;
pub mod activity;
pub mod allowance;
pub mod attachment;
pub mod attachment_transfer;
pub mod changes;
mod attention;
pub mod cadence;
pub mod checkout;
pub mod chunked;
pub mod cited_sources;
pub mod cli_update;
pub mod clock;
pub mod delegate;
pub mod diagnostics;
pub mod digest;
pub mod disk;
pub mod docview;
pub mod doorbell;
pub mod draft;
pub mod draft_content;
pub mod drafts;
pub mod drive;
pub mod endpoint;
pub mod factory_board;
pub mod folder;
pub mod followup;
pub mod git_read;
pub mod header;
// The Win32 calls are cfg(windows); the pid-selection logic inside is pure
// and part of the host suite.
#[cfg(any(windows, test))]
pub mod job;
pub mod layout;
pub mod link;
pub mod local_server;
pub mod login_shell;
pub mod machine;
pub mod machine_load;
pub mod memory;
pub mod models;
pub mod next_steps;
pub mod notifications;
pub mod pane_update;
pub mod placement;
pub mod progress;
pub mod project;
pub mod prompt_files;
pub mod file_change;
pub mod file_operations;
pub mod prompt_history;
pub mod prompt_queue;
pub mod protocol;
pub mod provider;
pub mod pull_request;
pub mod questions;
pub mod replies;
pub mod repository;
pub mod roster;
pub mod runtime_mode;
pub mod search;
pub mod self_update;
pub mod server;
pub mod session_file;
pub mod settings;
pub mod setup_sync;
pub mod shell;
pub mod sign_in;
pub mod snooze;
pub mod sound;
pub mod spawn;
pub mod thread_log;
pub mod transcript;
pub mod tree;
pub mod usage_history;
pub mod user_commands;
pub mod visual;
pub mod wake;
pub mod window_frame;

mod session_event;
mod thread;
pub use allowance::{LimitWindow, RateLimitWindow, RateLimits};
pub use attention::Attention;
pub use session_event::{
    validate_form, CommandSource, ContextCategory, ContextDetails, ContextItem, ControlKind,
    Decision, DecisionAnswer, DecisionChoice, DecisionDelivery, DecisionKind, DecisionPolicy,
    Discovery, FileEdit, FormChoice, FormField, FormFieldKind, Hunk, McpServer, McpStatus,
    ModelInfo, PermissionModeChoice, QueueEvent, QueuedPrompt, RunState,
    SessionCommand, SessionControl, SessionEvent, ToolResult, TurnOutcome, UsageDetails,
    UsageScope,
};
pub use thread::{
    DelegatedFrom, MachineId, MachineKey, ProjectKey, Rehold, SavedThread, ThreadId, ThreadKey,
    ThreadOwner,
};

/// Conversation-owned website tabs and lifecycle.
pub mod browser;
pub mod browser_annotations;
