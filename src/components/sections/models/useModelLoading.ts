import { useTauriEvent } from "@/hooks/useTauriEvent";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

/** The backend's newest background load of a local model (`get_model_load_state`). */
interface ModelLoadState {
  seq: number;
  model: string;
  phase: "loading" | "loaded" | "failed";
  reason?: string;
}

export interface ModelLoading {
  /** The local model being loaded in the background, if any. */
  loading: string | null;
  /** The local model whose last background load failed, until it loads. */
  failed: string | null;
  /** Reads the backend's current load, e.g. right after a selection is saved. */
  refresh: () => Promise<void>;
}

function readLoadState(): Promise<ModelLoadState | null> {
  return invoke<ModelLoadState | null>("get_model_load_state")
    .then((state) => state ?? null)
    .catch(() => null);
}

/** What the backend is loading. Reads and events may arrive in any order; the newest load wins. */
export function useModelLoading(onFailed: (model: string, reason: string) => void): ModelLoading {
  const [state, setState] = useState<ModelLoadState | null>(null);
  const newest = useRef(0);
  const apply = useCallback((next: ModelLoadState | null) => {
    if (!next || next.seq < newest.current) return false;
    newest.current = next.seq;
    setState(next);
    return true;
  }, []);
  const refresh = useCallback(async () => {
    apply(await readLoadState());
  }, [apply]);
  useEffect(() => {
    void readLoadState().then(apply);
  }, [apply]);
  useTauriEvent<ModelLoadState>("model-load-state", (next) => {
    if (apply(next) && next.phase === "failed") onFailed(next.model, next.reason ?? "");
  });
  return {
    loading: state?.phase === "loading" ? state.model : null,
    failed: state?.phase === "failed" ? state.model : null,
    refresh,
  };
}
