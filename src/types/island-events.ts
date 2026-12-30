/** Pill-only recovery contracts. No transcript, audio, path, title or key. */
export type RecoveryKind =
  | "cloud_failed" | "network_offline" | "model_missing" | "remote_offline"
  | "unknown" | "no_speech" | "no_audio" | "integrity" | "mic_dropped_empty"
  | "engine_timed_out" | "engine_failed" | "key_rejected" | "incomplete";
export type DeliveryIssue = "busy" | "target" | "paste" | "copy" | "unsaved" | "save" | "check" | "check_save" | "transcribe_for_history" | "settings" | "storage";
export type IslandAction =
  | "open_settings" | "recheck_license" | "open_license" | "open_models" | "open_cloud_keys"
  | "open_storage" | "open_mic_settings" | "choose_mic" | "open_accessibility" | "open_agent_note";
export type BlockedKind =
  | "license_check_failed" | "license_verify_required" | "trial_ended" | "trial_not_started" | "no_engine"
  | "cloud_key_missing" | "cloud_key_rejected" | "soniox_storage_full" | "disk_full"
  | "mic_permission_denied" | "mic_missing" | "mic_busy" | "mic_failed" | "accessibility_off" | "starting_up";
export interface DictationRecovery {
  generation: number;
  id: string;
  kind: RecoveryKind;
  engine_short: string;
  alt_engine_short: string | null;
  alt_engine_id: string | null;
  expires_in_ms: number;
  /** False while the retained WAV is still finalizing. Older producers omit it. */
  retry_ready?: boolean;
  retry_failed?: boolean;
  source_changed?: boolean;
  partial?: { captured_ms: number | null; disk_full: boolean } | null;
  unsaved?: boolean;
  delivery_issue?: DeliveryIssue | null;
  /** An older take the queue held: the card is that take's own, whatever the renderer last saw. */
  queued_take?: boolean;
}
export interface DictationBlocked { generation: number; kind: BlockedKind; action: IslandAction }
export type PolishSkippedReason = "timeout" | "rate_limited" | "network" | "guard" | "changed_number" | "changed_negation" | "changed_language" | "changed_content" | "long_unpunctuated" | "error";
export type CommandSkippedReason = "nothing_to_delete" | "typed_since" | "focus_changed" | "too_late" | "not_watching";
export type SendSkippedReason = "typed_since" | "focus_changed" | "not_watching" | "key_failed" | "terminal" | "unknown_app";
export type DictationNote = { generation: number; queued_take?: boolean } & (
  | { kind: "mic_dropped"; captured_ms: number }
  /** captured_ms: null while the kept audio is not readable yet. */
  | { kind: "disk_full" | "write_failed"; captured_ms: number | null }
  | { kind: "mic_silent" | "mic_silent_live" | "translate_failed" | "storage_failed" | "parakeet_preparing" | "agent_note_offer" | "mic_switched" }
  | { kind: "model_fallback"; engine_short: string; alt_engine_short: string }
  | { kind: "gpu_fallback"; engine_short: string }
  | { kind: "polish_skipped"; reason: PolishSkippedReason }
  | { kind: "polish_cli_command"; auth: boolean; command: string }
  | { kind: "command_mode"; reason: "busy" | "provider" | "secure_or_unsupported" | "unknown" | "too_long" | "timeout" | "selection_changed" | "focus_changed" | "no_audio" | "failed" }
  | { kind: "command_skipped"; reason: CommandSkippedReason }
  | { kind: "send_skipped"; reason: SendSkippedReason }
);
export interface DictationNoteWithdraw { generation: number; kind: "mic_silent_live" }
export interface RecordingTooShort { generation: number; mode: "hold" | "toggle" }
/** The dictation queue is at its limit: a start was refused. */
export interface QueueFull { unfinished: number }
/** A take held instead of pasted: its window was closed or is not in front. App name and icon only. */
export interface DictationHeld { generation: number; reason: "window_closed" | "not_in_front"; app: { name: string; icon_key: string | null } }
export interface EscapeHint { generation: number; phase: "recording" | "transcribing" }
export interface IslandProblemEvents {
  "dictation-recovery": DictationRecovery;
  "dictation-blocked": DictationBlocked;
  "dictation-note": DictationNote;
  "dictation-note-withdraw": DictationNoteWithdraw;
  "recording-too-short": RecordingTooShort;
  "escape-hint": EscapeHint;
}
/** Main-window navigation handoff for P3; emitted only after a button action. */
export type IslandNavigateAction = "open_models" | "open_cloud_keys" | "choose_mic" | "open_agent_note";
export interface IslandNotice {
  generation?: number;
  kind: 'finishing' | 'polish_on' | 'polish_off' | 'polish_setup' | 'shortcuts_retired'
    | 'long_silence' | 'silence_stopped' | 'silence_discarded' | 'recording_failed'
    | 'paste_uncertain_history' | 'paste_uncertain_unsaved'
    | 'copy_failed' | 'paste_failed' | 'text_lost' | 'transcription_failed' | 'history_retry'
    | 'shortcut_throttled' | 'no_speech' | 'secure_input'
    | 'nothing_in_history' | 'copy_last_failed' | 'paste_last_failed' | 'paste_last_copied' | 'cancel_failed'
    | 'swapped_to_unpolished'
    | 'voice_edit_undone'
    | 'swap_nothing_to_undo'
    | 'swap_expired'
    | 'swap_typed_since'
    | 'swap_focus_changed'
    | 'swap_terminal'
    | 'swap_cant_verify'
    | 'swap_secure_input'
    | 'swap_not_watching'
    | 'swap_busy'
    | 'swap_uncertain_write'
    | 'polish_toggle_failed' | 'open_dashboard_failed';
}
