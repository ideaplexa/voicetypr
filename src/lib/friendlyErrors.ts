import { getErrorMessage } from "@/utils/error";

export const GENERIC_MODEL_ERROR = "Something went wrong. Try again or choose another model.";

const CPU_UNSUPPORTED = "This model doesn’t work on this PC. Choose another model.";
const ENGINE_STOPPED = "The speech engine stopped responding. Try again.";
const MACOS_BLOCKED = "macOS blocked a speech component. Reinstall Voicetypr or try another model.";
const DOWNLOAD_INCOMPLETE = "Couldn’t finish downloading this model. Try again.";
const NETWORK_PROBLEM = "Check your internet connection and try again.";
const DISK_FULL = "Not enough disk space. Free up space and try again.";
const PERMISSION_PROBLEM = "Voicetypr can’t save files on this computer. Check permissions and try again.";
const KEY_REJECTED = "The provider rejected your key. Check it and try again.";

const friendlyMessages = new Set([
  GENERIC_MODEL_ERROR,
  CPU_UNSUPPORTED,
  ENGINE_STOPPED,
  MACOS_BLOCKED,
  DOWNLOAD_INCOMPLETE,
  NETWORK_PROBLEM,
  DISK_FULL,
  PERMISSION_PROBLEM,
  KEY_REJECTED,
]);

const hasAny = (text: string, words: readonly string[]) => words.some((word) => text.includes(word));

const technicalSurface = /(?:\berror\b|\bfailed\b|\bexception\b|\bpanic\b|\bcode\b|os error|stack|trace|runtime|manager|onnx|avx2|checksum|sha-?256|\bhash\b|verification|\bfma\b|sidecar|quarantine|whisper manager|_|\/|\\|0x[0-9a-f]+|[{}[\]])/i;

/** Turn a raw model or speech-engine failure into copy that is safe to show in product UI. */
export function friendlyModelError(error: unknown, fallback = GENERIC_MODEL_ERROR): string {
  const raw = getErrorMessage(error, fallback).trim();
  if (!raw) return fallback;
  if (friendlyMessages.has(raw) || raw === fallback) return raw;

  const text = raw.toLowerCase();
  if (
    hasAny(text, ["avx2", "fma", "cpu features", "instruction set"])
    || (text.includes("cpu") && hasAny(text, ["unsupported", "not supported", "cannot run"]))
  ) {
    return CPU_UNSUPPORTED;
  }
  if (hasAny(text, ["quarantine", "gatekeeper", "unsigned", "notariz", "code sign", "malware", "cannot be opened because"])) {
    return MACOS_BLOCKED;
  }
  if (
    hasAny(text, ["sidecar", "helper", "ipc", "stdio", "stdout", "process exited", "stopped responding"])
    || (text.includes("whisper manager") && !text.includes("download"))
  ) {
    return ENGINE_STOPPED;
  }

  if (hasAny(text, ["no space", "disk full", "not enough space", "storage full", "out of disk"])) {
    return DISK_FULL;
  }
  if (hasAny(text, ["permission denied", "access is denied", "operation not permitted", "read-only", "readonly"])) {
    return PERMISSION_PROBLEM;
  }
  if (hasAny(text, ["api key", "unauthorized", "forbidden", "invalid key", "key rejected", "401", "403"])) {
    return KEY_REJECTED;
  }
  if (hasAny(text, ["network", "connection", "connect", "dns", "timed out", "timeout", "http", "tls", "certificate", "rate limit", "error sending request"])) {
    return NETWORK_PROBLEM;
  }
  // Already-calm product copy can pass through; opaque technical strings cannot.
  if (/^[A-Z]/.test(raw) && raw.length <= 120 && !technicalSurface.test(raw)) return raw;

  if (
    hasAny(text, ["verification", "verify", "checksum", "sha256", "sha-256", "hash", "did not confirm", "confirmation", "corrupt", "incomplete", "download"])
    || (text.includes("manager") && text.includes("confirm"))
  ) {
    return DOWNLOAD_INCOMPLETE;
  }
  return fallback;
}
