import type { SpeechModelEngine } from "@/types";
import cloudDelivery from "./cloudDelivery.json";

// Delivery per cloud provider. A Rust test holds cloudDelivery.json to the
// resolver in provider_capabilities/resolve.rs. Muse streams completed turns
// without tentative words. AssemblyAI realtime covers 32 languages.
const DELIVERY_LABELS = {
  live_words: "Shows words as you speak",
  live_turns: "Shows words as you speak, a sentence at a time",
  after_you_stop: "Shows words after you stop",
};

type DeliveryMode = keyof typeof DELIVERY_LABELS;

// JSON imports widen to `string`, so `satisfies` cannot check them.
const isDeliveryMode = (value: string | undefined): value is DeliveryMode =>
  value !== undefined && Object.prototype.hasOwnProperty.call(DELIVERY_LABELS, value);

export function cloudCapabilityLabel(engine: SpeechModelEngine): string {
  if (engine === "assemblyai") return "Shows words as you speak in 32 languages · Audio files";
  const delivery = (cloudDelivery as Partial<Record<SpeechModelEngine, string>>)[engine];
  return `${DELIVERY_LABELS[isDeliveryMode(delivery) ? delivery : "after_you_stop"]} · Audio files`;
}
