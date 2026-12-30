/**
 * A live microphone level, read outside React: levels arrive up to 60 times a
 * second, and only the bars that draw them need to know.
 */
export interface LevelSource {
  read(): number;
  /** 0 to 1. */
  write(level: number): void;
  subscribe(onLevel: (level: number) => void): () => void;
}

export function createLevelSource(): LevelSource {
  let current = 0;
  const listeners = new Set<(level: number) => void>();
  return {
    read: () => current,
    write: (level) => {
      current = Math.max(0, Math.min(1, level));
      for (const listener of listeners) listener(current);
    },
    subscribe: (onLevel) => {
      listeners.add(onLevel);
      return () => void listeners.delete(onLevel);
    },
  };
}
