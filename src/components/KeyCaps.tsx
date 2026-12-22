export function KeyCaps({
  caps,
  size = "sm",
}: {
  caps: string[];
  size?: "lg" | "sm" | "onboarding";
}) {
  if (caps.length === 0) return <span className="text-warn">your recording shortcut</span>;
  return (
    <span
      aria-label={caps.join(" + ")}
      className="inline-flex flex-wrap items-center gap-[7px] align-middle"
    >
      {caps.map((cap, index) => (
        <kbd
          key={`${cap}-${index}`}
          className={
            size === "onboarding"
              ? "inline-flex items-center rounded-[7px] border border-border bg-card px-[10px] py-[5px] font-sans text-[15px] font-semibold leading-[normal] text-foreground"
              : size === "lg"
                ? "inline-flex h-11 min-w-11 items-center justify-center rounded-[12px] border border-border bg-gradient-to-b from-card to-secondary px-3.5 font-sans text-[19px] leading-[normal] font-semibold text-foreground shadow-[0_3px_0_var(--border),0_7px_12px_-6px_rgb(0_0_0/0.22)] dark:shadow-[0_3px_0_rgb(0_0_0/0.3),0_8px_16px_-8px_rgb(0_0_0/0.55)]"
                : "inline-flex min-h-9 items-center rounded-[9px] border border-border bg-secondary px-2.5 font-sans text-xs font-semibold text-foreground"
          }
        >
          {cap}
        </kbd>
      ))}
    </span>
  );
}
