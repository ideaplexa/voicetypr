import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { MODEL_CREDITS, MODEL_CREDITS_CHANGES } from "@/lib/modelCredits";

async function openCreditLink(url: string) {
  try {
    await invoke("plugin:opener|open_url", { url, with: null });
  } catch {
    toast.error("Couldn't open that page. Please try again.");
  }
}

function CreditLink({ href, label, children }: { href: string; label: string; children: string }) {
  return (
    <a
      href={href}
      aria-label={label}
      className="underline decoration-muted-foreground underline-offset-[3px] hover:text-foreground"
      onClick={(event) => {
        event.preventDefault();
        void openCreditLink(href);
      }}
    >
      {children}
    </a>
  );
}

export function ModelCreditsDialog({ open, onClose }: { open: boolean; onClose(): void }) {
  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) onClose(); }}>
      <DialogContent className="flex max-h-[85dvh] min-w-0 flex-col sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>Speech model credits</DialogTitle>
          <DialogDescription>The people who made the speech models you can download.</DialogDescription>
        </DialogHeader>
        <ul className="flex min-h-0 flex-col gap-3 overflow-y-auto text-sm leading-relaxed">
          {MODEL_CREDITS.map((credit) => (
            <li key={credit.models} className="flex items-start gap-3">
              <ProviderBrandIcon providerId={credit.brand} />
              <div className="min-w-0">
              <span className="font-medium text-foreground">{credit.models}</span>
              <span className="text-muted-foreground">
                {" "}by {credit.maker}.{" "}
                <CreditLink href={credit.sourceUrl} label={`${credit.models} source`}>Source</CreditLink>
                {" · "}
                <CreditLink href={credit.licenceUrl} label={`${credit.models} license, ${credit.licence}`}>
                  {credit.licence}
                </CreditLink>
              </span>
              </div>
            </li>
          ))}
        </ul>
        <p className="text-sm leading-relaxed text-muted-foreground">{MODEL_CREDITS_CHANGES}</p>
        <DialogFooter>
          <Button onClick={onClose}>Done</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
