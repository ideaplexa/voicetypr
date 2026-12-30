import type { KeyboardEvent } from "react";

const STEP: Record<string, 1 | -1> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/**
 * Arrow keys for a group of radios or tabs, as people expect of them: they move
 * to the next one and pick it; Home and End go to the first and last. Put it on
 * the group, and give only the picked item a tab stop.
 */
export function moveWithArrows(event: KeyboardEvent<HTMLElement>) {
  const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="radio"], [role="tab"]')].filter((item) => !item.disabled);
  const at = items.indexOf(event.target as HTMLButtonElement);
  if (at < 0 || event.altKey || event.ctrlKey || event.metaKey) return;
  const by = STEP[event.key];
  const next = by ? items[(at + by + items.length) % items.length] : event.key === "Home" ? items[0] : event.key === "End" ? items[items.length - 1] : undefined;
  if (!next) return;
  event.preventDefault();
  next.focus();
  next.click();
}
