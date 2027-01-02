import type { EnhancementPreset } from "@/types/ai";

/** Data failures prevent success; OS integration warnings do not prevent restart. */
export interface ResetResult {
  success: boolean;
  errors: string[];
  warnings: string[];
  cleared_items: string[];
}

export type SpeechModelEngine =
  | "tinyasr"
  | "whisper"
  | "parakeet"
  | "soniox"
  | "openai"
  | "groq"
  | "deepgram"
  | "cohere"
  | "gemini"
  | "muse"
  | "assemblyai";
export type ModelKind = "local" | "cloud";

/** Catalog lifecycle: retiring rows are hidden for new picks and listed only when installed. */
export type ModelLifecycle = "active" | "leaving_soon" | "retired";

/** The replacement offered for a leaving-soon model, and why. */
export interface ModelSuccessor {
  model: string;
  name: string;
  reason: string;
}

/** A downloaded shareable model exposed by a remote Voicetypr host. */
export interface RemoteShareableModel {
  id: string;
  display_name: string;
  engine: Extract<SpeechModelEngine, "whisper" | "parakeet">;
  recommended?: boolean | null;
  speed_score?: number | null;
  accuracy_score?: number | null;
}

/** Remote-control-lite snapshot for changing the host's shared transcription model. */
export interface RemoteModelControlSnapshot {
  current: RemoteShareableModel;
  available: RemoteShareableModel[];
}

interface BaseModelInfo {
  name: string;
  display_name: string;
  engine: SpeechModelEngine;
  kind: ModelKind;
  recommended: boolean;
  downloaded: boolean;
  requires_setup: boolean;
  speed_score?: number; // Optional for cloud providers
  accuracy_score?: number; // Optional for cloud providers
  size?: number;
  /** Bytes of the newer files offered over an earlier verified download. */
  update_size?: number | null;
  url?: string;
  sha256?: string;
  supported_languages?: string[] | null;
  runtime?: "onnx" | "coreml" | "cpu" | null;
  gpu_controls_available?: boolean;
  lifecycle?: ModelLifecycle;
  successor?: ModelSuccessor | null;
}

export interface LocalModelInfo extends BaseModelInfo {
  kind: "local";
  size: number;
  url: string;
  sha256: string;
  speed_score: number;
  accuracy_score: number;
}

export interface CloudSttModel {
  id: string;
  display_name: string;
}

export interface CloudModelInfo extends BaseModelInfo {
  kind: "cloud";
  /** Backend-sourced transcription model id used by this cloud provider. */
  underlying_model?: string | null;
  /** Curated, friendly-labeled API models for this provider. */
  available_models?: CloudSttModel[] | null;
}

export type ModelInfo = LocalModelInfo | CloudModelInfo;

export const isCloudModel = (model: ModelInfo): model is CloudModelInfo => model.kind === "cloud";

export const isLocalModel = (model: ModelInfo): model is LocalModelInfo => model.kind === "local";

/** Local Light delivery state mirrored from the backend `DeliveryState` enum. */
export type LocalLightDeliveryState =
  | { state: "unchecked" | "unsupported" | "unavailable" | "not_installed" | "ready" | "needs_repair" | "cancelled" | "failed" }
  | { state: "downloading"; received: number; total: number };

/** Local Light install and opt-in snapshot returned by `get_local_light_status`. */
export interface LocalLightStatus {
  supported: boolean;
  platform: "macos" | "windows_x64" | null;
  enabled: boolean;
  published: boolean;
  state: LocalLightDeliveryState;
  /** Full pinned download including tokenizer and licence files. */
  download_size: number;
  /** Primary model payload used for the headline size. */
  model_size: number;
  installed_size: number;
}

export type RecordingMode = "toggle" | "push_to_talk" | "hybrid";
export interface RecordingStatePayload {
  state: 'idle' | 'starting' | 'recording' | 'stopping' | 'transcribing' | 'error';
  error: string | null;
  generation: number;
}
export const DEFAULT_PILL_INDICATOR_MODE = "always" as const;
export type PillIndicatorMode = "never" | "always" | "when_recording";
export type PillIndicatorStyle = "compact" | "full";
export type PillIndicatorPosition =
  | "top-left"
  | "top-center"
  | "top-right"
  | "bottom-left"
  | "bottom-center"
  | "bottom-right";
export type TranscriptionAcceleration = "auto" | "gpu" | "cpu";
export type UpdateChannel = "stable" | "beta";
export type TranscriptionMode = "regular" | "live_preview";

export interface EngineStreamCapabilities {
  supports_streaming: boolean;
  supports_committed_prefix: boolean;
  supports_tentative_tail: boolean;
  supports_endpointing: boolean;
  final_only: boolean;
}

export interface ActiveStreamCapabilities {
  active_engine: string;
  capabilities: EngineStreamCapabilities;
  eou_model_downloaded: boolean;
  eou_model_path?: string | null;
  eou_chunk_ms: number;
  transcription_mode: TranscriptionMode;
}

// Native Polish maps (ai_native_reasoning_by_provider and
// ai_native_fast_mode_by_provider) use AISettings in types/ai.ts and dedicated
// commands, not this bulk settings payload. Generic saves must preserve them.
export interface AppSettings {
  polish_keep_words?: boolean;
  learned_tone_enabled?: boolean;
  polish_context_enabled?: boolean; // default true; surrounding text is captured only with Polish on
  builtin_polish_enabled?: boolean | null; // Legacy IPC compatibility.
  labs_local_polish_enabled?: boolean | null;
  readonly labs_own_parakeet_v3?: boolean;
  readonly labs_own_nano_metal?: boolean; // hidden pilot (macOS arm64, Windows x64 CPU); set in the store by hand, never by a generic save
  readonly labs_parakeet_vocabulary_bias?: boolean;
  hotkey: string;
  current_model: string;
  speech_language: string;
  spoken_languages?: string[]; // languages the user declared, speech_language first; empty until they do
  transcription_task?: "transcribe" | "translate_to_english";
  final_text_language?: string;
  theme: string;
  transcription_cleanup_days?: number | null;
  launch_at_startup?: boolean;
  onboarding_completed?: boolean;
  check_updates_automatically?: boolean;
  selected_microphone?: string | null;
  /** Polish style picked in onboarding; becomes the Default style when Polish first turns on. */
  starting_polish_style?: Exclude<EnhancementPreset, "PersonalDictation"> | null;
  // Push-to-talk support
  recording_mode?: RecordingMode;
  use_different_ptt_key?: boolean;
  ptt_hotkey?: string;
  current_model_engine?: SpeechModelEngine;
  auto_paste_transcription?: boolean;
  keep_transcription_in_clipboard?: boolean;
  // Audio feedback
  play_sound_on_recording?: boolean;
  play_sound_on_transcription_complete?: boolean;
  play_sound_on_paste_success?: boolean;
  settings_mode?: string;
  // Pill indicator visibility mode
  pill_indicator_mode?: PillIndicatorMode;
  // Pill indicator detail level
  pill_indicator_style?: PillIndicatorStyle;
  telemetry_enabled?: boolean;
  island_start_details?: "always" | "changed" | "never";
  island_live_words?: boolean; // default true: the island shows live words while streaming
  // Pill indicator screen position
  pill_indicator_position?: PillIndicatorPosition;
  // Pill indicator offset from screen edge in pixels (10-50)
  pill_indicator_offset?: number;
  pill_position?: [number, number] | null;
  // Pause system media during recording
  pause_media_during_recording?: boolean;
  /** Lets `voicetypr dictate` start and stop a dictation. Off by default. */
  allow_cli_dictation?: boolean;
  allow_agent_audio_access?: boolean;
  /** Opt-in active Auto-Router v2 mismatch retry. Off means shadow-only. */
  auto_router_v2_reroute_enabled?: boolean;
  // Network sharing settings
  sharing_port?: number;
  sharing_password?: string;
  // Recording persistence settings
  save_recordings?: boolean;
  save_failed_recordings?: boolean; // default true; only failed takes, for up to 7 days
  recording_retention_days?: number | null; // null = keep forever
  // Transcription acceleration (Windows only; stored-but-ignored on other platforms)
  transcription_acceleration?: TranscriptionAcceleration;
  // Direct-install update feed (Store/MSIX ignores this setting)
  update_channel?: UpdateChannel;
  whisper_speed_mode?: boolean;
  transcription_mode?: TranscriptionMode;
  // Shared local formatting stage (applies with Polish off and when Polish falls back)
  transcript_paragraphs?: boolean; // default true: paragraph breaks on long takes
  transcript_remove_fillers?: boolean; // default true: drop English um/uh and stutters
  gemini_native_cleanup?: boolean; // default false: Gemini SMART mode instead of VERBATIM
  openai_realtime_streaming?: boolean; // default false: OpenAI's live model bills above upload
  gemini_live_streaming?: boolean;
  local_only_mode?: boolean; // default false: nothing you dictate leaves this computer
  // First-week cards on Home: day 0 is not started, 8 is finished (commands/first_week.rs)
  first_week?: FirstWeekProgress;
}

/** Home's first-week progress, counted in days the app was opened, separate from the trial clock. */
export interface FirstWeekProgress {
  day: number;
  /** Local date (YYYY-MM-DD) the day last advanced. */
  last_seen: string | null;
  dismissed: string[];
}

/** Writing-step outcome attached to a history row (mirrors the backend `writing` metadata blob). */
export interface TranscriptionWritingMeta {
  /** True when a required AI translation failed and the row holds the raw, untranslated transcript. */
  translation_failed?: boolean;
  /** The output language the failed translation targeted. */
  target_language?: string;
  /** Transcription source: 'desktop_recording' | 'audio_file' | 'audio_bytes' | 'remote_server' */
  source?: string;
  /** Engine/provider used (e.g. 'whisper', 'parakeet', 'soniox'). */
  engine?: string;
  /** Audio length in milliseconds. */
  audio_duration_ms?: number;
  /** Processing time in milliseconds. */
  processing_duration_ms?: number;
  /** True when speaker-diarization word segments are present. */
  diarized?: boolean;
  /** AI writing mode applied (desktop only). */
  mode?: string;
  /** True when an AI enhancement was applied (desktop only). */
  ai_applied?: boolean;
  /** Pre-AI raw transcript saved when AI formatting changed the text (desktop only). Never logged; local history only. */
  original_text?: string;
  /** Text before a voice command deleted words. Not a Polish original. */
  pre_edit_text?: string;
  /** App active when desktop recording started. Captured locally whether Polish is on or off. */
  context_hint?: { app_name?: string; process_path?: string; category?: string };
  ai_provider?: string;
  ai_model?: string;
  /** Content-free reason when Polish was attempted but fell back to unpolished/deterministic text. */
  polish_fallback_reason?: string;
  /** Per-stage pipeline timings in milliseconds. */
  stage_timings?: {
    deterministic_ms: number;
    ai_polish_ms?: number;
    insertion_ms?: number;
  };
}

/** Cached recent average polish duration per (provider, model) from local history. */
export interface AiPolishModelStats {
  provider: string;
  model: string;
  avg_ms: number;
  runs: number;
  last_used_ms: number;
}

export interface TranscriptionHistory {
  id: string;
  text: string;
  timestamp: Date;
  model: string;
  recording_file?: string; // Filename of the saved recording (not full path)
  source_recording_id?: string; // For re-transcriptions, references original transcription
  status?: "completed" | "in_progress" | "failed";
  writing?: TranscriptionWritingMeta;
}

export interface LicenseStatus {
  status: "licensed" | "trial" | "expired" | "none";
  trial_days_left?: number;
  license_type?: string;
  expires_at?: string;
  verification_state?: "verified" | "offline_grace" | "needs_revalidation";
  verification_expires_at?: string;
}

/** Why `start_trial` failed; mirrors `TrialStartError::code` in Rust. */
export type TrialStartError =
  | "trial_unreachable"
  | "trial_email_used"
  | "trial_invalid_name"
  | "trial_invalid_email"
  | "trial_rate_limited"
  | "trial_failed";

export interface PillAudioLevel { generation: number; level: number }

export type ConnectionStatus = "Unknown" | "Online" | "Offline" | "AuthFailed" | "IdentityChanged" | "SelfConnection";
export interface TlsPin {
  v: number;
  fingerprint: string;
  trusted_at: number;
  trusted_how: "Manual";
}

export interface RemoteCapabilities {
  supports_streaming: boolean;
  supports_initial_prompt: boolean;
  supports_structured_terms: boolean;
  supports_vocabulary_terms: boolean;
  accepts_request_context: boolean;
  max_context_bytes: number;
  acceleration: string[];
  /** Host opted in to remote paste at cursor and requires a password. */
  supports_paste_at_cursor?: boolean;
}

export interface SavedConnection {
  id: string;
  host: string;
  port: number;
  password?: string | null;
  has_password?: boolean;
  name: string | null;
  created_at: number;
  model?: string | null;
  status?: ConnectionStatus;
  last_checked?: number;
  tls?: TlsPin | null;
  plaintext_allowed?: boolean;
  capabilities?: Partial<RemoteCapabilities> | null;
}

/** `get_enterprise_policy`: the restrictions in force, booleans only. */
export interface EnterprisePolicySummary {
  managed: boolean;
  local_only: boolean;
  local_only_enforced: boolean;
  disable_cloud_stt: boolean;
  disable_cloud_polish: boolean;
  disable_sync: boolean;
  disable_telemetry: boolean;
  disable_auto_update: boolean;
  disable_network_sharing: boolean;
  offline_license: boolean;
}
