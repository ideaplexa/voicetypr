import { nativeCardHover, type CardHover } from '@/pill/card-hover';
import type { FeedbackCard } from '@/pill/feedback';
/** How often a held card checks whether the pointer has left it. */
const HOVER_CHECK = 250;
/** What a card keeps at least once the pointer leaves it, so it never vanishes at once. */
const AFTER_HOVER = 1000;
export interface StackItem extends FeedbackCard { serial: number; count: number; left: number }
/** Arrival-order retirement, independent of display order. Expiry is a real clip lease. */
export class FeedbackStack {
  items: StackItem[] = [];
  tucked = true;
  private serial = 0;
  private last = 0;
  private hovered = false;
  constructor(private hover: CardHover = nativeCardHover()) {
    // Settle the clock at the moment the pointer arrives or leaves, not at the next timer.
    hover.watch(() => { if (hover.over() !== this.hovered) this.advance(performance.now()); });
  }
  advance(now: number) {
    const dt = Math.max(0,now-this.last), held = this.hovered; this.last = now;
    this.hovered = this.hover.over();
    if (!this.tucked && !held) for (const i of this.items) if (i.duration !== null) i.left -= dt;
    if (held && !this.hovered) for (const i of this.items) if (i.duration !== null) i.left = Math.max(i.left,AFTER_HOVER);
    this.items = this.items.filter(i => i.expiresAt === undefined || i.expiresAt > now);
    // A card being read stays; only a real lease (above) still runs out.
    if (!this.tucked && !this.hovered) for (;;) {
      const oldest = this.items.filter(i => i.duration !== null).sort((a,b) => a.serial-b.serial)[0];
      if (!oldest || oldest.left > 0) break;
      this.remove(oldest.key);
    }
  }
  tuck(value: boolean, now: number) { this.advance(now); this.tucked=value; }
  push(card: FeedbackCard, now: number) {
    this.advance(now);
    const existing = this.items.find(i => i.key === card.key);
    if (existing) { Object.assign(existing,card,{micStatus:card.micStatus}); if(!card.key.startsWith('recovery:'))existing.count++; existing.left=Math.max(existing.left,card.duration ?? 0); this.items=this.items.filter(i=>i!==existing).concat(existing); }
    else this.items.push({...card,serial:++this.serial,count:1,left:card.duration ?? 0});
  }
  remove(key: string) { this.items=this.items.filter(i=>i.key!==key); }
  dropLive(generation?: number) { this.items = this.items.filter(i => i.liveGeneration === undefined || generation !== undefined && i.liveGeneration !== generation); }
  /** Only obsolete mic status, never retained audio/retry leases or unrelated blockers. */
  resolveMicStatus(stage: 'new_take' | 'recording', generation?: number, pending: (key: string) => boolean = () => false) {
    this.items = this.items.filter(i => !i.micStatus || pending(i.key) || i.micStatus.resolves !== stage || generation !== undefined && (stage === 'new_take' ? i.micStatus.generation >= generation : i.micStatus.generation > generation));
  }
  get displayed() { return this.items.filter(i => !this.tucked || i.liveGeneration !== undefined || i.stays); }
  get visible() { return this.items.slice(-3).reverse(); }
  get more() { return Math.max(0,this.items.length-3); }
  get nextDelay() {
    const leases = this.items.flatMap(i => i.expiresAt === undefined ? [] : [Math.max(0,i.expiresAt-this.last)]);
    const timed = this.items.filter(i=>i.duration !== null).sort((a,b)=>a.serial-b.serial)[0];
    if (!this.tucked && timed) leases.push(this.hovered ? HOVER_CHECK : Math.max(0,timed.left));
    return leases.length ? Math.min(...leases) : null;
  }
}
