import { expect, it } from "vitest";
import { applyPillGeometry } from "@/pill-geometry";

it("applies the native anchor in window coordinates", () => {
  const root = document.createElement("div");
  applyPillGeometry(root, { anchor: "top-right", anchorX: 440, anchorY: 6 });
  expect(root.dataset.pillPosition).toBe("top-right");
  expect(root.style.getPropertyValue("--pill-anchor-x")).toBe("440px");
  expect(root.style.getPropertyValue("--pill-anchor-y")).toBe("6px");
});
