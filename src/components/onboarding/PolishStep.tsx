import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { FrameHeading, PrimaryButton, QuietButton, machine } from "@/components/onboarding/Frame";
import { moveWithArrows } from "@/components/onboarding/arrowKeys";
import { EXAMPLE, RawWords, droppedWords } from "@/components/onboarding/Proof";
import { useOnboardingPolish, type OnboardingPolishProvider } from "@/components/onboarding/useOnboardingPolish";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { cn } from "@/lib/utils";
import { ArrowRight, Check, ExternalLink, KeyRound, Loader2, Mic, Sparkles } from "lucide-react";
import { useId, useState } from "react";

type Mode = "app" | "account";

function ProviderRow({
  provider,
  active,
  using,
  onUse,
  keyValue,
  onKeyValue,
}: {
  provider: OnboardingPolishProvider;
  active: boolean;
  using: boolean;
  onUse: (key?: string) => void;
  keyValue: string;
  onKeyValue: (value: string) => void;
}) {
  const needsKey = provider.kind === "account" && !provider.ready && !active;
  return (
    <div className={cn("flex flex-col border-b border-border px-[18px] py-4 last:border-b-0", active && "bg-sage-bg")}>
      <div className="flex items-center gap-3.5">
        <ProviderBrandIcon providerId={provider.id} size={8} />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="text-[15.5px] leading-[1.2] font-semibold text-foreground">{provider.name}</span>
          <span className="text-sm leading-[1.2] text-muted-foreground">{active ? "Polish will use this" : provider.detail}</span>
        </span>
        {active ? <span className="flex items-center gap-1.5 text-sm font-semibold text-sage"><Check aria-hidden="true" className="size-4" />Connected</span> : null}
        {!active && !needsKey ? (
          <button type="button" disabled={!provider.ready || using} onClick={() => onUse()} className="rounded-lg border border-border px-3 py-[7px] text-[13.5px] font-medium text-foreground hover:bg-accent disabled:opacity-50">
            {using ? <Loader2 aria-hidden="true" className="size-3.5 animate-spin motion-reduce:animate-none" /> : null}
            Use {provider.name}
          </button>
        ) : null}
        {!active && needsKey ? <KeyRound aria-hidden="true" className="size-4 text-muted-foreground" /> : null}
      </div>
      {needsKey ? (
        <form
          className="mt-3 flex items-center gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            onUse(keyValue);
          }}
        >
          <input
            value={keyValue}
            onChange={(event) => onKeyValue(event.target.value)}
            type="password"
            aria-label={`${provider.name} API key`}
            placeholder={`Paste your ${provider.name} key`}
            className="h-10 min-w-0 flex-1 rounded-[10px] border border-border bg-background px-3 text-sm outline-none focus:border-sage"
          />
          {provider.apiKeyUrl ? (
            <a href={provider.apiKeyUrl} target="_blank" rel="noopener noreferrer" className="flex h-10 items-center gap-1 rounded-[10px] px-2 text-sm font-medium text-sage">
              Get a key<ExternalLink aria-hidden="true" className="size-3.5" />
            </a>
          ) : null}
          <button type="submit" disabled={!keyValue.trim() || using} className="h-10 rounded-[10px] bg-foreground px-3.5 text-sm font-semibold text-background disabled:opacity-50">
            {using ? "Checking…" : "Connect"}
          </button>
        </form>
      ) : null}
    </div>
  );
}

/** Step 7: optional Polish, connected in place or skipped. */
export function PolishStep({ busy, onSkip, onNext }: {
  busy: boolean;
  onSkip: () => void;
  onNext: () => void;
}) {
  const panel = useId();
  const [mode, setMode] = useState<Mode>("app");
  const [keys, setKeys] = useState<Record<string, string>>({});
  const polish = useOnboardingPolish(true);
  const rows = polish.providers.filter((provider) => provider.kind === mode);
  const connectedProvider = polish.providers.find((provider) => provider.id === polish.connected);

  const connect = async (providerId: string, key?: string) => {
    await polish.enable(providerId, key);
  };

  return (
    <section className="flex w-[680px] flex-col items-center gap-7">
      <FrameHeading title="Clean up as you talk" line="Optional. Polish fixes slips and filler, and keeps your meaning." />
      <div className="flex items-center gap-[18px] self-stretch">
        <div className="flex min-w-0 flex-1 flex-col gap-3 rounded-[14px] bg-secondary px-5 py-4">
          <span className="flex items-center gap-2 text-[13px] font-semibold text-muted-foreground"><Mic aria-hidden="true" className="size-3.5" />You say</span>
          <RawWords raw={EXAMPLE.raw} dropped={droppedWords(EXAMPLE.raw, EXAMPLE.clean)} size={15} />
        </div>
        <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-sage-bg text-sage"><Sparkles aria-hidden="true" className="size-4" /></span>
        <div className="flex min-w-0 flex-1 flex-col gap-3 rounded-[14px] border border-border bg-card px-5 py-4 shadow-[0_8px_24px_rgba(24,24,26,0.06)]">
          <span className="text-[13px] font-semibold text-muted-foreground">With Polish</span>
          <p className="text-base leading-[1.4] font-medium text-foreground">{EXAMPLE.clean}</p>
        </div>
      </div>

      <div className="flex rounded-full border border-border bg-secondary p-1" role="tablist" aria-label="Polish provider kind" onKeyDown={moveWithArrows}>
        {([
          ["app", `An app on this ${machine}`],
          ["account", "An AI account"],
        ] as const).map(([id, label]) => (
          <button
            key={id}
            id={`${panel}-${id}`}
            type="button"
            role="tab"
            aria-selected={mode === id}
            aria-controls={panel}
            tabIndex={mode === id ? 0 : -1}
            onClick={() => setMode(id)}
            className={cn("rounded-full px-4 py-2 text-sm font-semibold", mode === id ? "bg-card text-foreground shadow-sm" : "text-muted-foreground")}
          >
            {label}
          </button>
        ))}
      </div>

      <div
        id={panel}
        role="tabpanel"
        aria-labelledby={`${panel}-${mode}`}
        className="flex min-h-[220px] flex-col self-stretch overflow-hidden rounded-[14px] border border-border bg-card"
      >
        {polish.loading ? <p className="px-[18px] py-5 text-sm text-muted-foreground">Looking for AI on this computer…</p> : null}
        {!polish.loading && rows.map((provider) => (
          <ProviderRow
            key={provider.id}
            provider={provider}
            active={polish.connected === provider.id}
            using={polish.using === provider.id}
            keyValue={keys[provider.id] ?? ""}
            onKeyValue={(value) => setKeys((current) => ({ ...current, [provider.id]: value }))}
            onUse={(key) => void connect(provider.id, key)}
          />
        ))}
        {!polish.loading && rows.length === 0 ? <p className="px-[18px] py-5 text-sm text-muted-foreground">No provider of this kind is available here.</p> : null}
      </div>
      {polish.error ? (
        <div className="flex items-center gap-3">
          <p role="alert" className="text-sm text-destructive">{polish.error}</p>
          <GetHelpButton problem="polish" />
        </div>
      ) : null}

      <div className="flex flex-col items-center gap-2.5">
        <PrimaryButton disabled={busy || !connectedProvider} onClick={onNext}>
          {connectedProvider ? `Use ${connectedProvider.name}` : "Choose a provider"}
          <ArrowRight aria-hidden="true" className="size-[15px]" />
        </PrimaryButton>
        <QuietButton disabled={busy} onClick={onSkip}>Skip for now</QuietButton>
      </div>
    </section>
  );
}
