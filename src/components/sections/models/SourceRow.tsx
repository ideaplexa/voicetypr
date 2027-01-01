import { Button } from "@/components/settings/SettingsButton";
import { Spinner } from "@/components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { Radio } from "@base-ui/react/radio";
import { AudioLines, Info, X } from "lucide-react";
import { Children, Fragment, type ComponentProps, type ReactNode } from "react";

/**
 * One transcription source, whatever runs it:
 * `[tile] name / facts   [state or action]   [menu or cancel]`.
 * The last slot keeps its width when empty, so actions line up across rows.
 */
export function SourceRow({
  tile,
  name,
  why,
  facts,
  notes,
  action,
  menu,
  selected = false,
}: {
  tile: ReactNode;
  name: ReactNode;
  /** One line on why to pick it; only a recommendation has one. */
  why?: string;
  facts: ReactNode;
  /** Extra lines under the facts: updates, preparation, errors. */
  notes?: ReactNode;
  action?: ReactNode;
  menu?: ReactNode;
  selected?: boolean;
}) {
  return (
    <div className={cn("flex min-h-[60px] items-center gap-3 px-4 py-3", selected && "bg-sage-bg/45")}>
      {tile}
      <div className="min-w-0 flex-1">
        <p className="truncate text-[13.5px] font-medium leading-[normal] text-foreground">{name}</p>
        {why ? <p className="mt-0.5 text-xs text-foreground">{why}</p> : null}
        {facts}
        {notes}
      </div>
      {action ? <div className="flex shrink-0 items-center gap-2">{action}</div> : null}
      <div className="flex size-7 shrink-0 items-center justify-center">{menu}</div>
    </div>
  );
}

/** The facts line: each child is one fact, separated by middots. */
export function SourceFacts({ children }: { children: ReactNode }) {
  return (
    <p className="mt-0.5 flex min-w-0 items-center overflow-hidden whitespace-nowrap text-xs leading-[normal] text-muted-foreground">
      {Children.toArray(children).map((fact, index) => (
        <Fragment key={index}>
          {index > 0 ? <span className="whitespace-pre" aria-hidden> · </span> : null}
          {fact}
        </Fragment>
      ))}
    </p>
  );
}

const DELIVERY = {
  Realtime: "Transcribes while you speak so words appear sooner.",
  Batch: "Transcribes after you finish speaking.",
} as const;

/** Whether words are transcribed while you speak or afterwards, with what that means. */
export function DeliveryFact({ delivery }: { delivery: keyof typeof DELIVERY }) {
  return (
    <span className="inline-flex shrink-0 items-center gap-1">
      {delivery === "Realtime" ? (
        <span className="inline-flex items-center gap-1 font-medium text-foreground">
          <AudioLines className="size-[11px]" aria-hidden />
          Realtime
        </span>
      ) : (
        <span>Batch</span>
      )}
      <Tooltip>
        <TooltipTrigger
          closeOnClick={false}
          aria-label={`${delivery}: ${DELIVERY[delivery]}`}
          className="inline-flex cursor-help rounded-full text-muted-foreground/70 outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Info className="size-3" aria-hidden />
        </TooltipTrigger>
        <TooltipContent>{DELIVERY[delivery]}</TooltipContent>
      </Tooltip>
    </span>
  );
}

const ROW_BUTTON = "h-7 rounded-[8px] px-3 text-xs";

/** The row's 28 px button: outlined, or solid for the one recommended source. */
export function SourceRowButton({
  primary = false,
  className,
  ...props
}: Omit<ComponentProps<typeof Button>, "variant" | "size"> & { primary?: boolean }) {
  return <Button size="sm" variant={primary ? "default" : "outline"} className={cn(ROW_BUTTON, className)} {...props} />;
}

export type SourceRadioState = "use" | "in-use" | "loading" | "failed";

/** The row's radio: a "Use" button until picked, then a plain status. */
export function SourceRadio({
  value,
  label,
  state,
  primary = false,
}: {
  value: string;
  label: string;
  state: SourceRadioState;
  primary?: boolean;
}) {
  return (
    <Radio.Root
      value={value}
      aria-label={label}
      className={cn(
        "flex h-7 shrink-0 cursor-pointer items-center gap-1.5 rounded-[8px] text-xs font-medium outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
        state === "use"
          ? cn(
              "border px-3",
              primary
                ? "border-transparent bg-primary text-primary-foreground hover:bg-primary/80"
                : "border-border bg-input/30 text-foreground hover:bg-input/50",
            )
          : state === "in-use"
            ? "text-sage"
            : "text-muted-foreground",
        state === "failed" && "text-destructive",
      )}
    >
      {state === "loading" ? (
        <>
          <Spinner className="size-3" aria-hidden />
          Loading…
        </>
      ) : state === "failed" ? (
        "Not loaded"
      ) : state === "in-use" ? (
        <>
          <svg viewBox="0 0 16 16" className="size-[15px]" aria-hidden focusable="false">
            <circle cx="8" cy="8" r="8" className="fill-sage" />
            <path d="m4.8 8.2 2.2 2.2 4.2-4.6" fill="none" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" className="stroke-sage-foreground" />
          </svg>
          In use
        </>
      ) : (
        "Use"
      )}
    </Radio.Root>
  );
}

/** A determinate download: 88 px bar and percent. Cancel sits in the row's last slot. */
export function DownloadProgress({ label, percent }: { label: string; percent: number }) {
  const value = Math.min(100, Math.max(0, Math.round(percent)));
  return (
    <span className="flex shrink-0 items-center gap-2">
      <span
        role="progressbar"
        aria-label={label}
        aria-valuenow={value}
        aria-valuemin={0}
        aria-valuemax={100}
        className="relative h-1 w-[88px] overflow-hidden rounded-full bg-border"
      >
        <span className="absolute inset-y-0 left-0 rounded-full bg-sage" style={{ width: `${value}%` }} />
      </span>
      <span className="w-9 text-right text-xs font-medium tabular-nums text-foreground">{value}%</span>
    </span>
  );
}

export function CancelDownloadButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <Button variant="ghost" size="icon-sm" className="size-7" aria-label={label} onClick={onClick}>
      <X className="size-3.5" />
    </Button>
  );
}
