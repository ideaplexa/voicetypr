import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const recording = (generation: number, state = 'recording') =>
  h.emit('recording-state-changed', { state, generation });
const partial = (session_id: number, revision: number, committed: string, tentative = '') =>
  h.emit('transcription-stream', { type: 'partial', session_id, revision, committed, tentative });
const preview = () => h.get('.pill-preview-line').textContent;

it.each(['starting', 'recording'])('rejects a late partial with no observed start during the next %s', async state => {
  h = pillHarness(); await h.settle(0);
  recording(42, state);
  partial(41, 8, 'stale');
  expect(preview()).toBe('');
  recording(42);
  partial(42, 2, 'current ', 'tail');
  expect(preview()).toBe('current tail');
  h.emit('transcription-stream', { type: 'started', session_id: 43, revision: 0, engine: 'test' });
  partial(43, 9, 'future');
  h.emit('transcription-stream', { type: 'cancelled', session_id: 41, revision: 9 });
  partial(42, 1, 'current old');
  expect(preview()).toBe('current tail');
  partial(42, 3, 'current text');
  expect(preview()).toBe('current text');
});

it('hydrates mid-take without either stream start and still accepts current words', async () => {
  const snapshot = { state: 'recording', generation: 42, error: null };
  h = pillHarness({}, snapshot); await h.settle(0);
  h.emit('transcription-stream', { type: 'started', session_id: 41, revision: 0, engine: 'test' });
  partial(41, 10, 'old');
  partial(42, 3, 'current');
  expect(preview()).toBe('current');
});

it('retains a current partial received between the legacy cue and its tagged state', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('recording-started');
  partial(42, 3, 'current');
  recording(42);
  expect(preview()).toBe('current');
  partial(42, 4, 'current text');
  expect(preview()).toBe('current text');
});

it('does not keep an older untagged preview when current context arrives just before the state', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('recording-started');
  partial(41, 4, 'old');
  h.context({ generation: 42, show_start_card: false });
  recording(42);
  partial(42, 1, 'current');
  expect(preview()).toBe('current');
});

it('does not revive a known-ended take on an untagged cue', async () => {
  h = pillHarness(); await h.settle(0);
  recording(41); recording(41, 'idle');
  h.emit('recording-started');
  partial(41, 7, 'old');
  expect(preview()).toBe('');
  partial(42, 1, 'current');
  recording(42);
  expect(preview()).toBe('current');
});

it.each([false, true])('preserves a late mount’s matching partial unless already closed: %s', async closed => {
  h = pillHarness();
  let resolve!: (snapshot: unknown) => void;
  h.invoke.mockImplementation(async cmd => cmd === 'get_current_recording_state'
    ? new Promise(r => { resolve = r; }) : cmd === 'get_settings' ? { transcription_mode: 'live_preview' } : null);
  await h.settle(0);
  partial(42, 2, 'current');
  partial(41, 9, 'stale');
  partial(42, 1, 'old');
  if (closed) h.emit('transcription-stream', { type: 'cancelled', session_id: 42, revision: 3 });
  expect(preview()).toBe('');
  resolve({ state: 'recording', generation: 42, error: null });
  await h.settle(0);
  expect(preview()).toBe(closed ? '' : 'current');
});
