import { describe, expect, it } from "vitest";
import { languageNotice, type LanguageStatus } from "./language-status";

const whisper = { engine: "whisper" as const, model: "large-v3", label: "Whisper Large v3" };
const status = (resolution: LanguageStatus["resolution"], alternative: LanguageStatus["alternative"], source_label: string): LanguageStatus => ({ resolution, alternative, supported: null, source_label, download: null, no_local_model: false });

describe("languageNotice", () => {
  it("says nothing when the source honours the language", () => {
    expect(languageNotice(status({ status: "honoured", language: "de" }, null, "Parakeet V3"))).toBeNull();
  });

  it("names the language the source writes instead and offers the ready source that can", () => {
    expect(languageNotice(status({ status: "unsupported", requested: "de", used: "en" }, whisper, "Base (English)"))).toEqual({
      title: "Base (English) can't transcribe German",
      description: "It writes English instead.",
      action: { label: "Use Whisper Large v3 for German", alternative: whisper },
      download: null,
    });
  });

  it("tells the user what to get when nothing ready speaks the language", () => {
    const notice = languageNotice(status({ status: "unsupported", requested: "hi", used: "en" }, null, "Cohere"));
    expect(notice?.action).toBeNull();
    expect(notice?.description).toBe("It writes English instead. Download a model that supports Hindi.");
  });

  it("describes Windows Parakeet as picking the language itself", () => {
    const notice = languageNotice(status({ status: "auto_detects", requested: "pl" }, whisper, "Parakeet V3"));
    expect(notice?.title).toBe("Parakeet V3 picks the language itself");
    expect(notice?.action?.label).toBe("Use Whisper Large v3 for Polish");
  });

  it("names the router's pick to download when nothing ready here can do the language", () => {
    const turbo = { engine: "whisper" as const, model: "large-v3-turbo", label: "Large v3 Turbo" };
    const notice = languageNotice({ ...status({ status: "unsupported", requested: "ja", used: "en" }, null, "Parakeet V3"), download: turbo });
    expect(notice?.description).toBe("It writes English instead. Large v3 Turbo can transcribe Japanese.");
    expect(notice?.download).toEqual({ label: "Download Large v3 Turbo", alternative: turbo });
    expect(notice?.action).toBeNull();
  });

  it("says Voicetypr has no model here for the language, with nothing to press", () => {
    const notice = languageNotice({ ...status({ status: "unsupported", requested: "ja", used: "en" }, null, "Parakeet V3"), no_local_model: true });
    expect(notice?.description).toBe("It writes English instead. Voicetypr has no recommended model for Japanese on this Mac.");
    expect(notice?.action).toBeNull();
    expect(notice?.download).toBeNull();
  });
});
