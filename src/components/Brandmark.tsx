import { BRANDMARK_PATH } from "@/lib/brandmarkPath";

type BrandmarkProps = {
  className?: string;
  /** When provided, the mark is exposed to assistive tech with this label. */
  title?: string;
};

/**
 * The Voicetypr brandmark — the one-color Voice loop.
 *
 * Renders in `currentColor`, so set the color with a text utility on the element
 * itself or a parent (e.g. `text-foreground`). Size it with width/height
 * utilities (e.g. `size-6`).
 */
export function Brandmark({ className, title }: BrandmarkProps) {
  return (
    <svg
      viewBox="0 0 18 18"
      className={className}
      fill="currentColor"
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
    >
      <path fillRule="evenodd" d={BRANDMARK_PATH} />
    </svg>
  );
}
