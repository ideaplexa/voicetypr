import { isAgentCliProvider, isAgentCliReady, selectFastDefaultModel } from "@/components/polish/agentCli";
import { createLogger } from "@/lib/logger";
import type { AISettings } from "@/types/ai";
import type { AgentCliProbe, AiProvider, AIProviderModel } from "@/types/providers";
import { getErrorMessage } from "@/utils/error";
import { hasApiKey, saveApiKey } from "@/utils/keyring";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

const log = createLogger("onboarding");

export interface OnboardingPolishProvider {
  id: string;
  name: string;
  apiKeyUrl: string;
  kind: "app" | "account";
  ready: boolean;
  probing: boolean;
  detail: string;
}

const API_KEY_URLS: Record<string, string> = {
  openai: "https://platform.openai.com/api-keys",
  anthropic: "https://console.anthropic.com/settings/keys",
  gemini: "https://aistudio.google.com/apikey",
  groq: "https://console.groq.com/keys",
  openrouter: "https://openrouter.ai/keys",
};

const NAMES: Record<string, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  opencode: "OpenCode",
  pi: "pi",
  omp: "omp",
  fx: "fx",
  agy: "Antigravity",
  openai: "OpenAI",
  anthropic: "Anthropic",
  gemini: "Gemini",
  groq: "Groq",
  openrouter: "OpenRouter",
};

const AGENT_ORDER = ["claude-code", "codex", "opencode", "pi", "omp", "fx", "agy"];
const ACCOUNT_ORDER = ["openai", "anthropic", "gemini", "groq", "openrouter"];

/** The compact Polish connection used inside onboarding; it writes the same backend settings as Polish. */
export function useOnboardingPolish(active: boolean) {
  const [providers, setProviders] = useState<OnboardingPolishProvider[]>([]);
  const [connected, setConnected] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [using, setUsing] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const loadSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const load = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    try {
      const listed = await invoke<AiProvider[]>("list_ai_providers").catch(() => []);
      const listedIds = new Set(listed.map((provider) => provider.id));
      const rows = await Promise.all([
        ...AGENT_ORDER.filter((id) => listedIds.size === 0 || listedIds.has(id)).map(async (id) => {
          let probe: AgentCliProbe | null = null;
          try {
            probe = await invoke<AgentCliProbe>("probe_agent_cli", { provider: id, refresh: false });
          } catch (probeError) {
            log.error(`Probing ${id} failed:`, probeError);
          }
          const state = probe?.state ?? "missing";
          return {
            id,
            name: NAMES[id] ?? id,
            apiKeyUrl: "",
            kind: "app" as const,
            ready: isAgentCliReady(probe ?? undefined),
            probing: false,
            detail: state === "ready" ? "Ready" : state === "outdated" ? "Update needed" : state === "unsafe_launcher" ? "Launcher unsafe" : "Sign in or install",
          };
        }),
        ...ACCOUNT_ORDER.filter((id) => listedIds.size === 0 || listedIds.has(id)).map(async (id) => {
          let ready = false;
          try {
            ready = await hasApiKey(id);
          } catch (keyError) {
            log.error(`Checking ${id} key failed:`, keyError);
          }
          return {
            id,
            name: NAMES[id] ?? id,
            apiKeyUrl: API_KEY_URLS[id] ?? "",
            kind: "account" as const,
            ready,
            probing: false,
            detail: ready ? "Key saved" : "Paste an API key",
          };
        }),
      ]);
      if (!mountedRef.current || seq !== loadSeqRef.current) return;
      setProviders(rows);
    } finally {
      if (mountedRef.current && seq === loadSeqRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (active) void load();
  }, [active, load]);

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    void invoke<AISettings>("get_ai_settings")
      .then((settings) => {
        if (!cancelled && settings.enabled && settings.provider) setConnected(settings.provider);
      })
      .catch((settingsError) => log.error("Reading Polish settings failed:", settingsError));
    return () => {
      cancelled = true;
    };
  }, [active]);

  const enable = useCallback(async (providerId: string, key?: string) => {
    setUsing(providerId);
    setError(null);
    try {
      const provider = providers.find((item) => item.id === providerId);
      if (!provider) throw new Error("Choose a provider first");
      if (provider.kind === "account") {
        if (key?.trim()) await saveApiKey(providerId, key.trim());
        else if (!provider.ready) throw new Error(`Paste your ${provider.name} API key first`);
      } else if (!provider.ready) {
        throw new Error(`${provider.name} is not ready on this computer`);
      }

      let model = "";
      if (!isAgentCliProvider(providerId)) {
        const models = await invoke<AIProviderModel[]>("list_provider_models", { provider: providerId });
        model = selectFastDefaultModel(models)?.id ?? "";
        if (!model) throw new Error(`Voicetypr couldn’t load a ${provider.name} model. Try again.`);
      }
      await invoke("update_ai_settings", { enabled: true, provider: providerId, model });
      // Clean Dictation is the onboarding Polish style; detailed styles live in Polish after setup.
      await invoke("update_enhancement_options", { options: { preset: "CleanDictation" } });
      setConnected(providerId);
      setProviders((current) => current.map((item) => item.id === providerId ? { ...item, ready: true, detail: item.kind === "account" ? "Key saved" : "Ready" } : item));
      return true;
    } catch (connectError) {
      const message = getErrorMessage(connectError, "Voicetypr couldn’t connect Polish.");
      log.error("Connecting Polish in onboarding failed:", connectError);
      setError(
        message.includes("API key") ||
          message.includes("Paste") ||
          message.includes("couldn’t load") ||
          message.includes("is not ready") ||
          message.includes("Choose a provider")
          ? message
          : "That connection did not work. Check it and try again.",
      );
      return false;
    } finally {
      setUsing(null);
    }
  }, [providers]);

  return { providers, connected, loading, using, error, reload: load, enable };
}
