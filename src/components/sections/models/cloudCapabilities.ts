import type { SpeechModelEngine } from "@/types";
import cloudDelivery from "./cloudDelivery.json";

// Delivery per cloud provider. A Rust test holds cloudDelivery.json to the
// resolver in provider_capabilities/resolve.rs. Muse streams completed turns
// without tentative words. AssemblyAI realtime covers 32 languages.
const DELIVERY_LABELS: Record<string, string> = {
  live_words: "Live",
  live_turns: "Live turns",
  after_you_stop: "After you stop",
};

export function cloudCapabilityLabel(engine: SpeechModelEngine): string {
  if (engine === "assemblyai") return "Live in 32 languages · File";
  const delivery = (cloudDelivery as Partial<Record<SpeechModelEngine, string>>)[engine];
  return `${DELIVERY_LABELS[delivery ?? "after_you_stop"]} · File`;
}
