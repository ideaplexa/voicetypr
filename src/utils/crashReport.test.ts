import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  buildCrashReportPayload,
  buildManualReportPayload,
  buildReportBody,
  deriveSupportDeviceId,
  gatherCrashReportData,
  gatherManualReportData,
  generateReportId,
  formatManualReportMessage,
  submitManualReport,
  submitCrashReport,
  type CrashReportData,
  type ManualReportData,
} from "./crashReport";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/app", () => ({
  getVersion: vi.fn().mockResolvedValue("2.1.0"),
}));
vi.mock("@tauri-apps/plugin-os", () => ({
  platform: vi.fn().mockReturnValue("macos"),
  version: vi.fn().mockReturnValue("15.0"),
  arch: vi.fn().mockReturnValue("aarch64"),
}));
vi.mock("@/lib/tray", () => ({
  getTrayStatus: vi.fn().mockResolvedValue(undefined),
}));

const baseReport: ManualReportData = {
  reportId: "VT-ABCDE",
  message: "The app failed after recording.",
  appVersion: "1.12.2",
  platform: "macos",
  osVersion: "15.0",
  architecture: "aarch64",
  currentModel: "base.en",
  deviceId: "device-123",
  timestamp: "2026-04-27T00:00:00.000Z",
  logFileName: "voicetypr-2026-04-27.log",
  logContent: "INFO redacted log line",
  logTruncated: false,
  logStatusNote: "",
  debugRingContent: "",
};

const baseCrashReport: CrashReportData = {
  errorMessage: "Boom",
  errorStack: "Error stack",
  componentStack: "Component stack",
  appVersion: "1.12.2",
  platform: "macos",
  osVersion: "15.0",
  architecture: "aarch64",
  currentModel: "base.en",
  deviceId: "device-123",
  timestamp: "2026-04-27T00:00:00.000Z",
  logFileName: "voicetypr-2026-04-27.log",
  logContent: "INFO redacted log line",
  logTruncated: false,
  logStatusNote: "",
  debugRingContent: "",
};

beforeEach(() => {
  vi.restoreAllMocks();
  vi.mocked(invoke).mockReset();
});

describe("buildReportBody", () => {
  it("omits the contact section when name and email are blank", () => {
    const body = buildReportBody(baseReport);

    expect(body).not.toContain("### Contact");
    expect(body).toContain("### Message");
    expect(body).toContain("The app failed after recording.");
  });

  it("formats environment and latest log sections", () => {
    const body = buildReportBody({
      ...baseReport,
      name: "Moin",
      email: "moin@example.com",
      logTruncated: true,
    });

    expect(body).toContain("### Contact");
    expect(body).toContain("Name: Moin");
    expect(body).toContain("Email: moin@example.com");
    expect(body).toContain("| App Version | 1.12.2 |");
    expect(body).toContain("| Device ID | device-123 |");
    expect(body).toContain("| Platform | macos |");
    expect(body).toContain("| Current Model | Base (English) |");
    expect(body).toContain("_The log was truncated. Only the most recent entries are included._");
    expect(body).toContain("_Source: voicetypr-2026-04-27.log_");
    expect(body).toContain("INFO redacted log line");
  });

  it("labels latest log status notes without log content", () => {
    const body = buildReportBody({
      ...baseReport,
      logFileName: null,
      logContent: "",
      logStatusNote: "No log file found.",
      debugRingContent: "",
    });

    expect(body).toContain("## Latest App Log");
    expect(body).toContain("> No log file found.");
  });

  it("renders the System section when systemSpecs are present", () => {
    const body = buildReportBody({
      ...baseReport,
      systemSpecs: {
        osName: "macOS",
        osVersion: "15.0",
        kernelVersion: "24.0.0",
        arch: "aarch64",
        cpuBrand: "Apple M4 Pro",
        cpuCores: 12,
        totalMemoryMb: 24576,
        gpus: ["Apple M4 Pro"],
      },
    });

    expect(body).toContain("## System");
    expect(body).toContain("| OS | macOS 15.0 |");
    expect(body).toContain("| Kernel | 24.0.0 |");
    expect(body).toContain("| CPU | Apple M4 Pro (12 cores) |");
    expect(body).toContain("| Memory | 24 GB |");
    expect(body).toContain("| GPU | Apple M4 Pro |");
  });

  it("includes unavailable tray diagnostics for support", () => {
    const body = buildReportBody({
      ...baseReport,
      trayStatus: {
        available: false,
        attempts: 8,
        lastError: "status | area\nunavailable",
      },
    });

    expect(body).toContain("| Menu-bar Icon | Unavailable |");
    expect(body).toContain("| Tray Creation Attempts | 8 |");
    expect(body).toContain("| Tray Creation Error | status area unavailable |");
  });

  it("shows a collection-failure note instead of silently omitting specs", () => {
    const body = buildReportBody({
      ...baseReport,
      systemSpecsError: "command get_system_specs panicked | in sysinfo",
    });
    expect(body).toContain("## System");
    expect(body).toContain(
      "> System configuration could not be collected: command get_system_specs panicked in sysinfo",
    );
  });

  it("omits the System section entirely when specs are absent with no error", () => {
    const body = buildReportBody(baseReport);
    expect(body).not.toContain("## System");
  });

  it("labels GPU as Unknown when no adapters were detected", () => {
    const body = buildReportBody({
      ...baseReport,
      systemSpecs: {
        osName: "Windows",
        osVersion: "11",
        kernelVersion: "10.0.22631",
        arch: "x86_64",
        cpuBrand: "Intel",
        cpuCores: 8,
        totalMemoryMb: 16384,
        gpus: [],
      },
    });

    expect(body).toContain("| GPU | Unknown |");
  });
});

describe("debug ring section", () => {
  it("attaches the in-memory ring when present", () => {
    const body = buildReportBody({
      ...baseReport,
      debugRingContent: "DEBUG REC TIMING start=12ms\nDEBUG WHISPER_BACKEND cpu",
    });

    expect(body).toContain("## Debug (most recent, in-memory ring)");
    expect(body).toContain("DEBUG WHISPER_BACKEND cpu");
    expect(body.indexOf("## Debug")).toBeGreaterThan(body.indexOf("## Latest App Log"));
  });

  it("omits the ring section when the ring is empty", () => {
    const body = buildReportBody(baseReport);
    expect(body).not.toContain("## Debug");
  });
});

describe("report submission payloads", () => {
  it("builds the manual report endpoint payload", () => {
    expect(buildManualReportPayload(baseReport)).toEqual({
      kind: "manual",
      message: "Report ID: VT-ABCDE\n\nThe app failed after recording.",
      environment: {
        appVersion: "1.12.2",
        platform: "macos",
        osVersion: "15.0",
        architecture: "aarch64",
        currentModel: "base.en",
        deviceId: "device-123",
        timestamp: "2026-04-27T00:00:00.000Z",
      },
      latestLog: {
        fileName: "voicetypr-2026-04-27.log",
        content: "INFO redacted log line",
        truncated: false,
        statusNote: "",
        debugRing: "",
      },
    });
  });

  it("omits name and email from the actual submitted JSON while retaining diagnostics", async () => {
    global.fetch = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ success: true }), { status: 200 }));
    await submitManualReport(baseReport);
    const [, init] = vi.mocked(fetch).mock.calls[0];
    const payload: unknown = JSON.parse(String(init?.body));
    expect(payload).not.toHaveProperty("name");
    expect(payload).not.toHaveProperty("email");
    expect(payload).toMatchObject({
      kind: "manual",
      message: formatManualReportMessage(baseReport.reportId, baseReport.message),
      environment: { deviceId: baseReport.deviceId },
      latestLog: { content: baseReport.logContent },
    });
  });

  it("ships the debug ring in the submitted payload (not just the copy view)", () => {
    const payload = buildManualReportPayload({
      ...baseReport,
      debugRingContent: "DEBUG WHISPER_BACKEND cpu",
    });
    expect(payload.latestLog.debugRing).toBe("DEBUG WHISPER_BACKEND cpu");
  });

  it("includes tray status in the support endpoint payload", () => {
    const payload = buildManualReportPayload({
      ...baseReport,
      trayStatus: {
        available: false,
        attempts: 5,
        lastError: "status area unavailable",
      },
    });

    expect(payload.environment.trayStatus).toEqual({
      available: false,
      attempts: 5,
      lastError: "status area unavailable",
    });
  });

  it("builds the crash report endpoint payload", () => {
    expect(
      buildCrashReportPayload({
        ...baseCrashReport,
        email: "sam@example.com",
        message: "I opened History",
      }),
    ).toMatchObject({
      email: "sam@example.com",
      message: "I opened History",
      kind: "crash",
      crash: {
        errorMessage: "Boom",
        errorStack: "Error stack",
        componentStack: "Component stack",
      },
      environment: {
        appVersion: "1.12.2",
        platform: "macos",
      },
      latestLog: {
        content: "INFO redacted log line",
      },
    });
  });

  it("uploads nothing in Local-Only Mode and still builds the report to copy", async () => {
    vi.mocked(invoke).mockResolvedValue({ local_only: true });
    const fetchMock = vi.fn();
    global.fetch = fetchMock;

    for (const result of [
      await submitManualReport(baseReport),
      await submitCrashReport(baseCrashReport),
    ]) {
      expect(result.success).toBe(false);
      expect(result.message).toContain("Local-Only Mode");
    }
    expect(fetchMock).not.toHaveBeenCalled();
    expect(buildReportBody(baseReport)).toContain("The app failed after recording.");
  });

  it("submits manual reports to the support endpoint", async () => {
    global.fetch = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ success: true, message: "Report submitted" }), {
        status: 200,
      }),
    );

    await expect(submitManualReport(baseReport)).resolves.toEqual({
      success: true,
      message: "Report submitted",
    });
    expect(fetch).toHaveBeenCalledWith(
      "https://voicetypr.com/api/v1/bug-reports",
      expect.objectContaining({
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(buildManualReportPayload(baseReport)),
      }),
    );
    const [, init] = vi.mocked(fetch).mock.calls[0];
    expect(init?.signal).toBeInstanceOf(AbortSignal);
  });

  it("submits crash reports to the support endpoint", async () => {
    global.fetch = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ success: true, message: "Crash report submitted" }), {
        status: 200,
      }),
    );

    await expect(submitCrashReport(baseCrashReport)).resolves.toEqual({
      success: true,
      message: "Crash report submitted",
    });
    expect(fetch).toHaveBeenCalledWith(
      "https://voicetypr.com/api/v1/bug-reports",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify(buildCrashReportPayload(baseCrashReport)),
      }),
    );
  });

  it("returns a failure result when the network request throws", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    global.fetch = vi.fn().mockRejectedValue(new Error("offline"));

    await expect(submitManualReport(baseReport)).resolves.toEqual({
      success: false,
      message: "Could not connect to Voicetypr Support. Please use Copy Report instead.",
    });
  });

  it("returns a failure result when submit fails", async () => {
    global.fetch = vi
      .fn()
      .mockResolvedValue(
        new Response(
          JSON.stringify({ success: false, message: "Too many reports. Please try again later." }),
          { status: 429 },
        ),
      );

    await expect(submitManualReport(baseReport)).resolves.toEqual({
      success: false,
      message: "Too many reports. Please try again later.",
    });
  });

  it("honors 2xx API envelopes that report failure", async () => {
    global.fetch = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ success: false, message: "Webhook misconfigured." }), {
        status: 200,
      }),
    );

    await expect(submitManualReport(baseReport)).resolves.toEqual({
      success: false,
      message: "Webhook misconfigured.",
    });
  });

  it("returns a failure result when the request times out", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    global.fetch = vi.fn().mockRejectedValue(new DOMException("Timed out", "TimeoutError"));

    await expect(submitManualReport(baseReport)).resolves.toEqual({
      success: false,
      message: "Could not connect to Voicetypr Support. Please use Copy Report instead.",
    });
  });
});

describe("manual report IDs", () => {
  it("uses five Crockford base32 characters from cryptographic random bytes", () => {
    const random = vi.spyOn(crypto, "getRandomValues");
    expect(generateReportId()).toMatch(/^VT-[0-9A-HJKMNP-TV-Z]{5}$/);
    expect(random).toHaveBeenCalledWith(expect.any(Uint8Array));
    random.mockRestore();
  });

  it("puts the ID on the first line of the Discord message and copied report", () => {
    const payload = buildManualReportPayload(baseReport);
    expect(payload).toHaveProperty("message", "Report ID: VT-ABCDE\n\n" + baseReport.message);
    expect(buildReportBody(baseReport)).toContain("Report ID: VT-ABCDE\n\n" + baseReport.message);
  });

  it("caps the message at 10000 characters while preserving the ID and user text prefix", () => {
    const message = "x".repeat(10_000);
    const payload = buildManualReportPayload({ ...baseReport, message });
    expect(payload.kind).toBe("manual");
    if (payload.kind !== "manual") throw new Error("Expected manual report");
    expect(payload.message).toHaveLength(10_000);
    expect(payload.message).toBe("Report ID: VT-ABCDE\n\n" + message.slice(0, 9979));
    expect(formatManualReportMessage(baseReport.reportId, "short")).toBe(
      "Report ID: VT-ABCDE\n\nshort",
    );
  });
});

describe("content-free report Diagnostics", () => {
  const id = "12345678-1234-4234-8234-123456789abc";
  const diagnostics = { app_version: "2.1.0-beta.4", os: "macos", arch: "aarch64",
    install_id: id, dictation_ids: [id], engine: "parakeet", pill_mode: "always" };
  it("includes lookup IDs in the submitted message", () => {
    const payload = buildManualReportPayload({ ...baseReport, diagnostics });
    expect(payload.message).toContain("Diagnostics\nApp version: 2.1.0-beta.4");
    expect(payload.message).toContain("Anonymous install ID: " + id);
    expect(payload.message).toContain("Dictation IDs: " + id);
  });
  it("omits the install ID with sharing off", () => {
    const message = formatManualReportMessage("VT-ABCDE", "", { ...diagnostics, install_id: null });
    expect(message).not.toContain("Anonymous install ID:");
  });
  it("rejects words, paths and app names in every diagnostics field", () => {
    const secret = "/Users/alice/My App private words";
    const message = formatManualReportMessage("VT-ABCDE", "", { app_version: secret, os: secret,
      arch: secret, install_id: secret, dictation_ids: [secret], engine: secret, pill_mode: secret });
    expect(message).not.toContain(secret);
    expect(message).not.toContain("alice");
  });
  it.each(["Parakeet Ultra", "Cohere Nano", "Cohere Full"])(
    "keeps newer local engine label %s in diagnostics",
    (engine) => {
      const message = formatManualReportMessage("VT-ABCDE", "", { ...diagnostics, engine });
      expect(message).toContain(`Engine: ${engine}`);
      expect(message).not.toContain("Engine: unknown");
    },
  );
  it("includes only the last five valid trace IDs", () => {
    const message = formatManualReportMessage("VT-ABCDE", "", { ...diagnostics, dictation_ids: Array(8).fill(id) });
    expect(message.match(/12345678-1234-4234-8234-123456789abc/g)).toHaveLength(6);
  });
  it("reserves the diagnostics block inside the message limit", () => {
    const message = formatManualReportMessage("VT-ABCDE", "x".repeat(20_000), diagnostics);
    expect(message.length).toBe(10_000);
    expect(message).toContain("Pill mode: always");
  });
});

describe("domain-separated support device ID", () => {
  const rawDeviceHash = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

  it("derives a deterministic SHA-256 support ID distinct from the raw device hash", async () => {
    const first = await deriveSupportDeviceId(rawDeviceHash);
    const second = await deriveSupportDeviceId(rawDeviceHash);

    expect(first).toBe(second);
    expect(first).toMatch(/^[0-9a-f]{64}$/);
    expect(first).not.toBe(rawDeviceHash);
    expect(first).not.toContain(rawDeviceHash.slice(0, 16));
  });

  it("falls back to 'unavailable' without leaking raw device_hash when crypto.subtle is unavailable", async () => {
    const subtleSpy = vi.spyOn(crypto, "subtle", "get").mockReturnValue(undefined as unknown as SubtleCrypto);
    try {
      const derived = await deriveSupportDeviceId(rawDeviceHash);
      expect(derived).toBe("unavailable");
      expect(derived).not.toContain(rawDeviceHash);
    } finally {
      subtleSpy.mockRestore();
    }
  });

  it("never emits the raw device_hash in gathered manual report JSON or Markdown output", async () => {
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "get_device_id") return rawDeviceHash;
      if (command === "get_latest_log_for_bug_report") {
        return {
          fileName: "voicetypr.log",
          redactedContent: "INFO ok",
          truncated: false,
          statusNote: "",
          debugRing: "",
        };
      }
      if (command === "get_system_specs") {
        return {
          osName: "macOS",
          osVersion: "15.0",
          kernelVersion: "24.0.0",
          arch: "aarch64",
          cpuBrand: "Apple M4",
          cpuCores: 10,
          totalMemoryMb: 16384,
          gpus: ["Apple M4"],
        };
      }
      return undefined;
    });

    const report = await gatherManualReportData("Alice", "alice@example.com", "Help");
    const expectedSupportId = await deriveSupportDeviceId(rawDeviceHash);
    const markdown = buildReportBody(report);
    const payloadJson = JSON.stringify(buildManualReportPayload(report));

    expect(report.deviceId).toBe(expectedSupportId);
    expect(report.deviceId).not.toBe(rawDeviceHash);
    expect(markdown).toContain(`| Device ID | ${expectedSupportId} |`);
    expect(markdown).not.toContain(rawDeviceHash);
    expect(payloadJson).toContain(expectedSupportId);
    expect(payloadJson).not.toContain(rawDeviceHash);
  });

  it("never emits the raw device_hash in gathered crash report JSON output", async () => {
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "get_device_id") return rawDeviceHash;
      if (command === "get_latest_log_for_bug_report") {
        return {
          fileName: null,
          redactedContent: "",
          truncated: false,
          statusNote: "",
          debugRing: "",
        };
      }
      return undefined;
    });

    const report = await gatherCrashReportData(new Error("boom"));
    const expectedSupportId = await deriveSupportDeviceId(rawDeviceHash);
    const payloadJson = JSON.stringify(buildCrashReportPayload(report));

    expect(report.deviceId).toBe(expectedSupportId);
    expect(payloadJson).toContain(expectedSupportId);
    expect(payloadJson).not.toContain(rawDeviceHash);
  });
});
