import { useCallback, useId, useMemo, useRef, useState } from "react";
import { calendarWeeks } from "@/components/insights/stats";
import type { UsageDay } from "@/types/usage";

const MONTH_SHORT = new Intl.DateTimeFormat("en-US", { month: "short" });
const FULL_DAY = new Intl.DateTimeFormat("en-US", {
  weekday: "long",
  month: "long",
  day: "numeric",
  year: "numeric",
});

interface ActiveTooltip {
  key: string;
  label: string;
  x: number;
  y: number;
}

export function ActivityCalendar({ days }: { days: UsageDay[] }) {
  const tooltipId = useId();
  const gridContainerRef = useRef<HTMLDivElement | null>(null);
  const [tooltip, setTooltip] = useState<ActiveTooltip | null>(null);

  const { weeks, activeDays, cellLabels } = useMemo(() => {
    const computedWeeks = calendarWeeks(days, 43);
    let active = 0;
    const labels = new Map<string, string>();
    for (const week of computedWeeks) {
      for (const cell of week) {
        if (cell.active && !cell.future) active += 1;
        labels.set(cell.key, `${FULL_DAY.format(cell.date)} · ${cell.words.toLocaleString()} words`);
      }
    }
    return { weeks: computedWeeks, activeDays: active, cellLabels: labels };
  }, [days]);

  const showCellTooltip = useCallback(
    (target: EventTarget | null) => {
      if (!(target instanceof HTMLElement)) return;
      const cellEl = target.closest<HTMLElement>("[data-cell-key]");
      if (!cellEl) return;
      const key = cellEl.dataset.cellKey;
      if (!key) return;
      const label = cellLabels.get(key);
      if (!label) return;
      const container = gridContainerRef.current;
      if (!container) return;
      const containerRect = container.getBoundingClientRect();
      const cellRect = cellEl.getBoundingClientRect();
      const x = cellRect.left - containerRect.left + cellRect.width / 2;
      const y = cellRect.top - containerRect.top;
      setTooltip((prev) =>
        prev && prev.key === key && prev.x === x && prev.y === y ? prev : { key, label, x, y },
      );
    },
    [cellLabels],
  );

  const hideTooltip = useCallback(() => {
    setTooltip((prev) => (prev === null ? prev : null));
  }, []);

  return (
    <section
      data-pencil-name="Activity"
      className="rounded-[14px] ring-1 ring-inset ring-border bg-card px-5 pt-4 pb-[18px]"
    >
      <div data-pencil-name="Head" className="flex flex-wrap items-center justify-between gap-2">
        <div data-pencil-name="Title" className="flex items-center gap-2">
          <h2 className="text-sm font-semibold">Activity</h2>
          <span className="text-[12.5px] text-muted-foreground">{activeDays} active days</span>
          <span className="text-[12.5px] text-text-3">Last 10 months</span>
        </div>
        <div
          data-pencil-name="Legend"
          className="flex items-center gap-[3px] text-[11px] text-muted-foreground"
        >
          <span>Less</span>
          <span className="mx-1 flex gap-[3px]">
            {[0, 1, 2, 3, 4].map((level) => (
              <span
                key={level}
                className="size-2.5 rounded-[2.5px]"
                style={{ background: `var(--activity-${level})` }}
              />
            ))}
          </span>
          <span>More</span>
        </div>
      </div>
      <div className="mt-3 overflow-x-auto pb-0.5">
        <div className="min-w-[676px]">
          <div
            data-pencil-name="Months"
            className="ml-[34px] mb-3 flex h-[14px] gap-[3px] text-[11px] text-muted-foreground"
          >
            {weeks.map((week, i) => {
              const month = week[0].date.getMonth();
              return (
                <div key={week[0].key} className="w-3 shrink-0">
                  {i === 0 || month !== weeks[i - 1][0].date.getMonth()
                    ? MONTH_SHORT.format(week[0].date)
                    : ""}
                </div>
              );
            })}
          </div>
          <div data-pencil-name="Body" className="flex gap-2">
            <div
              data-pencil-name="Days"
              aria-hidden
              className="flex w-[26px] shrink-0 flex-col gap-[3px] text-[10px] leading-3 text-muted-foreground"
            >
              {["Mon", "", "Wed", "", "Fri", "", ""].map((label, i) => (
                <span key={i} className="h-3">
                  {label}
                </span>
              ))}
            </div>
            <div ref={gridContainerRef} className="relative">
              <div
                role="img"
                aria-label={`Activity over 43 weeks, Monday to Sunday: ${activeDays} active days. Today is outlined.`}
                className="flex gap-[3px]"
                onMouseOver={(event) => showCellTooltip(event.target)}
                onMouseLeave={hideTooltip}
                onFocus={(event) => showCellTooltip(event.target)}
                onBlur={(event) => {
                  if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                    hideTooltip();
                  }
                }}
              >
                {weeks.map((week) => (
                  <div data-pencil-name="W" key={week[0].key} className="flex flex-col gap-[3px]">
                    {week.map((cell) => {
                      const label = cellLabels.get(cell.key);
                      const isActive = tooltip?.key === cell.key;
                      return (
                        <div
                          key={cell.key}
                          data-pencil-name="d"
                          data-cell-key={cell.key}
                          tabIndex={cell.future ? undefined : 0}
                          aria-label={cell.future ? undefined : label}
                          aria-describedby={isActive ? tooltipId : undefined}
                          className="size-3 rounded-[3px] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                          style={{
                            background: cell.future
                              ? "transparent"
                              : `var(--activity-${cell.level})`,
                            outline: cell.today ? "1px solid var(--foreground)" : undefined,
                            outlineOffset: -0.5,
                          }}
                        />
                      );
                    })}
                  </div>
                ))}
              </div>
              {tooltip && (
                <div
                  id={tooltipId}
                  role="tooltip"
                  className="pointer-events-none absolute z-50 whitespace-nowrap rounded-md bg-foreground px-3 py-1.5 text-xs text-background shadow-md"
                  style={{
                    left: tooltip.x,
                    top: tooltip.y - 6,
                    transform: "translate(-50%, -100%)",
                  }}
                >
                  {tooltip.label}
                </div>
              )}
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
