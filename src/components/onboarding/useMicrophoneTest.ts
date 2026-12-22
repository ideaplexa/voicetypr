import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useReducer, useRef, useState } from "react";

type Level = { session_id: string; level: number; ended?: boolean; failed?: boolean };

export type MicrophoneTestStatus = "opening" | "listening" | "heard" | "quiet" | "error" | "paused";
type Status = MicrophoneTestStatus;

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
  const [reading, setReading] = useState<{ run: string; level: number; status: Status }>({ run, level: 0, status: "opening" });
  const current = reading.run === run ? reading : { run, level: 0, status: "opening" as Status };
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
      if (!disposed) setReading({ run, level: 0, status: "error" });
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
    const base = { run, level: 0, status: "opening" as Status };
    const setLevel = (level: number) => setReading((value) => ({ ...(value.run === run ? value : base), level }));
    const setStatus = (status: Status) => setReading((value) => ({ ...(value.run === run ? value : base), status }));
    onLevel.current = (payload) => {
      if (disposed || ended || !sessionId || payload.session_id !== sessionId) return;
      if (payload.ended) {
        ended = true;
        clearTimeout(timeout);
        setLevel(0);
        setStatus(payload.failed ? "error" : "paused");
        return;
      }
      setLevel(Math.max(0, Math.min(1, payload.level * 8)));
      if (payload.level > 0.008) {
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
      timeout = setTimeout(() => { if (!disposed && !heard) setStatus("quiet"); }, 4000);
    }).catch(() => { if (!disposed) setStatus("error"); });
    return () => {
      disposed = true;
      clearTimeout(timeout);
      onLevel.current = null;
      if (sessionId) void invoke("stop_microphone_test", { sessionId }).catch(() => undefined);
    };
  }, [deviceName, visible, run, enabled, readyRun]);
  return { level: visible ? current.level : 0, status: current.status, visible, enabled, attempt, retry };
}
