import { useEffect, useId, useRef, useState } from "react";
import { AlertCircle, Check, ChevronDown, Copy } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Spinner } from "@/components/ui/spinner";
import { Textarea } from "@/components/ui/textarea";
import { createLogger } from "@/lib/logger";
import { getModelDisplayName } from "@/lib/model-display";
import { REPORT_EMAIL_MAX_LENGTH, reportEmailError } from "@/lib/reportEmail";
import { CrashReportData, gatherCrashReportData, submitCrashReport } from "@/utils/crashReport";

const log = createLogger("crash-report");

const COPY_LABELS = { idle: "Copy details", copied: "Copied", failed: "Couldn't copy" } as const;

interface CrashReportDialogProps {
  error: Error;
  componentStack?: string;
  currentModel?: string | null;
  isOpen: boolean;
  onClose: () => void;
}

function buildCopyDetails(data: CrashReportData): string {
  const parts = [
    ...(data.message ? [`What happened: ${data.message}`, ""] : []),
    `Error: ${data.errorMessage}`,
    `Stack: ${data.errorStack || "N/A"}`,
    `App Version: ${data.appVersion}`,
    `Platform: ${data.platform} ${data.osVersion}`,
    `Architecture: ${data.architecture}`,
    `Model: ${getModelDisplayName(data.currentModel) || "None"}`,
    `Timestamp: ${data.timestamp}`,
  ];

  if (!data.systemSpecs && data.systemSpecsError) {
    parts.push("", `System Specs: unavailable (${data.systemSpecsError})`);
  }

  if (data.logContent) {
    parts.push("", "Latest App Log:", data.logContent);
  } else if (data.logStatusNote) {
    parts.push("", `Latest App Log: ${data.logStatusNote}`);
  }

  if (data.debugRingContent) {
    parts.push("", "Debug Ring (most recent, in-memory):", data.debugRingContent);
  }

  return parts.join("\n");
}

// Outcomes are shown inside the dialog, never as toasts: the app's toaster sits
// inside the tree that crashed, so a toast would not be rendered.
export function CrashReportDialog({
  error,
  componentStack,
  currentModel,
  isOpen,
  onClose,
}: CrashReportDialogProps) {
  const [crashData, setCrashData] = useState<CrashReportData | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState("");
  const [sentTo, setSentTo] = useState("");
  const [email, setEmail] = useState("");
  const [emailError, setEmailError] = useState("");
  const [message, setMessage] = useState("");
  const [copyState, setCopyState] = useState<keyof typeof COPY_LABELS>("idle");
  const emailId = useId();
  const messageId = useId();
  const emailRef = useRef<HTMLInputElement>(null);
  const actionIdRef = useRef(0);

  const resetSessionState = () => {
    setCrashData(null);
    setIsLoading(true);
    setIsSubmitting(false);
    setSubmitError("");
    setSentTo("");
    setEmailError("");
    setCopyState("idle");
  };

  // A report already on its way can't be recalled, so stay open to show whether it arrived.
  const handleClose = () => {
    if (!isSubmitting) onClose();
  };

  // Track the current crash session; when it changes (dialog reopened or a
  // different error payload), reset per-session state during render rather
  // than adjusting state from inside an effect.
  const [prevSession, setPrevSession] = useState({
    isOpen,
    error,
    componentStack,
    currentModel,
  });
  if (
    isOpen !== prevSession.isOpen ||
    error !== prevSession.error ||
    componentStack !== prevSession.componentStack ||
    currentModel !== prevSession.currentModel
  ) {
    setPrevSession({ isOpen, error, componentStack, currentModel });
    resetSessionState();
  }

  useEffect(() => {
    if (copyState === "idle") return;
    const timer = setTimeout(() => setCopyState("idle"), 2000);
    return () => clearTimeout(timer);
  }, [copyState]);

  useEffect(() => {
    // Stale gather/submit completions must never update a newer session.
    const actionId = actionIdRef.current + 1;
    actionIdRef.current = actionId;
    if (!isOpen || !error) return;

    gatherCrashReportData(error, componentStack, currentModel)
      .then((data) => {
        if (actionId === actionIdRef.current) setCrashData(data);
      })
      .catch((err) => {
        if (actionId === actionIdRef.current) log.error(err);
      })
      .finally(() => {
        if (actionId === actionIdRef.current) setIsLoading(false);
      });
  }, [isOpen, error, componentStack, currentModel]);

  const handleSubmitReport = async () => {
    if (!crashData || isSubmitting) return;

    const trimmedEmail = email.trim();
    const invalidEmail = reportEmailError(trimmedEmail);
    setEmailError(invalidEmail);
    if (invalidEmail) {
      emailRef.current?.focus();
      return;
    }

    setSubmitError("");
    setCopyState("idle");
    const actionId = actionIdRef.current + 1;
    actionIdRef.current = actionId;
    setIsSubmitting(true);
    try {
      const result = await submitCrashReport({
        ...crashData,
        email: trimmedEmail,
        message: message.trim(),
      });
      if (actionId !== actionIdRef.current) return;
      if (result.success) setSentTo(trimmedEmail);
      else setSubmitError(result.message || "Something went wrong while sending the report.");
    } finally {
      if (actionId === actionIdRef.current) setIsSubmitting(false);
    }
  };

  const handleCopyDetails = async () => {
    if (!crashData) return;
    try {
      await navigator.clipboard.writeText(
        buildCopyDetails({ ...crashData, message: message.trim() }),
      );
      setCopyState("copied");
    } catch (err) {
      log.error("Failed to copy:", err);
      setCopyState("failed");
    }
  };

  return (
    <Dialog open={isOpen} onOpenChange={(open) => !open && handleClose()}>
      <DialogContent
        initialFocus={emailRef}
        showCloseButton={false}
        className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-[440px]"
      >
        {sentTo ? (
          <>
            <DialogHeader role="status">
              <DialogTitle>Report sent</DialogTitle>
              <DialogDescription className="break-words">
                Thank you. If we need to reply, we'll write to {sentTo}.
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button type="button" autoFocus onClick={handleClose}>
                Done
              </Button>
            </DialogFooter>
          </>
        ) : (
          <form
            noValidate
            className="flex min-w-0 flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault();
              void handleSubmitReport();
            }}
          >
            <DialogHeader>
              <DialogTitle>Report this error</DialogTitle>
              <DialogDescription>
                Send us the error details so we can fix it and reply to you.
              </DialogDescription>
            </DialogHeader>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor={emailId}>Your email</Label>
              <Input
                ref={emailRef}
                id={emailId}
                type="email"
                autoComplete="email"
                placeholder="you@example.com"
                value={email}
                onChange={(event) => {
                  setEmail(event.target.value);
                  if (emailError) setEmailError("");
                }}
                maxLength={REPORT_EMAIL_MAX_LENGTH}
                required
                disabled={isSubmitting}
                aria-invalid={emailError ? true : undefined}
                aria-describedby={emailError ? `${emailId}-error` : undefined}
              />
              {emailError ? (
                <p id={`${emailId}-error`} role="alert" className="text-xs text-destructive">
                  {emailError}
                </p>
              ) : null}
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor={messageId}>
                What were you doing when this happened?
                <span className="font-normal text-muted-foreground">Optional</span>
              </Label>
              <Textarea
                id={messageId}
                placeholder="For example, I opened History and clicked a recording"
                value={message}
                onChange={(event) => setMessage(event.target.value)}
                maxLength={5000}
                disabled={isSubmitting}
                className="h-24 min-h-24 resize-none"
              />
            </div>

            <div className="flex min-w-0 flex-col gap-2 text-xs text-muted-foreground">
              <p>
                Includes the error, app version, current model, system details, device ID and recent
                redacted logs. No audio or transcripts.
              </p>
              {crashData ? (
                <Collapsible>
                  <CollapsibleTrigger
                    type="button"
                    className="group flex items-center gap-1 font-medium hover:text-foreground"
                  >
                    Error details
                    <ChevronDown className="size-3.5 transition-transform group-data-panel-open:rotate-180" />
                  </CollapsibleTrigger>
                  <CollapsibleContent>
                    <ScrollArea className="mt-2 h-36 rounded-lg bg-muted/50">
                      <pre className="p-3 font-mono whitespace-pre-wrap break-all">
                        {[
                          // WebKit stacks omit the message; Chromium stacks start with it.
                          crashData.errorStack?.includes(crashData.errorMessage)
                            ? null
                            : crashData.errorMessage,
                          `Voicetypr ${crashData.appVersion} · ${crashData.platform} ${crashData.osVersion}`,
                          crashData.errorStack,
                        ]
                          .filter(Boolean)
                          .join("\n\n")}
                      </pre>
                    </ScrollArea>
                  </CollapsibleContent>
                </Collapsible>
              ) : null}
            </div>

            {submitError || (!isLoading && !crashData) ? (
              <Alert variant="destructive">
                <AlertCircle />
                <AlertTitle>{submitError ? "Report not sent" : "Report not ready"}</AlertTitle>
                <AlertDescription className="text-muted-foreground">
                  {submitError ||
                    "We couldn't collect the error details. Close this and try again."}
                </AlertDescription>
              </Alert>
            ) : null}

            <DialogFooter>
              {submitError ? (
                <Button
                  type="button"
                  variant="ghost"
                  className="sm:mr-auto"
                  onClick={() => void handleCopyDetails()}
                  disabled={isSubmitting}
                >
                  {copyState === "copied" ? <Check /> : <Copy />}
                  {COPY_LABELS[copyState]}
                </Button>
              ) : null}
              <Button type="button" variant="outline" onClick={handleClose} disabled={isSubmitting}>
                Cancel
              </Button>
              <Button type="submit" disabled={!crashData || isSubmitting} aria-busy={isSubmitting}>
                {isSubmitting ? <Spinner /> : null}
                {isSubmitting ? "Sending…" : submitError ? "Send again" : "Send report"}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
