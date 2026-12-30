import { quickFixture } from '@/ui-preview/pill-quick';
import type { BlockedKind, RecoveryKind, DictationNote, IslandAction } from '@/types/island-events';
import { installPreviewPlatform } from '@/ui-preview/platform';
import type { TranscriptionStreamEvent } from '@/types/streaming';
import { pillIconPng } from '@/ui-preview/pill-icon';
import { emptyContext } from '@/pill/contracts';

type Handler = (event: { payload: unknown }) => void;
const handlers = new Map<string, Handler[]>();
const params = new URLSearchParams(location.search);
const state = params.get('state') ?? 'rest';
const windows = params.get('platform') === 'windows';
const position = params.get('position') ?? (state.startsWith('top-anchor-') ? windows ? 'top-right' : 'top-center' : windows ? 'bottom-right' : 'bottom-center');
const geometry = { anchor: position, anchorX: position.endsWith('-left') ? 11 : position.endsWith('-right') ? 451 : 231, anchorY: position.startsWith('top-') ? 17 : 425 };
const background = params.get('theme') === 'dark' ? '#141415' : '#e9e9e5';
document.documentElement.style.setProperty('background', background, 'important');
document.body.style.setProperty('background', background, 'important');
installPreviewPlatform(windows ? 'windows' : 'macos');
const { createRecordingPill } = await import('@/pill');
const root = document.getElementById('preview-root');
if (root) {
  createRecordingPill(root, {
    invoke: async <T>(command: string): Promise<T> => {
      const value: unknown = command === 'island_quick_options' ? quickFixture(windows, state.includes('nomic')) : command === 'get_settings' ? {pill_indicator_mode:'always',transcription_mode:'live_preview',pill_indicator_position:position} : command === 'pill_get_geometry' ? geometry : command === 'pill_app_icon' ? (['start','listening','live','top-anchor-live','copied'].includes(state) ? pillIconPng : null) : command === 'get_current_recording_state' ? {state:'idle',error:null} : null;
      return value as T;
    },
    listen: async <T>(event: string, handler: (event: {payload:T}) => void) => {
      const wrapped: Handler = ({payload}) => handler({payload:payload as T});
      handlers.set(event,[...(handlers.get(event) ?? []),wrapped]);
      return () => handlers.set(event,(handlers.get(event) ?? []).filter(entry => entry !== wrapped));
    },
    // Freeze the 800 ms start-card and terminal deadlines for export fixtures.
    // Real timers only for the hover dwell (450) and the opening-microphone label (150).
    setTimeout: (fn, ms) => ms === 450 || ms === 150 ? window.setTimeout(fn, ms) : 0,
    clearTimeout: () => {},
  });
  const emit = (name: string,payload?: unknown) => handlers.get(name)?.forEach(handler => handler({payload}));
  await new Promise<void>(resolve => window.setTimeout(resolve,50));
  const context = emptyContext();
  context.generation=1; context.app={name:'Editor',icon_key:'fixture'};
  context.polish={will_run:!['listening-no-badge','listening-amber'].includes(state),style:state === 'listening-no-badge' ? null : 'message',key_ok:state !== 'listening-amber',keep_words:false};
  context.mic={name:'Shure MV7',tooltip:'Shure MV7 USB Microphone',ok:true};
  context.engine={short_name:'Parakeet',kind:'local'};context.language={code:'en',label:'English'};
  context.show_start_card=state==='start' || state.endsWith('start-pick');
  emit('dictation-context',context);
  const active=state.endsWith('start-pick') || ['start','listening','listening-amber','listening-no-badge','live','preview','esc-hint','esc-hint-live','top-anchor-esc-hint','top-anchor-live'].includes(state);
  if(state==='starting') emit('recording-state-changed',{state:'starting',error:null,generation:context.generation});
  if(active) emit('recording-started');
  if(['live','preview','esc-hint-live','top-anchor-live'].includes(state)) {
    const partial: TranscriptionStreamEvent={type:'partial',session_id:1,revision:1,committed:"…and I'll send the notes before the call ",tentative:'tomorrow'};
    emit('transcription-stream',partial);
  }
  if(state==='transcribing' || state==='esc-hint-discard') emit('transcription-started');
  if(state==='polishing'||state==='formatting') emit('enhancing-started');
  if(state==='error') emit('recording-state-changed',{state:'error',error:'Recording failed',generation:context.generation});
  if(state==='too_short') emit('recording-too-short',{generation:1,mode:'toggle'});
  if(state==='nospeech') emit('dictation-recovery',{generation:1,id:'preview',kind:'no_speech',engine_short:'Parakeet',alt_engine_short:null,expires_in_ms:30000});
  if(['esc-hint','esc-hint-live','esc-hint-discard','top-anchor-esc-hint'].includes(state)) emit('escape-hint',{generation:1,phase:state==='esc-hint-discard' ? 'processing' : 'recording'});
  if(['pasted','copied','no_permission'].includes(state)) emit('paste-outcome',{outcome:state,words:38,polished:false});
  const blockedActions: Record<BlockedKind,IslandAction> = {trial_ended:'open_license',trial_not_started:'open_license',license_check_failed:'recheck_license',license_verify_required:'recheck_license',no_engine:'open_models',cloud_key_missing:'open_cloud_keys',cloud_key_rejected:'open_cloud_keys',soniox_storage_full:'open_storage',disk_full:'open_settings',mic_permission_denied:'open_mic_settings',mic_missing:'choose_mic',mic_busy:'choose_mic',mic_failed:'choose_mic',accessibility_off:'open_accessibility',starting_up:'open_models'};
  if(state.startsWith('blocked-')) { const kind=state.slice(8) as BlockedKind;emit('dictation-blocked',{generation:1,kind,action:blockedActions[kind]}); }
  if(state.startsWith('recovery-') || state==='morph-end') {const kind=state==='morph-end' ? 'cloud_failed' : state.slice(9) as RecoveryKind;emit('transcription-started');emit('dictation-recovery',{generation:1,id:'preview',kind,engine_short:'Soniox',alt_engine_short:'Parakeet',expires_in_ms:kind==='no_speech' ? 30000 : 600000});}
  const notes: Record<string,DictationNote> = {
    mic_dropped:{generation:1,kind:'mic_dropped',captured_ms:42000},mic_silent:{generation:1,kind:'mic_silent'},translate_failed:{generation:1,kind:'translate_failed'},model_fallback:{generation:1,kind:'model_fallback',engine_short:'Whisper Turbo',alt_engine_short:'Parakeet'},gpu_fallback:{generation:1,kind:'gpu_fallback',engine_short:'Whisper'},
    ...Object.fromEntries(['timeout','rate_limited','network','guard','changed_number','changed_negation','changed_language','changed_content','long_unpunctuated','error'].map(reason=>[`polish_skipped-${reason}`,{generation:1,kind:'polish_skipped',reason}])) as Record<string,DictationNote>,
    command_skipped:{generation:1,kind:'command_skipped',reason:'typed_since'},
    send_skipped:{generation:1,kind:'send_skipped',reason:'typed_since'},
    parakeet_preparing:{generation:1,kind:'parakeet_preparing'},
    agent_note_offer:{generation:1,kind:'agent_note_offer'},
  };
  if(state==='note-parakeet_preparing') emit('transcription-started');
  if(state.startsWith('note-')) emit('dictation-note',notes[state.slice(5)]);
  if(state==='stack3') { for(const kind of ['polish_on','polish_off','shortcuts_retired','long_silence','long_silence']) emit('island-notice',{kind}); }
  if(state==='finishing') {emit('transcription-started');emit('island-notice',{kind:'finishing'});}
  if(state==='copied-pasted') {emit('paste-outcome',{generation:1,outcome:'copied',words:38,polished:false});emit('recording-started');emit('transcription-started');emit('paste-outcome',{generation:params.has('stale') ? 0 : 2,outcome:'pasted',words:12,polished:false});}
  if(state==='pasted-original') {emit('paste-outcome',{outcome:'pasted',words:38,polished:true});emit('pill-pointer',{inside:true});}
  const quickState = state.replace('top-anchor-', '');
  if (quickState.startsWith('peek') || quickState.startsWith('pick-')) {
    emit('pill-pointer', { inside: true });
    await new Promise<void>(resolve => window.setTimeout(resolve, 900));
  }
  if (quickState.startsWith('pick-') || quickState === 'start-pick') {
    const selector = quickState === 'start-pick' ? '.style-chip' : `.peek-${quickState.slice(5) === 'polish' ? 'style' : quickState.slice(5)}`;
    root.querySelector<HTMLButtonElement>(selector)?.click();
  }
  // Fixture audio, elapsed only; none of this simulator enters the real pill bundle.
  if(active) for(let i=0;i<10;i++) { emit('audio-level',{generation:1,level:[.1,.4,.8,.5,.2,0,.6,.9,.3,0][i]}); await new Promise<void>(resolve => window.setTimeout(resolve,70)); }
  else await new Promise<void>(resolve => window.setTimeout(resolve,900));
  document.documentElement.dataset.pillPreviewReady='true';
}
