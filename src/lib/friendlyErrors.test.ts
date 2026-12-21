import { describe, expect, it } from "vitest";
import { friendlyModelError, GENERIC_MODEL_ERROR } from "./friendlyErrors";

describe("friendlyModelError", () => {
  it("explains unsupported CPUs without CPU feature jargon", () => {
    expect(friendlyModelError("This CPU cannot run ONNX models. AVX2, FMA and associated CPU features are required."))
      .toBe("This model doesn’t work on this PC. Choose another model.");
  });

  it("explains a stopped helper without sidecar jargon", () => {
    expect(friendlyModelError("Parakeet sidecar closed stdout before the protocol handshake"))
      .toBe("The speech engine stopped responding. Try again.");
  });

  it("explains a blocked macOS component without signing jargon", () => {
    expect(friendlyModelError("helper was blocked by Gatekeeper because it is unsigned"))
      .toBe("macOS blocked a speech component. Reinstall Voicetypr or try another model.");
  });

  it("explains verification and manager confirmation failures as an incomplete download", () => {
    for (const raw of [
      "verification_failed",
      "sha256 checksum did not match",
      "Whisper manager did not confirm the downloaded files",
    ]) {
      expect(friendlyModelError(raw)).toBe("Couldn’t finish downloading this model. Try again.");
    }
  });

  it("keeps familiar network, disk, permission and key failures actionable", () => {
    expect(friendlyModelError("network_error: connection timed out")).toBe("Check your internet connection and try again.");
    expect(friendlyModelError("No space left on device (os error 28)")).toBe("Not enough disk space. Free up space and try again.");
    expect(friendlyModelError("permission denied while writing model files")).toBe("Voicetypr can’t save files on this computer. Check permissions and try again.");
    expect(friendlyModelError("401 unauthorized API key")).toBe("The provider rejected your key. Check it and try again.");
  });

  it("uses the safe generic fallback for unrecognized technical strings", () => {
    expect(friendlyModelError("whisper.cpp ggml_backend_buffer_type_usage failed at ggml.c:1842")).toBe(GENERIC_MODEL_ERROR);
    expect(friendlyModelError({ unexpected: "shape" })).toBe(GENERIC_MODEL_ERROR);
  });

  it("preserves already calm product copy and is idempotent", () => {
    expect(friendlyModelError("This computer is offline.")).toBe("This computer is offline.");
    expect(friendlyModelError("Not saved")).toBe("Not saved");
    expect(friendlyModelError("Shortcut 'Ctrl+Alt+F9' duplicates the primary recording hotkey"))
      .toBe("Shortcut 'Ctrl+Alt+F9' duplicates the primary recording hotkey");
    const friendly = friendlyModelError("AVX2 missing");
    expect(friendlyModelError(friendly)).toBe(friendly);
  });
});
