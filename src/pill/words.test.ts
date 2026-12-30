import { describe, expect, it } from 'vitest';
import { Words } from '@/pill/words';

function fixture(widthPerChar = 7) {
  const [line, committed, tentative] = [0, 1, 2].map(() => document.createElement('span'));
  line.append(committed, tentative);
  Object.defineProperty(line, 'offsetWidth', { configurable: true, get: () => line.textContent!.length * widthPerChar });
  return { line, committed, tentative, words: new Words(line, committed, tentative) };
}

describe('Words preview tail', () => {
  it('keeps rendered text bounded as committed text grows and ends with the newest words', () => {
    const { committed, tentative, words } = fixture();
    let text = '';
    for (let i = 0; i < 140; i++) {
      text += `${i ? ' ' : ''}word${i}-lasting`;
      words.update(text, '', true);
      expect((committed.textContent ?? '').length + (tentative.textContent ?? '').length).toBeLessThanOrEqual(480);
      expect(committed.textContent).toMatch(new RegExp(`word${i}-lasting$`));
    }
  });

  it('bounds a long tentative partial within the same total', () => {
    const { committed, tentative, words } = fixture();
    words.update('committed seed ', ` ${'tentative'.repeat(100)}`, true);
    expect((committed.textContent ?? '').length + (tentative.textContent ?? '').length).toBeLessThanOrEqual(480);
    expect(tentative.textContent ?? '').toHaveLength(240);
    expect(tentative.textContent).toMatch(/tentative$/);
  });

  it('forgets the old cut when settled text is rewritten', () => {
    const { line, committed, words } = fixture();
    words.update(` ${'settled '.repeat(100)}`, '', true);
    expect((committed.textContent ?? '').length).toBeLessThanOrEqual(480);
    words.update('rewritten draft', '', true);
    expect(committed.textContent).toBe('rewritten draft');
    expect(line.textContent).toBe('rewritten draft');
  });

  it('does not split emoji graphemes in text without spaces', () => {
    for (let suffix = 0; suffix < 4; suffix++) {
      const { committed, words } = fixture();
      words.update(`${'👍🏽'.repeat(130)}${'x'.repeat(suffix)}`, '', true);
      const shown = committed.textContent ?? '';
      expect(shown.length).toBeLessThanOrEqual(480);
      expect(shown.startsWith('🏽')).toBe(false);
      expect(shown.charCodeAt(0) >= 0xdc00 && shown.charCodeAt(0) <= 0xdfff).toBe(false);
      expect(shown).toMatch(new RegExp(`x{${suffix}}$`));
    }
  });

  it('leaves right-to-left text whole', () => {
    const { committed, words } = fixture();
    const text = 'שלום '.repeat(130);
    words.update(text, '', true);
    expect(committed.textContent).toBe(text);
  });

  it('measures the slide from newly added ink only when the cut moves', () => {
    const { line, words } = fixture(2);
    const base = 'x'.repeat(470);
    words.update(base, '', false);
    words.update(`${base}${'y'.repeat(20)}`, '', false);
    words.step(0, false);
    expect(line.style.transform).toBe('translateX(40px)');
  });

  it('measures offsetWidth at most once per streaming update when the cut does not move', () => {
    const [line, committed, tentative] = [0, 1, 2].map(() => document.createElement('span'));
    line.append(committed, tentative);
    let reads = 0;
    Object.defineProperty(line, 'offsetWidth', {
      configurable: true,
      get: () => {
        reads += 1;
        return (line.textContent ?? '').length * 5;
      },
    });
    const words = new Words(line, committed, tentative);

    words.update('hello', '', false);
    expect(reads).toBe(1);

    reads = 0;
    words.update('hello world', '', false);
    expect(reads).toBe(1);
    words.step(0, false);
    expect(line.style.transform).toBe('translateX(30px)');

    reads = 0;
    words.update('hello world', ' next', false);
    expect(reads).toBe(1);
  });
});
