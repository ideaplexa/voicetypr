import { clamp } from '@/pill/spring';

const HIGH = 480;
const LOW = 240;
const MIN_COMMITTED_TAIL = 80;
const TENTATIVE_MAX = 240;
const WHITESPACE_WINDOW = 80;
const RTL = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff\u{10800}-\u{10fff}\u{1e800}-\u{1efff}]/u;
const WHITESPACE = /\s/;

type GraphemeSegmenter = { segment(text: string): Iterable<{ index: number }> };
type GraphemeSegmenterCtor = new (locales?: string | string[], options?: { granularity: 'grapheme' }) => GraphemeSegmenter;
const Segmenter = (Intl as typeof Intl & { Segmenter?: GraphemeSegmenterCtor }).Segmenter;
const graphemes = Segmenter ? new Segmenter(undefined, { granularity: 'grapheme' }) : undefined;

function graphemeBoundary(text: string, at: number) {
  if (at <= 0) return 0;
  if (at >= text.length) return text.length;
  if (!graphemes) {
    const code = text.charCodeAt(at);
    return code >= 0xdc00 && code <= 0xdfff && text.charCodeAt(at - 1) >= 0xd800 && text.charCodeAt(at - 1) <= 0xdbff ? at + 1 : at;
  }
  for (const part of graphemes.segment(text)) if (part.index >= at) return part.index;
  return text.length;
}

function tailCut(text: string, tail: number) {
  const desired = Math.max(0, text.length - tail);
  if (!desired) return 0;
  for (let at = desired; at >= Math.max(1, desired - WHITESPACE_WINDOW); at--) {
    if (WHITESPACE.test(text[at - 1])) return graphemeBoundary(text, at);
  }
  return graphemeBoundary(text, desired);
}

/** Persistent committed node, FLIP line offset, and new ink easing out of its tentative slant. */
export class Words {
  private committed = '';
  private tentative = '';
  private offset = 0;
  private age = 1;
  private cut = 0;
  private committedRtl = false;
  private freshFrom: number | null = null;
  private lastWidth = 0;
  private prefix = document.createTextNode('');
  private fresh = document.createElement('span');
  constructor(readonly line: HTMLElement, readonly committedEl: HTMLElement, readonly tentativeEl: HTMLElement) {
    this.fresh.className = 'fresh'; committedEl.replaceChildren(this.prefix, this.fresh);
  }

  private shownTentative(text: string, rtl: boolean) {
    return rtl || text.length <= TENTATIVE_MAX ? text : text.slice(tailCut(text, TENTATIVE_MAX));
  }

  private nextCut(committed: string, tentativeLength: number, rtl: boolean, from: number) {
    if (rtl) return 0;
    const current = Math.min(from, committed.length);
    if (committed.length - current + tentativeLength <= HIGH) return current;
    const targetTail = Math.max(MIN_COMMITTED_TAIL, LOW - tentativeLength);
    return Math.max(current, tailCut(committed, targetTail));
  }

  private drawCommitted(text: string) {
    const cut = Math.min(this.cut, text.length);
    const freshFrom = this.freshFrom;
    if (freshFrom !== null && freshFrom < text.length) {
      this.prefix.data = freshFrom > cut ? text.slice(cut, freshFrom) : '';
      this.fresh.textContent = text.slice(Math.max(cut, freshFrom));
    } else {
      this.prefix.data = text.slice(cut);
      this.fresh.textContent = '';
    }
  }

  update(committed: string, tentative: string, reduced: boolean) {
    if (committed === this.committed && tentative === this.tentative) return;
    // A live edit rewrote settled ink: drop the glide owed to the old line.
    const rewrote = !committed.startsWith(this.committed);
    if (rewrote) { this.offset = 0; this.line.style.transform = ''; }
    const oldCommitted = this.committed;
    const appended = !rewrote && committed.length > oldCommitted.length;
    if (rewrote) this.committedRtl = RTL.test(committed);
    else if (appended && !this.committedRtl) this.committedRtl = RTL.test(committed.slice(oldCommitted.length));
    const rtl = this.committedRtl || RTL.test(tentative);
    const shownTentative = this.shownTentative(tentative, rtl);
    const nextCut = this.nextCut(committed, shownTentative.length, rtl, rewrote ? 0 : this.cut);
    let cutMoved = false;
    if (!rewrote && nextCut !== this.cut) {
      this.cut = nextCut;
      this.drawCommitted(oldCommitted);
      cutMoved = true;
    } else this.cut = nextCut;
    const oldWidth = !rewrote && !reduced ? (cutMoved ? this.line.offsetWidth : this.lastWidth) : 0;
    if (appended && !reduced) { this.freshFrom = oldCommitted.length; this.age = 0; }
    else { this.freshFrom = null; this.age = 1; }
    this.drawCommitted(committed);
    this.committed = committed; this.tentative = tentative; this.tentativeEl.textContent = shownTentative;
    if (reduced) {
      this.lastWidth = 0;
    } else {
      const newWidth = this.line.offsetWidth;
      if (!rewrote && oldWidth) this.offset += Math.max(0, newWidth - oldWidth);
      this.lastWidth = newWidth;
    }
  }
  step(dt: number, reduced: boolean) {
    if (this.offset === 0 && this.age === 1) return false;
    this.offset = reduced || Math.abs(this.offset) < .05 ? 0 : this.offset * Math.exp(-dt / .06);
    this.line.style.transform = this.offset ? `translateX(${this.offset}px)` : '';
    this.age = Math.min(1, this.age + dt / .2);
    this.fresh.style.color = this.age < 1 ? `rgba(255,255,255,${.45 + .47 * this.age})` : '';
    this.fresh.style.transform = this.age < 1 ? `skewX(${-12 * (1 - clamp(this.age))}deg)` : '';
    if (this.age === 1 && this.freshFrom !== null) { this.freshFrom = null; this.drawCommitted(this.committed); }
    return this.offset !== 0 || this.age < 1;
  }
  clear() {
    if (!this.committed && !this.tentative && this.offset === 0 && this.age === 1 && this.lastWidth === 0) return;
    this.committed = this.tentative = ''; this.offset = 0; this.age = 1; this.cut = 0; this.committedRtl = false; this.freshFrom = null; this.lastWidth = 0;
    this.prefix.data = ''; this.fresh.textContent = ''; this.tentativeEl.textContent = ''; this.line.style.transform = '';
  }
}
