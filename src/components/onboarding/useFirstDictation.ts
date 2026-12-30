import { createLevelSource } from "@/components/onboarding/levelSource";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";

const ESCAPE_AGAIN_MS = 2000;
const RECHECK_TIMEOUT_MS = 5000;

export type DictationPhase = "idle" | "starting" | "listening" | "transcribing";

/** How a try was started: by the user's own shortcut, which proves it fires, or by clicking on screen. */
export type TryVia = "shortcut" | "click";

export interface FirstDictation {
  /** What the engine returned: no library rules or Polish ran on it. */
  heard: string;
  /** The text returned for the try, with cleanup when applied. */
  typed: string;
  polished: boolean;
  words: number;
  via: TryVia;
}

/** Whether this device may try dictation before a trial or license. */
export type TryAllowance = { kind: "access" } | { kind: "tries"; left: number } | { kind: "usedUp" };

type TryStatus = TryAllowance | { kind: "pending" } | null;

function canStart(status: TryStatus) {
  return status?.kind !== "usedUp" && status?.kind !== "pending";
}

async function recheckAfterRejectedStart() {
  let timer: number | undefined;
  const timeout = new Promise<null>((resolve) => {
    timer = window.setTimeout(() => resolve(null), RECHECK_TIMEOUT_MS);
  });
  try {
    return await Promise.race([invoke<TryAllowance>("get_onboarding_try"), timeout]);
  } catch {
    return null;
  } finally {
    window.clearTimeout(timer);
  }
}

export function useTryAllowance() {
  const [allowance, setAllowance] = useState<TryStatus>(null);
  const current = useRef(allowance);
  const keepAllowance = useCallback((next: TryStatus) => {
    current.current = next;
    setAllowance(next);
  }, []);
  return { allowance, current, keepAllowance, canStart: canStart(allowance) };
}

export function readFirstDictation(heard: string, cleaned: string | null | undefined, via: TryVia): FirstDictation {
  const typed = cleaned?.trim() || heard;
  return { heard, typed, polished: Boolean(cleaned?.trim()), words: typed.split(/\s+/).filter(Boolean).length, via };
}

/**
 * The First try: recorded and transcribed for this window alone, never pasted
 * or saved. The user's shortcut reaches it while the step is on screen.
 */
export function useFirstDictation(
  active: boolean,
  holdToTalk: boolean,
  onResult: (result: FirstDictation) => void,
  setupTries?: ReturnType<typeof useTryAllowance>,
) {
  const [phase, setPhase] = useState<DictationPhase>("idle");
  const localTries = useTryAllowance();
  const { allowance, current: latestAllowance, keepAllowance } = setupTries ?? localTries;
  /** How loud the user is while the try listens; only the bars follow it. */
  const [levels] = useState(createLevelSource);
  /** Why the last try gave no text, shown on the step until the next one starts. */
  const [problem, setProblem] = useState<string | null>(null);
  // `epoch` changes on blur and unmount, so a late reply from an ended try is ignored.
  const session = useRef({ id: null as string | null, stopQueued: false, phase: "idle" as DictationPhase, epoch: 0, attempt: 0, armed: false, via: "click" as TryVia });
  const onResultRef = useRef(onResult);
  useEffect(() => {
    onResultRef.current = onResult;
  });
  const move = useCallback((next: DictationPhase) => {
    session.current.phase = next;
    if (next !== "listening") levels.write(0);
    setPhase(next);
  }, [levels]);
  const end = useCallback(() => {
    session.current.epoch++;
    session.current.id = null;
    session.current.stopQueued = false;
    move("idle");
  }, [move]);

  const stop = useCallback(async () => {
    if (session.current.phase === "starting") {
      session.current.stopQueued = true;
      return;
    }
    const { id, epoch, via } = session.current;
    if (id === null || session.current.phase !== "listening") return;
    session.current.id = null;
    move("transcribing");
    try {
      const { heard, cleaned } = await invoke<{ heard: string; cleaned?: string | null }>("stop_onboarding_try", { id });
      if (epoch !== session.current.epoch) return;
      move("idle");
      if (heard) onResultRef.current(readFirstDictation(heard, cleaned, via));
      else setProblem("Voicetypr didn’t hear any words. Check the microphone is the one you’re speaking into, then try again.");
    } catch (error) {
      if (epoch !== session.current.epoch) return;
      move("idle");
      setProblem(typeof error === "string" ? error : "Voicetypr could not transcribe that. Try again.");
    }
  }, [move]);

  const start = useCallback(async (via: TryVia, press?: number) => {
    const previous = latestAllowance.current;
    if (!session.current.armed || session.current.phase !== "idle" || !canStart(previous)) return;
    const { epoch } = session.current;
    session.current.via = via;
    session.current.stopQueued = false;
    const attempt = ++session.current.attempt;
    setProblem(null);
    move("starting");
    keepAllowance({ kind: "pending" });
    let started: { id: string; left: number | null };
    try {
      started = await invoke("start_onboarding_try", press === undefined ? undefined : { press });
    } catch (error) {
      const interrupted = epoch !== session.current.epoch;
      if (!interrupted) move("idle");
      const allowed = interrupted && previous ? previous : await recheckAfterRejectedStart();
      keepAllowance(allowed ?? previous);
      if (epoch !== session.current.epoch || attempt !== session.current.attempt) return;
      if (allowed?.kind !== "usedUp") setProblem(typeof error === "string" ? error : "Could not start dictation. Try again.");
      return;
    }
    keepAllowance(started.left === null ? { kind: "access" }
      : started.left === 0 ? { kind: "usedUp" } : { kind: "tries", left: started.left });
    // A try this window no longer wants is thrown away, not left recording.
    if (epoch !== session.current.epoch) {
      void invoke("cancel_onboarding_try", { id: started.id }).catch(() => undefined);
      return;
    }
    session.current.id = started.id;
    move("listening");
    if (session.current.stopQueued) await stop();
  }, [move, stop, keepAllowance, latestAllowance]);

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    session.current.armed = true;
    const { attempt } = session.current;
    if (latestAllowance.current?.kind !== "pending") {
      void invoke<TryAllowance>("get_onboarding_try")
        .then((allowed) => { if (!disposed && attempt === session.current.attempt) keepAllowance(allowed); })
        .catch(() => undefined);
    }
    const subscriptions = [
      listen<boolean | number>("onboarding-try-key", ({ payload: pressed }) => {
        if (disposed) return;
        const current = session.current.phase;
        if (pressed && current === "idle") void start("shortcut", typeof pressed === "number" ? pressed : undefined);
        // A second press also ends a hold.
        else if (pressed) void stop();
        else if (!pressed && holdToTalk) void stop();
      }),
      listen<string>("onboarding-try-capped", ({ payload }) => {
        if (!disposed && payload === session.current.id) void stop();
      }),
      listen<{ id: string; level: number }>("onboarding-try-level", ({ payload }) => {
        if (!disposed && payload.id === session.current.id) levels.write(payload.level);
      }),
    ];
    // Held at once, so a press before the listeners are in place is lost, never recorded.
    const { release } = holdShortcut();
    // Leaving the window ends the try in the app as well.
    const blur = () => {
      if (session.current.phase === "idle") return;
      end();
      setProblem("The try stopped because the Voicetypr window lost focus. Click this window, then try again.");
    };
    // Esc twice within two seconds throws the try away, as it cancels a dictation.
    // A try still starting is cancelled once its start returns, so the start
    // cannot slip past the cancel.
    let lastEscape = { at: 0, attempt: -1 };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.repeat || session.current.phase === "idle") return;
      const now = Date.now();
      const { attempt } = session.current;
      if (lastEscape.attempt !== attempt || now - lastEscape.at > ESCAPE_AGAIN_MS) {
        lastEscape = { at: now, attempt };
        return;
      }
      lastEscape = { at: 0, attempt: -1 };
      const { id, phase } = session.current;
      end();
      if (phase !== "starting") void invoke("cancel_onboarding_try", { id }).catch(() => undefined);
    };
    window.addEventListener("blur", blur);
    window.addEventListener("keydown", escape, true);
    return () => {
      disposed = true;
      session.current.armed = false;
      setProblem(null);
      window.removeEventListener("blur", blur);
      window.removeEventListener("keydown", escape, true);
      if (session.current.phase !== "idle") {
        void invoke("cancel_onboarding_try", { id: session.current.id }).catch(() => undefined);
      }
      end();
      release();
      for (const subscription of subscriptions) void subscription.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [active, holdToTalk, start, stop, end, keepAllowance, latestAllowance, levels]);

  const listening = phase === "listening" || phase === "starting";
  const working = phase === "transcribing";

  return { listening, working, levels, allowance, problem, dismissProblem: () => setProblem(null), start, stop };
}

let shortcutHolders = 0;
/** Settles true once Voicetypr has the shortcut for setup, false if it could not take it. */
let shortcutArmed: Promise<boolean> | null = null;

/**
 * Hands the recording shortcut to setup instead of the recorder until released.
 * A step released and the next one held in the same render keep it with setup
 * throughout, so no press in between can start an ordinary recording.
 */
function holdShortcut() {
  shortcutHolders++;
  if (!shortcutArmed) {
    const arming: Promise<boolean> = invoke("arm_onboarding_try", { armed: true }).then(
      () => true,
      () => {
        if (shortcutArmed === arming) shortcutArmed = null;
        return false;
      },
    );
    shortcutArmed = arming;
  }
  const armed = shortcutArmed;
  let held = true;
  const release = () => {
    if (!held) return;
    held = false;
    shortcutHolders--;
    queueMicrotask(() => {
      if (shortcutHolders > 0 || !shortcutArmed) return;
      shortcutArmed = null;
      void invoke("arm_onboarding_try", { armed: false }).catch(() => undefined);
    });
  };
  return { armed, release };
}

/**
 * While the step is on screen the user's shortcut reaches it instead of the
 * recorder, so pressing it here proves it fires and never starts a recording.
 * It is "ready" only once Voicetypr has the shortcut and the step listens, so a
 * step asks for a press only when that press cannot reach the recorder.
 */
export function useShortcutPress(onPress: () => void): "arming" | "ready" | "failed" {
  const [state, setState] = useState<"arming" | "ready" | "failed">("arming");
  const onPressRef = useRef(onPress);
  useEffect(() => {
    onPressRef.current = onPress;
  });
  useEffect(() => {
    let disposed = false;
    const { armed, release } = holdShortcut();
    const subscription = listen<boolean | number>("onboarding-try-key", ({ payload: pressed }) => {
      if (!disposed && pressed) onPressRef.current();
    });
    void Promise.all([armed, subscription])
      .then(([taken]) => { if (!disposed) setState(taken ? "ready" : "failed"); })
      .catch(() => { if (!disposed) setState("failed"); });
    return () => {
      disposed = true;
      release();
      void subscription.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);
  return state;
}
