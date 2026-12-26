import type { TranscriptionStreamEvent } from '@/types/streaming';
import type { PasteOutcomePayload } from '@/types/paste-outcome';
import { emptyContext, type DictationContext } from '@/pill/contracts';
export type IslandState = 'rest' | 'peek' | 'start' | 'listening' | 'live' | 'transcribing' | 'polishing' | 'pasted' | 'copied' | 'no_permission' | 'too_short' | 'nospeech' | 'error';
export type LayerName = 'start' | 'words' | 'row' | 'work' | 'done' | 'notice' | 'note' | 'peek' | 'pick';
export class IslandMachine {
  state: IslandState = 'rest';
  context = emptyContext();
  generation = 0;
  /** Includes states seen by a cold renderer that missed Starting/Recording. */
  latestRecordingGeneration = 0;
  /** State events identify the take before its asynchronous context arrives. */
  activeTakeGeneration: number | undefined;
  get takeGeneration() { return this.activeTakeGeneration ?? this.generation; }
  private consumedContext = 0;
  private observedGeneration = 0;
  private sawLiveWords = false;
  committed = '';
  tentative = '';
  /** Drawn words: live edits may shrink these while the raw text above only grows. */
  displayCommitted = '';
  displayTentative = '';
  session = -1;
  lastSession = -1;
  revision = -1;
  words = 0;
  /** The terminal receipt is for a voice file rather than transcribed words. */
  audioClip = false;
  error = '';
  startedAt = 0;
  frozenSeconds = 0;
  /** Starting is published but the mic is not open yet: the island is up, the take is not live. */
  pending = false;
  private queuedBehind: { generation: number; reason: 'file_transcription' | 'model' } | null = null;
  /** What this take's transcription is queued behind, while it waits for the engine. */
  get waitingFor() { return this.state === 'transcribing' && this.queuedBehind?.generation === this.takeGeneration ? this.queuedBehind.reason : null; }
  get recording() { return this.state === 'start' || this.state === 'listening' || this.state === 'live'; }
  get processing() { return this.state === 'transcribing' || this.state === 'polishing'; }
  get terminal() { return this.state === 'pasted' || this.state === 'copied' || this.state === 'no_permission'; }
  get layers(): readonly LayerName[] {
    switch (this.state) {
      case 'rest': return [];
      case 'peek': return ['peek'];
      case 'start': return ['start'];
      case 'live': return ['words', 'row'];
      case 'listening': return ['row'];
      case 'transcribing': case 'polishing': return ['work'];
      case 'pasted': return ['done'];
      case 'copied': case 'no_permission': case 'error': return ['notice'];
      case 'nospeech': case 'too_short': return ['note'];
    }
  }
  /** Listening keeps this width when Stop and the secondary Cancel are revealed. */
  get width() { return this.state === 'rest' ? 12 : this.state === 'start' || this.state === 'peek' || this.state === 'live' || this.waitingFor ? 300 : this.state === 'copied' || this.state === 'no_permission' ? 300 : 236; }
  get height() { return this.state === 'rest' ? 12 : this.state === 'start' ? 85 : this.state === 'peek' ? 64 : this.state === 'copied' || this.state === 'no_permission' ? 70 : this.state === 'live' ? 64 : 34; }
  contextEvent(context: DictationContext) {
    if (context.generation <= this.generation || context.generation < this.observedGeneration) return false;
    this.context = context;
    this.generation = context.generation;
    // Late context hydrates chips/icons, but cannot interrupt words or reopen a stopped take.
    if (this.recording) {
      if (this.activeTakeGeneration === undefined && this.session >= 0 && this.session < context.generation) {
        this.clearStream();
        this.sawLiveWords = false;
        if (this.state === 'live') this.state = 'listening';
      }
      this.consumedContext = context.generation;
      if (!this.pending && context.show_start_card && this.state === 'listening' && !this.sawLiveWords) this.state = 'start';
    }
    return true;
  }
  observeGeneration(generation: number) {
    if (generation < this.generation || generation < this.observedGeneration) return false;
    this.observedGeneration = generation; return true;
  }
  observeRecordingGeneration(generation: number) {
    if (generation < this.session || !this.observeGeneration(generation)) return false;
    this.latestRecordingGeneration = generation;
    if (this.recording && this.activeTakeGeneration === undefined && (this.session === generation || this.generation === generation)) {
      this.activeTakeGeneration = generation;
    }
    return true;
  }
  /** Show the island on keypress. The take is live only once `start` confirms it. */
  arm(now: number, generation?: number) {
    if (this.recording && (generation === undefined || generation <= this.takeGeneration)) return false;
    if (generation !== undefined && !this.observeGeneration(generation)) return false;
    this.activeTakeGeneration = generation;
    this.clearStream(); this.words = 0; this.audioClip = false; this.sawLiveWords = false;
    this.startedAt = now; this.frozenSeconds = 0;
    this.state = 'listening'; this.pending = true;
    return true;
  }
  start(now: number, generation?: number) {
    if (this.pending && (generation === undefined || this.activeTakeGeneration === undefined || generation === this.activeTakeGeneration)) {
      if (generation !== undefined && !this.observeGeneration(generation)) return false;
      if (generation !== undefined) this.activeTakeGeneration = generation;
      // Recording began: the clock and the bars start now, not at the keypress.
      this.pending = false; this.startedAt = now; this.frozenSeconds = 0;
      if (this.context.generation === this.takeGeneration && this.context.show_start_card) this.state = 'start';
      return true;
    }
    if (this.recording && (generation === undefined || generation <= this.takeGeneration)) return false;
    if (generation !== undefined && !this.observeGeneration(generation)) return false;
    this.activeTakeGeneration = generation;
    this.pending = false;
    this.clearStream(); this.words = 0; this.sawLiveWords = false;
    this.startedAt = now; this.frozenSeconds = 0;
    this.state = (generation === undefined || this.context.generation === generation) && this.context.generation > this.consumedContext && this.context.show_start_card ? 'start' : 'listening';
    this.consumedContext = this.context.generation;
    return true;
  }
  engineWait(generation: number, reason: 'file_transcription' | 'model' | null) {
    if (generation !== this.takeGeneration) return false;
    if (reason === null) { const was = this.waitingFor; this.queuedBehind = null; return was !== null; }
    if (this.state !== 'transcribing') return false;
    this.queuedBehind = { generation, reason };
    return true;
  }
  foldStart() { if (this.state === 'start') this.state = this.committed || this.tentative ? 'live' : 'listening'; }
  work(state: 'transcribing' | 'polishing', now: number, generation?: number) {
    // A cold pill learns the take from this cue alone; later events are matched against it.
    if (generation !== undefined && generation >= this.takeGeneration && this.observeGeneration(generation)) this.activeTakeGeneration = generation;
    if (this.recording) this.frozenSeconds = this.pending ? 0 : Math.floor((now - this.startedAt) / 1000);
    this.pending = false; this.clearStream(); this.state = state;
  }
  outcome(payload: PasteOutcomePayload, ownsCapsule = false) {
    if (this.recording) return false;
    const observed = payload.generation === undefined || this.observeGeneration(payload.generation);
    if (!observed && !ownsCapsule) return false;
    this.clearStream(); this.words = payload.words; this.audioClip = payload.audio_clip === true; this.state = payload.outcome;
    return true;
  }
  rest() { this.state = 'rest'; this.pending = false; this.clearStream(); }
  clearStream() { this.committed = this.tentative = this.displayCommitted = this.displayTentative = ''; this.session = -1; this.revision = -1; }
  stream(event: TranscriptionStreamEvent) {
    if (!this.recording) return false;
    if (this.activeTakeGeneration !== undefined && event.session_id !== this.activeTakeGeneration) return false;
    if (event.session_id < Math.max(this.generation, this.latestRecordingGeneration)) return false;
    if (event.type === 'started') {
      if (event.session_id <= this.lastSession) return false;
      this.clearStream(); this.session = this.lastSession = event.session_id; this.revision = event.revision;
      return true;
    }
    if (this.session < 0 && event.session_id > this.lastSession && (event.type === 'partial' || event.session_id === this.activeTakeGeneration)) {
      this.session = this.lastSession = event.session_id;
    }
    if (event.session_id !== this.session || event.revision <= this.revision) return false;
    this.revision = event.revision;
    if (event.type === 'partial') {
      // Reject rewrites; committed ink may only grow (invariant 10).
      if (!event.committed.startsWith(this.committed)) return false;
      this.committed = event.committed; this.tentative = event.tentative;
      this.displayCommitted = event.display?.committed ?? event.committed; this.displayTentative = event.display?.tentative ?? event.tentative;
      if (this.committed || this.tentative) this.sawLiveWords = true;
      if (this.state !== 'start') this.state = this.committed || this.tentative ? 'live' : 'listening';
    } else {
      this.clearStream(); if (this.state === 'live') this.state = 'listening';
    }
    return true;
  }
}
