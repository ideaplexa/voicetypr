import { expect, it } from "vitest";
import { promptHighlights, releasePageUrl } from "@/lib/releaseNotes";

it.each(["2.1.0-beta.6", "v2.1.0-beta.6"])("anchors the website changelog at %s", (version) => {
  expect(releasePageUrl(version)).toBe("https://voicetypr.com/changelog#v2.1.0-beta.6");
});

it("keeps a malformed version inside the fragment", () => {
  expect(releasePageUrl("v2.1/../../issues?test#x")).toBe(
    "https://voicetypr.com/changelog#v2.1%2F..%2F..%2Fissues%3Ftest%23x",
  );
});

it.each(["", "  ", "v"])("links the whole changelog without a version: %j", (version) => {
  expect(releasePageUrl(version)).toBe("https://voicetypr.com/changelog");
});

it("turns Markdown highlights into plain bullets without URLs or markup", () => {
  expect(
    promptHighlights(
      "## Fixes\n\n- **Better** `dictation`\n* [Mic recovery](https://github.com/x/y/pull/1)\n1. Faster <b>startup</b> https://github.com/x\n![shot](https://example.com/a.png)\n```\nsecret code\n```\n<!-- note -->",
    ),
  ).toBe("• Better dictation\n• Mic recovery\n• Faster startup");
});

it("caps a full release body to a few short lines", () => {
  const body = [`- ${"a".repeat(500)}`, ...Array.from({ length: 50 }, (_, i) => `- Change ${i}`)].join("\n");
  const lines = promptHighlights(body)?.split("\n") ?? [];
  expect(lines).toHaveLength(6);
  expect(lines[0]).toBe(`• ${"a".repeat(119)}…`);
  expect(lines[5]).toBe("…and more in the full changelog.");
});

it.each([null, undefined, "", "See the release notes for v2.1.0", "# Heading only", "---"])(
  "has no prompt summary for %j",
  (body) => {
    expect(promptHighlights(body)).toBeNull();
  },
);
