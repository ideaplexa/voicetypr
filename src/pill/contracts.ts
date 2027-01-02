import type { PillIndicatorPosition } from '@/types';
/** The quiet live language notice: the detected code only, never text or audio. */
export interface DictationLanguage {
  generation: number;
  language: string;
}
export interface DictationContext {
  kind: 'dictation' | 'command';
  commandTarget?: 'selection' | 'generate';
  generation: number;
  app: { name: string; icon_key: string | null };
  polish: { will_run: boolean; style: string | null; key_ok: boolean; keep_words: boolean };
  mic: { name: string; tooltip: string; ok: boolean };
  engine: { short_name: string; kind: string };
  language: { code: string; label: string };
  mode: 'hold' | 'toggle' | 'hybrid';
  changed_since_last: boolean;
  show_start_card: boolean;
}
/** A dictation queued for the engine another job holds; `waiting_for: null` once it has the engine. */
export interface EngineWait { generation: number; waiting_for: 'file_transcription' | 'model' | null }
export interface PillPointer { inside: boolean; x?: number; y?: number }
export interface PillSettings {
  pill_indicator_mode?: 'never' | 'always' | 'when_recording';
  pill_indicator_position?: PillIndicatorPosition;
  transcription_mode?: 'regular' | 'live_preview';
  streaming_preview_enabled?: boolean;
  island_live_words?: boolean;
  hotkey?: string;
  ptt_hotkey?: string;
  recording_mode?: string;
}
export type { RecordingStatePayload } from '@/types';
/** Future slice actions are capabilities, never buttons that invoke missing commands. */
export interface IslandActions {
  /** Backend toggle with the Pointer source: it cancels a pending start before choosing start or stop. */
  toggle(): Promise<unknown>;
  stop(generation: number): Promise<unknown>;
  cancel(): Promise<unknown>;
  dismiss(): Promise<unknown>;
  openPrivacySettings?: () => Promise<unknown>;
  skip?: () => Promise<unknown>;
  undo?: () => Promise<unknown>;
  original?: () => Promise<unknown>;
  retry?: (engine: string) => Promise<unknown>;
  transcribeAnyway?: (id: string) => Promise<unknown>;
  card?: (call: import('@/pill/feedback').CardCommand) => Promise<unknown>;
  /** A queue row's ×: cancels that take only. */
  cancelTake?: (generation: number) => Promise<unknown>;
  feedbackChanged?: (visible: boolean) => void;
  quickSet?: (kind: import('@/pill/quick-settings').QuickKind, id: string) => Promise<unknown>;
  openSettings?: () => Promise<unknown>;
  feedback?: (kind: string) => void;
}
export const emptyContext = (): DictationContext => ({
  kind: 'dictation', generation: 0, app: { name: '', icon_key: null },
  polish: { will_run: false, style: null, key_ok: true, keep_words: true },
  mic: { name: 'Microphone', tooltip: 'Microphone', ok: true },
  engine: { short_name: 'Voice engine', kind: 'local' },
  language: { code: 'auto', label: 'Auto' }, mode: 'toggle',
  changed_since_last: false, show_start_card: false,
});

/** The island shows live words only when streaming is on and its own switch (default on) allows it. */
export function islandShowsLiveWords(settings: PillSettings): boolean {
  const streaming = settings.transcription_mode === 'live_preview' || settings.streaming_preview_enabled === true;
  return streaming && settings.island_live_words !== false;
}
