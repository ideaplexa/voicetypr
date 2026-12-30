import { expect, it } from 'vitest';
import { blockedCard, noteCard, noticeCard, noticeCopy, recoveryCard, shortCard, type FeedbackCard } from '@/pill/feedback';
import type { BlockedKind, CommandSkippedReason, DictationNote, IslandNotice, PolishSkippedReason, RecoveryKind, SendSkippedReason } from '@/types/island-events';

// Advance widths in px of Geist Variable at the pill's 12.5px, measured in Chrome
// with the pill stylesheet loaded (`.pill-root` in pill.css).
const ADVANCE: Record<string,number> = {
  "0":8.409,"1":4.313,"2":7.738,"3":7.663,"4":7.688,"5":7.825,"6":7.413,"7":6.794,"8":7.55,"9":7.413," ":3.125,"!":2.663,
  "\"":4.325,"#":5.975,"$":7.863,"%":10.025,"&":7.75,"'":2.225,"(":3.425,")":3.425,"*":5.375,"+":6.975,",":2.513,"-":5.238,
  ".":2.513,"/":4.708,":":3.713,";":3.713,"<":6.8,"=":6.75,">":6.8,"?":6.988,"@":11.325,"A":8.35,"B":8.403,"C":8.788,
  "D":8.821,"E":7.416,"F":7.131,"G":8.75,"H":8.669,"I":3.131,"J":7.097,"K":7.756,"L":6.884,"M":10.719,"N":9.044,"O":9.238,
  "P":7.881,"Q":9.163,"R":8.4,"S":8,"T":7.022,"U":8.613,"V":8.216,"W":11.691,"X":7.575,"Y":7.444,"Z":6.8,"[":4.338,
  "\\":4.396,"]":4.338,"^":5.325,"_":6.963,"`":3.1,"a":6.888,"b":7.316,"c":6.703,"d":7.316,"e":6.891,"f":3.936,"g":7.303,
  "h":7.189,"i":2.806,"j":3.128,"k":6.766,"l":3.216,"m":10.719,"n":7.019,"o":7.041,"p":7.316,"q":7.316,"r":4.25,"s":6.378,
  "t":4.094,"u":7.188,"v":6.7,"w":10.238,"x":6.825,"y":6.713,"z":6.518,"{":4.863,"|":3.3,"}":4.863,"~":6.538,"·":2.513,
  "—":11.338,"’":2.538,"…":7.138,
};
// stack-view caps a card at 360px. Chrome: padding, border, glyph and gaps, plus
// the close button when the card is a single row (measured the same way). The
// per-character sum runs up to 5px under Chrome's own layout, so 6px is kept back.
const CARD_MAX = 360 - 6, CHROME = {single:84.42, two:58.42};
function width(c: FeedbackCard): number {
  let w = !c.sub && !c.actions.length ? CHROME.single : CHROME.two;
  for (const ch of c.title) {
    const advance = ADVANCE[ch];
    if (advance === undefined) throw new Error(`No measured width for ${JSON.stringify(ch)} in "${c.title}"`);
    w += advance;
  }
  return w;
}
const all = <K extends string>(keys: Record<K,true>) => Object.keys(keys) as K[];
const sendReasons = all<SendSkippedReason>({typed_since:true,focus_changed:true,not_watching:true,key_failed:true,terminal:true,unknown_app:true});
const commandReasons = all<CommandSkippedReason>({nothing_to_delete:true,typed_since:true,focus_changed:true,too_late:true,not_watching:true});
const polishReasons = all<PolishSkippedReason>({timeout:true,rate_limited:true,network:true,guard:true,changed_number:true,changed_negation:true,changed_language:true,changed_content:true,long_unpunctuated:true,error:true});
const blockedKinds = all<BlockedKind>({license_check_failed:true,license_verify_required:true,trial_ended:true,trial_not_started:true,no_engine:true,cloud_key_missing:true,cloud_key_rejected:true,soniox_storage_full:true,disk_full:true,mic_permission_denied:true,mic_missing:true,mic_busy:true,mic_failed:true,accessibility_off:true,starting_up:true});
const recoveryKinds = all<RecoveryKind>({cloud_failed:true,network_offline:true,model_missing:true,remote_offline:true,unknown:true,no_speech:true,integrity:true,mic_dropped_empty:true,engine_timed_out:true,engine_failed:true,key_rejected:true,incomplete:true,no_audio:true});
// The longest engine names the pill shows (pill/context.rs engine_short_name).
const engine = 'Parakeet Unified', alt = 'Whisper Medium';
const notes: DictationNote[] = [
  {generation:1,kind:'mic_dropped',captured_ms:3_599_000},{generation:1,kind:'disk_full',captured_ms:3_599_000},{generation:1,kind:'disk_full',captured_ms:0},{generation:1,kind:'disk_full',captured_ms:null},{generation:1,kind:'write_failed',captured_ms:3_599_000},{generation:1,kind:'write_failed',captured_ms:0},{generation:1,kind:'write_failed',captured_ms:null},{generation:1,kind:'mic_silent'},{generation:1,kind:'mic_silent_live'},
  {generation:1,kind:'storage_failed'},{generation:1,kind:'translate_failed'},{generation:1,kind:'parakeet_preparing'},
  {generation:1,kind:'model_fallback',engine_short:engine,alt_engine_short:alt},{generation:1,kind:'gpu_fallback',engine_short:engine},
  ...polishReasons.map((reason):DictationNote => ({generation:1,kind:'polish_skipped',reason})),
  ...commandReasons.map((reason):DictationNote => ({generation:1,kind:'command_skipped',reason})),
  ...sendReasons.map((reason):DictationNote => ({generation:1,kind:'send_skipped',reason})),
  {generation:1,kind:'agent_note_offer'},{generation:1,kind:'mic_switched'},
];
const cards: Array<[string,FeedbackCard]> = [
  ...notes.map((e):[string,FeedbackCard] => [`note:${e.kind}${'reason' in e ? `:${e.reason}` : ''}`, noteCard(e)]),
  ...(Object.keys(noticeCopy) as IslandNotice['kind'][]).map((kind):[string,FeedbackCard] => [`notice:${kind}`, noticeCard({kind})]),
  ...(['hold','toggle'] as const).map((mode):[string,FeedbackCard] => [`short:${mode}`, shortCard({generation:1,mode})]),
  ...blockedKinds.map((kind):[string,FeedbackCard] => [`blocked:${kind}`, blockedCard({generation:1,kind,action:'open_settings'},true)]),
  ...recoveryKinds.map((kind):[string,FeedbackCard] => [`recovery:${kind}`, recoveryCard({generation:1,id:'x',kind,engine_short:engine,alt_engine_short:alt,alt_engine_id:null,expires_in_ms:60_000},0)]),
];
// Older cards that already end in an ellipsis (model_fallback with the longest engine names): MOI-1308.
const KNOWN_OVERFLOW = ['note:model_fallback','notice:silence_stopped','notice:silence_discarded'];

it('every pill card title fits the capsule without an ellipsis', () => {
  expect(cards.filter(([, c]) => width(c) > CARD_MAX).map(([key]) => key)).toEqual(KNOWN_OVERFLOW);
});

it('the Enter-after-pasting notes fit with room to spare', () => {
  for (const [key, c] of cards.filter(([key]) => key.startsWith('note:send_skipped'))) expect(width(c), key).toBeLessThanOrEqual(CARD_MAX - 24);
});
