import type { LanguageStatus } from "@/lib/language-status";
import { displayLanguageName } from "@/lib/language-names";
import { formatModelSize } from "@/lib/formatModelSize";
import { getModelDisplayName, humanizeModelId } from "@/lib/model-display";
import type { ModelInfo, SpeechModelEngine } from "@/types";
import type { Pack, TinyAsrPacksState } from "./useTinyAsrPacks";

export interface LanguageReadinessRow {
  code: string;
  name: string;
  /** The engine or model that transcribes this language. */
  handler: string;
  ready: boolean;
  /** Set when TinyASR needs this language pack downloaded first. */
  pack?: { id: string; size: string; downloading: boolean };
}

export function languageReadinessRows({
  spokenLanguages,
  currentModel,
  selectedModel,
  modelsByName,
  languageStatus,
  tinyasr,
  remote,
}: {
  spokenLanguages: readonly string[];
  currentModel?: string;
  selectedModel?: ModelInfo;
  modelsByName: Record<string, ModelInfo>;
  languageStatus: LanguageStatus | null;
  tinyasr: TinyAsrPacksState;
  /** Set while another computer is the active source: it handles every spoken language. */
  remote?: { label: string; ready: boolean };
}): LanguageReadinessRow[] {
  if (remote) {
    return spokenLanguages.map((code) => ({
      code,
      name: displayLanguageName(code),
      handler: remote.label,
      ready: remote.ready,
    }));
  }
  const engine = (selectedModel?.engine ?? "whisper") as SpeechModelEngine;
  const label = getModelDisplayName(currentModel, modelsByName) || (currentModel ? humanizeModelId(currentModel) : "");
  const downloaded = Boolean(selectedModel?.downloaded && !selectedModel.requires_setup);
  const supported = languageStatus?.supported ?? selectedModel?.supported_languages ?? null;
  const packFor = (code: string) => tinyasr.packs.find((pack) => pack.languages.includes(code));
  const packRow = (code: string, name: string, pack: Pack): LanguageReadinessRow => {
    const downloading = tinyasr.busy?.id === pack.id && tinyasr.busy.download === true;
    return {
      code,
      name,
      handler: "TinyASR",
      ready: pack.installed,
      ...(pack.installed
        ? {}
        : { pack: { id: pack.id, size: formatModelSize(pack.downloadBytes), downloading } }),
    };
  };
  return spokenLanguages.map((code) => {
    const name = displayLanguageName(code);
    if (engine === "tinyasr") {
      const pack = packFor(code);
      return pack ? packRow(code, name, pack) : { code, name, handler: "TinyASR", ready: false };
    }
    const handledByCurrent = downloaded && Boolean(label) && (supported === null ? true : supported.includes(code));
    if (handledByCurrent) return { code, name, handler: label, ready: true };
    const pack = packFor(code);
    if (pack) return packRow(code, name, pack);
    return { code, name, handler: label || "No model", ready: false };
  });
}
