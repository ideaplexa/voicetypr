import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';
import type { QueuedTake } from '@/pill/take-rows';

let h: ReturnType<typeof pillHarness> | undefined;
afterEach(() => { h?.destroy(); h = undefined; });

const state = (value: string, generation: number) => h?.emit('recording-state-changed', { state: value, generation, error: null });
const take = (generation: number, phase: QueuedTake['phase']): QueuedTake => ({ generation, phase, app: { name: `App ${generation}`, icon_key: null } });
const recording = async (generation: number) => {
  state('starting', generation);
  h?.context({ generation });
  state('recording', generation);
  await h?.settle(50);
};

it('tags and gates polishing so an older or active-take cue never clobbers recording', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  await recording(2);

  h.emit('enhancing-started', { generation: 1 });
  h.emit('enhancing-started', { generation: 2 });
  await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  expect(h.get('.ctl').hidden).toBe(false);

  h.emit('transcription-stream', { type: 'partial', session_id: 2, revision: 1, committed: 'live', tentative: '' });
  await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('live');

  state('transcribing', 2);
  h.emit('enhancing-started', { generation: 1 });
  await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  h.emit('enhancing-started', { generation: 2 });
  await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('polishing');
});

it('keeps an older queued take\'s swap refusal actionable without clobbering the recording capsule', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(2);
  h.emit('island-notice', { kind: 'swap_terminal', generation: 1 });
  h.emit('island-notice', { kind: 'polish_on', generation: 1 });
  await h.settle(300);

  expect(h.get('.pill-root').dataset.state).toBe('listening');
  const card = h.get('[data-key="notice:swap_terminal"]');
  expect(card).not.toBeNull();
  expect(card.querySelector('.act')?.textContent).toBe('Copy original');
  expect(h.root.querySelector('[data-key="notice:polish_on"]')).toBeNull();
  card.querySelector<HTMLButtonElement>('.act')?.click();
  await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('copy_last_pre_polish', { generation: 1 });
});

it('shows a queued capsule-owning pasted outcome after the newer take is cancelled', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'transcribing')] });
  await recording(2);
  state('idle', 2);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await h.settle(50);

  h.emit('paste-outcome', { generation: 1, outcome: 'pasted', words: 12, polished: false });
  await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('pasted');
  expect(h.get('.done-label').textContent).toBe('Pasted');
  expect(h.get('.done-count').textContent).toContain('12 words');
});


it.each(['copied', 'no_permission'] as const)('shows a queued capsule-owning %s outcome after the newer take is cancelled', async outcome => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'transcribing')] });
  await recording(2);
  state('idle', 2);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await h.settle(50);

  h.emit('paste-outcome', { generation: 1, outcome, words: 5, polished: false });
  await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe(outcome);
  // The permission card drops the count so its action prompt reads in full.
  expect(h.get('.notice-count').textContent).toBe(outcome === 'copied' ? '5 words' : '');
  await h.settle(2500);
  expect(h.get(`[data-key="${outcome}"]`)).not.toBeNull();
});

it.each(['copied', 'no_permission'] as const)('surfaces an older queued %s outcome while a newer take records', async outcome => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await recording(2);

  h.emit('paste-outcome', { generation: 1, outcome, words: 7, polished: false });
  await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  expect(h.get(`.take-row[data-generation="1"]`)).not.toBeNull();
  const card = h.get(`[data-key="${outcome}"]`);
  expect(card).not.toBeNull();
  expect(card.textContent).toContain(outcome === 'no_permission' ? 'Allow Accessibility' : "App 1 didn't accept the paste");

  state('idle', 2);
  await h.settle(500);
  expect(h.get(`.take-row[data-generation="1"]`)).toBeNull();
  h.emit('take-queue', { takes: [] });
  await h.settle(1200);
  expect(card.hidden).toBe(false);
});

it('does not resurrect retired, unknown, or duplicate older clipboard outcomes', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await recording(2);

  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  expect(h.get('[data-key="copied"]').textContent).not.toContain('×2');

  state('transcribing', 2);
  h.emit('paste-outcome', { generation: 2, outcome: 'pasted', words: 4, polished: false });
  await h.settle(100);
  expect(h.root.querySelector('[data-key="copied"]')).toBeNull();

  await recording(3);
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  h.emit('paste-outcome', { generation: 99, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  expect(h.root.querySelector('[data-key="copied"]')).toBeNull();
});

it('keeps copiedGeneration monotonic when an older capsule-owning take lands after a newer copied card', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await recording(2);
  state('transcribing', 2);
  h.emit('paste-outcome', { generation: 2, outcome: 'no_permission', words: 3, polished: false });
  await h.settle(2500);
  await recording(3);
  state('idle', 3);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await h.settle(50);

  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  expect(h.get('.notice-sub').textContent).toContain("App 1 didn't accept the paste");
  await h.settle(2500);
  expect(h.get('[data-key="copied"]')).not.toBeNull();

  h.emit('paste-retire', { generation: 2 });
  await h.settle(100);
  expect(h.get('[data-key="copied"]')).not.toBeNull();
});

it.each(['hydration', 'transcription-started'] as const)('adopts the take generation on a cold pill from %s', async source => {
  h = pillHarness({}, source === 'hydration' ? { state: 'transcribing', error: null, generation: 7 } : undefined);
  await h.settle(0);
  if (source === 'transcription-started') h.emit('transcription-started', { generation: 7 });
  await h.settle(50);
  h.emit('transcription-wait', { generation: 7, waiting_for: 'model' });
  await h.settle(100);
  expect(h.get('.work-label').textContent).toContain('Waiting for the model');

  h.emit('escape-hint', { generation: 7 });
  await h.settle(100);
  expect(h.root.querySelector('[data-key="escape_hint:7"]')).not.toBeNull();
  h.emit('paste-outcome', { generation: 7, outcome: 'pasted', words: 3, polished: false });
  await h.settle(300);
  expect(h.root.querySelector('[data-key="escape_hint:7"]')).toBeNull();
});

it('keeps the target app name when a new take hands off an older copied capsule', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await recording(2);
  state('idle', 2);
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  await recording(3);
  await h.settle(100);
  expect(h.get('[data-key="copied"]').textContent).toContain("App 1 didn't accept the paste");
});

it('does not count a capsule outcome again when it is replayed during the next take', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  await recording(2);
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  expect(h.get('[data-key="copied"]').textContent).not.toContain('×2');
});

it.each(['the fold timer', 'a new take'] as const)('does not stack a surfaced card twice when %s hands off its capsule', async handoff => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  await recording(2);
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  state('idle', 2);
  await h.settle(100);
  h.emit('take-queue', { takes: [take(1, 'delivering')] });
  h.emit('paste-outcome', { generation: 1, outcome: 'copied', words: 5, polished: false });
  await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('copied');
  if (handoff === 'a new take') await recording(3);
  await h.settle(2600);
  expect(h.get('[data-key="copied"]').textContent).not.toContain('×2');
});
