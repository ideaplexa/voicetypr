import { createLevelSource } from "@/components/onboarding/levelSource";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useReducer, useRef, useState } from "react";

type Level = { session_id: string; level: number; ended?: boolean; failed?: boolean };

export type MicrophoneTestStatus = "opening" | "listening" | "heard" | "quiet" | "error" | "paused";
type Status = MicrophoneTestStatus;

/** Time to read the prompt and say something before the step says it hears nothing. */
export const QUIET_AFTER_MS = 6000;

export function useMicrophoneTest(deviceName: string | undefined, canOpen?: (attempt: number) => boolean) {
  const [visible, setVisible] = useState(true);
  const [attempt, retry] = useReducer((value: number) => value + 1, 0);
  const [lastDevice, setLastDevice] = useState(deviceName);
  if (lastDevice !== deviceName) {
    setLastDevice(deviceName);
    retry();
  }
  const enabled = canOpen?.(attempt) ?? true;
  // Readings belong to one capture run; a new microphone or a reopened window
  // starts from "opening" without resetting state inside the effect.
  const run = `${deviceName ?? ""}|${attempt}`;
  const [reading, setReading] = useState<{ run: string; status: Status }>({ run, status: "opening" });
  const status: Status = reading.run === run ? reading.status : "opening";
  // The level itself stays out of React; only the bars follow it.
  const [levels] = useState(createLevelSource);
  useEffect(() => {
    let disposed = false;
    const listener = listen<boolean>("main-window-visibility-changed", ({ payload }) => {
      if (disposed) return;
      if (!payload) retry();
      setVisible(payload);
    });
    return () => { disposed = true; void listener.then((unlisten) => unlisten()).catch(() => undefined); };
  }, []);
  const [readyRun, setReadyRun] = useState<string>();
  const onLevel = useRef<((level: Level) => void) | null>(null);
  useEffect(() => {
    if (!visible) return;
    let disposed = false;
    const listener = listen<Level>("microphone-test-level", ({ payload }) => {
      if (!disposed) onLevel.current?.(payload);
    });
    void listener.then(() => {
      if (!disposed) setReadyRun(run);
    }).catch(() => {
      if (!disposed) setReading({ run, status: "error" });
    });
    return () => {
      disposed = true;
      void listener.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [visible, run]);
  useEffect(() => {
    if (!visible || !enabled || readyRun !== run) return;
    let disposed = false;
    let sessionId: string | undefined;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    let heard = false;
    let ended = false;
    const setStatus = (next: Status) => setReading({ run, status: next });
    onLevel.current = (payload) => {
      if (disposed || ended || !sessionId || payload.session_id !== sessionId) return;
      if (payload.ended) {
        ended = true;
        clearTimeout(timeout);
        levels.write(0);
        setStatus(payload.failed ? "error" : "paused");
        return;
      }
      levels.write(payload.level * 8);
      if (!heard && payload.level > 0.008) {
        heard = true;
        setStatus("heard");
      }
    };
    void invoke<string>("start_microphone_test", { deviceName: deviceName || null }).then(async (id) => {
      sessionId = id;
      if (disposed) {
        await invoke("stop_microphone_test", { sessionId: id });
        return;
      }
      setStatus("listening");
      timeout = setTimeout(() => { if (!disposed && !heard) setStatus("quiet"); }, QUIET_AFTER_MS);
    }).catch(() => { if (!disposed) setStatus("error"); });
    return () => {
      disposed = true;
      clearTimeout(timeout);
      onLevel.current = null;
      levels.write(0);
      if (sessionId) void invoke("stop_microphone_test", { sessionId }).catch(() => undefined);
    };
  }, [deviceName, visible, run, enabled, readyRun, levels]);
  return { levels, status, visible, enabled, attempt, retry };
}
