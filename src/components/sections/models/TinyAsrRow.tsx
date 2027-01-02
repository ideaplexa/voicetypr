import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Button } from "@/components/settings/SettingsButton";
import { languageName } from "@/lib/engine-switch";
import { formatModelSize } from "@/lib/formatModelSize";
import { cn } from "@/lib/utils";
import type { ModelInfo } from "@/types";
import { ChevronDown, Download } from "lucide-react";
import {
  DeliveryFact,
  DownloadProgress,
  SourceFacts,
  SourceRadio,
  SourceRow,
  SourceRowButton,
  type SourceRadioState,
} from "./SourceRow";
import { TinyAsrPackList } from "./TinyAsrPackList";
import { packNames, type Pack, type TinyAsrPacksState } from "./useTinyAsrPacks";

/** Every language some pack covers (tinyasr/catalog.json). */
const LANGUAGE_COUNT = 73;

/** What a recommended download is for, in one word where it can be. */
function recommendedFor(pack: Pack, language: string) {
  const code = pack.languages.includes(language) ? language : pack.languages[0];
  return code === "bn" ? "Bangla" : languageName(code);
}

interface TinyAsrRowProps {
  model: ModelInfo;
  tinyasr: TinyAsrPacksState;
  currentModel?: string;
  activeRemoteServer: string | null;
  loadingModel?: string | null;
  failedModel?: string | null;
  dictationLanguage?: string;
  /** The router's pick, when it is one of TinyASR's packs. */
  recommendedPack?: string;
  /** The recommended row: its action is the page's one solid button. */
  primary?: boolean;
}

/** TinyASR as one local source: its state and next action, with the packs in a drawer. */
export function TinyAsrRow({
  model,
  tinyasr,
  currentModel,
  activeRemoteServer,
  loadingModel,
  failedModel,
  dictationLanguage = "en",
  recommendedPack,
  primary,
}: TinyAsrRowProps) {
  const { packs, busy, problem, change, setOpen } = tinyasr;
  const supported = (model.supported_languages ?? []).filter((code) => code !== "auto");
  const hasPacks = model.downloaded;
  const missing = hasPacks && dictationLanguage !== "auto" && !supported.includes(dictationLanguage);
  const unsupported =
    missing && packs.length > 0 && !packs.some((pack) => pack.languages.includes(dictationLanguage));
  const selected = !activeRemoteServer && currentModel === model.name;
  const open = tinyasr.open ?? (selected && (missing || !hasPacks));
  const recommended = packs.find((pack) => pack.id === recommendedPack && !pack.installed);
  // With the drawer open, the pack's own line shows the progress.
  const progress = !open && busy?.download ? busy : null;
  const progressPack = progress ? packs.find((pack) => pack.id === progress.id) : undefined;
  const showRadio = selected || (hasPacks && !missing);
  const radioState: SourceRadioState = !selected
    ? "use"
    : loadingModel === model.name
      ? "loading"
      : missing || !hasPacks || failedModel === model.name
        ? "failed"
        : "in-use";
  const chevron = (
    <ChevronDown className={cn("size-4 transition-transform", open && "rotate-180")} aria-hidden />
  );
  const toggle = () => setOpen(!open);
  // "Choose languages" is its own toggle; every other state gets the chevron.
  const chooses = !showRadio && !recommended && !progress;

  return (
    <div>
      <SourceRow
        tile={<ProviderBrandIcon providerId="telegram" />}
        name="TinyASR"
        selected={selected}
        facts={
          missing ? (
            <SourceFacts>
              <span>
                {unsupported ? "Can't transcribe" : "Needs a pack for"} {languageName(dictationLanguage)}
              </span>
            </SourceFacts>
          ) : (
            <SourceFacts>
              <DeliveryFact delivery="Realtime" />
              <span>
                {hasPacks ? `${supported.length} of ${LANGUAGE_COUNT}` : LANGUAGE_COUNT} languages
              </span>
              <span>{hasPacks ? formatModelSize(model.size ?? 0) : "About 40 MB per pack"}</span>
            </SourceFacts>
          )
        }
        notes={
          problem ? (
            <p role="alert" className="text-xs text-destructive">
              {problem}
            </p>
          ) : null
        }
        action={
          <>
            {progress ? (
              <DownloadProgress
                label={`Downloading ${progressPack ? packNames(progressPack) : "TinyASR pack"}`}
                percent={progress.percent}
              />
            ) : recommended && busy?.id !== recommended.id ? (
              <SourceRowButton
                primary={primary}
                disabled={Boolean(busy)}
                onClick={() => void change(recommended.id, true).catch(() => undefined)}
              >
                <Download className="size-3.5" />
                Download {recommendedFor(recommended, dictationLanguage)} ·{" "}
                {formatModelSize(recommended.downloadBytes)}
              </SourceRowButton>
            ) : null}
            {showRadio ? (
              <SourceRadio value={model.name} label="Use TinyASR" state={radioState} primary={primary && !recommended} />
            ) : chooses ? (
              <SourceRowButton primary={primary} aria-expanded={open} onClick={toggle}>
                Choose languages
                {chevron}
              </SourceRowButton>
            ) : null}
          </>
        }
        menu={
          chooses ? null : (
            <Button
              variant="ghost"
              size="icon-sm"
              className="size-7"
              aria-label="TinyASR languages"
              aria-expanded={open}
              onClick={toggle}
            >
              {chevron}
            </Button>
          )
        }
      />
      {open ? <TinyAsrPackList tinyasr={tinyasr} language={dictationLanguage} /> : null}
    </div>
  );
}
