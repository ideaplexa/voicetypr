import { describe, expect, it } from "vitest";
import { appDisplayName, newestAppPaths } from "./appDisplayName";

const row = (timestamp: string, app_name: string, process_path?: string) => ({
  timestamp,
  writing: { context_hint: { app_name, process_path } },
});

describe("appDisplayName", () => {
  it("renames executable stems and keeps names it does not know", () => {
    expect(appDisplayName("msedge")).toBe("Microsoft Edge");
    expect(appDisplayName("WINWORD.EXE")).toBe("Microsoft Word");
    expect(appDisplayName("olk")).toBe("Outlook");
    expect(appDisplayName("windowsterminal")).toBe("Windows Terminal");
    expect(appDisplayName("Acme Studio")).toBe("Acme Studio");
  });

  it("picks the newest path per app across old and new names", () => {
    const paths = newestAppPaths([
      row("2026-10-01T10:00:00Z", "msedge", "/old"),
      row("2026-10-03T10:00:00Z", "Microsoft Edge", "/new"),
      row("2026-10-04T10:00:00Z", "msedge"),
    ]);
    expect(paths.get("Microsoft Edge")).toBe("/new");
  });
});
