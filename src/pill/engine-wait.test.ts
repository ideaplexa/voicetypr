import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const state = (state: string, generation: number) => h.emit('recording-state-changed', { state, generation, error: null });
const wait = (generation: number, waiting_for: 'file_transcription' | 'model' | null) => h.emit('transcription-wait', { generation, waiting_for });
const label = () => h.get('.work-label').textContent;

it('says the take waits for a file transcription, then returns to Transcribing once it has the engine', async () => {
  h = pillHarness(); await h.settle(0);
  state('starting', 4); state('recording', 4); state('transcribing', 4); await h.settle(100);
  expect(label()).toBe('Transcribing');
  wait(4, 'file_transcription'); await h.settle(400);
  expect(label()).toBe('Waiting for a file transcription');
  wait(4, null); await h.settle(400);
  expect(label()).toBe('Transcribing');
});

it('names the model when no file transcription holds the engine', async () => {
  h = pillHarness(); await h.settle(0);
  state('starting', 4); state('recording', 4); state('transcribing', 4);
  wait(4, 'model'); await h.settle(400);
  expect(label()).toBe('Waiting for the model');
});

it('ignores a wait cue from an older take', async () => {
  h = pillHarness(); await h.settle(0);
  state('starting', 4); state('recording', 4); state('transcribing', 4);
  state('starting', 5); state('recording', 5); state('transcribing', 5);
  wait(4, 'file_transcription'); await h.settle(400);
  expect(label()).toBe('Transcribing');
});
