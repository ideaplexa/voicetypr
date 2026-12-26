import { readFileSync } from 'node:fs';
import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';
import { TakeQueue, type QueuedTake } from '@/pill/take-rows';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const take = (generation: number, phase: QueuedTake['phase'], name = `App ${generation}`): QueuedTake => ({ generation, phase, app: { name, icon_key: null } });
const state = (value: string, generation: number) => h.emit('recording-state-changed', { state: value, generation, error: null });
const rows = () => [...h.root.querySelectorAll<HTMLElement>('.take-row')];
const row = (generation: number) => h.root.querySelector<HTMLElement>(`.take-row[data-generation="${generation}"]`);
const offset = (el: HTMLElement | null) => Number(/translateY\((-?[\d.]+)px\)/.exec(el?.style.transform ?? '')?.[1]);
const recording = async (generation: number) => { state('starting', generation); h.context({ generation }); state('recording', generation); await h.settle(100); };

it('keeps start order with the next take to land nearest the capsule, three rows then +N more', () => {
  const queue = new TakeQueue();
  queue.update([take(1, 'transcribing'), take(2, 'waiting'), take(3, 'waiting'), take(4, 'waiting'), take(5, 'waiting')], 0);
  const layout = queue.layout(6);
  expect(layout.rows.map(r => r.generation)).toEqual([1, 2, 3]);
  expect(layout.more).toBe(2);
});

it('shows each stopped take as a row beside the recording capsule, oldest nearest it', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'transcribing'), take(2, 'waiting')] }); await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  expect(rows().map(r => r.dataset.generation).sort()).toEqual(['1', '2']);
  expect(offset(row(1))).toBe(0);
  expect(offset(row(2))).toBe(-36);
  expect(row(1)?.querySelector('.lbl')?.textContent).toBe('Transcribing');
  expect(row(2)?.querySelector('.lbl')?.textContent).toBe('Waiting');
  // Only the transcribing take counts its own time.
  await h.settle(2100);
  expect(row(1)?.querySelector('.t')?.textContent).toBe('0:02');
  expect(row(2)?.querySelector('.t')?.textContent).toBe('');
});

it('grows the rows downward when the pill sits at the top of the screen', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('pill-geometry', { anchor: 'top-center', anchorX: 231, anchorY: 17 });
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'polishing'), take(2, 'waiting')] }); await h.settle(50);
  expect(offset(row(1))).toBe(0);
  expect(offset(row(2))).toBe(36);
});

it('says Ready, with no time, for a transcribed take waiting for the mic', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(2);
  h.emit('take-queue', { takes: [take(1, 'ready')] }); await h.settle(1100);
  expect(row(1)?.querySelector('.lbl')?.textContent).toBe('Ready');
  expect(row(1)?.dataset.phase).toBe('wait');
  expect(row(1)?.hasAttribute('data-ready')).toBe(true);
  expect(row(1)?.querySelector('.t')?.textContent).toBe('');
});

it('keeps rows up while recording tucks the cards, held card included, and never folds the card into +N more', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(6);
  h.emit('take-queue', { takes: [1, 2, 3, 4].map(g => take(g, g === 1 ? 'transcribing' : 'waiting')) });
  h.emit('dictation-held', { generation: 5, reason: 'window_closed', app: { name: 'Slack', icon_key: null } });
  await h.settle(400);
  expect(rows()).toHaveLength(3);
  expect(h.get('.take-more').hidden).toBe(false);
  expect(h.get('.take-more').textContent).toBe('+1 more');
  const held = h.get('[data-key="held:5"]');
  expect(held.hidden).toBe(true);
  // Every take finished: the held card comes back, whole.
  state('idle', 6); h.emit('take-queue', { takes: [] }); await h.settle(3000);
  expect(held.hidden).toBe(false);
  expect(held.querySelector('.card-title')?.textContent).toBe("Couldn't paste in Slack");
  expect(held.textContent).toContain('Its window was closed');
});

it('shows the oldest unfinished take on the capsule when nothing is recording', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(2);
  state('transcribing', 2); await h.settle(50);
  h.emit('take-queue', { takes: [take(1, 'polishing', 'Notes'), take(2, 'waiting', 'Mail')] }); await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('polishing');
  expect(h.get('.pill-content .appico .letter').textContent).toBe('N');
  expect(rows().map(r => r.dataset.generation)).toEqual(['2']);
  // The older take lands: the capsule moves on to the next one.
  h.emit('take-queue', { takes: [take(2, 'transcribing', 'Mail')] }); await h.settle(50);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(rows()).toHaveLength(0);
});

it("after three stops the capsule shows the oldest take's app and its own time, not the last take's", async () => {
  h = pillHarness(); await h.settle(0);
  const apps = ['Notes', 'Slack', 'Cursor'], taken: QueuedTake[] = [];
  for (let g = 1; g <= 3; g++) {
    await recording(g); h.context({ generation: g, app: { name: apps[g - 1], icon_key: null } });
    await h.settle(g === 1 ? 4300 : 1200);
    state('transcribing', g);
    taken.push(take(g, g === 1 ? 'transcribing' : 'waiting', apps[g - 1]));
    h.emit('take-queue', { takes: [...taken] }); await h.settle(50);
  }
  await h.settle(3600);
  expect(h.get('.pill-content .appico .letter').textContent).toBe('N');
  // Take 1 has transcribed for 6.35 s since its stop; the last take recorded for 1.2 s.
  expect(h.get('.work-time').textContent).toBe('0:06');
  expect(rows().map(r => r.dataset.generation)).toEqual(['2', '3']);
});

it('shows no rows for a lone take: the capsule is exactly today', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(1);
  state('transcribing', 1); await h.settle(50);
  h.emit('take-queue', { takes: [take(1, 'transcribing')] }); await h.settle(50);
  expect(rows()).toHaveLength(0);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
});

it('keeps a row that pasted for the Pasted beat, then lets it leave', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'delivering'), take(2, 'transcribing')] }); await h.settle(50);
  h.emit('paste-outcome', { generation: 1, outcome: 'pasted', words: 12, polished: false });
  h.emit('take-queue', { takes: [take(2, 'transcribing')] }); await h.settle(50);
  expect(row(1)?.querySelector('.lbl')?.textContent).toBe('Pasted · 12 words');
  expect(row(1)?.querySelector('.take-cancel')?.hasAttribute('hidden')).toBe(true);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  await h.settle(2500);
  expect(row(1)).toBeNull();
  expect(offset(row(2))).toBe(0);
});

it('offers no × once a take is landing', async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'delivering'), take(2, 'waiting')] }); await h.settle(50);
  expect(row(1)?.querySelector('.take-cancel')?.hasAttribute('hidden')).toBe(true);
  expect(row(2)?.querySelector('.take-cancel')?.hasAttribute('hidden')).toBe(false);
});

it("cancels only that take from its row's ×", async () => {
  h = pillHarness(); await h.settle(0);
  await recording(3);
  h.emit('take-queue', { takes: [take(1, 'transcribing'), take(2, 'waiting')] }); await h.settle(50);
  row(2)!.querySelector<HTMLButtonElement>('.take-cancel')!.click(); await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('cancel_dictation_take', { generation: 2 });
  expect(h.invoke).not.toHaveBeenCalledWith('cancel_recording', expect.anything());
});

it('pastes a held take where the cursor is, or drops it when closed', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('dictation-held', { generation: 4, reason: 'not_in_front', app: { name: 'Mail', icon_key: null } }); await h.settle(400);
  const held = h.get('[data-key="held:4"]');
  expect(held.textContent).toContain("Its window isn't in front");
  held.querySelector<HTMLButtonElement>('.act')!.click(); await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('paste_held_dictation', { generation: 4 });
  h.emit('dictation-held', { generation: 5, reason: 'window_closed', app: { name: 'Slack', icon_key: null } }); await h.settle(400);
  h.get('[data-key="held:5"]').querySelector<HTMLButtonElement>('.card-dismiss')!.click(); await h.settle(0);
  expect(h.invoke).toHaveBeenCalledWith('dismiss_held_dictation', { generation: 5 });
});

it('says the queue is full until a take finishes (a raised limit only)', async () => {
  h = pillHarness(); await h.settle(0);
  state('transcribing', 5);
  h.emit('take-queue', { takes: [1, 2, 3, 4, 5].map(g => take(g, g === 1 ? 'transcribing' : 'waiting')) });
  h.emit('queue-full', { unfinished: 5 }); await h.settle(400);
  const card = h.get('[data-key="queue_full"]');
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
  expect(card.hidden).toBe(false);
  expect(card.querySelector('.card-title')?.textContent).toBe('Wait for one to finish');
  expect(card.textContent).toContain('5 dictations still finishing');
  h.emit('take-queue', { takes: [2, 3, 4, 5].map(g => take(g, g === 2 ? 'transcribing' : 'waiting')) }); await h.settle(400);
  expect(h.root.querySelector('[data-key="queue_full"]')).toBeNull();
});

it('keeps the overflow count anchored on a left-aligned pill', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('pill-geometry', { anchor: 'bottom-left', anchorX: 11, anchorY: 425 });
  h.emit('take-queue', { takes: [take(1, 'transcribing'), take(2, 'waiting'), take(3, 'waiting'), take(4, 'waiting'), take(5, 'waiting')] });
  await h.settle(100);
  const rows = h.get('.take-rows');
  expect(rows.dataset.anchor).toBe('bottom-left');
  expect(rows.style.left).toBe('11px');
  expect(h.get('.take-more').hidden).toBe(false);

  const css = readFileSync('src/pill.css', 'utf8');
  const base = /(?:^|\n)\.take-more \{([^}]*)\}/.exec(css)?.[1] ?? '';
  expect(base).not.toContain('translate:-50%');
  expect(css).toMatch(/\.take-rows\[data-anchor\$="-center"\] \.take-more \{[^}]*translate:-50%/);
  expect(css).toMatch(/\.take-rows\[data-anchor\$="-right"\] \.take-more \{[^}]*left:auto;right:0/);
});
