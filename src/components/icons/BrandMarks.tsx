import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

export type ProviderBrandMarkId =
  | "soniox" | "deepgram" | "muse" | "assemblyai" | "openai" | "groq" | "cohere"
  | "gemini" | "anthropic" | "openrouter" | "custom" | "claude-code" | "codex"
  | "opencode" | "pi" | "omp" | "fx" | "agy" | "generic-provider";

export type AppBrandMarkId =
  | "slack" | "cursor" | "claude" | "mail" | "linear" | "notes" | "vscode" | "terminal"
  | "chrome" | "safari" | "arc" | "browser" | "generic-app";

type MarkSize = 4 | 7 | 8;

const providerTints: Record<ProviderBrandMarkId, string> = {
  soniox: "#4776e6", deepgram: "#37c58e", muse: "#7c5cff", assemblyai: "#4f6df5",
  openai: "#10a37f", groq: "#f55036", cohere: "#ff7759", gemini: "#1c8dff",
  anthropic: "#d97757", openrouter: "#6470f3", custom: "#6f7b86", "claude-code": "#d97757",
  codex: "#10a37f", opencode: "#7371fc", pi: "#e05d9d", omp: "#00a6a6", fx: "#0f9ed5",
  agy: "#6b7cff", "generic-provider": "#6f7b86",
};

const appTints: Record<AppBrandMarkId, string> = {
  slack: "#36c5f0", cursor: "#7c6cff", claude: "#d97757", mail: "#4d8df7", linear: "#5e6ad2",
  notes: "#f7c948", vscode: "#2f9ff2", terminal: "#59636e", chrome: "#ea4335",
  safari: "#2f9ff2", arc: "#ff5a5f", browser: "#64748b", "generic-app": "#737373",
};

function Spark() {
  return <path d="M12 3.8 13.7 9l5.2 1.7-5.2 1.7L12 17.6l-1.7-5.2-5.2-1.7L10.3 9Z" fill="currentColor" stroke="none" />;
}

function OpenAiRosette() {
  return <>
    {[0, 60, 120, 180, 240, 300].map((rotation) => (
      <path key={rotation} transform={`rotate(${rotation} 12 12)`}
        d="M12 5.2c1.9-2.2 5.1-1.9 6.3.3 1.2 2.1.2 4.8-1.9 5.7-2.2 1-4.6-.1-5.6-2.1" />
    ))}
    <circle cx="12" cy="12" r="2.1" fill="currentColor" stroke="none" />
  </>;
}

function AnthropicA() {
  return <path d="m7 18 3.7-10h2.6l3.7 10h-2.4l-.7-2.1h-3.8l-.7 2.1Zm3.8-4h2.4L12 10.6Z" fill="currentColor" stroke="none" />;
}

function Server() {
  return <>
    <rect x="5" y="5" width="14" height="5.5" rx="1.6" />
    <rect x="5" y="13.5" width="14" height="5.5" rx="1.6" />
    <path d="M8 7.8h.01M8 16.3h.01M11 7.8h4M11 16.3h4" />
  </>;
}

function TerminalMark() {
  return <>
    <rect x="4.5" y="5.5" width="15" height="13" rx="2" />
    <path d="m8 10 2.5 2.5L8 15M12.2 15h4" />
  </>;
}

const providerMarks: Record<ProviderBrandMarkId, ReactNode> = {
  soniox: <>
    <path d="M5 13.5c2.2 0 2.2-6 4.4-6s2.1 9 4.3 9 2.2-7 4.4-7" />
    <path d="M5 16.5h14" opacity=".45" />
  </>,
  deepgram: <>
    <path d="M7 5.5h4.7a6.5 6.5 0 0 1 0 13H7Z" />
    <path d="M10.2 9v6M13 10.2v3.6M15.8 11v2" />
  </>,
  muse: <path d="M7.2 15.5c-2.5-2.1-2.5-5.4 0-7 2-1.3 4 .1 4.8 2.1.8-2 2.8-3.4 4.8-2.1 2.5 1.6 2.5 4.9 0 7-2 1.7-4.4.3-5.3-1.7-.9 2-3.3 3.4-5.3 1.7Z" />,
  assemblyai: <>
    <path d="m12 4 7 4v8l-7 4-7-4V8Z" />
    <path d="m9 15 2-5h2l2 5m-4.7-2h3.4" />
  </>,
  openai: <OpenAiRosette />,
  groq: <>
    <circle cx="11" cy="11" r="5.8" />
    <path d="M11 8.2v5.6M14.5 14.5l3.2 3.2" />
  </>,
  cohere: <>
    <path d="M15.8 8.2a5.3 5.3 0 1 0 0 7.6" />
    <path d="M9.2 9.1a3.4 3.4 0 1 0 0 5.8" opacity=".55" />
  </>,
  gemini: <Spark />,
  anthropic: <AnthropicA />,
  openrouter: <>
    <rect x="5" y="5" width="14" height="14" rx="4" transform="rotate(45 12 12)" />
    <path d="M8.5 12h7M13 9.5l2.5 2.5-2.5 2.5" />
  </>,
  custom: <Server />,
  "claude-code": <>
    <path d="m8.5 15.5 2.4-6.5h2.2l2.4 6.5m-4.8-2h3" fill="none" />
    <path d="m7 18-2-2 2-2M17 6l2 2-2 2" />
  </>,
  codex: <>
    <path d="M8 8.5c1-1.4 2.9-1.2 3.6.1.7-1.3 2.6-1.5 3.6-.1 1 1.3.3 3.2-1.1 3.8-1.5.7-3-.1-3.5-1.4" />
    <path d="m7 5-2.5 7L7 19M17 5l2.5 7L17 19" />
  </>,
  opencode: <>
    <path d="m9 8-4 4 4 4M15 8l4 4-4 4" />
    <path d="m13 6-2 12" opacity=".55" />
  </>,
  pi: <path d="M7 7.5h10M9.5 7.5c0 4-.5 7-1.7 9.5M14.5 7.5c0 4 .5 7 1.7 9.5M7 7.5c0-1.8 1-2.8 2.8-2.8h6.4" />,
  omp: <>
    <path d="M12 6.5a5.5 5.5 0 1 0 0 11 5.5 5.5 0 0 0 0-11Z" />
    <path d="M9.5 17.5h-3M14.5 17.5h3M10 12c0-1.3.8-2 2-2s2 .7 2 2-1.8 1.6-2 3" />
  </>,
  fx: <>
    <path d="M6 6.5c2 0 2.4 1 2.8 2.8l1.7 7.2c.4 1.8.8 2.8 2.8 2.8" />
    <path d="m14 7 5 10M19 7l-5 10" />
  </>,
  agy: <>
    <path d="M12 4.5 19 18H5Z" />
    <path d="M12 9v4.5M9.8 15.8h4.4" opacity=".7" />
  </>,
  "generic-provider": <>
    <rect x="5" y="5" width="14" height="14" rx="4" />
    <path d="M12 8.5v7M8.5 12h7" />
  </>,
};

const appMarks: Record<AppBrandMarkId, ReactNode> = {
  slack: <>
    <rect x="8" y="3.8" width="3" height="7" rx="1.5" fill="#36c5f0" stroke="none" transform="rotate(8 9.5 7.3)" />
    <rect x="13" y="5" width="7" height="3" rx="1.5" fill="#2eb67d" stroke="none" transform="rotate(8 16.5 6.5)" />
    <rect x="13" y="13.2" width="3" height="7" rx="1.5" fill="#ecb22e" stroke="none" transform="rotate(8 14.5 16.7)" />
    <rect x="4" y="16" width="7" height="3" rx="1.5" fill="#e01e5a" stroke="none" transform="rotate(8 7.5 17.5)" />
  </>,
  cursor: <path d="M7 4.5 18 12l-5.2 1.4L15 19l-2.5 1.2-2.2-5.4-4 2.7Z" fill="currentColor" stroke="none" />,
  claude: <AnthropicA />,
  mail: <>
    <rect x="4.5" y="6" width="15" height="12" rx="2" />
    <path d="m5.5 7.5 6.5 5 6.5-5" />
  </>,
  linear: <>
    <circle cx="12" cy="12" r="7.3" />
    <path d="M7.2 14.8 14.8 7.2M8.6 16.6l8-8M6 12.5l6.5-6.5" opacity=".75" />
  </>,
  notes: <>
    <path d="M6 4.8h9L18.5 8v11.2H6Z" />
    <path d="M14.8 4.8V8h3.7M9 11h6M9 14h6M9 17h4" />
  </>,
  vscode: <>
    <path d="M15.8 5 8.5 10.7 5.5 8.8 4.5 9.7v4.6l1 .9 3-1.9 7.3 5.7 3.2-1.5V6.5Z" />
    <path d="m8.5 12 5-4.6v9.2Z" fill="currentColor" stroke="none" opacity=".28" />
  </>,
  terminal: <TerminalMark />,
  chrome: <>
    <circle cx="12" cy="12" r="7.4" />
    <circle cx="12" cy="12" r="2.7" fill="var(--card)" stroke="currentColor" />
    <path d="M12 4.6h6.2M9.7 13.9 6.7 8.6M14.3 13.9l-3 5.2" />
  </>,
  safari: <>
    <circle cx="12" cy="12" r="7.4" />
    <path d="m15 9-1.7 4.3L9 15l1.7-4.3Z" fill="currentColor" stroke="none" />
    <path d="M12 4.6v1M12 18.4v1M4.6 12h1M18.4 12h1" />
  </>,
  arc: <>
    <path d="M5.5 18c0-6 2.8-11 6.5-11s6.5 5 6.5 11" />
    <path d="M8.5 18c0-3.7 1.5-6.5 3.5-6.5s3.5 2.8 3.5 6.5" opacity=".55" />
  </>,
  browser: <>
    <circle cx="12" cy="12" r="7.4" />
    <path d="M4.8 12h14.4M12 4.7c-4.5 4.7-4.5 9.9 0 14.6 4.5-4.7 4.5-9.9 0-14.6Z" />
  </>,
  "generic-app": <>
    <rect x="5" y="5" width="14" height="14" rx="4" />
    <circle cx="12" cy="12" r="2.2" fill="currentColor" stroke="none" />
  </>,
};

function compactId(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9]+/g, "");
}

export function providerBrandId(providerId: string): ProviderBrandMarkId {
  const id = compactId(providerId);
  if (!id) return "generic-provider";
  if (id.includes("claudecode")) return "claude-code";
  if (id.includes("opencode")) return "opencode";
  if (id.includes("openrouter")) return "openrouter";
  if (id.includes("anthropic") || id.includes("claude")) return "anthropic";
  if (id.includes("gemini") || id.includes("google")) return "gemini";
  if (id.includes("assembly")) return "assemblyai";
  if (id.includes("deepgram")) return "deepgram";
  if (id.includes("soniox")) return "soniox";
  if (id.includes("muse") || id.includes("meta")) return "muse";
  if (id.includes("openai") && !id.includes("compatible")) return "openai";
  if (id.includes("groq")) return "groq";
  if (id.includes("cohere")) return "cohere";
  if (id === "codex" || id.includes("codex")) return "codex";
  if (id === "pi" || id.endsWith("forpi")) return "pi";
  if (id === "omp" || id.includes("ohmypi")) return "omp";
  if (id === "fx" || id.endsWith("fx")) return "fx";
  if (id === "agy" || id.includes("antigravity")) return "agy";
  if (id.includes("custom") || id.includes("server") || id.includes("compatible")) return "custom";
  return "generic-provider";
}

export function appBrandId(appName: string): AppBrandMarkId {
  const app = appName.toLowerCase();
  if (app.includes("slack")) return "slack";
  if (app.includes("cursor")) return "cursor";
  if (app.includes("claude")) return "claude";
  if (app.includes("linear")) return "linear";
  if (app.includes("notes") || app.includes("apple.notes") || /notepad|onenote/.test(app)) return "notes";
  if (app.includes("visual studio code") || app.includes("vscode") || app.includes("com.microsoft.vscode") || /(?:^|[\s/.-])code(?:$|[\s/.-])/.test(app)) return "vscode";
  if (app.includes("iterm") || app.includes("terminal") || app.includes("ghostty") || app.includes("warp") || app.includes("alacritty") || app.includes("kitty") || app.includes("wezterm") || app.includes("powershell") || app.includes("command prompt")) return "terminal";
  if (app.includes("mail") || app.includes("outlook") || app.includes("gmail")) return "mail";
  if (app.includes("chrome")) return "chrome";
  if (app.includes("safari")) return "safari";
  if (/(?:^|[\s/.-])arc(?:$|[\s/.-])/.test(app)) return "arc";
  if (app.includes("browser") || app.includes("firefox") || app.includes("edge") || app.includes("brave") || /\b(?:vivaldi|opera|zen)\b/.test(app)) return "browser";
  return "generic-app";
}

function BrandTile({ id, tint, size = 7, className, children }: {
  id: string;
  tint: string;
  size?: MarkSize;
  className?: string;
  children: ReactNode;
}) {
  return (
    <span
      aria-hidden="true"
      data-brand={id}
      className={cn(
        "inline-flex shrink-0 items-center justify-center rounded-[8px] border text-foreground shadow-2xs",
        size === 8 ? "size-8" : size === 4 ? "size-4 rounded-[5px]" : "size-7",
        className,
      )}
      style={{
        backgroundColor: `color-mix(in oklab, ${tint} 10%, var(--card))`,
        borderColor: `color-mix(in oklab, ${tint} 22%, var(--border))`,
      }}
    >
      <svg viewBox="0 0 24 24" className={size === 4 ? "size-3" : "size-[18px]"} fill="none" stroke="currentColor"
        strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" focusable="false">
        {children}
      </svg>
    </span>
  );
}

export function ProviderBrandIcon({ providerId, size = 7, className }: {
  providerId: string;
  size?: MarkSize;
  className?: string;
}) {
  const id = providerBrandId(providerId);
  return <BrandTile id={`provider-${id}`} tint={providerTints[id]} size={size} className={className}>{providerMarks[id]}</BrandTile>;
}

export function AppBrandIcon({ appName, size = 7, className }: {
  appName: string;
  size?: MarkSize;
  className?: string;
}) {
  const id = appBrandId(appName);
  return <BrandTile id={`app-${id}`} tint={appTints[id]} size={size} className={className}>{appMarks[id]}</BrandTile>;
}
