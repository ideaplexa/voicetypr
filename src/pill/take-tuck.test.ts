import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';
import type { QueuedTake } from '@/pill/take-rows';
import type { DictationRecovery } from '@/types/island-events';

/** MOI-1309: cards tuck only while the mic is on, and a tucked take keeps a Not pasted row (frames 20, 21, 23).
 * An older queued take's own cards and notes are kept, one per take (review #8, #10). */
let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const take = (generation: number, phase: QueuedTake['phase'], name = `App ${generation}`): QueuedTake => ({ generation, phase, app: { name, icon_key: null } });
const state = (value: string, generation: number) => h.emit('recording-state-changed', { state: value, generation, error: null });
const row = (generation: number) => h.root.querySelector<HTMLElement>(`.take-row[data-generation="${generation}"]`);
const card = (key: string) => h.root.querySelector<HTMLElement>(`[data-key="${key}"]`);
const recording = async (generation: number) => { state('starting', generation); h.context({ generation }); state('recording', generation); await h.settle(100); };
const recovery = (generation: number, id: string, kind: DictationRecovery['kind'] = 'key_rejected'): DictationRecovery => ({ generation, id, kind, engine_short: 'Soniox', alt_engine_short: null, alt_engine_id: null, expires_in_ms: 300000, retry_ready: true });

it("shows a lone take's card as soon as the mic stops, while the capsule still transcribes", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  h.emit('dictation-recovery', recovery(1, 'k1')); await h.settle(400);
  expect(card('recovery:k1')?.hidden).toBe(true);
  state('transcribing', 1); await h.settle(400);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(card('recovery:k1')?.hidden).toBe(false);
});

it('keeps a Not pasted row for a take that fails while another records, then shows its card when the mic stops', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'transcribing', 'Slack'), take(2, 'waiting', 'WhatsApp')] }); await h.settle(50);
  h.emit('dictation-recovery', recovery(1, 'k1'));
  h.emit('take-queue', { takes: [take(2, 'waiting', 'WhatsApp')] }); await h.settle(400);
  expect(card('recovery:k1')?.hidden).toBe(true);
  expect(row(1)?.dataset.phase).toBe('need');
  expect(row(1)?.querySelector('.lbl')?.textContent).toBe('Not pasted');
  expect(row(1)?.querySelector('.take-cancel')?.hasAttribute('hidden')).toBe(true);
  expect(row(2)?.querySelector('.lbl')?.textContent).toBe('Waiting');
  state('transcribing', 3); h.emit('take-queue', { takes: [take(2, 'transcribing', 'WhatsApp'), take(3, 'waiting')] }); await h.settle(400);
  expect(row(1)).toBeNull();
  expect(card('recovery:k1')?.hidden).toBe(false);
});

it('gives a take that cannot paste while you speak the same Not pasted row', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(4);
  h.emit('take-queue', { takes: [take(2, 'delivering', 'Slack'), take(3, 'waiting')] }); await h.settle(50);
  h.emit('dictation-held', { generation: 2, reason: 'not_in_front', app: { name: 'Slack', icon_key: null } }); await h.settle(400);
  expect(card('held:2')?.hidden).toBe(true);
  expect(row(2)?.querySelector('.lbl')?.textContent).toBe('Not pasted');
});

it("keeps an older take's no-speech recording card instead of dropping it", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'transcribing'), take(2, 'waiting')] }); await h.settle(50);
  h.emit('dictation-recovery', recovery(1, 'quiet', 'no_speech')); await h.settle(400);
  expect(card('recovery:quiet')).not.toBeNull();
  state('transcribing', 3); await h.settle(400);
  expect(card('recovery:quiet')?.hidden).toBe(false);
});

it("shows an older take's notes, one card per take", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'polishing'), take(2, 'polishing')] }); await h.settle(50);
  h.emit('dictation-note', { generation: 1, kind: 'polish_skipped', reason: 'timeout' });
  h.emit('dictation-note', { generation: 2, kind: 'polish_skipped', reason: 'network' });
  state('transcribing', 3); await h.settle(400);
  expect(card('polish_skipped:1')?.hidden).toBe(false);
  expect(card('polish_skipped:2')?.hidden).toBe(false);
});

it('keeps an older take on the capsule when the newest take is cancelled, then rests when it finishes', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(2);
  h.emit('take-queue', { takes: [take(1, 'transcribing', 'Slack')] }); await h.settle(50);
  state('idle', 2); await h.settle(400);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  h.emit('take-queue', { takes: [] }); await h.settle(400);
  expect(h.get('.pill-root').dataset.state).toBe('idle');
});

it("keeps an older take's card and note in a recreated renderer that never saw the queue", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'transcribing'), take(2, 'waiting')] }); await h.settle(50);
  h.destroy();
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('dictation-recovery', { ...recovery(1, 'quiet', 'no_speech'), queued_take: true });
  h.emit('dictation-note', { generation: 2, kind: 'polish_skipped', reason: 'timeout', queued_take: true });
  state('transcribing', 3); await h.settle(400);
  expect(card('recovery:quiet')?.hidden).toBe(false);
  expect(card('polish_skipped:2')?.hidden).toBe(false);
});

it("keeps the newest take's note as its own card once another take is in the queue", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1); state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'polishing')] }); await h.settle(50);
  h.emit('dictation-note', { generation: 1, kind: 'polish_skipped', reason: 'timeout' }); await h.settle(50);
  expect(card('polish_skipped')).not.toBeNull();
  await recording(2); state('transcribing', 2);
  h.emit('take-queue', { takes: [take(1, 'polishing'), take(2, 'polishing')] }); await h.settle(50);
  h.emit('dictation-note', { generation: 2, kind: 'polish_skipped', reason: 'network' }); await h.settle(400);
  expect(card('polish_skipped')?.hidden).toBe(false);
  expect(card('polish_skipped:2')?.hidden).toBe(false);
});

it("keeps the note of a take that shared the queue as its own card after the other take finished", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1); state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'polishing')] }); await h.settle(50);
  h.emit('dictation-note', { generation: 1, kind: 'polish_skipped', reason: 'timeout' }); await h.settle(50);
  await recording(2);
  h.emit('take-queue', { takes: [take(1, 'polishing')] }); await h.settle(50);
  state('transcribing', 2);
  h.emit('take-queue', { takes: [take(2, 'polishing')] }); await h.settle(50);
  h.emit('dictation-note', { generation: 2, kind: 'polish_skipped', reason: 'network' }); await h.settle(400);
  expect(card('polish_skipped')?.hidden).toBe(false);
  expect(card('polish_skipped:2')?.hidden).toBe(false);
});
