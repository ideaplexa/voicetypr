import { expect, it } from "vitest";
import { formatModelSize } from "@/lib/formatModelSize";

it.each([
  [874_188_075, "874 MB"],
  [999_499_999, "999 MB"],
  [999_500_000, "1.0 GB"],
  [1_150_000_000, "1.2 GB"],
  [2_262_420_058, "2.3 GB"],
  [4_255_175_806, "4.3 GB"],
] as const)("formats %i bytes as %s", (bytes, expected) => {
  expect(formatModelSize(bytes)).toBe(expected);
});
