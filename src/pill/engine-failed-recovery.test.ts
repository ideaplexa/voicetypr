import { afterEach, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';
import { homeNeeds } from '@/lib/home-needs';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const timedOut = { generation: 1, id: 'clip', kind: 'engine_timed_out' as const, engine_short: 'Base', alt_engine_short: null, alt_engine_id: null, expires_in_ms: 600000, retry_ready: true };

it('offers Retry on the same model for a timed-out take when only one model is installed', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('dictation-recovery', timedOut);
  await h.settle(1500);
  const card = h.get('[data-key="recovery:clip"]');
  expect(card.textContent).toContain('Transcription timed out · Recording kept');
  const actions = [...card.querySelectorAll<HTMLButtonElement>('.act')];
  expect(actions.map(a => a.textContent)).toEqual(['Retry']);
  actions[0].click();
  await h.settle(100);
  expect(h.invoke).toHaveBeenCalledWith('retry_kept_dictation', { id: 'clip', engine: null });
});

it('keeps Retry on the same model first and offers the other installed model second', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('dictation-recovery', { ...timedOut, kind: 'engine_failed', alt_engine_short: 'Parakeet', alt_engine_id: 'parakeet-tdt-0.6b-v3' });
  await h.settle(1500);
  const card = h.get('[data-key="recovery:clip"]');
  expect(card.textContent).toContain('Transcription failed · Recording kept');
  expect([...card.querySelectorAll('.act')].map(a => a.textContent)).toEqual(['Retry', 'Retry with Parakeet']);
});

it('lists the timed-out take on Home with Retry on the same model', () => {
  const rows = homeNeeds({ kept: [{ id: 'clip', engine_short: 'Base', alt_engine_short: 'Parakeet', alt_engine_id: 'parakeet-tdt-0.6b-v3', remaining_ms: 600000, busy: false, retry_ready: true, kind: 'engine_timed_out' }], updateVersion: null, status: { label: 'Ready', ready: true }, accessibilityMissing: false });
  expect(rows[0]).toMatchObject({ button: 'Retry', description: expect.stringContaining('Base ran out of time.'), action: { kind: 'retry', id: 'clip', engine: null }, alternative: { kind: 'retry', id: 'clip', engine: 'parakeet-tdt-0.6b-v3' } });
});
