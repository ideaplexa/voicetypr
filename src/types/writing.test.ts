import { describe, expect, it } from "vitest";

import {
  looksLikeUrl,
  normalizeAgentNote,
  normalizeAppFormattingRule,
  normalizeAppOrSiteTarget,
} from "./writing";

describe("app-or-website target normalization", () => {
  it("drops rejected URL-shaped input instead of preserving it raw", () => {
    for (const raw of [
      "https://localhost/private?token=example",
      "http://127.0.0.1/foo",
      "file:///etc/passwd",
    ]) {
      expect(looksLikeUrl(raw), raw).toBe(true);
      expect(normalizeAppOrSiteTarget(raw), raw).toBe("");
      expect(normalizeAppFormattingRule({ app_name: raw }).app_name, raw).toBe("");
      expect(normalizeAgentNote({ targets: [raw] }).targets, raw).toEqual([]);
    }
  });

  it("normalizes valid pasted website URLs and forces website rules to text", () => {
    expect(normalizeAppOrSiteTarget("https://www.mail.google.com/mail/u/0/?x=1#inbox")).toBe("mail.google.com");
    expect(
      normalizeAppFormattingRule({ app_name: "chatgpt.com", delivery_mode: "audio_clip" }).delivery_mode,
    ).toBe("text");
    expect(
      normalizeAppFormattingRule({ app_name: "Slack", delivery_mode: "audio_clip" }).delivery_mode,
    ).toBe("audio_clip");
  });
});

describe("app rule style mode", () => {
  it("keeps a saved mode and adds none to a legacy or unknown one", () => {
    expect(normalizeAppFormattingRule({ app_name: "Slack", style_mode: "automatic" }).style_mode).toBe("automatic");
    expect(normalizeAppFormattingRule({ app_name: "Slack", style_mode: "custom" }).style_mode).toBe("custom");
    expect(normalizeAppFormattingRule({ app_name: "Slack" })).not.toHaveProperty("style_mode");
    expect(
      normalizeAppFormattingRule({ app_name: "Slack", style_mode: "other" as "custom" }),
    ).not.toHaveProperty("style_mode");
  });
});
