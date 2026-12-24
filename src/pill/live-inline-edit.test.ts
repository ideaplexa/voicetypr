import { afterEach, describe, expect, it } from 'vitest';
import { IslandMachine } from '@/pill/island';
import { pillHarness } from '@/pill/test-harness';
import { Words } from '@/pill/words';
import type { TranscriptionStreamEvent } from '@/types/streaming';

const partial = (revision: number, committed: string, display?: { committed: string; tentative: string }): TranscriptionStreamEvent =>
  ({ type: 'partial', session_id: 1, revision, committed, tentative: '', ...(display && { display }) });

describe('live inline edit display', () => {
  it('keeps raw committed ink monotonic while the drawn words shrink to nothing', () => {
    const m = new IslandMachine(); m.start(0);
    m.stream(partial(1, 'send it', { committed: 'send it', tentative: '' }));
    expect(m.stream(partial(2, 'send it scratch that', { committed: '', tentative: '' }))).toBe(true);
    expect([m.displayCommitted, m.displayTentative]).toEqual(['', '']);
    expect(m.committed).toBe('send it scratch that');
    expect(m.state).toBe('live');
    // The guard still judges raw text: a raw rewrite is refused even if it matches what is drawn.
    expect(m.stream(partial(3, 'send', { committed: 'send', tentative: '' }))).toBe(false);
  });

  it('draws the raw text when an event carries no display', () => {
    const m = new IslandMachine(); m.start(0);
    m.stream({ type: 'partial', session_id: 1, revision: 1, committed: 'hello', tentative: ' world' });
    expect([m.displayCommitted, m.displayTentative]).toEqual(['hello', ' world']);
    m.work('transcribing', 1000);
    expect([m.displayCommitted, m.displayTentative]).toEqual(['', '']);
  });

  it.each([false, true])('drops stale text and glide on a destructive rewrite (reduced motion %s)', reduced => {
    const [line, committed, tentative] = [0, 1, 2].map(() => document.createElement('span'));
    line.append(committed, tentative);
    Object.defineProperty(line, 'offsetWidth', { get: () => line.textContent!.length * 7 });
    const words = new Words(line, committed, tentative);
    words.update('send the draft', '', reduced);
    words.update('send the draft to Alex', ' now', reduced);
    words.step(.016, reduced);
    expect(line.style.transform !== '').toBe(!reduced);
    words.update('send', '', reduced);
    expect(committed.textContent).toBe('send');
    expect(line.style.transform).toBe('');
    words.step(.016, reduced);
    expect(line.style.transform).toBe('');
    words.update('', '', reduced);
    expect(line.textContent).toBe('');
  });
});

describe('pill live inline edit', () => {
  let h: ReturnType<typeof pillHarness>;
  afterEach(() => h?.destroy());

  it('clears visible words at once when an edit deletes everything', async () => {
    h = pillHarness(); await h.settle(0); h.emit('recording-started');
    h.emit('transcription-stream', partial(1, 'hello', { committed: 'hello', tentative: '' })); await h.settle();
    expect(h.get('.pill-committed').textContent).toBe('hello');
    h.emit('transcription-stream', partial(2, 'hello scratch that', { committed: '', tentative: '' })); await h.settle(0);
    expect(h.get('.pill-preview-line').textContent).toBe('');
  });
});
