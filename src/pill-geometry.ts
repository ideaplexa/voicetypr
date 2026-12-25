import type { PillIndicatorPosition } from "@/types";

export interface PillGeometry {
  anchor: PillIndicatorPosition;
  anchorX: number;
  anchorY: number;
}
export function applyPillGeometry(root: HTMLElement, geometry: PillGeometry) {
  root.dataset.pillPosition = geometry.anchor;
  root.style.setProperty("--pill-anchor-x", `${geometry.anchorX}px`);
  root.style.setProperty("--pill-anchor-y", `${geometry.anchorY}px`);
}
