import { dismissAutomaticOffer } from "@/components/sections/models/LanguageNotices";
import { languageName } from "@/lib/engine-switch";
import type { AppSettings } from "@/types";
import { useCallback, useRef, useState } from "react";
import { toast } from "sonner";

/**
 * Saves the ticked languages and keeps Automatic honest: a new second language
 * turns Automatic on with an Undo toast; leaving one language turns it off.
 */
export function useAutomaticLanguage({
  spokenLanguages,
  languageValue,
  updateSettings,
  onProblem,
}: {
  spokenLanguages: readonly string[];
  languageValue: string;
  updateSettings: (
    updates: Partial<AppSettings>,
    options?: { publishAfterSave?: boolean },
  ) => Promise<void>;
  onProblem: (title: string, error: unknown) => void;
}) {
  const saving = useRef(false);
  const [inFlight, setInFlight] = useState(false);
  const saveSpoken = useCallback(
    async (value: string[]) => {
      if (saving.current || value.length === 0) return;
      const before = spokenLanguages;
      const previousLanguage = languageValue;
      const turningOnAutomatic = previousLanguage !== "auto" && before.length === 1 && value.length === 2;
      const leavingAutomatic = previousLanguage === "auto" && before.length >= 2 && value.length === 1;
      saving.current = true;
      setInFlight(true);
      try {
        if (turningOnAutomatic) {
          await updateSettings(
            { spoken_languages: value, speech_language: "auto" },
            { publishAfterSave: true },
          );
          toast("Automatic is on", {
            description: "Picks from the languages you speak.",
            action: {
              label: "Undo",
              onClick: () => {
                dismissAutomaticOffer();
                void updateSettings(
                  { speech_language: previousLanguage },
                  { publishAfterSave: true },
                ).catch((error: unknown) =>
                  onProblem(
                    `Couldn't change the language to ${languageName(previousLanguage)}`,
                    error,
                  ),
                );
              },
            },
          });
        } else if (leavingAutomatic) {
          await updateSettings(
            { spoken_languages: value, speech_language: value[0] },
            { publishAfterSave: true },
          );
        } else {
          await updateSettings({ spoken_languages: value }, { publishAfterSave: true });
        }
      } catch (error) {
        onProblem("Couldn't save your languages", error);
      } finally {
        saving.current = false;
        setInFlight(false);
      }
    },
    [languageValue, onProblem, spokenLanguages, updateSettings],
  );

  const enableAutomatic = useCallback(async () => {
    try {
      await updateSettings({ speech_language: "auto" }, { publishAfterSave: true });
      dismissAutomaticOffer();
    } catch (error) {
      onProblem("Couldn't change the language to Automatic", error);
    }
  }, [onProblem, updateSettings]);

  return { saving: inFlight, saveSpoken, enableAutomatic };
}
