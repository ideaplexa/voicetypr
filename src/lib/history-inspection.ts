let pendingHistoryInspection: string | null = null;

/** Hands one History row selection from Home to the next History mount. */
export function queueHistoryInspection(id: string) {
  pendingHistoryInspection = id;
}

export function takeHistoryInspection(): string | null {
  const id = pendingHistoryInspection;
  pendingHistoryInspection = null;
  return id;
}
