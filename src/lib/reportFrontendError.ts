import { invoke } from "@tauri-apps/api/core";

export function reportFrontendError(error: Error) {
  void invoke("report_frontend_error", {
    name: error?.name ?? "Error",
    message: error?.message ?? String(error),
  }).catch(() => undefined);
}
