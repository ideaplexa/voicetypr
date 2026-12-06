//! Native key-trigger engine integration.
//!
//! Wires the standalone `keytrigger` crate into Voicetypr so Combo/SingleKey
//! shortcuts and modifier-only bindings drive the same shortcut actions.

pub mod capture_hold;
pub(crate) mod cli;
pub mod dispatch;
pub mod engine_host;
pub mod health;
pub mod mapping;
pub mod policy;
#[cfg(target_os = "macos")]
pub(crate) mod secure_input;
pub(crate) mod shortcut_status;
pub(crate) mod validity;

use crate::commands::shortcuts::{ShortcutAction, ShortcutTrigger};

/// An engine-routed binding: the engine emits `TriggerEvent { id }` and we look
/// up the action/trigger here to run the shared dispatch path.
#[derive(Debug, Clone)]
pub struct EngineBinding {
    pub id: String,
    /// The id the engine emits for it. A hold binding gets a new one whenever
    /// it changes, so a key event from its retired version resolves to nothing.
    pub engine_id: String,
    pub action: ShortcutAction,
    pub trigger: ShortcutTrigger,
    /// The physical trigger installed for it.
    pub key: keytrigger::Trigger,
}
