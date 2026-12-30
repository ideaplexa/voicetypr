import type { CommandSkippedReason, SendSkippedReason, DictationBlocked, DictationNote, DictationRecovery, IslandAction, IslandNotice, RecordingTooShort } from '@/types/island-events';
import { POLISH_SKIPPED_REASON_COPY } from '@/lib/polishFallback';
import type { IslandIcon } from '@/pill/icons';
import { deliveryError, deliveryFeedback } from '@/lib/kept-delivery';
import { copiedTitle, elapsed } from '@/pill/copy';
export type CardCommand = { command: 'island_action'; action: IslandAction } | { command: 'retry_kept_dictation'; id: string; engine: string | null } | { command: 'transcribe_anyway' | 'discard_kept_dictation'; id: string } | { command: 'copy_last_pre_polish' | 'paste_held_dictation' | 'dismiss_held_dictation'; generation: number } | { command: 'copy_cli_command'; commandText: string };
export interface CardAction { label: string; call: CardCommand }
export interface FeedbackCard { key: string; title: string; sub: string; tone: 'neutral' | 'amber' | 'red'; duration: number | null; expiresAt?: number; liveGeneration?: number; recoveryGeneration?: number; retryFailed?: boolean; micStatus?: { generation: number; resolves: 'new_take' | 'recording' }; glyph?: IslandIcon; closeLabel?: string; actions: CardAction[];
  /** The app tile replaces the glyph (a held take names the app it started in). */
  app?: { name: string; iconKey: string | null };
  /** Sent when the card is closed, beside removing it. */
  dismiss?: CardCommand;
  /** Needs the user: stays up while other cards tuck for a recording. */
  stays?: boolean;
  /** The queue's card shape: × on the title line, reason and action on one line beneath. */
  closeOnTitle?: boolean }
const action = (label: string, value: IslandAction): CardAction => ({label, call: {command:'island_action',action:value}});
const card = (key: string, title: string, sub = '', duration: number | null = 3500, tone: FeedbackCard['tone'] = 'neutral', actions: CardAction[] = []): FeedbackCard => ({key,title,sub,duration,tone,actions});
export function blockedCard(e: DictationBlocked, mac: boolean): FeedbackCard {
  const settings = mac ? 'Open System Settings' : 'Open Privacy settings';
  const table = {
    trial_ended: ['Trial ended','Activate Voicetypr to keep dictating','Activate'],
    trial_not_started: ['Start your free trial','Start it in Voicetypr to dictate','Open'],
    license_check_failed: ["Couldn't verify your license",'Connect to the internet, then recheck','Recheck'],
    license_verify_required: ["Couldn't verify your license",'Connect to the internet, then recheck','Recheck'],
    no_engine: ['No voice engine set up','Download a model or add a cloud key','Set up'],
    cloud_key_missing: ['Cloud key missing','Add a key to keep dictating','Fix key'],
    cloud_key_rejected: ['Cloud key rejected','Update the key in Transcription','Fix key'],
    soniox_storage_full: ['Soniox storage is full','Delete old recordings to keep dictating','Clean up'],
    disk_full: ['Disk is full',mac ? 'Free up space on this Mac to dictate' : 'Free up space on this PC to dictate',''],
    mic_permission_denied: ['Microphone access is off',mac ? 'Allow Voicetypr in Privacy & Security' : 'Allow Voicetypr in Privacy settings',settings],
    mic_missing: ['No microphone','Plug one in, or choose another','Choose mic'],
    mic_busy: ['Mic in use by another app','Close the call, or choose another mic','Choose mic'],
    mic_failed: ["Couldn't start the microphone",'Try again, or choose another mic','Choose mic'],
    accessibility_off: ['Allow Accessibility to paste automatically',`Your words are copied — press ${mac ? '⌘V' : 'Ctrl+V'} for now`,settings],
    starting_up: ['Getting ready…','',''],
  } satisfies Record<DictationBlocked['kind'], [string,string,string]>;
  const [title,sub,label] = table[e.kind];
  return {...card(`blocked:${e.kind}`,title,sub,e.kind === 'starting_up' ? 3200 : null,e.kind === 'mic_busy' ? 'red' : 'amber',label ? [action(label,e.action)] : []),micStatus:e.kind.startsWith('mic_') ? {generation:e.generation,resolves:'recording'} : undefined,glyph:e.kind.startsWith('mic_') ? 'mic-off' : e.kind==='accessibility_off' ? 'clipboard' : 'bang'};
}
export function recoveryCard(e: DictationRecovery, now: number): FeedbackCard {
  if (e.kind === 'no_audio') return {
    ...card(`recovery:${e.id}`,'No audio detected','Check your mic or input volume',null,'amber',[action('Choose mic','choose_mic')]),
    recoveryGeneration:e.generation,glyph:'mic-off',expiresAt:now+e.expires_in_ms,
    micStatus:{generation:e.generation,resolves:'new_take'},
  };
  if (e.kind === 'mic_dropped_empty') return {...card(`recovery:${e.id}`,'Mic disconnected · no audio captured'),micStatus:{generation:e.generation,resolves:'new_take'},glyph:'mic-off',expiresAt:now+e.expires_in_ms};
  if (e.source_changed) {
    const actions: CardAction[]=[];
    const history=e.delivery_issue==='transcribe_for_history';
    if (e.retry_ready!==false) {
      actions.push({label:history?'Transcribe again':'Retry',call:{command:'retry_kept_dictation',id:e.id,engine:null}});
      if (e.alt_engine_short && e.alt_engine_id) actions.push({label:'Use on-device model',call:{command:'retry_kept_dictation',id:e.id,engine:e.alt_engine_id}});
    }
    actions.push({label:'Delete audio',call:{command:'discard_kept_dictation',id:e.id}});
    const sub=history?'Reconnect to transcribe for History only':e.unsaved?'Reconnect · Audio may not survive quitting':e.kind==='incomplete'?'Reconnect · Partial recording kept':'Reconnect or choose an on-device model';
    return {...card(`recovery:${e.id}`,'Original source unavailable',sub,null,'amber',actions),recoveryGeneration:e.generation,retryFailed:true,closeLabel:'Close, recording kept',glyph:'bang',expiresAt:now+e.expires_in_ms};
  }
  if (e.delivery_issue) {
    const [title,detail,label]=deliveryFeedback[e.delivery_issue];
    const sub = e.delivery_issue==='transcribe_for_history' || e.delivery_issue==='check_save' ? detail : e.unsaved ? 'Partial audio may not survive quitting' : e.kind === 'incomplete' || e.kind === 'unknown' ? 'Recording may be incomplete' : detail;
    const actions: CardAction[]=e.retry_ready===false || e.delivery_issue==='check' ? [] : [{label,call:{command:'retry_kept_dictation',id:e.id,engine:null}}];
    actions.push({label:'Delete audio',call:{command:'discard_kept_dictation',id:e.id}});
    return {...card(`recovery:${e.id}`,title,sub,null,'amber',actions),recoveryGeneration:e.generation,retryFailed:true,closeLabel:'Close, recording kept',glyph:'bang',expiresAt:now+e.expires_in_ms};
  }
  if (e.retry_failed) {
    const actions: CardAction[] = [];
    if (e.retry_ready !== false) {
      // A null engine asks the backend to reuse this clip's last failed selection.
      actions.push({label:'Retry again',call:e.kind === 'no_speech' ? {command:'transcribe_anyway',id:e.id} : {command:'retry_kept_dictation',id:e.id,engine:null}});
      if (e.alt_engine_short && e.alt_engine_id) actions.push({label:'Try another model',call:{command:'retry_kept_dictation',id:e.id,engine:e.alt_engine_id}});
    }
    actions.push({label:'Delete audio',call:{command:'discard_kept_dictation',id:e.id}});
    const sub = e.unsaved ? 'Partial audio may not survive quitting' : e.kind === 'incomplete' || e.kind === 'unknown' ? 'Recording may be incomplete' : 'Recording kept';
    return {...card(`recovery:${e.id}`,`${e.engine_short} couldn't transcribe this`,sub,null,'amber',actions),recoveryGeneration:e.generation,retryFailed:true,closeLabel:'Close, recording kept',glyph:'bang',expiresAt:now+e.expires_in_ms};
  }
  const titles = {
    cloud_failed: `${e.engine_short} unreachable`, network_offline: 'Network offline',
    model_missing: `${e.engine_short} isn't downloaded`, remote_offline: `${e.engine_short} is offline`,
    unknown: 'Recording recovered', integrity: 'Recording interrupted', no_speech: 'No speech heard', no_audio: 'No audio detected',
    engine_timed_out: 'Transcription timed out', engine_failed: 'Transcription failed', key_rejected: `${e.engine_short} rejected the key`, incomplete: 'Recording cut short',
  };
  // A null engine retries with the model that failed.
  const retry: CardAction = {label:'Retry',call:{command:'retry_kept_dictation',id:e.id,engine:null}};
  const alternative: CardAction[] = e.alt_engine_short && e.alt_engine_id ? [{label:`Retry with ${e.alt_engine_short}`,call:{command:'retry_kept_dictation',id:e.id,engine:e.alt_engine_id}}] : [];
  // A failed take's card is its only failure message, so with no other model ready it offers Retry on the source that failed.
  const actions: CardAction[] = e.retry_ready === false ? [] : e.kind === 'unknown' ? [retry] : e.kind === 'no_speech' ? [{label:'Transcribe anyway',call:{command:'transcribe_anyway',id:e.id}},action('Choose mic','choose_mic')] : e.kind === 'key_rejected' ? [action('Fix key','open_cloud_keys'), retry] : e.kind === 'engine_timed_out' || e.kind === 'engine_failed' || e.kind === 'incomplete' || !alternative.length ? [retry, ...alternative] : alternative;
  if (e.kind === 'incomplete' && e.partial) {
    const ms = e.partial.captured_ms;
    const length = ms === null ? 'Partial recording' : ms < 1000 ? 'Under 1 s saved' : `${elapsed(Math.floor(ms/1000))} saved`;
    const title = `${e.partial.disk_full ? 'Disk full' : 'Recording incomplete'} · ${length}`;
    const sub = e.unsaved ? 'Only part may be available. It may not survive quitting.' : e.retry_ready === false ? 'Waiting for audio to finish…' : e.partial.disk_full ? 'Partial audio · Free up space, then retry' : 'Only part of the audio was kept';
    return {...card(`recovery:${e.id}`,title,sub,null,'amber',actions),recoveryGeneration:e.generation,retryFailed:false,closeLabel:'Close, recording kept',glyph:'bang',expiresAt:now+e.expires_in_ms};
  }
  const sub = e.retry_ready === false ? 'Audio is still finishing…' : e.kind === 'unknown' ? 'Audio may be incomplete · Manage in History' : e.expires_in_ms > 600_000 ? 'Audio kept up to 7 days · Manage in History' : e.kind === 'no_speech' && e.expires_in_ms <= 30_000 ? 'Audio kept for 30 s' : 'Temporary audio · Manage in History';
  return {...card(`recovery:${e.id}`,e.kind==='no_speech' ? titles[e.kind] : `${titles[e.kind]} · Recording kept`,sub,null,e.kind === 'no_speech' ? 'neutral' : 'amber',actions),recoveryGeneration:e.generation,retryFailed:false,closeLabel:'Close, recording kept',glyph:e.kind==='no_speech' ? 'quiet' : 'bang',expiresAt:now+e.expires_in_ms,...(e.kind==='no_speech' ? {micStatus:{generation:e.generation,resolves:'new_take' as const}} : {})};
}
/** Never surface native/provider errors: they may contain paths or other private data. */
export function retryErrorCard(error: unknown): FeedbackCard {
  const delivery=deliveryError(error);
  if (delivery?.startsWith('The original source')) return card('retry-error','Original source unavailable','Reconnect or choose an on-device model',6500,'amber');
  if (delivery) return card('retry-error',delivery.startsWith('Check') ? 'Check before pasting again' : 'Text delivery issue',delivery,6500,'amber');
  const messages: Record<string,string> = {
    'Recording expired or discarded':'That recording is no longer available.',
    'Recording is still finalizing':'Audio is still finishing. Try again shortly.',
    'Dictation is busy':'Finish the current dictation, then retry.',
    'Recording is already being retried':'This recording is already being retried.',
    'Requested engine is not ready':'That engine is no longer ready. Check your engine in History.',
    'Requested local engine is not ready':'That engine is no longer ready. Check your engine in History.',
    'Retry failed; recording remains available until expiry':'Retry failed. Audio is still kept temporarily in History → Needs you.',
    'Retry failed; recording is no longer available':'Retry failed. The temporary recording is no longer available.',
    'Retry discarded':'Retry was cancelled.',
  };
  return card('retry-error',"Couldn't retry",typeof error === 'string' && Object.prototype.hasOwnProperty.call(messages,error) ? messages[error] : 'Open History → Needs you to check the recording and retry.',null,'amber');
}
export function deleteErrorCard(): FeedbackCard {
  return card('delete-error',"Couldn't delete audio",'Recording is still kept. Try Delete audio again in History.',6000,'amber');
}
const commandSkipped = {
  nothing_to_delete:'nothing to take back',
  typed_since:'you typed since',
  focus_changed:'a different window is in front',
  too_late:'it was over a minute ago',
  not_watching:"can't tell if you typed since",
} satisfies Record<CommandSkippedReason,string>;
// A key that may have gone down is never called "Not sent": resending could send twice.
const sendSkipped = {
  typed_since:'Not sent · you typed after the paste',
  focus_changed:'Not sent · another window is in front',
  not_watching:"Not sent · can't tell if you typed",
  key_failed:'Enter may not have gone through',
  terminal:"Not sent · it's a terminal",
  unknown_app:"Not sent · couldn't tell the app",
} satisfies Record<SendSkippedReason,string>;
export function noteCard(e: DictationNote): FeedbackCard {
  const reasons = POLISH_SKIPPED_REASON_COPY;
  switch(e.kind) {
    case 'mic_dropped': return {...card(e.kind,`Mic disconnected · using the ${elapsed(Math.floor(e.captured_ms/1000))} we got`),micStatus:{generation:e.generation,resolves:'new_take'}};
    case 'storage_failed': return card(e.kind,"Couldn't keep the recording",'',null,'amber');
    case 'disk_full': return e.captured_ms === null
      ? card(e.kind,'Disk full · recording kept','Free up space, then retry it from History',null,'amber')
      : e.captured_ms > 0
      ? card(e.kind,`Disk full · cut short at ${elapsed(Math.floor(e.captured_ms/1000))}`,'The audio before that is kept. Free up space, then retry it.',null,'amber')
      : card(e.kind,'Disk full · nothing was recorded','Free up space to keep dictating',null,'amber');
    case 'write_failed': return e.captured_ms === 0
      ? card(e.kind,"Couldn't save the audio · nothing was recorded",'Try dictating again',null,'amber')
      : card(e.kind,e.captured_ms === null ? "Couldn't save all the audio · recording kept" : `Couldn't save all the audio · cut short at ${elapsed(Math.floor(e.captured_ms/1000))}`,'The audio before that is kept. Retry it from History.',null,'amber');
    case 'mic_silent_live': return {...card(`mic_silent_live:${e.generation}`,'Your mic sent silence — is it muted?','',null,'amber',[action('Choose mic','choose_mic')]),liveGeneration:e.generation};
    case 'mic_silent': return {...card(e.kind,'Your mic sent silence — is it muted?','',5000,'amber',[action('Choose mic','choose_mic')]),micStatus:{generation:e.generation,resolves:'new_take'}};
    case 'mic_switched': return card(e.kind,'Mic switched','Dictate again when ready',5000,'neutral');
    case 'translate_failed': return card(e.kind,'Translation failed · using original text');
    case 'model_fallback': return card(e.kind,`Using ${e.alt_engine_short}`,`${e.engine_short} isn't downloaded`);
    case 'gpu_fallback': return card(e.kind,'GPU unavailable · using the CPU');
    case 'polish_skipped': return card(e.kind,reasons[e.reason]);
    case 'polish_cli_command': return {...card(e.kind,`${e.auth ? 'Sign in required' : 'Update required'} — run ${e.command}`,'',6500,'amber',[{label:'Copy command',call:{command:'copy_cli_command',commandText:e.command}}])};
    case 'command_skipped': return card(e.kind,`Didn't delete · ${commandSkipped[e.reason]}`);
    case 'send_skipped': return card(e.kind,sendSkipped[e.reason],e.reason === 'terminal' ? 'Turn on Enter for it in Polish' : '');
    case 'command_mode': return card(e.kind, {
      busy: 'Finish the current recording first',
      provider: 'Set up your own AI provider in Polish',
      secure_or_unsupported: 'Use a supported, non-private text field',
      unknown: 'Place the cursor in an editable text field',
      too_long: 'Select at most 12,000 characters',
      timeout: 'Couldn’t read the selection · try again',
      selection_changed: 'Selection changed · nothing pasted',
      focus_changed: 'Focus changed · nothing pasted',
      no_audio: 'No audio detected · Your text is unchanged',
      failed: 'Command failed · try again',
    }[e.reason], '', 5000, 'neutral', []);
    case 'agent_note_offer': return card(e.kind,'Tell AI apps this was dictated?','Adds one line you choose, only if you turn it on',10000,'neutral',[action('Show me','open_agent_note')]);
    case 'parakeet_preparing': return {...card(`${e.kind}:${e.generation}`,'Loading the speech model','Up to half a minute. Your recording is safe.',null),liveGeneration:e.generation};
  }
}
export function shortCard(e: RecordingTooShort) { return card('too_short',`Too short — ${e.mode === 'hold' ? 'hold' : 'talk'} a bit longer`,'',2200); }
export const noticeCopy = {
  swapped_to_unpolished:'Original restored',
  voice_edit_undone:'Voice edit undone',
  swap_nothing_to_undo:'Nothing to undo',
  swap_expired:'Too late to undo',
  swap_typed_since:'You typed after the paste',
  swap_focus_changed:'The field changed',
  swap_terminal:'Can’t undo in a terminal',
  swap_cant_verify:'Can’t verify the pasted text',
  swap_secure_input:'Secure Input is on',
  swap_not_watching:'Can’t check for typing',
  swap_busy:'Another insertion is in progress',
  swap_uncertain_write:'Check the field before pasting',

  finishing:'Finishing…', polish_on:'Polish on', polish_off:'Polish off', polish_setup:'Connect a provider for Polish',
  shortcuts_retired:'Formatting-mode shortcuts were retired', long_silence:'Still listening…',
  silence_stopped:'Stopped after 5 min of silence · using the audio we got', silence_discarded:'Stopped after 5 min of silence · no audio captured',
  recording_failed:'Recording failed', copy_failed:"Couldn't copy · copy it from History", paste_failed:"Couldn't paste · copy it from History",
  paste_uncertain_history:'Check the field before pasting again', paste_uncertain_unsaved:'Check the field before pasting again',
  text_lost:"Your words weren't saved · dictate again",
  transcription_failed:'Transcription failed · try again', history_retry:'Transcription failed · retry from History',
  shortcut_throttled:'Hold on…', no_speech:'No speech heard',
  secure_input:'Secure Input is on',
  nothing_in_history:'No transcription yet · dictate first', copy_last_failed:"Couldn't copy · copy it from History",
  paste_last_failed:"Couldn't paste · copy it from History", paste_last_copied:"Couldn't paste · it's on your clipboard",
  cancel_failed:'Cancelled · the mic may still be on',
  polish_toggle_failed:"Couldn't switch Polish · use Settings", open_dashboard_failed:"Couldn't open Voicetypr",
} satisfies Record<IslandNotice['kind'],string>;
/** The user's words or audio are gone: the card stays until it is dismissed. */
const lossNotices: ReadonlySet<IslandNotice['kind']> = new Set(['text_lost', 'recording_failed', 'transcription_failed']);
export function noticeCard(e: IslandNotice) {
  if (lossNotices.has(e.kind)) return card(`notice:${e.kind}`,noticeCopy[e.kind],'',null,'red');
  if (e.kind.startsWith('swap_')) {
    const actions: CardAction[] = e.generation === undefined ? [] : [
      {label:'Copy original',call:{command:'copy_last_pre_polish',generation:e.generation}},
    ];
    return card(`notice:${e.kind}`,noticeCopy[e.kind],'',6500,e.kind === 'swap_uncertain_write' ? 'amber' : 'neutral',actions);
  }
  if (e.kind === 'paste_uncertain_history' || e.kind === 'paste_uncertain_unsaved') {
    const recovery = e.kind === 'paste_uncertain_history'
      ? 'If the text is missing, copy it from History.'
      : 'Not saved to History. If the text is missing, dictate again.';
    return card(`notice:${e.kind}`,noticeCopy[e.kind],recovery,6500,'amber');
  }
  return card(`notice:${e.kind}`,noticeCopy[e.kind],e.kind === 'secure_input' ? 'If your shortcut is unavailable, start from the tray or mic. Use the pill to stop or cancel.' : e.kind === 'open_dashboard_failed' ? 'Open it from its menu bar or tray icon' : e.kind === 'cancel_failed' ? 'If its light stays on, restart Voicetypr' : '',e.kind === 'finishing' ? 600 : e.kind === 'long_silence' ? null : 3500);
}
export function clipboardOutcomeCard(outcome: 'copied' | 'no_permission', appName: string, mac: boolean): FeedbackCard {
  const permission = outcome === 'no_permission';
  return {
    key: outcome,
    title: permission ? 'Allow Accessibility to paste automatically' : copiedTitle(mac),
    sub: permission ? `Your words are copied — press ${mac ? '⌘V' : 'Ctrl+V'} for now` : `${appName || 'The app'} didn't accept the paste`,
    tone: 'amber', glyph: 'clipboard', duration: null,
    actions: permission ? [action(mac ? 'Open System Settings' : 'Open Privacy settings', 'open_accessibility')] : [],
  };
}
