import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';
import type { DictationRecovery } from '@/types/island-events';
import { IslandMachine } from '@/pill/island';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const recovery = (kind: DictationRecovery['kind'] = 'no_speech'): DictationRecovery => ({
  generation:1,id:'kept',kind,engine_short:'Local',alt_engine_short:'Cloud',alt_engine_id:'cloud',expires_in_ms:30000,
});
const state = (state: string, generation = 2) => h.emit('recording-state-changed',{state,generation,error:null});

it.each(['cloud_failed','network_offline','model_missing','remote_offline','integrity'] as const)('keeps queued %s recovery after a newer Starting overtakes readiness', async kind => {
  h=pillHarness();
  let flush: (() => void) | undefined;
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready') return new Promise(resolve => {flush=()=>{h.emit('dictation-recovery',recovery(kind));resolve(null);};});
    if(command==='get_settings')return {pill_indicator_mode:'always'};
    return null;
  });
  await h.settle(0); expect(flush).toBeDefined();
  state('starting'); flush!(); await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  expect(h.get('.pill-root').dataset.starting).toBe('true');
  const card=h.get('[data-key="recovery:kept"]');
  expect(card.querySelector('.act')?.textContent).toBe('Retry with Cloud');
  h.context({generation:2}); state('recording'); await h.settle(1050);
  expect(h.get('.pill-timer').textContent).toBe('0:01');
  state('idle'); await h.settle(1200);
  expect(card.hidden).toBe(false);
  (card.querySelector('.act') as HTMLButtonElement).click(); await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('retry_kept_dictation',{id:'kept',engine:'cloud'});
});

it('retires a queued no-speech card once the next take starts recording', async () => {
  h=pillHarness();
  let flush: (() => void) | undefined;
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready') return new Promise(resolve => {flush=()=>{h.emit('dictation-recovery',recovery('no_speech'));resolve(null);};});
    if(command==='get_settings')return {pill_indicator_mode:'always'};
    return null;
  });
  await h.settle(0); expect(flush).toBeDefined();
  state('starting'); flush!(); await h.settle(100);
  h.context({generation:2}); state('recording'); await h.settle(1050);
  state('idle'); await h.settle(1200);
  expect(h.get('[data-key="recovery:kept"]')).toBeNull();
});

it('does not replace the newer take processing state when an older clip arrives', async () => {
  h=pillHarness(); await h.settle(0);
  state('starting'); state('recording'); state('transcribing');
  h.emit('dictation-recovery',recovery()); await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  h.context({generation:2}); // the recovery cannot advance or reset the take watermark
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
});

it('uses clip expiry and explicit id retirement rather than generation to retire retained actions', async () => {
  h=pillHarness(); await h.settle(0); state('starting');
  h.emit('dictation-recovery',{...recovery(),expires_in_ms:0});
  h.emit('dictation-recovery',{...recovery(),id:''});
  h.emit('dictation-recovery',recovery('mic_dropped_empty'));
  expect(h.get('.feedback-card')).toBeNull();
  h.emit('dictation-recovery',{...recovery(),expires_in_ms:100});
  await h.settle(250); expect(h.get('.feedback-card')).toBeNull();
  h.emit('dictation-recovery',recovery());
  h.emit('kept-dictation-expired',{id:'kept'});
  await h.settle(250); expect(h.get('.feedback-card')).toBeNull();
});

it.each(['stopping','transcribing'] as const)('keeps cold-renderer %s state when an older recovery flushes at readiness', async phase => {
  h=pillHarness();
  let flush: (() => void) | undefined;
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready')return new Promise(resolve=>{flush=()=>{h.emit('dictation-recovery',recovery('integrity'));resolve(null);};});
    if(command==='get_settings')return {pill_indicator_mode:'always'};
    return null;
  });
  await h.settle(0); expect(flush).toBeDefined();
  state(phase); // no Starting/Recording or context has been received
  flush!(); await h.settle(1000);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(h.get('.pill-surface').style.width).toBe('236px');
  expect(h.get('[data-key="recovery:kept"] .act').textContent).toBe('Retry with Cloud');
  h.emit('dictation-recovery',recovery('mic_dropped_empty'));
  await h.settle(200);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(h.get('[data-key="recovery:kept"] .card-title').textContent).toBe('Recording interrupted · Recording kept');
  state('idle'); await h.settle(1200);
  expect(h.get('[data-key="recovery:kept"]').hidden).toBe(false);
});

it('keeps a cold window-creation Transcribing snapshot when older recovery flushes and hydration is suppressed', async () => {
  h=pillHarness();
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready') {
      // Window creation supplies the only accepted state; no Starting/Recording/context arrived.
      state('transcribing',2);
      h.emit('dictation-recovery',recovery('integrity'));
    }
    // Receipt of the snapshot disables hydration, so it cannot repair a missing event generation.
    return command==='get_current_recording_state'?{state:'transcribing',generation:2,error:null}:null;
  });
  await h.settle(1000);
  expect(h.invoke).toHaveBeenCalledWith('get_current_recording_state');
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(h.get('.pill-surface').style.width).toBe('236px');
  expect(h.get('[data-key="recovery:kept"] .act').textContent).toBe('Retry with Cloud');
});

it.each(['idle','transcribing'] as const)('retires already-flushed old mic status on %s hydration while retaining clip actions', async phase => {
  h=pillHarness();
  let hydrate: (() => void) | undefined;
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready') {
      h.emit('dictation-note',{generation:1,kind:'mic_silent'});
      h.emit('dictation-recovery',{...recovery('mic_dropped_empty'),id:'empty'});
      h.emit('dictation-recovery',recovery('integrity'));
    }
    if(command==='get_current_recording_state')return new Promise(resolve=>{hydrate=()=>resolve({state:phase,generation:2,error:null});});
    return command==='get_settings'?{pill_indicator_mode:'always'}:null;
  });
  await h.settle(0);
  expect(hydrate).toBeDefined();
  expect(h.get('[data-key="mic_silent"]')).not.toBeNull();
  expect(h.get('[data-key="recovery:empty"]')).not.toBeNull();
  hydrate!(); await h.settle(250);
  expect(h.get('[data-key="mic_silent"]')).toBeNull();
  expect(h.get('[data-key="recovery:empty"]')).toBeNull();
  expect(h.get('.pill-root').dataset.state).toBe(phase==='idle'?'idle':'transcribing');
  expect(h.get('[data-key="recovery:kept"] .act').textContent).toBe('Retry with Cloud');
  h.emit('dictation-recovery',{...recovery('mic_dropped_empty'),id:'empty'});
  state('idle'); await h.settle(1200);
  expect(h.get('[data-key="mic_silent"]')).toBeNull();
  expect(h.get('[data-key="recovery:empty"]')).toBeNull();
  expect(h.get('[data-key="recovery:kept"]').hidden).toBe(false);
  h.get<HTMLButtonElement>('[data-key="recovery:kept"] .act').click(); await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('retry_kept_dictation',{id:'kept',engine:'cloud'});
});

it.each(['starting','recording','stopping','transcribing','idle','error'])('retires obsolete take mic status on an accepted %s generation', async phase => {
  h=pillHarness(); await h.settle(0);
  h.emit('dictation-note',{generation:1,kind:'mic_silent'});
  h.emit('dictation-recovery',{...recovery('mic_dropped_empty'),id:'empty'});
  h.emit('dictation-recovery',recovery('integrity'));
  state(phase); await h.settle(250);
  expect(h.get('[data-key="mic_silent"]')).toBeNull();
  expect(h.get('[data-key="recovery:empty"]')).toBeNull();
  expect(h.get('[data-key="recovery:kept"] .act').textContent).toBe('Retry with Cloud');
});

it('preserves current-take mic status and unresolved mic blockers on hydration', async () => {
  h=pillHarness();
  h.invoke.mockImplementation(async (command, args?: { epoch?: number }) => {
    if (command === 'pill_feedback_ready' && args?.epoch === undefined) return 0;
    if(command==='pill_feedback_ready') {
      h.emit('dictation-blocked',{generation:1,kind:'mic_missing',action:'choose_mic'});
      h.emit('dictation-note',{generation:2,kind:'mic_silent'});
      h.emit('dictation-recovery',{...recovery('mic_dropped_empty'),generation:2});
    }
    return command==='get_current_recording_state'?{state:'idle',generation:2,error:null}:null;
  });
  await h.settle(250);
  expect(h.get('[data-key="blocked:mic_missing"]')).not.toBeNull();
  expect(h.get('[data-key="mic_silent"]')).not.toBeNull();
  expect(h.get('[data-key="recovery:kept"]')).not.toBeNull();
});

it('still hands off the current cold-renderer take to its recovery card', async () => {
  h=pillHarness(); await h.settle(0); state('transcribing');
  h.emit('dictation-recovery',{...recovery(),generation:2}); await h.settle(1200);
  expect(h.get('.pill-root').dataset.state).toBe('idle');
  expect(h.get('[data-key="recovery:kept"]').hidden).toBe(false);
});

it('tracks all accepted state generations independently of context and rejects regressions', () => {
  const machine=new IslandMachine();
  expect(machine.observeRecordingGeneration(2)).toBe(true);
  expect(machine.takeGeneration).toBe(0); expect(machine.latestRecordingGeneration).toBe(2);
  expect(machine.observeRecordingGeneration(1)).toBe(false);
  expect(machine.latestRecordingGeneration).toBe(2);
});

it('retires only the deleted clip id without interrupting a newer take', async () => {
  h=pillHarness(); await h.settle(0); state('transcribing');
  h.emit('dictation-recovery',recovery('integrity'));
  h.emit('dictation-recovery',{...recovery('integrity'),id:'other'});
  h.emit('kept-dictation-expired',{id:'kept'}); await h.settle(250);
  expect(h.get('[data-key="recovery:kept"]')).toBeNull();
  expect(h.get('[data-key="recovery:other"] .act').textContent).toBe('Retry with Cloud');
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
});

it.each(['transcribing','idle'] as const)('drops a late no-speech card from an older take once a newer take reached %s', async phase => {
  h=pillHarness(); await h.settle(0);
  state('starting'); state('recording'); state(phase); await h.settle(250);
  h.emit('dictation-recovery',recovery()); await h.settle(250);
  expect(h.get('[data-key="recovery:kept"]')).toBeNull();
  h.emit('dictation-recovery',{...recovery(),generation:2,id:'current'}); await h.settle(250);
  expect(h.get('[data-key="recovery:current"] .act').textContent).toBe('Transcribe anyway');
});

it('keeps Transcribe anyway through its own retry take and restores it when the engine is unavailable', async () => {
  h=pillHarness();
  let fail: ((error: string) => void) | undefined;
  h.invoke.mockImplementation(async command => {
    if(command==='transcribe_anyway') return new Promise((_,reject)=>{fail=reject;});
    return command==='get_settings'?{pill_indicator_mode:'always'}:null;
  });
  await h.settle(0);
  h.emit('dictation-recovery',recovery()); await h.settle(250);
  h.get<HTMLButtonElement>('[data-key="recovery:kept"] .act').click(); await h.settle(0);
  expect(fail).toBeDefined();
  state('starting'); state('recording'); await h.settle(250);
  expect(h.get('[data-key="recovery:kept"]')).not.toBeNull();
  fail!('Requested engine is not ready'); state('idle'); await h.settle(1200);
  const action=h.get<HTMLButtonElement>('[data-key="recovery:kept"] .act');
  expect(action.textContent).toBe('Transcribe anyway');
  expect(action.disabled).toBe(false);
});
