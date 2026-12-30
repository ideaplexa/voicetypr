import { icon } from '@/pill/icons';
import { AppIcon } from '@/pill/app-icon';
import { elapsed, queueCopy } from '@/pill/copy';
import type { PillGeometry } from '@/pill-geometry';

/** A take still finishing, as the backend's `take-queue` event lists it: id, phase and app, never content. */
export type TakePhase = 'waiting' | 'transcribing' | 'polishing' | 'ready' | 'delivering';
export interface QueuedTake { generation: number; phase: TakePhase; app: { name: string; icon_key: string | null } }
export interface TakeQueueEvent { takes: QueuedTake[] }

/** Today's Pasted beat: a row that pasted stays this long, then leaves. */
export const PASTED_BEAT_MS = 2400;
/** Rows shown before the rest are counted as "+N more", as the card stack counts today. */
export const ROW_LIMIT = 3;
export const ROW_HEIGHT = 30;
export const ROW_GAP = 6;
/** The frames' gap between the capsule and the first row; today's cards sit 12 px out. */
const CAPSULE_GAP = 8, CARD_GAP = 12;

/** pasted: the Pasted beat. need: a take with a card waiting for the user, tucked while the mic is on. */
export interface TakeRow { generation: number; phase: TakePhase | 'pasted' | 'need'; app: QueuedTake['app']; since: number; words: number; leaveAt?: number;
  /** When transcription began: the capsule counts the oldest take's work from here. */
  workSince?: number }
export interface QueueLayout { capsule?: TakeRow; rows: TakeRow[]; more: number }

/** The queue as the pill shows it. One take finishing is the capsule alone, exactly as before the queue. */
export class TakeQueue {
  private static readonly EMPTY_LAYOUT: QueueLayout = { capsule: undefined, rows: [], more: 0 };
  private rows = new Map<number, TakeRow>();
  /** Every take the queue listed recently, with its app: its last card and notes are still its own. */
  private known = new Map<number, QueuedTake['app']>();
  update(takes: readonly QueuedTake[], now: number) {
    const listed = new Set(takes.map(take => take.generation));
    for (const take of takes) {
      this.known.delete(take.generation); this.known.set(take.generation, take.app);
      if (this.known.size > 20) this.known.delete(this.known.keys().next().value as number);
      const row = this.rows.get(take.generation);
      if (!row) this.rows.set(take.generation, { generation: take.generation, phase: take.phase, app: take.app, since: now, words: 0, workSince: take.phase === 'waiting' ? undefined : now });
      else if (row.phase !== 'pasted' && row.phase !== 'need') {
        if (row.phase !== take.phase) { row.phase = take.phase; row.since = now; }
        if (row.workSince === undefined && take.phase !== 'waiting') row.workSince = now;
        row.app = take.app;
      }
    }
    for (const [generation, row] of this.rows) if (!listed.has(generation) && row.phase !== 'pasted' && row.phase !== 'need') this.rows.delete(generation);
  }
  /** The queue listed this take: an older take's own card or note, not a stale one. */
  knows(generation: number) { return this.known.has(generation); }
  app(generation: number) { return this.known.get(generation); }
  /** Takes that were in the queue together with another, the take on the mic included: their notes keep their own card. */
  private together = new Set<number>();
  overlap(generations: readonly number[]) {
    const all = new Set(generations);
    if (all.size < 2) return;
    for (const generation of all) { this.together.delete(generation); this.together.add(generation); }
    while (this.together.size > 20) this.together.delete(this.together.values().next().value as number);
  }
  overlapped(generation: number) { return this.together.has(generation); }
  /** Its card is tucked while the mic is on: the take keeps a quiet Not pasted row until the mic stops. */
  need(generation: number, now: number) {
    const app = this.known.get(generation);
    if (!app) return false;
    this.rows.set(generation, { generation, phase: 'need', app, since: now, words: 0 });
    return true;
  }
  /** The mic stopped: Not pasted rows leave and their cards come back. */
  releaseNeeds() {
    let changed = false;
    for (const [generation, row] of this.rows) if (row.phase === 'need') { this.rows.delete(generation); changed = true; }
    return changed;
  }
  /** A row that pasted keeps a Pasted beat; the capsule's own take shows it on the capsule instead. */
  pasted(generation: number, words: number, now: number, capsule: number | undefined) {
    const row = this.rows.get(generation);
    if (!row || generation === capsule) { if (row) this.rows.delete(generation); return false; }
    Object.assign(row, { phase: 'pasted', words, since: now, leaveAt: now + PASTED_BEAT_MS });
    return true;
  }
  advance(now: number) {
    let changed = false;
    for (const [generation, row] of this.rows) if (row.leaveAt !== undefined && row.leaveAt <= now) { this.rows.delete(generation); changed = true; }
    return changed;
  }
  get nextLeave() { const times = [...this.rows.values()].flatMap(row => row.leaveAt === undefined ? [] : [row.leaveAt]); return times.length ? Math.min(...times) : null; }
  get unfinished() { return [...this.rows.values()].filter(row => row.phase !== 'pasted' && row.phase !== 'need').length; }
  /** Rows in start order, the next to land nearest the capsule. With no take on the mic the capsule shows the oldest unfinished take. */
  layout(recording: number | undefined): QueueLayout {
    if (this.rows.size === 0) return TakeQueue.EMPTY_LAYOUT;
    const ordered = [...this.rows.values()].sort((a, b) => a.generation - b.generation);
    const capsule = recording === undefined ? ordered.find(row => row.phase !== 'pasted' && row.phase !== 'need') : undefined;
    const rows = ordered.filter(row => row !== capsule && row.generation !== recording);
    return { capsule, rows: rows.slice(0, ROW_LIMIT), more: Math.max(0, rows.length - ROW_LIMIT) };
  }
}

type Rect = { x: number; y: number; width: number; height: number };
interface RowView { el: HTMLElement; app: AppIcon; key: string; time: HTMLElement; x: HTMLButtonElement; lastTime: string; lastTransform: string }
const arc = (colour: string) => `<svg viewBox="0 0 16 16" class="spin" aria-hidden="true"><circle cx="8" cy="8" r="7" fill="none" stroke="${colour}" stroke-width="2" stroke-linecap="round" stroke-dasharray="13.3 44"/></svg>`;
const ring = '<svg viewBox="0 0 17 17" aria-hidden="true"><circle cx="8.5" cy="8.5" r="7"/><path d="M5.3 8.7l2.2 2.2 4.2-4.4"/></svg>';

/** Queue rows between the capsule and today's cards. Rows never tuck: they are the live state of your words. */
export class TakeRowsView {
  private container = document.createElement('div');
  private more = document.createElement('span');
  private views = new Map<number, RowView>();
  private shown: TakeRow[] = [];
  private geometry: PillGeometry = { anchor: 'bottom-center', anchorX: 220, anchorY: 414 };
  private lastAnchor = '';
  private lastLeft = '';
  private lastTop = '';
  private lastMoreText = '';
  private lastMoreHidden = true;
  private lastMoreTransform = '';
  constructor(root: HTMLElement, private deps: { cancel(generation: number): Promise<unknown>; icon(key: string): Promise<unknown> }) {
    this.container.className = 'take-rows';
    this.more.className = 'take-more'; this.more.hidden = true;
    this.container.append(this.more); root.prepend(this.container);
  }
  setGeometry(geometry: PillGeometry) {
    if (this.geometry.anchor === geometry.anchor && this.geometry.anchorX === geometry.anchorX && this.geometry.anchorY === geometry.anchorY) return;
    this.geometry = { anchor: geometry.anchor, anchorX: geometry.anchorX, anchorY: geometry.anchorY };
  }
  /** How much further out today's cards sit with rows beside the capsule: a row gap beyond the last row. */
  get extent() { return this.shown.length ? CAPSULE_GAP + this.shown.length * (ROW_HEIGHT + ROW_GAP) - CARD_GAP : 0; }
  get count() { return this.shown.length; }
  /** `beyond` is how far today's cards reach past the rows; "+N more" sits past them, never under a card. */
  render(layout: QueueLayout, now: number, enabled: boolean, beyond = 0) {
    const nextShown = enabled ? layout.rows : [];
    const moreHidden = !enabled || layout.more === 0;
    if (nextShown.length === 0 && this.views.size === 0 && moreHidden && this.lastMoreHidden && this.shown.length === 0) {
      return;
    }
    this.shown = nextShown;
    const top = this.geometry.anchor.startsWith('top-'), direction = top ? 1 : -1;
    for (const [generation, view] of this.views) if (!this.shown.some(row => row.generation === generation)) { view.app.destroy(); view.el.remove(); this.views.delete(generation); }
    this.shown.forEach((row, index) => {
      const view = this.views.get(row.generation) ?? this.create(row);
      const key = `${row.phase}:${row.words}:${row.app.name}:${row.app.icon_key ?? ''}`;
      if (view.key !== key) this.fill(view, row, key);
      const timeText = row.phase === 'transcribing' ? elapsed(Math.max(0, (now - row.since) / 1000)) : '';
      if (view.lastTime !== timeText) { view.lastTime = timeText; view.time.textContent = timeText; }
      const transform = `translateY(${direction * index * (ROW_HEIGHT + ROW_GAP)}px)`;
      if (view.lastTransform !== transform) { view.lastTransform = transform; view.el.style.transform = transform; }
    });
    const moreText = queueCopy.more(layout.more);
    if (this.lastMoreText !== moreText) { this.lastMoreText = moreText; this.more.textContent = moreText; }
    if (this.lastMoreHidden !== moreHidden) { this.lastMoreHidden = moreHidden; this.more.hidden = moreHidden; }
    if (!moreHidden) {
      const moreTransform = `translateY(${direction * (this.shown.length * (ROW_HEIGHT + ROW_GAP) + (beyond > 0 ? beyond + ROW_GAP : 0))}px)`;
      if (this.lastMoreTransform !== moreTransform) { this.lastMoreTransform = moreTransform; this.more.style.transform = moreTransform; }
    }
    if (this.lastAnchor !== this.geometry.anchor) { this.lastAnchor = this.geometry.anchor; this.container.dataset.anchor = this.geometry.anchor; }
    const left = `${this.geometry.anchorX}px`;
    if (this.lastLeft !== left) { this.lastLeft = left; this.container.style.left = left; }
    const topPx = `${this.geometry.anchorY + direction * (CARD_GAP + CAPSULE_GAP)}px`;
    if (this.lastTop !== topPx) { this.lastTop = topPx; this.container.style.top = topPx; }
  }
  private create(row: TakeRow) {
    const el = document.createElement('div'); el.className = 'take-row'; el.dataset.generation = String(row.generation);
    el.innerHTML = '<div class="appico" aria-hidden="true"><span class="letter"></span><img hidden alt="" /></div><span class="ph"></span><span class="lbl"></span><span class="mono t"></span>';
    const x = document.createElement('button'); x.type = 'button'; x.className = 'round take-cancel'; x.setAttribute('aria-label', queueCopy.cancel); x.innerHTML = icon('close', 12);
    x.onclick = () => { x.disabled = true; void this.deps.cancel(row.generation).catch(() => { x.disabled = false; }); };
    el.append(x); this.container.append(el);
    const view: RowView = { el, app: new AppIcon(el.querySelector<HTMLElement>('.appico')!), key: '', time: el.querySelector<HTMLElement>('.t')!, x, lastTime: '', lastTransform: '' };
    this.views.set(row.generation, view);
    return view;
  }
  private fill(view: RowView, row: TakeRow, key: string) {
    const appChanged = !view.key.endsWith(`:${row.app.name}:${row.app.icon_key ?? ''}`);
    view.key = key;
    if (appChanged) view.app.set(row.app.name, row.app.icon_key, this.deps.icon);
    const look = row.phase === 'waiting' || row.phase === 'ready' || row.phase === 'delivering' ? 'wait' : row.phase;
    view.el.dataset.phase = look;
    // Transcribed and only waiting for its turn: Ready reads white, not the Waiting grey (frame 19).
    view.el.toggleAttribute('data-ready', look === 'wait' && row.phase !== 'waiting');
    view.el.querySelector('.ph')!.innerHTML = look === 'wait' ? icon('clock', 14) : look === 'need' ? icon('bang', 14) : look === 'pasted' ? ring : arc(look === 'polishing' ? 'var(--sage)' : 'rgba(255,255,255,.95)');
    const label = view.el.querySelector<HTMLElement>('.lbl')!;
    label.textContent = row.phase === 'waiting' ? queueCopy.waiting : look === 'wait' ? queueCopy.ready : queueCopy[row.phase as 'transcribing' | 'polishing' | 'pasted' | 'need'];
    if (row.phase === 'pasted') { const words = document.createElement('span'); words.textContent = queueCopy.words(row.words); label.append(words); }
    // A take that is landing or has landed can no longer be cancelled.
    // A Not pasted row has nothing to do mid-sentence: no button.
    view.x.hidden = row.phase === 'pasted' || row.phase === 'delivering' || row.phase === 'need';
    view.el.querySelector('.drain')?.remove();
    if (row.phase === 'pasted') view.el.insertAdjacentHTML('beforeend', `<svg class="drain" viewBox="0 0 236 30" aria-hidden="true"><rect x="1" y="1" width="234" height="28" rx="14" pathLength="1" style="animation-duration:${PASTED_BEAT_MS}ms"/></svg>`);
  }
  /** Row rectangles from the anchor rules; never measured from the DOM. */
  rects(): Rect[] {
    const top = this.geometry.anchor.startsWith('top-'), centre = this.geometry.anchor.endsWith('-center'), right = this.geometry.anchor.endsWith('-right');
    const cx = this.geometry.anchorX, cy = this.geometry.anchorY + (top ? 1 : -1) * (CARD_GAP + CAPSULE_GAP), width = 236;
    const left = centre ? cx - width / 2 : right ? cx - width : cx;
    return this.shown.map((_, index) => ({ x: left, y: top ? cy + index * (ROW_HEIGHT + ROW_GAP) : cy - ROW_HEIGHT - index * (ROW_HEIGHT + ROW_GAP), width, height: ROW_HEIGHT }));
  }
  /** × shows under the pointer only; the time stays visible beside it. */
  pointer(x?: number, y?: number) {
    const rects = this.rects();
    this.shown.forEach((row, index) => {
      const r = rects[index];
      this.views.get(row.generation)?.el.classList.toggle('hov', x !== undefined && y !== undefined && x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height);
    });
  }
  destroy() { for (const view of this.views.values()) view.app.destroy(); this.views.clear(); this.container.remove(); }
}
