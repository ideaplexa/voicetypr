import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { DictionarySuggestions } from "@/components/settings/DictionarySuggestions";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/settings/SettingsSwitch";
import {
  useDictionarySuggestions,
  type DictionarySuggestion,
} from "@/state/dictionarySuggestions";

interface ToneSummary {
  app_key: string;
  sample_count: number;
  badges: string[];
}

interface FeedbackTarget {
  id: string;
  app_key: string;
}

interface Props {
  enabled: boolean;
  keepWords: boolean;
  onEnabledChange: (enabled: boolean) => void;
  disabled?: boolean;
}

export function LearnedToneSetting({ enabled, keepWords, onEnabledChange, disabled }: Props) {
  const [profiles, setProfiles] = useState<ToneSummary[]>([]);
  const [target, setTarget] = useState<FeedbackTarget | null>(null);
  const [draft, setDraft] = useState<{ id: string; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [recentSuggestionIds, setRecentSuggestionIds] = useState<string[]>([]);

  useEffect(() => {
    let current = true;
    const subscription = listen("tone-feedback-changed", () => {
      if (current) setRevision((value) => value + 1);
    });
    void subscription.catch(() => undefined);
    return () => {
      current = false;
      void subscription.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);

  useEffect(() => {
    let current = true;
    void Promise.resolve(invoke<ToneSummary[]>("list_tone_profiles")).then((value) => {
      if (current) setProfiles(value ?? []);
    }).catch(() => {
      if (current) toast.error("Couldn’t load your learned tones.");
    });
    const request = enabled && !keepWords
      ? invoke<FeedbackTarget | null>("tone_feedback_target")
      : null;
    void Promise.resolve(request).catch(() => null).then((value) => {
      if (!current) return;
      const next = value ?? null;
      setTarget(next);
      setDraft((previous) => previous?.id === next?.id ? previous : null);
    });
    return () => { current = false; };
  }, [enabled, keepWords, revision]);

  async function submit(sample: FeedbackTarget, finalText: string | null) {
    setBusy(true);
    try {
      const offered = await invoke<DictionarySuggestion[] | null | undefined>(
        "record_tone_feedback",
        { id: sample.id, edited: finalText },
      );
      const list = Array.isArray(offered) ? offered : [];
      if (list.length > 0) {
        useDictionarySuggestions.getState().offer(list);
        setRecentSuggestionIds(list.map((suggestion) => suggestion.id));
      } else {
        setRecentSuggestionIds([]);
      }
      setRevision((value) => value + 1);
    } catch (error) {
      toast.error(typeof error === "string" ? error : "Couldn’t save tone feedback.");
    } finally {
      setBusy(false);
    }
  }

  async function reset(key: string | null) {
    setBusy(true);
    try {
      await invoke("reset_tone_profiles", { key });
      setRecentSuggestionIds([]);
      setRevision((value) => value + 1);
    } catch {
      toast.error("Couldn’t reset your learned tones.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="space-y-3 rounded-lg border p-4" aria-label="Learned tone">
      <div className="flex items-center justify-between gap-3">
        <label htmlFor="learned-tone" className="text-sm font-medium">Learn tone per app</label>
        <Switch id="learned-tone" aria-label="Learn tone per app" checked={enabled} onCheckedChange={onEnabledChange} disabled={disabled} />
      </div>
      <p className="text-sm text-muted-foreground">
        Tell Voicetypr whether you kept or changed a recent dictation, and it learns how you write in each app. This stays on this device. After three examples in an app, Polish with your own provider can match your style there.
      </p>
      {enabled && keepWords && (
        <p className="text-sm text-muted-foreground">Paused while Keep my words is on.</p>
      )}
      {enabled && !keepWords && target && (
        <div className="space-y-2">
          <p className="text-sm">Recent dictation in {target.app_key}</p>
          {draft?.id === target.id ? (
            <form className="space-y-2" onSubmit={(event) => {
              event.preventDefault();
              void submit(target, draft.text);
            }}>
              <textarea
                aria-label="Edited dictation"
                className="w-full rounded-md border bg-background p-2 text-sm"
                rows={3}
                maxLength={16_384}
                value={draft.text}
                onChange={(event) => setDraft({ id: target.id, text: event.target.value })}
                placeholder="Paste just the dictation as you edited it"
              />
              <div className="flex flex-wrap gap-2">
                <Button type="submit" size="sm" disabled={busy || !draft.text.trim()}>Save feedback</Button>
                <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => setDraft(null)}>Cancel</Button>
              </div>
            </form>
          ) : (
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="outline" disabled={busy} onClick={() => void submit(target, null)}>Kept it</Button>
              <Button size="sm" variant="outline" disabled={busy} onClick={() => setDraft({ id: target.id, text: "" })}>I edited it</Button>
            </div>
          )}
        </div>
      )}
      {recentSuggestionIds.length > 0 && (
        <DictionarySuggestions only={recentSuggestionIds} />
      )}
      {profiles.length > 0 && (
        <div className="space-y-2">
          <ul className="divide-y">
            {profiles.map((profile) => (
              <li key={profile.app_key} className="flex items-center justify-between gap-3 py-2 text-sm">
                <div>
                  <span className="font-medium">{profile.app_key}</span>
                  <p className="text-muted-foreground">
                    {profile.badges.length > 0
                      ? profile.badges.join(" · ")
                      : profile.sample_count < 3
                        ? `${profile.sample_count} of 3 examples`
                        : "No clear style yet"}
                  </p>
                </div>
                <Button size="sm" variant="ghost" disabled={busy} aria-label={`Reset tone for ${profile.app_key}`} onClick={() => void reset(profile.app_key)}>Reset</Button>
              </li>
            ))}
          </ul>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => void reset(null)}>Reset all tones</Button>
        </div>
      )}
    </section>
  );
}
