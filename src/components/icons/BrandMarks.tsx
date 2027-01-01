import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

// Maker and provider marks are inline copies of published artwork:
// - NVIDIA, Cohere, OpenAI, Groq and AssemblyAI paths from Lobe Icons
//   (https://github.com/lobehub/lobe-icons), MIT License, Copyright (c) 2023 LobeHub.
// - Telegram, Deepgram, Meta and Google Gemini paths from Simple Icons
//   (https://simpleicons.org), CC0 1.0.
// - Moondream and Soniox are drawn from those makers' own logos.
// The names and logos remain trademarks of their owners.

export type ProviderBrandMarkId =
  | "soniox" | "deepgram" | "muse" | "assemblyai" | "openai" | "groq" | "cohere"
  | "gemini" | "anthropic" | "openrouter" | "custom" | "claude-code" | "codex"
  | "opencode" | "pi" | "omp" | "fx" | "agy" | "generic-provider"
  // Makers of on-device models with no cloud account of their own.
  | "nvidia" | "moondream" | "telegram";

export type AppBrandMarkId =
  | "slack" | "cursor" | "claude" | "mail" | "linear" | "notes" | "vscode" | "terminal"
  | "chrome" | "safari" | "arc" | "browser" | "generic-app";

type MarkSize = 4 | 7 | 8;

const providerTints: Record<ProviderBrandMarkId, string> = {
  soniox: "#1881ff", deepgram: "#13ef93", muse: "#0668e1", assemblyai: "#4f6df5",
  openai: "#8a8a86", groq: "#f55036", cohere: "#ff7759", gemini: "#3186ff",
  nvidia: "#76b900", moondream: "#8fa9c4", telegram: "#26a5e4",
  anthropic: "#d97757", openrouter: "#6470f3", custom: "#6f7b86", "claude-code": "#d97757",
  codex: "#10a37f", opencode: "#7371fc", pi: "#e05d9d", omp: "#00a6a6", fx: "#0f9ed5",
  agy: "#6b7cff", "generic-provider": "#6f7b86",
};

/** The mark's own colour, kept inside the tile. Unlisted marks use the text colour. */
const providerInks: Partial<Record<ProviderBrandMarkId, string>> = {
  soniox: "text-[#1881FF]",
  deepgram: "text-foreground dark:text-[#13EF93]",
  muse: "text-[#0668E1] dark:text-[#4A9BFF]",
  assemblyai: "text-[#2545D3] dark:text-[#8C9DF2]",
  groq: "text-[#F55036]",
  cohere: "text-[#39594D] dark:text-[#7FA697]",
  gemini: "text-[#3186FF]",
  nvidia: "text-[#74B71B]",
  telegram: "text-[#26A5E4]",
};

/** The tile's hover name, for marks that stand for a company. */
const providerNames: Partial<Record<ProviderBrandMarkId, string>> = {
  soniox: "Soniox", deepgram: "Deepgram", muse: "Meta", assemblyai: "AssemblyAI",
  openai: "OpenAI", groq: "Groq", cohere: "Cohere", gemini: "Google Gemini",
  anthropic: "Anthropic", openrouter: "OpenRouter",
  nvidia: "NVIDIA", moondream: "Moondream", telegram: "Telegram",
};

const appTints: Record<AppBrandMarkId, string> = {
  slack: "#36c5f0", cursor: "#7c6cff", claude: "#d97757", mail: "#4d8df7", linear: "#5e6ad2",
  notes: "#f7c948", vscode: "#2f9ff2", terminal: "#59636e", chrome: "#ea4335",
  safari: "#2f9ff2", arc: "#ff5a5f", browser: "#64748b", "generic-app": "#737373",
};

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
  soniox: <g fill="currentColor" stroke="none">
    <path transform="translate(3 -3.4) scale(.29)" d="M0 76.8292L8.04997 63.4369C15.1018 68.2199 22.8297 70.6608 29.1731 70.6608C32.9083 70.6608 34.6149 69.5063 34.6149 67.2963V67.0654C34.6149 64.6244 31.2017 63.5688 24.7295 61.6886C12.5902 58.423 2.93019 54.2338 2.93019 41.5342V41.2703C2.93019 27.878 13.3952 20.3901 27.5631 20.3901C36.5469 20.3901 45.8527 23.062 52.9044 27.746L45.5307 41.7321C39.1551 38.1036 32.2321 35.8936 27.3699 35.8936C24.0855 35.8936 22.3789 37.18 22.3789 38.9283V39.1592C22.3789 41.6002 25.8887 42.7876 32.3609 44.7668C44.5003 48.2633 54.1602 52.5845 54.1602 64.8223V65.0532C54.1602 78.9403 44.0495 86.1643 29.0443 86.1643C18.7403 86.1313 8.53297 83.1296 0 76.8292Z" />
  </g>,
  deepgram: <g fill="currentColor" stroke="none">
    <path d="M0 21.326c3.731-.777 4.477-2.269 4.477-6.373V9.047c0-4.104-.746-5.596-4.477-6.373L.684.497c2.86.622 4.197.622 5.534.622 1.088 0 2.176-.124 3.233-.249 1.057-.124 2.114-.248 3.233-.248C19.119.622 24 5.409 24 12s-4.881 11.378-11.316 11.378c-1.119 0-2.176-.124-3.233-.248-1.057-.125-2.145-.249-3.233-.249-1.337 0-2.674 0-5.534.622zm12.684-.404c4.321 0 6.839-3.326 6.839-8.922s-2.518-8.922-6.839-8.922c-2.674 0-4.352 1.461-4.352 5.969v5.906c0 4.508 1.678 5.969 4.352 5.969" />
  </g>,
  muse: <g fill="currentColor" stroke="none">
    <path d="M6.915 4.03c-1.968 0-3.683 1.28-4.871 3.113C.704 9.208 0 11.883 0 14.449c0 .706.07 1.369.21 1.973a6.624 6.624 0 0 0 .265.86 5.297 5.297 0 0 0 .371.761c.696 1.159 1.818 1.927 3.593 1.927 1.497 0 2.633-.671 3.965-2.444.76-1.012 1.144-1.626 2.663-4.32l.756-1.339.186-.325c.061.1.121.196.183.3l2.152 3.595c.724 1.21 1.665 2.556 2.47 3.314 1.046.987 1.992 1.22 3.06 1.22 1.075 0 1.876-.355 2.455-.843a3.743 3.743 0 0 0 .81-.973c.542-.939.861-2.127.861-3.745 0-2.72-.681-5.357-2.084-7.45-1.282-1.912-2.957-2.93-4.716-2.93-1.047 0-2.088.467-3.053 1.308-.652.57-1.257 1.29-1.82 2.05-.69-.875-1.335-1.547-1.958-2.056-1.182-.966-2.315-1.303-3.454-1.303zm10.16 2.053c1.147 0 2.188.758 2.992 1.999 1.132 1.748 1.647 4.195 1.647 6.4 0 1.548-.368 2.9-1.839 2.9-.58 0-1.027-.23-1.664-1.004-.496-.601-1.343-1.878-2.832-4.358l-.617-1.028a44.908 44.908 0 0 0-1.255-1.98c.07-.109.141-.224.211-.327 1.12-1.667 2.118-2.602 3.358-2.602zm-10.201.553c1.265 0 2.058.791 2.675 1.446.307.327.737.871 1.234 1.579l-1.02 1.566c-.757 1.163-1.882 3.017-2.837 4.338-1.191 1.649-1.81 1.817-2.486 1.817-.524 0-1.038-.237-1.383-.794-.263-.426-.464-1.13-.464-2.046 0-2.221.63-4.535 1.66-6.088.454-.687.964-1.226 1.533-1.533a2.264 2.264 0 0 1 1.088-.285z" />
  </g>,
  assemblyai: <g fill="currentColor" stroke="none">
    <path d="M10.595 1.5a3.695 3.695 0 00-3.444 2.355L0 22.26h5.432l5.629-14.486h.002a.96.96 0 011.782 0h.75V4.835h-1.393L13.498 1.5h-2.902z" />
    <path fill="#566DE8" d="M7.151 3.855a3.695 3.695 0 013.26-2.35l-.002-.005H13.405c1.524 0 2.893.936 3.444 2.355L24 22.26h-5.525L11.54 4.413a2.528 2.528 0 00-4.609.006l.22-.564z" />
  </g>,
  openai: <g fill="currentColor" stroke="none">
    <path fillRule="evenodd" d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z" />
  </g>,
  groq: <g fill="currentColor" stroke="none">
    <path fillRule="evenodd" d="M12.036 2c-3.853-.035-7 3-7.036 6.781-.035 3.782 3.055 6.872 6.908 6.907h2.42v-2.566h-2.292c-2.407.028-4.38-1.866-4.408-4.23-.029-2.362 1.901-4.298 4.308-4.326h.1c2.407 0 4.358 1.915 4.365 4.278v6.305c0 2.342-1.944 4.25-4.323 4.279a4.375 4.375 0 01-3.033-1.252l-1.851 1.818A7 7 0 0012.029 22h.092c3.803-.056 6.858-3.083 6.879-6.816v-6.5C18.907 4.963 15.817 2 12.036 2z" />
  </g>,
  cohere: <g fill="currentColor" stroke="none">
    <path fillRule="evenodd" clipRule="evenodd" d="M8.128 14.099c.592 0 1.77-.033 3.398-.703 1.897-.781 5.672-2.2 8.395-3.656 1.905-1.018 2.74-2.366 2.74-4.18A4.56 4.56 0 0018.1 1H7.549A6.55 6.55 0 001 7.55c0 3.617 2.745 6.549 7.128 6.549z" />
    <path fill="#D18EE2" fillRule="evenodd" clipRule="evenodd" d="M9.912 18.61a4.387 4.387 0 012.705-4.052l3.323-1.38c3.361-1.394 7.06 1.076 7.06 4.715a5.104 5.104 0 01-5.105 5.104l-3.597-.001a4.386 4.386 0 01-4.386-4.387z" />
    <path fill="#FF7759" d="M4.776 14.962A3.775 3.775 0 001 18.738v.489a3.776 3.776 0 007.551 0v-.49a3.775 3.775 0 00-3.775-3.775z" />
  </g>,
  gemini: <g fill="currentColor" stroke="none">
    <path d="M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81" />
  </g>,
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
  nvidia: <g fill="currentColor" stroke="none">
    <path d="M10.212 8.976V7.62c.127-.01.256-.017.388-.021 3.596-.117 5.957 3.184 5.957 3.184s-2.548 3.647-5.282 3.647a3.227 3.227 0 01-1.063-.175v-4.109c1.4.174 1.681.812 2.523 2.258l1.873-1.627a4.905 4.905 0 00-3.67-1.846 6.594 6.594 0 00-.729.044m0-4.476v2.025c.13-.01.259-.019.388-.024 5.002-.174 8.261 4.226 8.261 4.226s-3.743 4.69-7.643 4.69c-.338 0-.675-.031-1.007-.092v1.25c.278.038.558.057.838.057 3.629 0 6.253-1.91 8.794-4.169.421.347 2.146 1.193 2.501 1.564-2.416 2.083-8.048 3.763-11.24 3.763-.308 0-.603-.02-.894-.048V19.5H24v-15H10.21zm0 9.756v1.068c-3.356-.616-4.287-4.21-4.287-4.21a7.173 7.173 0 014.287-2.138v1.172h-.005a3.182 3.182 0 00-2.502 1.178s.615 2.276 2.507 2.931m-5.961-3.3c1.436-1.935 3.604-3.148 5.961-3.336V6.523C5.81 6.887 2 10.723 2 10.723s2.158 6.427 8.21 7.015v-1.166C5.77 16 4.25 10.958 4.25 10.958h-.002z" />
  </g>,
  telegram: <g fill="currentColor" stroke="none">
    <path d="M11.944 0A12 12 0 0 0 0 12a12 12 0 0 0 12 12 12 12 0 0 0 12-12A12 12 0 0 0 12 0a12 12 0 0 0-.056 0zm4.962 7.224c.1-.002.321.023.465.14a.506.506 0 0 1 .171.325c.016.093.036.306.02.472-.18 1.898-.962 6.502-1.36 8.627-.168.9-.499 1.201-.82 1.23-.696.065-1.225-.46-1.9-.902-1.056-.693-1.653-1.124-2.678-1.8-1.185-.78-.417-1.21.258-1.91.177-.184 3.247-2.977 3.307-3.23.007-.032.014-.15-.056-.212s-.174-.041-.249-.024c-.106.024-1.793 1.14-5.061 3.345-.48.33-.913.49-1.302.48-.428-.008-1.252-.241-1.865-.44-.752-.245-1.349-.374-1.297-.789.027-.216.325-.437.893-.663 3.498-1.524 5.83-2.529 6.998-3.014 3.332-1.386 4.025-1.627 4.476-1.635z" />
  </g>,
  moondream: <g stroke="none" transform="translate(1 1) scale(.0722)">
    <circle cx="152.3" cy="137.5" r="143" fill="#FAFAF7" stroke="#111" strokeWidth="18" />
    <path d="M34 205a137 137 0 0 0 250-30C250 232 150 270 34 205Z" fill="#BFD0E0" />
    <circle cx="62" cy="172" r="21" fill="#F9CFCD" />
    <circle cx="243" cy="172" r="21" fill="#F9CFCD" />
    <path fill="#111" d="M98.4541 149.571C98.4541 140.178 92.1284 134.939 83.8219 134.939C76.41 134.939 68.3591 142.99 68.3591 149.571C68.3591 155.897 70.276 157.43 73.8542 157.43H90.7962C93.0326 157.43 98.4541 155.715 98.4541 149.571Z" />
    <path fill="#111" d="M206.384 149.571C206.384 140.178 212.71 134.939 221.016 134.939C228.428 134.939 236.479 142.99 236.479 149.571C236.479 155.897 234.562 157.43 230.984 157.43H214.042C211.806 157.43 206.384 155.715 206.384 149.571Z" />
    <path fill="#111" d="M166.12 160.753C166.12 166.887 160.625 174.171 151.168 174.171C141.201 174.171 135.961 165.353 135.961 160.753C135.961 156.152 133.661 155.705 131.488 155.705C129.657 155.215 126.632 156.203 127.144 164.075C127.782 173.915 138.389 184.011 153.341 184.011C169.954 184.011 176.088 166.631 176.088 160.753C176.088 157.43 173.404 155.705 171.168 155.705C168.932 155.705 166.12 156.919 166.12 160.753Z" />
  </g>,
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
  if (id.includes("nvidia")) return "nvidia";
  if (id.includes("moondream")) return "moondream";
  if (id.includes("telegram")) return "telegram";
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

function BrandTile({ id, tint, size = 7, title, glyphClassName, className, children }: {
  id: string;
  tint: string;
  title?: string;
  glyphClassName?: string;
  size?: MarkSize;
  className?: string;
  children: ReactNode;
}) {
  return (
    <span
      aria-hidden="true"
      title={title}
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
      <svg viewBox="0 0 24 24" className={cn(size === 4 ? "size-3" : size === 8 ? "size-5" : "size-[18px]", glyphClassName)} fill="none" stroke="currentColor"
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
  // Moondream's face is all detail; it needs two more pixels to read.
  const glyph = id === "moondream" && size !== 4 ? (size === 8 ? "size-[23px]" : "size-5") : undefined;
  return (
    <BrandTile
      id={`provider-${id}`}
      tint={providerTints[id]}
      size={size}
      title={providerNames[id]}
      glyphClassName={cn(providerInks[id], glyph)}
      className={className}
    >
      {providerMarks[id]}
    </BrandTile>
  );
}

export function AppBrandIcon({ appName, size = 7, className }: {
  appName: string;
  size?: MarkSize;
  className?: string;
}) {
  const id = appBrandId(appName);
  return <BrandTile id={`app-${id}`} tint={appTints[id]} size={size} className={className}>{appMarks[id]}</BrandTile>;
}
