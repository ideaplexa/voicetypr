import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { nativeCardHover, type CardHover } from '@/pill/card-hover';
import { noticeCard, noteCard, type FeedbackCard } from '@/pill/feedback';
import { FeedbackStack } from '@/pill/stack';

const native = vi.hoisted(() => ({ emit: undefined as undefined | ((payload: unknown) => void) }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, handler: (event: { payload: unknown }) => void) => {
    if (name === 'pill-pointer') native.emit = payload => handler({ payload });
    return () => {};
  }),
}));

const timed = (key: string, duration: number | null = 1000): FeedbackCard => ({ key, title: key, sub: '', tone: 'neutral', duration, actions: [] });
let now = 0;
beforeEach(() => { now = 0; vi.spyOn(performance, 'now').mockImplementation(() => now); });
afterEach(() => { vi.restoreAllMocks(); document.body.replaceChildren(); });

describe('timed cards under the pointer', () => {
  function stack() {
    let over = false, moved = () => {};
    const hover: CardHover = { over: () => over, watch: run => { moved = run; } };
    const s = new FeedbackStack(hover);
    s.tuck(false, 0);
    return { s, pointer: (value: boolean, at: number) => { now = at; over = value; moved(); } };
  }
  it('hold their remaining time while hovered and finish it afterwards', () => {
    const { s, pointer } = stack();
    s.push(timed('a', 3000), 0);
    pointer(true, 400);
    s.advance(60_000);
    expect(s.items[0].left).toBe(2600);
    expect(s.nextDelay).toBe(250);
    pointer(false, 60_000);
    expect(s.nextDelay).toBe(2600);
    s.advance(62_599); expect(s.items).toHaveLength(1);
    s.advance(62_600); expect(s.items).toHaveLength(0);
  });
  it('never vanish the instant the pointer leaves', () => {
    const { s, pointer } = stack();
    s.push(timed('a', 1000), 0);
    pointer(true, 990); pointer(false, 5000);
    s.advance(5999); expect(s.items).toHaveLength(1);
    s.advance(6000); expect(s.items).toHaveLength(0);
  });
  it('let a real lease run out all the same', () => {
    const { s, pointer } = stack();
    s.push({ ...timed('clip', null), expiresAt: 2000 }, 0);
    pointer(true, 100);
    s.advance(2000);
    expect(s.items).toHaveLength(0);
  });
});

it('reads the pointer from the native event, over the front card only', () => {
  const box = (left: number, className = 'feedback-card') => {
    const el = document.createElement('div'); el.className = className;
    el.getBoundingClientRect = () => ({ left, right: left + 100, top: 0, bottom: 50 }) as DOMRect;
    document.body.append(el);
  };
  box(0); box(200, 'feedback-card back');
  const hover = nativeCardHover(), moved = vi.fn();
  hover.watch(moved);
  expect(hover.over()).toBe(false);
  native.emit?.({ inside: true, x: 50, y: 20 });
  expect(moved).toHaveBeenCalledTimes(1);
  expect(hover.over()).toBe(true);
  native.emit?.({ inside: true, x: 250, y: 20 }); expect(hover.over()).toBe(false);
  native.emit?.({ inside: true, x: 50, y: 20 });
  native.emit?.({ inside: false }); expect(hover.over()).toBe(false);
});

it('keeps lost words and failed recordings up until dismissed', () => {
  const s = new FeedbackStack({ over: () => false, watch: () => {} });
  s.tuck(false, 0);
  for (const kind of ['text_lost', 'recording_failed', 'transcription_failed'] as const) s.push(noticeCard({ kind }), 0);
  s.push(noteCard({ generation: 1, kind: 'storage_failed' }), 0);
  s.push(noticeCard({ kind: 'polish_off' }), 0);
  s.advance(600_000);
  expect(s.items.map(i => i.key)).toEqual(['notice:text_lost', 'notice:recording_failed', 'notice:transcription_failed', 'storage_failed']);
  s.remove('notice:text_lost');
  expect(s.items).toHaveLength(3);
});
