import { ChevronDown } from "lucide-react";
import type { ReactNode } from "react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { cn } from "@/lib/utils";

/** One quiet disclosure row used for Polish's advanced and offline tools. */
export function PolishDisclosure({
  title,
  subtitle,
  children,
  keepMounted = false,
  className,
}: {
  title: string;
  subtitle: string;
  children: ReactNode;
  keepMounted?: boolean;
  className?: string;
}) {
  return (
    <Collapsible className={cn("border-t border-border first:border-t-0", className)}>
      <CollapsibleTrigger className="group flex w-full items-center gap-3 px-4 py-3 text-left outline-none transition-colors hover:bg-muted/40 focus-visible:bg-muted/50 sm:px-5">
        <span className="min-w-0 flex-1">
          <span className="block text-[13.5px] font-medium text-foreground">{title}</span>
          <span className="mt-0.5 block truncate text-xs text-muted-foreground">{subtitle}</span>
        </span>
        <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[panel-open]:rotate-180" aria-hidden />
      </CollapsibleTrigger>
      <CollapsibleContent keepMounted={keepMounted} className="border-t border-border/70 px-4 pb-4 sm:px-5">
        {children}
      </CollapsibleContent>
    </Collapsible>
  );
}
