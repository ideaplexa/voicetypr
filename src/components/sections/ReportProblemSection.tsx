import { useCallback, useEffect, useRef, useState } from "react";
import { AlertCircle, CircleCheck, Check, Compass, Copy, Mail, Sparkles, Wrench } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { FieldError } from "@/components/ui/field";
import { getVersion } from "@tauri-apps/api/app";
import { WhatsNewDialog } from "@/components/WhatsNewDialog";
import { ModelCreditsDialog } from "@/components/ModelCreditsDialog";
import type { SettingsPane } from "@/components/navigation";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import {
  ChoiceLink,
  PageHeader,
  SettingsCard,
  SettingsPage,
} from "@/components/settings/settings-ui";
import {
  buildReportBody,
  gatherManualReportData,
  submitManualReport,
  type ManualReportData,
} from "@/utils/crashReport";
import { useSettings } from "@/contexts/SettingsContext";
import { useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { useModelManagementContext } from "@/contexts/ModelManagementContext";
import { getModelDisplayName } from "@/lib/model-display";
import { openExternalLink } from "@/components/sections/accountLicenseUtils";
import { createLogger } from "@/lib/logger";
import { REPORT_EMAIL_MAX_LENGTH, reportEmailError } from "@/lib/reportEmail";

const log = createLogger("report-problem");
const SUPPORT_EMAIL = "support@voicetypr.com";

export function ReportProblemSection({
  onNavigateSettingsPane,
  onOpenCapabilities,
  onOpenTranscription,
  formOnly = false,
  initialMessage = "",
}: {
  onNavigateSettingsPane?: (pane: SettingsPane) => void;
  onOpenCapabilities?: () => void;
  onOpenTranscription?: () => void;
  /** Only the report form, for a dialog that supplies its own title. */
  formOnly?: boolean;
  /** What the description starts with, such as the setup step that failed. */
  initialMessage?: string;
}) {
  const [version, setVersion] = useState<string | null>(null);
  const [announcementOpen, setAnnouncementOpen] = useState(false);
  const [creditsOpen, setCreditsOpen] = useState(false);
  const [sent, setSent] = useState(false);
  const [reportId, setReportId] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    void getVersion()
      .then((value) => {
        if (active) setVersion(value);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, []);
  const [email, setEmail] = useState("");
  const [emailError, setEmailError] = useState("");
  const [message, setMessage] = useState(initialMessage);
  const [messageError, setMessageError] = useState("");
  const [submitError, setSubmitError] = useState("");
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [copied, setCopied] = useState(false);
  const [fallbackReportData, setFallbackReportData] = useState<ManualReportData | null>(null);
  const { settings } = useSettings();
  const { policy } = useEnterprisePolicy();
  const localOnly = policy.local_only;
  const { models } = useModelManagementContext();
  const currentModelLabel = getModelDisplayName(settings?.current_model, models);
  const actionIdRef = useRef(0);
  const copiedTimerRef = useRef<number | null>(null);

  const clearCopyTimer = useCallback(() => {
    if (copiedTimerRef.current) {
      window.clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    return () => {
      actionIdRef.current += 1;
      clearCopyTimer();
    };
  }, [clearCopyTimer]);

  const resetSubmitFallback = useCallback(() => {
    setSubmitError("");
    setFallbackReportData(null);
    setCopied(false);
    clearCopyTimer();
  }, [clearCopyTimer]);

  const handleSubmitReport = async () => {
    const trimmedEmail = email.trim();
    const trimmedMessage = message.trim();
    const invalidEmail = reportEmailError(trimmedEmail);
    let isValid = !invalidEmail;
    setEmailError(invalidEmail);

    if (!trimmedMessage) {
      setMessageError("Please describe the issue you are experiencing.");
      isValid = false;
    } else {
      setMessageError("");
    }

    if (!isValid || localOnly) return;

    resetSubmitFallback();
    setSent(false);
    setReportId(null);
    const actionId = actionIdRef.current + 1;
    actionIdRef.current = actionId;
    setIsSubmitting(true);

    try {
      let data: ManualReportData;
      try {
        data = await gatherManualReportData(
          undefined,
          trimmedEmail,
          trimmedMessage,
          currentModelLabel,
        );
      } catch (error) {
        if (actionId === actionIdRef.current) {
          log.error("Failed to gather report data:", error);
          toast.error("Failed to gather report data");
        }
        return;
      }

      if (actionId !== actionIdRef.current) return;

      setReportId(data.reportId);
      setFallbackReportData(data);
      const result = await submitManualReport(data);
      if (actionId !== actionIdRef.current) return;

      if (result.success) {
        setSent(true);
        setFallbackReportData(null);
        setEmail("");
        setMessage("");
        toast.success("Report submitted. Thank you.");
        return;
      }

      const errorMessage =
        result.message || "Failed to submit report. You can copy the report and send it manually.";
      setSubmitError(errorMessage);
      setFallbackReportData(data);
      toast.error(errorMessage);
    } finally {
      setIsSubmitting(false);
    }
  };

  const handleCopyId = async () => {
    if (!reportId) return;
    try {
      await navigator.clipboard.writeText(reportId);
      toast.success("Report ID copied");
    } catch {
      toast.error("Failed to copy report ID");
    }
  };

  const handleCopyReport = async () => {
    if (!fallbackReportData && !localOnly) return;
    const actionId = actionIdRef.current;

    try {
      // Local-only never sends, so the report is prepared when it is copied.
      const data = localOnly
        ? await gatherManualReportData(undefined, undefined, message.trim(), currentModelLabel)
        : fallbackReportData;
      if (!data) return;
      await navigator.clipboard.writeText(buildReportBody(data));
      if (actionId !== actionIdRef.current) return;
      setCopied(true);
      toast.success("Report copied to clipboard");
      clearCopyTimer();
      copiedTimerRef.current = window.setTimeout(() => {
        setCopied(false);
        copiedTimerRef.current = null;
      }, 2000);
    } catch (error) {
      if (actionId !== actionIdRef.current) return;
      log.error("Failed to copy report:", error);
      toast.error("Failed to copy report");
    }
  };

  const form = (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        void handleSubmitReport();
      }}
      noValidate
    >
      <label htmlFor="report-email" className="-mb-1.5 text-[12.5px] font-medium text-foreground">
        Email address
      </label>
      <Input
        id="report-email"
        name="email"
        type="email"
        autoComplete="email"
        placeholder="So we can reply"
        value={email}
        onChange={(event) => {
          setEmail(event.target.value);
          if (emailError) setEmailError("");
          if (submitError) resetSubmitFallback();
        }}
        maxLength={REPORT_EMAIL_MAX_LENGTH}
        required
        disabled={isSubmitting}
        aria-invalid={Boolean(emailError)}
        aria-describedby={emailError ? "report-email-error" : undefined}
        className="h-10 rounded-[10px] border-0 bg-background px-3 text-[13px] leading-[normal] text-foreground shadow-none ring-1 ring-inset ring-border aria-invalid:ring-1 aria-invalid:ring-destructive dark:aria-invalid:ring-destructive placeholder:text-muted-foreground md:text-[13px]"
      />
      {emailError ? (
        <FieldError id="report-email-error">
          {emailError}
        </FieldError>
      ) : null}
      <label htmlFor="report-message" className="-mb-1.5 text-[12.5px] font-medium text-foreground">
        What were you doing, and what went wrong?
      </label>
      <Textarea
        id="report-message"
        name="message"
        placeholder="For example: I pressed my shortcut and nothing was pasted"
        value={message}
        onChange={(event) => {
          setMessage(event.target.value);
          if (messageError) setMessageError("");
          if (submitError) resetSubmitFallback();
        }}
        maxLength={5000}
        required
        disabled={isSubmitting}
        aria-invalid={Boolean(messageError)}
        aria-describedby={messageError ? "report-message-error" : "report-diagnostics-note"}
        className="h-24 min-h-24 resize-none rounded-[10px] border-0 bg-background p-3 text-[13px] leading-[normal] text-foreground shadow-none ring-1 ring-inset ring-border aria-invalid:ring-1 aria-invalid:ring-destructive dark:aria-invalid:ring-destructive placeholder:text-muted-foreground md:text-[13px]"
      />
      {messageError ? (
        <FieldError id="report-message-error">
          {messageError}
        </FieldError>
      ) : null}
      <p
        id="report-diagnostics-note"
        className="min-h-5 text-[12.5px] leading-[normal] text-muted-foreground"
      >
        We include your app version, model, system details, a device ID and recent logs with private
        details removed. Never audio or transcripts.
      </p>
      {localOnly ? (
        <p role="status" className="text-[12.5px] text-foreground">
          Sending reports is off in Local-only. You can still copy diagnostics.
        </p>
      ) : null}
      {submitError ? (
        <Alert variant="destructive">
          <AlertCircle />
          <AlertTitle>Report not sent</AlertTitle>
          <AlertDescription className="text-muted-foreground">
            {submitError} Copy the prepared report and email it to {SUPPORT_EMAIL}.
          </AlertDescription>
        </Alert>
      ) : null}
      <div className="flex items-center justify-between gap-3">
        <div
          role="status"
          className="flex items-center gap-2 text-[12.5px] leading-[normal] text-muted-foreground"
        >
          {reportId ? (
            <>
              {sent ? <CircleCheck className="size-[15px] text-sage" /> : null}
              {sent ? "Report sent · ID " : "Report ID "}
              <span className="font-mono">{reportId}</span>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label="Copy report ID"
                onClick={() => void handleCopyId()}
              >
                <Copy className="size-3.5" />
              </Button>
            </>
          ) : null}
        </div>
        <div className="flex items-center gap-2">
          {submitError ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void openExternalLink(`mailto:${SUPPORT_EMAIL}`)}
              className="text-muted-foreground"
            >
              <Mail />
              Email support
            </Button>
          ) : null}
          {fallbackReportData || localOnly ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void handleCopyReport()}
              disabled={isSubmitting}
              className="text-muted-foreground"
            >
              {copied ? <Check /> : <Copy />}
              {copied ? "Copied" : localOnly ? "Copy diagnostics" : "Copy report"}
            </Button>
          ) : null}
          <Button
            type="submit"
            disabled={isSubmitting || localOnly}
            aria-busy={isSubmitting}
            className="h-auto rounded-[10px] bg-primary px-4 py-[9px] text-sm font-medium leading-[normal] text-background"
          >
            {isSubmitting ? "Submitting..." : "Send report"}
          </Button>
        </div>
      </div>
    </form>
  );

  if (formOnly) return form;

  return (
    <SettingsPage className="gap-[18px]">
      <PageHeader
        title="Help & feedback"
        description="Get unstuck fast, or tell us what broke."
        className="[&_h1]:leading-[normal] [&_h1]:tracking-[-0.4px] [&_p]:text-[13.5px] [&_p]:leading-[normal]"
      />
      <div className="grid grid-cols-1 items-start gap-3 sm:grid-cols-2">
        {onOpenCapabilities ? (
          <ChoiceLink
            label="What Voicetypr can do"
            description="Every feature, what it needs and where it lives."
            icon={Compass}
            action="Open"
            onClick={onOpenCapabilities}
          />
        ) : null}
        {onNavigateSettingsPane ? (
          <ChoiceLink
            label="Troubleshooting"
            description="Permissions, quick fixes and reset."
            icon={Wrench}
            action="Open"
            onClick={() => onNavigateSettingsPane("advanced")}
          />
        ) : null}
        <ChoiceLink
          label="What's new"
          description={
            version
              ? `See what changed in ${version}.`
              : "See what changed in your installed version."
          }
          icon={Sparkles}
          action="Read"
          disabled={!version}
          onClick={() => setAnnouncementOpen(true)}
        />
      </div>
      <SettingsCard
        title="Report a problem"
        description="Tell us what happened. We never see your audio or transcripts."
        className="border-0 p-[18px] ring-1 ring-inset ring-border [&_h2]:text-sm [&_h2]:leading-[normal] [&>div:first-child_p]:mt-[3px] [&>div:first-child_p]:text-[12.5px] [&>div:first-child_p]:leading-[normal] [&>div+div]:mt-3"
      >
        {form}
      </SettingsCard>
      <Button
        variant="link"
        size="sm"
        className="h-auto w-fit p-0 text-[13px] text-muted-foreground hover:text-foreground"
        onClick={() => setCreditsOpen(true)}
      >
        Speech model credits
      </Button>
      <ModelCreditsDialog open={creditsOpen} onClose={() => setCreditsOpen(false)} />
      <WhatsNewDialog
        version={announcementOpen ? version : null}
        actions={
          onOpenTranscription && onOpenCapabilities && onNavigateSettingsPane
            ? { onOpenTranscription, onOpenCapabilities, onOpenCommandLine: () => onNavigateSettingsPane("agent") }
            : undefined
        }
        onClose={() => setAnnouncementOpen(false)}
      />
    </SettingsPage>
  );
}
