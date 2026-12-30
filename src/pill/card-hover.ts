import { listen } from '@tauri-apps/api/event';
import type { PillPointer } from '@/pill/contracts';

/** The pill never activates, so its webview gets no dependable mouse events:
 * the native pointer event is the only truth about where the pointer is. */
export interface CardHover {
  /** Whether the pointer rests on the front feedback card now. */
  over(): boolean;
  /** Runs after every pointer event. */
  watch(moved: () => void): void;
}

export function nativeCardHover(root: ParentNode = document): CardHover {
  let point: { x: number; y: number } | undefined;
  const watchers = new Set<() => void>();
  let listening = false;
  return {
    over() {
      if (!point) return false;
      for (const card of root.querySelectorAll<HTMLElement>('.feedback-card:not([hidden]):not(.back)')) {
        if (card.inert) continue;
        const r = card.getBoundingClientRect();
        if (point.x >= r.left && point.x <= r.right && point.y >= r.top && point.y <= r.bottom) return true;
      }
      return false;
    },
    watch(moved) {
      watchers.add(moved);
      if (listening) return;
      listening = true;
      void listen<PillPointer>('pill-pointer', ({ payload: p }) => {
        point = p.inside && p.x !== undefined && p.y !== undefined ? { x: p.x, y: p.y } : undefined;
        for (const run of watchers) run();
      }).catch(() => { listening = false; /* Cards then simply keep their usual time. */ });
    },
  };
}
