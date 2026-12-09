import { useTauriEvent } from "@/hooks/useTauriEvent";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";

export interface ModelLoading {
  /** The local model being loaded in the background, if any. */
  loading: string | null;
  /** The local model whose last load failed, until it loads. */
  failed: string | null;
  /** Reads the backend's current load, e.g. right after a selection is saved. */
  refresh: () => Promise<void>;
}

function readLoadingModel(): Promise<string | null> {
  return invoke<string | null>("get_loading_model")
    .then((model) => model ?? null)
    .catch(() => null);
}

/** What the backend is loading, from its events and, for a window opened mid-load, its state. */
export function useModelLoading(onFailed: (model: string, reason: string) => void): ModelLoading {
  const [loading, setLoading] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const refresh = useCallback(async () => {
    setLoading(await readLoadingModel());
  }, []);
  useEffect(() => {
    let active = true;
    void readLoadingModel().then((model) => {
      if (active) setLoading(model);
    });
    return () => {
      active = false;
    };
  }, []);
  useTauriEvent<string>("parakeet-model-warming", (model) => {
    setLoading(model);
    setFailed((current) => (current === model ? null : current));
  });
  useTauriEvent<string>("parakeet-model-warmed", (model) => {
    setLoading((current) => (current === model ? null : current));
  });
  useTauriEvent<{ model: string; reason: string }>("parakeet-model-load-failed", ({ model, reason }) => {
    setLoading((current) => (current === model ? null : current));
    setFailed(model);
    onFailed(model, reason);
  });
  return { loading, failed, refresh };
}
