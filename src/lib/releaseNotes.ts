import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";

const CHANGELOG_URL = "https://voicetypr.com/changelog";
const PROMPT_MAX_LINES = 5;
const PROMPT_MAX_LINE_LENGTH = 120;

/** The website changelog, anchored at one release. */
export function releasePageUrl(version: string): string {
  const clean = version.trim().replace(/^v/, "");
  return clean ? `${CHANGELOG_URL}#v${encodeURIComponent(clean)}` : CHANGELOG_URL;
}

/** Release links use the existing opener plugin, never the app's webview. */
export async function openReleaseLink(url: string): Promise<void> {
  try {
    await invoke("plugin:opener|open_url", { url, with: null });
  } catch {
    toast.error("Couldn't open the changelog. Please try again.");
  }
}

export function releaseHighlights(body: string | null | undefined): string | null {
  const text = body?.trim();
  if (!text || /^see (?:the )?(?:full )?release notes\b/i.test(text)) return null;
  return text;
}

/**
 * Highlights as a few plain-text bullets for the native update prompt, which renders no Markdown.
 * Headings, code, images, HTML and URLs are dropped so a long release body stays short.
 */
export function promptHighlights(body: string | null | undefined): string | null {
  const lines = (releaseHighlights(body) ?? "")
    .replace(/```[\s\S]*?(?:```|$)|<!--[\s\S]*?(?:-->|$)/g, "")
    .split("\n")
    .filter((line) => !/^\s*#/.test(line))
    .map((line) =>
      line
        .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
        .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
        .replace(/<[^>]*>|https?:\/\/\S+|\*\*|__|`/g, "")
        .replace(/^\s*(?:[-*+•]|\d+[.)])\s+/, "")
        .trim(),
    )
    .filter((line) => /[\p{L}\p{N}]/u.test(line));
  if (lines.length === 0) return null;
  const shown = lines.slice(0, PROMPT_MAX_LINES).map((line) => {
    const characters = Array.from(line);
    return characters.length > PROMPT_MAX_LINE_LENGTH
      ? `• ${characters.slice(0, PROMPT_MAX_LINE_LENGTH - 1).join("").trimEnd()}…`
      : `• ${line}`;
  });
  if (lines.length > PROMPT_MAX_LINES) shown.push("…and more in the full changelog.");
  return shown.join("\n");
}
