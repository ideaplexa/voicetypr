import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { localModelMaker, type LocalModelMaker } from "@/lib/localModelMaker";
import type { SpeechModelEngine } from "@/types";

const source = (path: string) => readFileSync(resolve(process.cwd(), path), "utf8");

const ids = (path: string, pattern: RegExp) => [
  ...new Set([...source(path).matchAll(pattern)].map((match) => match[1])),
];

const EXPECTED: Record<string, LocalModelMaker> = {
  "parakeet-tdt-0.6b-v3": "nvidia",
  "parakeet-tdt-0.6b-v2": "nvidia",
  "parakeet-unified-640ms": "nvidia",
  "nemotron-multilingual-1120ms": "nvidia",
  "parakeet-ultra": "moondream",
  "cohere-transcribe-2-nano-8bit": "cohere",
  "cohere-transcribe-2-nano-full": "cohere",
  "cohere-transcribe-2-8bit": "cohere",
  "cohere-transcribe-2-full": "cohere",
  "base.en": "openai",
  "small.en": "openai",
  small: "openai",
  "large-v3": "openai",
  "large-v3-turbo": "openai",
  tinyasr: "telegram",
};

describe("localModelMaker", () => {
  // Read from the Rust catalogs, so a newly shipped model has to be given a maker here.
  const parakeet = ids("src-tauri/src/parakeet/models.rs", /^\s+id: "([^"]+)",/gm);
  const whisper = [
    ...ids("src-tauri/src/whisper/manager.rs", /^\s+"([^"]+)"\.to_string\(\),\n\s+ModelInfo \{/gm),
    // Small and Turbo are keyed by constants.
    ...ids("src-tauri/src/whisper/manager.rs", /const MULTILINGUAL_SMALL: &str = "([^"]+)"/g),
    ...ids("src-tauri/src/whisper/manager/turbo.rs", /const TURBO: &str = "([^"]+)"/g),
  ];

  it.each([
    ...parakeet.map((id): [string, SpeechModelEngine] => [id, "parakeet"]),
    ...whisper.map((id): [string, SpeechModelEngine] => [id, "whisper"]),
    ["tinyasr", "tinyasr"] as [string, SpeechModelEngine],
  ])("knows who made %s", (id, engine) => {
    expect(EXPECTED[id]).toBeDefined();
    expect(localModelMaker(id, engine)).toBe(EXPECTED[id]);
  });

  it("reads both catalogs", () => {
    expect(parakeet).toContain("parakeet-ultra");
    expect(whisper).toContain("large-v3");
  });
});
