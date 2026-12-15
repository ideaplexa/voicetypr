import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const state = (state: string, generation: number) => h.emit('recording-state-changed', { state, generation, error: null });

it('keeps the newer take live when the older take transcription cue arrives late', async () => {
  h = pillHarness(); await h.settle(0);
  state('starting', 2); state('recording', 2); state('transcribing', 2);
  state('starting', 3); state('recording', 3); await h.settle(1050);
  h.emit('transcription-started', { generation: 2 }); await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('listening');
  expect(h.get('.pill-timer').textContent).toBe('0:01');
});

it('still shows Transcribing for the current take cue', async () => {
  h = pillHarness(); await h.settle(0);
  state('starting', 3); state('recording', 3);
  h.emit('transcription-started', { generation: 3 }); await h.settle(100);
  expect(h.get('.pill-root').dataset.state).toBe('transcribing');
});
