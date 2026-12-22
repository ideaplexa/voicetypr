import type { PolishSkippedReason } from "@/types/island-events";

/** Calm user-facing copy for content-free Polish fallback reason codes. */
export const POLISH_SKIPPED_REASON_COPY: Record<PolishSkippedReason, string> = {
  timeout: "Polish timed out",
  rate_limited: "Polish rate limit reached",
  network: "Polish unavailable",
  guard: "Polish not fully applied",
  changed_number: "Kept your words: Polish changed a number",
  changed_negation: "Kept your words: Polish changed the meaning",
  changed_language: "Kept your words: Polish switched language",
  changed_content: "Kept your words: Polish changed what you said",
  long_unpunctuated: "Kept your words: too long without a full stop",
  error: "Polish failed",
};

const EXTRA_REASON_COPY: Record<string, string> = {
  answered: POLISH_SKIPPED_REASON_COPY.guard,
  meta_reply: POLISH_SKIPPED_REASON_COPY.guard,
  changed_sentences: POLISH_SKIPPED_REASON_COPY.changed_content,
  cli_auth_required: "Sign in required",
  cli_outdated: "Update required",
  cli_error: "Polish failed",
  agent_cli: "Polish failed",
  missing_api_key: "Polish needs setup",
  invalid_api_key: "Polish sign-in or key was rejected",
  invalid_model: "Polish model unavailable",
  unsupported_provider: "Polish provider unavailable",
  service_unavailable: "Polish unavailable",
  bad_response: "Polish failed",
  internal: "Polish failed",
  canceled: "Polish canceled",
};

const PROVIDER_LABELS: Record<string, string> = {
  agy: "Antigravity",
  "claude-code": "Claude Code",
  omp: "oh-my-pi",
  opencode: "OpenCode",
  openai: "OpenAI",
  anthropic: "Anthropic",
  gemini: "Google Gemini",
  openrouter: "OpenRouter",
  codex: "Codex",
  fx: "fx",
  pi: "pi",
  custom: "Custom",
  "local-light": "Local Light",
};

const GUARD_REASONS = new Set([
  "guard",
  "answered",
  "meta_reply",
  "changed_number",
  "changed_negation",
  "changed_language",
  "changed_content",
  "changed_sentences",
  "long_unpunctuated",
]);

export function polishFallbackReasonCopy(reason: string): string {
  return (
    POLISH_SKIPPED_REASON_COPY[reason as PolishSkippedReason] ??
    EXTRA_REASON_COPY[reason] ??
    POLISH_SKIPPED_REASON_COPY.error
  );
}

export function polishProviderLabel(providerId: string | undefined): string | null {
  if (!providerId) return null;
  return (
    PROVIDER_LABELS[providerId] ??
    providerId
      .split(/[-_]+/)
      .filter(Boolean)
      .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
      .join(" ")
  );
}

/** History-line copy such as `Polish skipped (fx) · Kept your words: ...`. */
export function polishFallbackNotice(reason: string, providerId?: string): string {
  const outcome = GUARD_REASONS.has(reason) ? "Polish skipped" : "Polish failed";
  const provider = polishProviderLabel(providerId);
  return `${outcome}${provider ? ` (${provider})` : ""} · ${polishFallbackReasonCopy(reason)}`;
}
