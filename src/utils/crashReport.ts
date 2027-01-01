import { getVersion } from "@tauri-apps/api/app";
import { platform, version as osVersion, arch } from "@tauri-apps/plugin-os";
import { invoke } from "@tauri-apps/api/core";
import { getModelDisplayName } from "@/lib/model-display";
import { getTrayStatus, type TrayStatus } from "@/lib/tray";
import { createLogger } from "@/lib/logger";
import type { EnterprisePolicySummary } from "@/types";

const log = createLogger("crash-report");

const SUPPORT_ID_DOMAIN = "voicetypr-support-id-v1:";
const SUPPORT_ID_UNAVAILABLE = "unavailable";

/**
 * Derives a domain-separated support identifier from the raw device hash so
 * bug/crash reports never transmit or copy the raw `device_hash` verbatim.
 * Returns `"unavailable"` if `crypto.subtle` or the raw ID is unavailable.
 */
export async function deriveSupportDeviceId(rawDeviceId: string): Promise<string> {
  const trimmed = rawDeviceId.trim();
  if (!trimmed || trimmed === "Unknown" || trimmed === SUPPORT_ID_UNAVAILABLE) {
    return SUPPORT_ID_UNAVAILABLE;
  }
  if (typeof crypto === "undefined" || !crypto.subtle?.digest) {
    return SUPPORT_ID_UNAVAILABLE;
  }
  try {
    const encoded = new TextEncoder().encode(`${SUPPORT_ID_DOMAIN}${trimmed}`);
    const digest = await crypto.subtle.digest("SHA-256", encoded);
    return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join(
      "",
    );
  } catch {
    return SUPPORT_ID_UNAVAILABLE;
  }
}

async function getSupportDeviceId(): Promise<string> {
  const rawDeviceId = await invoke<string>("get_device_id").catch(() => "");
  return deriveSupportDeviceId(rawDeviceId);
}

export interface SystemSpecs {
  osName: string;
  osVersion: string;
  kernelVersion: string;
  arch: string;
  cpuBrand: string;
  cpuCores: number;
  totalMemoryMb: number;
  gpus: string[];
}

export type SystemSpecsResult = { specs: SystemSpecs } | { error: string };

// Collects full system specs. NEVER silently drops the failure (plan 044):
// a missing System section in a report must mean "specs exist", not
// "collection broke and nobody noticed" — failures surface in the report
// body and the submitted payload instead.
export async function getSystemSpecs(): Promise<SystemSpecsResult> {
  try {
    return { specs: await invoke<SystemSpecs>("get_system_specs") };
  } catch (error) {
    const raw = error instanceof Error ? error.message : String(error);
    log.error("Failed to collect system specs:", error);
    // Single-line, pipe-free so BOTH the report body table and the raw JSON
    // payload carry a bounded diagnostic; the payload path has no sanitizer.
    const message = raw
      .replace(/[|\r\n]+/g, " ")
      .replace(/\s+/g, " ")
      .trim()
      .slice(0, 300);
    return { error: message };
  }
}

export interface CrashReportData {
  email?: string;
  message?: string;
  errorMessage: string;
  errorStack?: string;
  componentStack?: string;
  appVersion: string;
  platform: string;
  osVersion: string;
  architecture: string;
  currentModel: string | null;
  deviceId: string;
  timestamp: string;
  logFileName: string | null;
  logContent: string;
  logTruncated: boolean;
  logStatusNote: string;
  debugRingContent: string;
  systemSpecsError?: string;
  systemSpecs?: SystemSpecs;
  trayStatus?: TrayStatus;
}

export async function gatherCrashReportData(
  error: Error,
  componentStack?: string,
  currentModel?: string | null,
): Promise<CrashReportData> {
  // Get async values
  const [appVer, deviceId, logAttachment, systemSpecsResult, trayStatus] = await Promise.all([
    getVersion().catch(() => "Unknown"),
    getSupportDeviceId(),
    getLatestLogAttachment(),
    getSystemSpecs(),
    getTrayStatus().catch(() => undefined),
  ]);
  const systemSpecs = "specs" in systemSpecsResult ? systemSpecsResult.specs : undefined;
  const systemSpecsError = "error" in systemSpecsResult ? systemSpecsResult.error : undefined;

  // Get sync values from OS plugin (these are not promises)
  let os = "Unknown";
  let osVer = "Unknown";
  let architecture = "Unknown";

  try {
    os = platform();
    osVer = osVersion();
    architecture = arch();
  } catch (e) {
    log.error("Failed to get OS info:", e);
  }

  return {
    errorMessage: error.message || "Unknown error",
    errorStack: error.stack,
    componentStack: componentStack,
    appVersion: appVer,
    platform: os,
    osVersion: osVer,
    architecture,
    currentModel: currentModel || null,
    deviceId,
    timestamp: new Date().toISOString(),
    logFileName: logAttachment.fileName,
    logContent: logAttachment.redactedContent,
    logTruncated: logAttachment.truncated,
    logStatusNote: logAttachment.statusNote,
    debugRingContent: logAttachment.debugRing,
    systemSpecs,
    systemSpecsError,
    trayStatus,
  };
}

const REPORT_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const MANUAL_MESSAGE_LIMIT = 10_000;

export function generateReportId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(5));
  return `VT-${Array.from(bytes, (byte) => REPORT_ALPHABET[byte & 31]).join("")}`;
}

export interface ReportDiagnostics {
  app_version: string;
  os: string;
  arch: string;
  install_id: string | null;
  dictation_ids: string[];
  engine: string;
  pill_mode: string;
}
const UUID_V4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export function formatDiagnostics(data: ReportDiagnostics): string {
  const choice = (value: string, allowed: readonly string[]) => allowed.includes(value) ? value : "unknown";
  const version = /^\d+\.\d+\.\d+(?:-(?:beta|rc|alpha|dev)(?:\.\d+(?:\.\d+)*)?)?$/i.test(data.app_version) ? data.app_version : "unknown";
  return [
    "Diagnostics",
    `App version: ${version}`,
    `OS: ${choice(data.os, ["macos", "windows", "linux"])}`,
    `Arch: ${choice(data.arch, ["aarch64", "x86_64", "arm", "x86"])}`,
    ...(data.install_id && UUID_V4.test(data.install_id) ? [`Anonymous install ID: ${data.install_id}`] : []),
    `Dictation IDs: ${data.dictation_ids.filter(id => UUID_V4.test(id)).slice(-5).join(", ") || "none"}`,
    `Engine: ${choice(data.engine, ["whisper", "parakeet", "cloud", "remote", "none", "Whisper", "Whisper Tiny", "Whisper Base", "Whisper Small", "Whisper Medium", "Whisper Large", "Whisper Turbo", "Parakeet", "Parakeet V2", "Parakeet Unified", "Parakeet Ultra", "Cohere Nano", "Cohere Full", "Nemotron", "Network", "Soniox", "Deepgram", "OpenAI", "Groq", "Cohere", "Gemini", "Meta Muse", "AssemblyAI"])}`,
    `Pill mode: ${choice(data.pill_mode, ["always", "when_recording", "never"])}`,
  ].join("\n");
}
export function formatManualReportMessage(reportId: string, message: string, diagnostics?: ReportDiagnostics): string {
  const prefix = `Report ID: ${reportId}\n\n`;
  const suffix = diagnostics ? `\n\n${formatDiagnostics(diagnostics)}` : "";
  return prefix + message.slice(0, Math.max(0, MANUAL_MESSAGE_LIMIT - prefix.length - suffix.length)) + suffix;
}

export interface ManualReportData {
  diagnostics?: ReportDiagnostics;
  reportId: string;
  name?: string;
  email?: string;
  message: string;
  appVersion: string;
  platform: string;
  osVersion: string;
  architecture: string;
  currentModel: string | null;
  deviceId: string;
  timestamp: string;
  logFileName: string | null;
  logContent: string;
  logTruncated: boolean;
  logStatusNote: string;
  debugRingContent: string;
  systemSpecsError?: string;
  systemSpecs?: SystemSpecs;
  trayStatus?: TrayStatus;
}

interface LatestLogAttachment {
  fileName: string | null;
  redactedContent: string;
  truncated: boolean;
  statusNote: string;
  debugRing: string;
}

async function getLatestLogAttachment(): Promise<LatestLogAttachment> {
  return invoke<LatestLogAttachment>("get_latest_log_for_bug_report").catch(() => ({
    fileName: null,
    redactedContent: "",
    truncated: false,
    statusNote: "Failed to retrieve log.",
    debugRing: "",
  }));
}

export async function gatherManualReportData(
  name: string | undefined,
  email: string | undefined,
  message: string,
  currentModel?: string | null,
): Promise<ManualReportData> {
  const reportId = generateReportId();
  const diagnostics = await invoke<ReportDiagnostics>("get_report_diagnostics").catch(() => undefined);
  const [appVer, deviceId, logAttachment, systemSpecsResult, trayStatus] = await Promise.all([
    getVersion().catch(() => "Unknown"),
    getSupportDeviceId(),
    getLatestLogAttachment(),
    getSystemSpecs(),
    getTrayStatus().catch(() => undefined),
  ]);
  const systemSpecs = "specs" in systemSpecsResult ? systemSpecsResult.specs : undefined;
  const systemSpecsError = "error" in systemSpecsResult ? systemSpecsResult.error : undefined;

  let os = "Unknown";
  let osVer = "Unknown";
  let architecture = "Unknown";

  try {
    os = platform();
    osVer = osVersion();
    architecture = arch();
  } catch (e) {
    log.error("Failed to get OS info:", e);
  }

  return {
    reportId,
    diagnostics: diagnostics ?? { app_version: appVer, os, arch: architecture, install_id: null,
      dictation_ids: [], engine: "none", pill_mode: "unknown" },
    ...(name ? { name } : {}),
    ...(email ? { email } : {}),
    message,
    appVersion: appVer,
    platform: os,
    osVersion: osVer,
    architecture,
    currentModel: currentModel || null,
    deviceId,
    timestamp: new Date().toISOString(),
    logFileName: logAttachment.fileName,
    logContent: logAttachment.redactedContent,
    logTruncated: logAttachment.truncated,
    logStatusNote: logAttachment.statusNote,
    debugRingContent: logAttachment.debugRing,
    systemSpecs,
    systemSpecsError,
    trayStatus,
  };
}

export function buildReportBody(data: ManualReportData): string {
  const parts: string[] = [];

  parts.push("## Voicetypr Support Report");
  parts.push("");

  if (data.name || data.email) {
    parts.push("### Contact");
    if (data.name) parts.push(`Name: ${data.name}`);
    if (data.email) parts.push(`Email: ${data.email}`);
    parts.push("");
  }

  parts.push("### Message");
  parts.push(formatManualReportMessage(data.reportId, data.message, data.diagnostics));
  parts.push("");

  parts.push("## Environment");
  parts.push("");
  parts.push("| Property | Value |");
  parts.push("|----------|-------|");
  parts.push(`| App Version | ${data.appVersion} |`);
  parts.push(`| Platform | ${data.platform} |`);
  parts.push(`| OS Version | ${data.osVersion} |`);
  parts.push(`| Architecture | ${data.architecture} |`);
  parts.push(`| Current Model | ${getModelDisplayName(data.currentModel) || "None"} |`);
  parts.push(`| Device ID | ${data.deviceId} |`);
  parts.push(`| Timestamp | ${data.timestamp} |`);
  if (data.trayStatus) {
    parts.push(`| Menu-bar Icon | ${data.trayStatus.available ? "Available" : "Unavailable"} |`);
    parts.push(`| Tray Creation Attempts | ${data.trayStatus.attempts} |`);
    if (data.trayStatus.lastError) {
      const trayError = data.trayStatus.lastError
        .replace(/[|\r\n]+/g, " ")
        .replace(/\s+/g, " ")
        .trim();
      parts.push(`| Tray Creation Error | ${trayError} |`);
    }
  }
  parts.push("");
  if (data.systemSpecs) {
    const specs = data.systemSpecs;
    parts.push("## System");
    parts.push("");
    parts.push("| Property | Value |");
    parts.push("|----------|-------|");
    parts.push(`| OS | ${specs.osName} ${specs.osVersion} |`);
    parts.push(`| Kernel | ${specs.kernelVersion} |`);
    parts.push(`| CPU | ${specs.cpuBrand} (${specs.cpuCores} cores) |`);
    parts.push(`| Memory | ${Math.round(specs.totalMemoryMb / 1024)} GB |`);
    parts.push(`| GPU | ${specs.gpus.length ? specs.gpus.join(", ") : "Unknown"} |`);
    parts.push("");
  } else if (data.systemSpecsError) {
    const reason = data.systemSpecsError
      .replace(/[|\r\n]+/g, " ")
      .replace(/\s+/g, " ")
      .trim();
    parts.push("## System");
    parts.push("");
    parts.push(`> System configuration could not be collected: ${reason}`);
    parts.push("");
  }

  // Latest log section
  if (data.logContent) {
    parts.push("## Latest App Log");
    parts.push("");
    if (data.logTruncated) {
      parts.push("_The log was truncated. Only the most recent entries are included._");
    }
    if (data.logFileName) {
      parts.push(`_Source: ${data.logFileName}_`);
    }
    parts.push("");
    parts.push("```");
    parts.push(data.logContent);
    parts.push("```");
    parts.push("");
    parts.push("_Log content has been automatically redacted for common sensitive patterns._");
  } else if (data.logStatusNote) {
    parts.push("## Latest App Log");
    parts.push("");
    parts.push(`> ${data.logStatusNote}`);
  }

  if (data.debugRingContent) {
    parts.push("## Debug (most recent, in-memory ring)");
    parts.push("");
    parts.push("```");
    parts.push(data.debugRingContent);
    parts.push("```");
    parts.push("");
    parts.push("_Ring content has been automatically redacted for common sensitive patterns._");
  }

  parts.push("");
  parts.push("---");
  parts.push("_This report was generated by the Voicetypr Report Bug feature._");

  return parts.join("\n");
}

const BUG_REPORT_ENDPOINT =
  import.meta.env.VITE_BUG_REPORT_ENDPOINT || "https://voicetypr.com/api/v1/bug-reports";

interface ReportEnvironmentPayload {
  appVersion: string;
  platform: string;
  osVersion: string;
  architecture: string;
  currentModel?: string | null;
  deviceId: string;
  timestamp: string;
  systemSpecs?: SystemSpecs;
  systemSpecsError?: string;
  trayStatus?: TrayStatus;
}

interface LatestLogPayload {
  fileName: string | null;
  content: string;
  truncated: boolean;
  statusNote: string;
  debugRing: string;
}

export type BugReportPayload =
  | {
      kind: "manual";
      name?: string;
      email?: string;
      message: string;
      environment: ReportEnvironmentPayload;
      latestLog: LatestLogPayload;
    }
  | {
      kind: "crash";
      email?: string;
      message?: string;
      crash: {
        errorMessage: string;
        errorStack?: string;
        componentStack?: string;
      };
      environment: ReportEnvironmentPayload;
      latestLog: LatestLogPayload;
    };

export interface ReportSubmitResult {
  success: boolean;
  message: string;
}

export function buildManualReportPayload(data: ManualReportData): BugReportPayload {
  return {
    kind: "manual",
    ...(data.name ? { name: data.name } : {}),
    ...(data.email ? { email: data.email } : {}),
    message: formatManualReportMessage(data.reportId, data.message, data.diagnostics),
    environment: buildEnvironmentPayload(data),
    latestLog: buildLatestLogPayload(data),
  };
}

export function buildCrashReportPayload(data: CrashReportData): BugReportPayload {
  return {
    kind: "crash",
    ...(data.email ? { email: data.email } : {}),
    ...(data.message ? { message: data.message } : {}),
    crash: {
      errorMessage: data.errorMessage,
      errorStack: data.errorStack,
      componentStack: data.componentStack,
    },
    environment: buildEnvironmentPayload(data),
    latestLog: buildLatestLogPayload(data),
  };
}

export async function submitManualReport(data: ManualReportData): Promise<ReportSubmitResult> {
  return submitBugReport(buildManualReportPayload(data));
}

export async function submitCrashReport(data: CrashReportData): Promise<ReportSubmitResult> {
  return submitBugReport(buildCrashReportPayload(data));
}

interface ApiResponseBody {
  success?: boolean;
  message?: string;
}

const BUG_REPORT_TIMEOUT_MS = 10_000;

/** Why a report may not be uploaded, or `null`. Copying it stays available. */
async function uploadBlockedReason(): Promise<string | null> {
  try {
    const policy = await invoke<EnterprisePolicySummary | undefined>("get_enterprise_policy");
    return policy?.local_only
      ? "Report uploads are off in Local-Only Mode. Copy the report and send it yourself."
      : null;
  } catch (error) {
    log.error("Failed to read the upload policy:", error);
    return "Couldn't confirm that uploads are allowed. Copy the report and send it yourself.";
  }
}

async function submitBugReport(payload: BugReportPayload): Promise<ReportSubmitResult> {
  const blocked = await uploadBlockedReason();
  if (blocked) return { success: false, message: blocked };
  try {
    const response = await fetch(BUG_REPORT_ENDPOINT, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(BUG_REPORT_TIMEOUT_MS),
    });

    if (!response.ok) {
      const responseBody = (await response.json().catch(() => null)) as ApiResponseBody | null;
      return {
        success: false,
        message: responseBody?.message || "Failed to submit report.",
      };
    }

    const responseBody = (await response.json().catch(() => null)) as ApiResponseBody | null;

    if (responseBody?.success === false) {
      return {
        success: false,
        message: responseBody?.message || "Failed to submit report.",
      };
    }
    return {
      success: true,
      message: responseBody?.message || "Report submitted.",
    };
  } catch (error) {
    log.error("Failed to submit bug report:", error);
    return {
      success: false,
      message: "Could not connect to Voicetypr Support. Please use Copy Report instead.",
    };
  }
}

function buildEnvironmentPayload(
  data: ManualReportData | CrashReportData,
): ReportEnvironmentPayload {
  const environment: ReportEnvironmentPayload = {
    appVersion: data.appVersion,
    platform: data.platform,
    osVersion: data.osVersion,
    architecture: data.architecture,
    currentModel: data.currentModel,
    deviceId: data.deviceId,
    timestamp: data.timestamp,
  };

  if (data.systemSpecs) {
    environment.systemSpecs = data.systemSpecs;
  }
  if (data.trayStatus) {
    environment.trayStatus = data.trayStatus;
  }
  if (data.systemSpecsError) {
    environment.systemSpecsError = data.systemSpecsError;
  }

  return environment;
}

function buildLatestLogPayload(data: ManualReportData | CrashReportData): LatestLogPayload {
  return {
    fileName: data.logFileName,
    content: data.logContent,
    truncated: data.logTruncated,
    statusNote: data.logStatusNote,
    debugRing: data.debugRingContent,
  };
}
