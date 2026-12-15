import { describe, expect, it } from "vitest";
import { ROUTE_REASONS, engineSwitchNotice, reasonLine, reasonSentence, type ReasonContext } from "./engine-switch";

const english: ReasonContext = { language: "English", languages: ["English"], machine: "Mac" };

describe("route reasons", () => {
  it("gives every reason a sentence that starts with the model's name", () => {
    for (const reason of ROUTE_REASONS) {
      const sentence = reasonSentence("Parakeet V3", reason, english);
      expect(sentence.startsWith("Parakeet V3 "), reason).toBe(true);
      expect(sentence.endsWith("."), reason).toBe(true);
    }
  });

  it("uses the setup frames' row lines", () => {
    const three: ReasonContext = { ...english, languages: ["English", "German", "Polish"] };
    expect(reasonLine("as_accurate_and_faster", english)).toBe("As accurate as any model for English, and faster");
    expect(reasonLine("keeps_long_dictations", english)).toBe("Keeps every word of long dictations");
    expect(reasonLine("covers_all_your_languages", three)).toBe("Covers English, German and Polish");
    expect(reasonLine("already_downloaded", english)).toBe("Already on this Mac, ready to use");
    expect(reasonLine("more_accurate_on_short_takes", english)).toBe("More accurate on short takes, can drop parts of long ones");
    expect(reasonLine("too_slow_here", { ...english, machine: "PC" })).toBe("Too slow on this PC");
  });

  it("says which model it switched to and why, naming it", () => {
    const notice = engineSwitchNotice({
      language: "de",
      from_language: "en",
      from: { engine: "parakeet", model: "parakeet-tdt-0.6b-v2", label: "Parakeet V2" },
      to: { engine: "parakeet", model: "parakeet-tdt-0.6b-v3", label: "Parakeet V3" },
      reason: "as_accurate_and_faster",
    });
    expect(notice).toEqual({
      title: "Switched to Parakeet V3 for German",
      description: "Parakeet V2 can't transcribe German. Parakeet V3 is as accurate as any model for German, and faster.",
    });
  });
});
