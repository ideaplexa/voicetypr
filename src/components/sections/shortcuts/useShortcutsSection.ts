import { createLogger } from "@/lib/logger";
import type {
  ShortcutActionDefinition,
  ShortcutBinding,
  ShortcutSettings,
} from "@/types/shortcuts";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { SHORTCUTS_CHANGED, shortcutSaveReason, type ShortcutSaveProblem } from "@/lib/shortcut-save-problem";
import {
  bindingFromEditingCapture,
  bindingKeyCaps,
  countEnabledSingleKeyBindings,
  createBinding,
  emptySettings,
  findConflictingBinding,
  formatError,
  groupActionsBySection,
  groupBindingsByAction,
  normalizeSettings,
  type EditingCapture,
  SHORTCUT_ACTION_COPY,
} from "./shortcutUtils";

const log = createLogger("shortcuts");

const SHORTCUT_REMOVED_ELSEWHERE =
  "This shortcut was removed in another window, so this change wasn't saved.";

export function useShortcutsSection() {
  const [actions, setActions] = useState<ShortcutActionDefinition[]>([]);
  const [settings, setSettings] = useState<ShortcutSettings>(emptySettings);
  const [draftBindings, setDraftBindings] = useState<ShortcutBinding[]>([]);
  const [loading, setLoading] = useState(true);
  const [actionLoadError, setActionLoadError] = useState<string | null>(null);
  const [settingsLoadError, setSettingsLoadError] = useState<string | null>(null);
  const [savingBindingId, setSavingBindingId] = useState<string | null>(null);
  const savingBindingIdRef = useRef<string | null>(null);
  const [capture, setEditingCapture] = useState<EditingCapture | null>(null);
  const [saveProblem, setSaveProblem] = useState<ShortcutSaveProblem | null>(null);
  // A failed save's Try again repeats it through the latest callbacks.
  const retry = useRef<{
    update: (binding: ShortcutBinding, addAgain?: boolean) => Promise<void>;
    remove: (bindingId: string) => Promise<void>;
  } | null>(null);
  const savedBindings = useRef<ShortcutBinding[]>([]);
  const activeCapture = useRef<EditingCapture | null>(null);

  useEffect(() => {
    let cancelled = false;

    async function loadShortcuts() {
      setLoading(true);
      try {
        const [actionResult, settingsResult] = await Promise.allSettled([
          invoke<ShortcutActionDefinition[]>("list_shortcut_actions"),
          invoke<ShortcutSettings>("get_shortcut_settings"),
        ]);

        if (cancelled) return;

        let nextActionLoadError: string | null = null;
        let nextSettingsLoadError: string | null = null;

        if (actionResult.status === "fulfilled") {
          setActions(actionResult.value);
        } else {
          log.error("Failed to load shortcut actions:", actionResult.reason);
          setActions([]);
          nextActionLoadError = formatError(actionResult.reason);
        }

        if (settingsResult.status === "fulfilled") {
          setSettings(normalizeSettings(settingsResult.value));
          nextSettingsLoadError = null;
        } else {
          log.error("Failed to load shortcut settings:", settingsResult.reason);
          setSettings(emptySettings);
          nextSettingsLoadError = formatError(settingsResult.reason);
        }

        setActionLoadError(nextActionLoadError);
        setSettingsLoadError(nextSettingsLoadError);
      } finally {
        setLoading(false);
      }
    }

    loadShortcuts();

    return () => {
      cancelled = true;
    };
  }, []);

  const groupedActions = useMemo(() => groupActionsBySection(actions), [actions]);
  const bindingsByAction = useMemo(
    () => groupBindingsByAction(settings.bindings, draftBindings),
    [draftBindings, settings.bindings],
  );
  const actionLabels = useMemo(
    () => new Map(
      actions.map((action) => [
        action.action,
        SHORTCUT_ACTION_COPY[action.action]?.label ?? action.label,
      ]),
    ),
    [actions],
  );
  const singleKeyCount = useMemo(
    () => countEnabledSingleKeyBindings(settings.bindings, draftBindings),
    [settings.bindings, draftBindings],
  );

  const isMutating = savingBindingId !== null;
  const editingDisabled = isMutating || settingsLoadError !== null;
  // A capture is only ever for a row on screen: one whose row was removed or
  // reloaded away (another window, a retried removal) ends with it, so the
  // section never waits on an editor nobody can see.
  const editingCapture =
    capture &&
    (settings.bindings.some((binding) => binding.id === capture.bindingId) ||
      draftBindings.some((binding) => binding.id === capture.bindingId))
      ? capture
      : null;
  const isCapturing = editingCapture !== null;

  const beginMutation = useCallback(
    (bindingId: string) => {
      if (savingBindingIdRef.current !== null || settingsLoadError !== null) {
        return false;
      }

      savingBindingIdRef.current = bindingId;
      setSavingBindingId(bindingId);
      return true;
    },
    [settingsLoadError],
  );

  const endMutation = useCallback(() => {
    savingBindingIdRef.current = null;
    setSavingBindingId(null);
  }, []);

  // The list is written whole: the backend refuses it if the saved list is no
  // longer the one this change was made to, and the latest list is loaded so
  // Try again applies the change to it.
  const persistSettings = useCallback(
    async (nextSettings: ShortcutSettings, expected: ShortcutSettings, successMessage: string) => {
      try {
        const savedSettings = await invoke<ShortcutSettings>("update_shortcut_settings", {
          settings: nextSettings,
          expected,
        });
        setSettings(normalizeSettings(savedSettings));
        toast.success(successMessage);
      } catch (error) {
        if (shortcutSaveReason(error) === SHORTCUTS_CHANGED) {
          const latest = await invoke<ShortcutSettings>("get_shortcut_settings").catch(() => null);
          if (latest) setSettings(normalizeSettings(latest));
        }
        throw error;
      }
    },
    [],
  );

  const updateBinding = useCallback(
    async (nextBinding: ShortcutBinding, addAgain = false) => {
      const isDraft = draftBindings.some((binding) => binding.id === nextBinding.id);
      const isSaved = settings.bindings.some((binding) => binding.id === nextBinding.id);
      if (!isDraft && !isSaved && !addAgain) {
        setSaveProblem({
          reason: SHORTCUT_REMOVED_ELSEWHERE,
          action: "Add it again",
          retry: () => void retry.current?.update(nextBinding, true),
        });
        return;
      }

      const duplicateBinding = findConflictingBinding(
        nextBinding,
        settings.bindings,
        draftBindings,
      );
      if (duplicateBinding) {
        setSaveProblem({
          reason: `${bindingKeyCaps(nextBinding).join(" + ")} is already assigned to ${actionLabels.get(duplicateBinding.action) ?? duplicateBinding.action}.`,
          action: "Choose another key",
          retry: () => {
            // An open edit keeps what was typed in it. On this row the key is
            // already being chosen again; on another row, this notice waits.
            const open = activeCapture.current;
            if (open) {
              if (open.bindingId === nextBinding.id) setSaveProblem(null);
              return;
            }
            setSaveProblem(null);
            // The row may have gone since this notice appeared (removed,
            // cancelled, reloaded away): bring it back as a draft to edit.
            setDraftBindings((bindings) =>
              bindings.some((binding) => binding.id === nextBinding.id) ||
              savedBindings.current.some((binding) => binding.id === nextBinding.id)
                ? bindings
                : [...bindings, nextBinding],
            );
            setEditingCapture({
              bindingId: nextBinding.id,
              combo: "",
              bareModifier: null,
              allowRiskyCombo: nextBinding.allow_risky_combo,
            });
          },
        });
        return;
      }

      if (!beginMutation(nextBinding.id)) {
        return;
      }
      setSaveProblem(null);

      const nextSettings = {
        bindings: isDraft || !isSaved
          ? [...settings.bindings, nextBinding]
          : settings.bindings.map((binding) =>
              binding.id === nextBinding.id ? nextBinding : binding,
            ),
      };

      try {
        await persistSettings(nextSettings, { bindings: settings.bindings }, "Shortcut saved.");
        if (isDraft) {
          setDraftBindings((bindings) =>
            bindings.filter((binding) => binding.id !== nextBinding.id),
          );
        }
      } catch (error) {
        log.error("Failed to save shortcut");
        setSaveProblem({ reason: shortcutSaveReason(error), retry: () => void retry.current?.update(nextBinding, addAgain) });
      } finally {
        endMutation();
      }
    },
    [actionLabels, beginMutation, draftBindings, endMutation, persistSettings, settings.bindings],
  );

  const deleteBinding = useCallback(
    async (bindingId: string) => {
      if (editingDisabled || savingBindingIdRef.current !== null) {
        return;
      }

      if (draftBindings.some((binding) => binding.id === bindingId)) {
        setDraftBindings((bindings) => bindings.filter((binding) => binding.id !== bindingId));
        // A notice about this draft has nothing left to act on.
        setSaveProblem(null);
        return;
      }

      if (!beginMutation(bindingId)) {
        return;
      }
      setSaveProblem(null);

      const nextSettings = {
        bindings: settings.bindings.filter((binding) => binding.id !== bindingId),
      };

      try {
        await persistSettings(nextSettings, { bindings: settings.bindings }, "Shortcut removed.");
      } catch (error) {
        log.error("Failed to remove shortcut");
        setSaveProblem({ reason: shortcutSaveReason(error), retry: () => void retry.current?.remove(bindingId) });
      } finally {
        endMutation();
      }
    },
    [
      beginMutation,
      draftBindings,
      editingDisabled,
      endMutation,
      persistSettings,
      settings.bindings,
    ],
  );

  useEffect(() => {
    savedBindings.current = settings.bindings;
    activeCapture.current = editingCapture;
  }, [settings.bindings, editingCapture]);

  useEffect(() => {
    retry.current = { update: updateBinding, remove: deleteBinding };
  }, [updateBinding, deleteBinding]);

  const startEditing = useCallback(
    (binding: ShortcutBinding) => {
      if (editingDisabled || savingBindingIdRef.current !== null) return;
      setEditingCapture({
        bindingId: binding.id,
        combo: binding.shortcut || "",
        bareModifier: null,
        allowRiskyCombo: binding.allow_risky_combo,
      });
    },
    [editingDisabled],
  );

  const cancelEdit = useCallback(() => {
    if (!editingCapture) return;
    const isDraft = draftBindings.some((b) => b.id === editingCapture.bindingId);
    if (isDraft) {
      setDraftBindings((bindings) => bindings.filter((b) => b.id !== editingCapture.bindingId));
    }
    setEditingCapture(null);
  }, [draftBindings, editingCapture]);

  const saveEdit = useCallback(async () => {
    // While another save runs this one could not start: keep the editor and
    // its key so nothing typed is lost, and let Save be pressed again.
    if (!editingCapture || savingBindingIdRef.current !== null) return;

    const originalBinding =
      settings.bindings.find((b) => b.id === editingCapture.bindingId) ??
      draftBindings.find((b) => b.id === editingCapture.bindingId);

    if (!originalBinding) return;

    const recommendedTrigger =
      actions.find((a) => a.action === originalBinding.action)?.recommended_trigger ?? "pressed";

    setEditingCapture(null);
    await updateBinding(
      bindingFromEditingCapture(originalBinding, editingCapture, recommendedTrigger),
    );
  }, [actions, draftBindings, editingCapture, settings.bindings, updateBinding]);

  const addDraftBinding = useCallback(
    (action: ShortcutActionDefinition) => {
      if (editingDisabled || savingBindingIdRef.current !== null || isCapturing) {
        return;
      }

      const newBinding = createBinding(action);
      setDraftBindings((bindings) => [...bindings, newBinding]);
      setEditingCapture({
        bindingId: newBinding.id,
        combo: "",
        bareModifier: null,
        allowRiskyCombo: false,
      });
    },
    [editingDisabled, isCapturing],
  );

  return {
    groupedActions,
    bindingsByAction,
    singleKeyCount,
    loading,
    actionLoadError,
    settingsLoadError,
    savingBindingId,
    editingCapture,
    editingDisabled,
    isCapturing,
    addDraftBinding,
    startEditing,
    saveEdit,
    cancelEdit,
    deleteBinding,
    setEditingCapture,
    saveProblem,
  };
}
