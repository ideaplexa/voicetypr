import { Button } from "@/components/settings/SettingsButton";
import { SettingsPaneRow } from "@/components/settings/settings-ui";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useSettings } from "@/contexts/SettingsContext";
import { cn } from "@/lib/utils";
import { useWritingSettings } from "@/state/writingSettings";
import { getErrorMessage } from "@/utils/error";
import { Radio } from "@base-ui/react/radio";
import { RadioGroup } from "@base-ui/react/radio-group";
import { invoke } from "@tauri-apps/api/core";
import { Archive, Download, TriangleAlert, Upload } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";

type ImportMode = "replace" | "merge";

interface ProfilePreview {
  schema_version: number;
  exported_by_version: string;
  exported_at_utc: string;
  custom_word_count: number;
  replacement_count: number;
  snippet_count: number;
  app_rule_count: number;
  dictionary_pack_count: number;
  hotkey: string;
  hotkey_changed: boolean;
  engine: string;
  warnings: string[];
}

interface ProfileImportResult {
  mode: ImportMode;
  custom_word_count: number;
  replacement_count: number;
  snippet_count: number;
  app_rule_count: number;
  dictionary_pack_count: number;
  hotkey_changed: boolean;
  warnings: string[];
}

function plural(count: number, singular: string, pluralForm?: string) {
  return `${count} ${count === 1 ? singular : (pluralForm ?? `${singular}s`)}`;
}

function previewDescription(preview: ProfilePreview) {
  return [
    plural(preview.custom_word_count, "word"),
    plural(preview.replacement_count, "replacement"),
    plural(preview.snippet_count, "snippet"),
    plural(preview.app_rule_count, "app rule"),
    plural(preview.dictionary_pack_count, "dictionary pack"),
  ].join(" · ");
}

function ImportModeOption({
  value,
  title,
  description,
  disabled,
}: {
  value: ImportMode;
  title: string;
  description: string;
  disabled?: boolean;
}) {
  return (
    <div className="flex items-start gap-3 rounded-[12px] border border-border p-3">
      <Radio.Root
        value={value}
        aria-label={title}
        disabled={disabled}
        className={cn(
          "mt-0.5 size-4 shrink-0 rounded-full border border-border",
          "data-checked:border-[5px] data-checked:border-sage",
        )}
      />
      <div className="min-w-0">
        <p className="text-[13.5px] font-medium text-foreground">{title}</p>
        <p className="mt-0.5 text-xs leading-5 text-muted-foreground">{description}</p>
      </div>
    </div>
  );
}

export function ProfileBackupCard({ pane = false }: { pane?: boolean }) {
  const { refreshSettings } = useSettings();
  const reloadWritingSettings = useWritingSettings((state) => state.reload);
  const [exporting, setExporting] = useState(false);
  const [picking, setPicking] = useState(false);
  const [importing, setImporting] = useState(false);
  const [rawProfile, setRawProfile] = useState<string | null>(null);
  const [preview, setPreview] = useState<ProfilePreview | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [mode, setMode] = useState<ImportMode>("replace");
  const busy = exporting || picking || importing;

  const exportProfile = async () => {
    setExporting(true);
    try {
      const saved = await invoke<boolean>("save_profile_file");
      if (!saved) return;
      toast.success("Profile exported", {
        description:
          "API keys, passwords, history, recordings, and machine-specific settings are not included.",
      });
    } catch (error) {
      toast.error(getErrorMessage(error, "Could not export the profile"));
    } finally {
      setExporting(false);
    }
  };

  const pickProfile = async () => {
    setPicking(true);
    try {
      const rawJson = await invoke<string | null>("open_profile_file");
      if (rawJson == null) return;
      const nextPreview = await invoke<ProfilePreview>("inspect_profile_json", { rawJson });
      setRawProfile(rawJson);
      setPreview(nextPreview);
      setMode("replace");
      setDialogOpen(true);
    } catch (error) {
      toast.error(getErrorMessage(error, "Could not inspect the profile"));
    } finally {
      setPicking(false);
    }
  };

  const importProfile = async () => {
    if (!rawProfile) return;
    setImporting(true);
    try {
      const result = await invoke<ProfileImportResult>("import_profile_json", {
        rawJson: rawProfile,
        mode,
      });
      await Promise.all([refreshSettings(), reloadWritingSettings()]);
      setDialogOpen(false);
      setRawProfile(null);
      setPreview(null);
      toast.success(result.mode === "replace" ? "Profile imported" : "Profile merged", {
        description:
          result.mode === "replace"
            ? `Portable preferences were re-initialized. ${result.hotkey_changed ? "Your dictation shortcut changed." : "Your dictation shortcut is unchanged."}`
            : "Dictionary entries and writing rules were added. App preferences were kept.",
      });
      if (result.warnings.length > 0) {
        toast.warning("Profile imported with adjustments", {
          description: `${result.warnings.length} compatibility warning${result.warnings.length === 1 ? "" : "s"} were applied.`,
        });
      }
    } catch (error) {
      toast.error(getErrorMessage(error, "Could not import the profile"));
    } finally {
      setImporting(false);
    }
  };

  const controls = (
    <div className="flex shrink-0 flex-wrap items-center gap-2">
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={() => void exportProfile()}
        disabled={busy}
      >
        <Download className="size-3.5" />
        {exporting ? "Exporting…" : "Export profile"}
      </Button>
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={() => void pickProfile()}
        disabled={busy}
      >
        <Upload className="size-3.5" />
        {picking ? "Opening…" : "Import profile"}
      </Button>
    </div>
  );

  const dialog = (
    <Dialog
      open={dialogOpen}
      onOpenChange={(openDialog) => {
        if (!importing) setDialogOpen(openDialog);
      }}
    >
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Import this profile?</DialogTitle>
          <DialogDescription>
            {preview
              ? `Exported by Voicetypr ${preview.exported_by_version} on ${new Date(preview.exported_at_utc).toLocaleString()}.`
              : "Review the profile before importing it."}
          </DialogDescription>
        </DialogHeader>

        {preview ? (
          <div className="space-y-4">
            <div className="rounded-[12px] border border-border bg-muted/40 p-3">
              <p className="text-[13px] font-medium text-foreground">{previewDescription(preview)}</p>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                Engine {preview.engine} · Shortcut {preview.hotkey || "unchanged"}
                {preview.hotkey_changed ? " · importing with Replace changes the shortcut" : ""}
              </p>
            </div>

            {preview.warnings.length > 0 ? (
              <div className="rounded-[12px] border border-amber-500/30 bg-amber-500/10 p-3">
                <div className="flex items-center gap-2 text-[13px] font-medium text-amber-700 dark:text-amber-300">
                  <TriangleAlert className="size-4" />
                  Compatibility warnings
                </div>
                <ul className="mt-2 list-disc space-y-1 pl-5 text-xs leading-5 text-muted-foreground">
                  {preview.warnings.map((warning) => (
                    <li key={warning}>{warning}</li>
                  ))}
                </ul>
              </div>
            ) : null}

            <RadioGroup
              aria-label="Profile import mode"
              value={mode}
              onValueChange={(value) => setMode(value === "merge" ? "merge" : "replace")}
              className="grid gap-2"
            >
              <ImportModeOption
                value="replace"
                title="Replace & re-initialize"
                description="Re-apply all portable preferences from defaults. Your API keys, microphone, sharing credentials, privacy choices, labs settings, and onboarding stay local to this computer."
                disabled={importing}
              />
              <ImportModeOption
                value="merge"
                title="Merge dictionary & rules"
                description="Keep this computer's app settings and add missing words, spoken forms, replacements, snippets, app rules, and dictionary packs."
                disabled={importing}
              />
            </RadioGroup>
          </div>
        ) : null}

        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            onClick={() => setDialogOpen(false)}
            disabled={importing}
          >
            Cancel
          </Button>
          <Button type="button" onClick={() => void importProfile()} disabled={importing || !preview}>
            {importing ? "Importing…" : "Import profile"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );

  if (pane) {
    return (
      <>
        <SettingsPaneRow
          className="min-h-[66px]"
          title="Profile backup"
          description="Export portable preferences, personal vocabulary, replacements, snippets, and app rules."
          control={controls}
        />
        {dialog}
      </>
    );
  }

  return (
    <div className="rounded-2xl border border-border bg-card p-4">
      <div className="flex flex-wrap items-start gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <div className="rounded-md bg-sage-bg p-1.5">
            <Archive className="h-4 w-4 text-sage" />
          </div>
          <div className="min-w-0">
            <h3 className="font-medium">Profile & backup</h3>
            <p className="text-xs text-muted-foreground">
              Move portable preferences and writing rules between computers. Secrets and history stay out.
            </p>
          </div>
        </div>
        {controls}
      </div>
      {dialog}
    </div>
  );
}
