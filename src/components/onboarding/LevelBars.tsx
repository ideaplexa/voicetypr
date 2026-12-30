import type { LevelSource } from "@/components/onboarding/levelSource";
import { cn } from "@/lib/utils";
import { useEffect, useRef } from "react";

/**
 * A live level meter as the frames draw it: recent levels as bars, newest last,
 * quiet slots greyed. It draws at most once a frame, straight to the elements,
 * so a moving level never renders the step around it.
 */
export function LevelBars({ source, size }: { source: LevelSource; size: "sm" | "lg" }) {
  const meter = useRef<HTMLSpanElement>(null);
  const count = size === "sm" ? 16 : 24;
  const [min, max] = size === "sm" ? [4, 22] : [6, 60];

  useEffect(() => {
    const element = meter.current;
    if (!element) return;
    const history = Array.from({ length: count }, () => 0);
    let frame: number | null = null;
    const draw = () => {
      frame = null;
      element.setAttribute("aria-valuenow", String(Math.round(source.read() * 100)));
      history.forEach((value, index) => {
        const bar = element.children[index] as HTMLElement;
        const sounding = value > 0.02;
        bar.style.height = `${sounding ? Math.round(min + (max - min) * value) : min}px`;
        bar.classList.toggle("bg-sage", sounding);
        bar.classList.toggle("bg-border", !sounding);
      });
    };
    const unsubscribe = source.subscribe((level) => {
      history.push(level);
      history.shift();
      frame ??= requestAnimationFrame(draw);
    });
    draw();
    return () => {
      unsubscribe();
      if (frame !== null) cancelAnimationFrame(frame);
    };
  }, [source, count, min, max]);

  return (
    <span
      ref={meter}
      role="meter"
      aria-label="Microphone input level"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={0}
      className={cn("flex items-center", size === "sm" ? "h-[22px] gap-[3px]" : "h-16 gap-[5px]")}
    >
      {Array.from({ length: count }, (_, index) => (
        <span key={index} className={cn("bg-border", size === "sm" ? "w-1 rounded-[2px]" : "w-2 rounded-[4px]")} style={{ height: min }} />
      ))}
    </span>
  );
}
