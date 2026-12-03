import { describe, expect, it } from "vitest";
import { languageNotice, type LanguageStatus } from "./language-status";

const whisper = { engine: "whisper" as const, model: "large-v3", label: "Whisper Large v3" };

describe("languageNotice", () => {
  it("says nothing when the source honours the language", () => {
    expect(languageNotice({ resolution: { status: "honoured", language: "de" }, alternative: null, supported: null }, "Parakeet V3")).toBeNull();
  });

  it("names the language the source writes instead and offers the ready source that can", () => {
    const status: LanguageStatus = { resolution: { status: "unsupported", requested: "de", used: "en" }, alternative: whisper, supported: null };
    expect(languageNotice(status, "Base (English)")).toEqual({
      title: "Base (English) can't transcribe German",
      description: "It writes English instead.",
      action: { label: "Use Whisper Large v3 for German", alternative: whisper },
    });
  });

  it("tells the user what to get when nothing ready speaks the language", () => {
    const notice = languageNotice({ resolution: { status: "unsupported", requested: "hi", used: "en" }, alternative: null, supported: null }, "Cohere");
    expect(notice?.action).toBeNull();
    expect(notice?.description).toBe("It writes English instead. Download a model that speaks Hindi to use it.");
  });

  it("describes Windows Parakeet as picking the language itself", () => {
    const notice = languageNotice({ resolution: { status: "auto_detects", requested: "pl" }, alternative: whisper, supported: null }, "Parakeet V3");
    expect(notice?.title).toBe("Parakeet V3 picks the language itself");
    expect(notice?.action?.label).toBe("Use Whisper Large v3 for Polish");
  });
});
