import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { open } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { beforeEach, expect, it, vi } from "vitest";
import { AudioUploadSection } from "../AudioUploadSection";
import { useUploadStore } from "@/state/upload";

type Handler = (event: { payload: unknown }) => void;
const listeners = vi.hoisted(() => new Map<string, Handler>());

vi.mock("sonner");
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-dialog");
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, handler: Handler) => {
    listeners.set(event, handler);
    return () => listeners.delete(event);
  }),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: { current_model: "base.en", current_model_engine: "whisper" } }),
}));
vi.mock("@/contexts/ModelAvailabilityContext", async () => {
  const actual = await vi.importActual<typeof import("@/hooks/useModelAvailability")>(
    "@/hooks/useModelAvailability",
  );
  return { useModelAvailabilityContext: actual.useModelAvailability };
});

const fire = (event: string, payload: unknown = null) => act(async () => listeners.get(event)?.({ payload }));

beforeEach(() => {
  vi.clearAllMocks();
  listeners.clear();
  useUploadStore.getState().reset();
});

it("lights up while a file is over the window and settles when it leaves", async () => {
  render(<AudioUploadSection />);
  await waitFor(() => expect(listeners.has("tauri://drag-enter")).toBe(true));
  await fire("tauri://drag-enter", { paths: ["/audio/a.mp3"] });
  expect(screen.getByText("Drop your audio or video file here")).toBeInTheDocument();
  await fire("tauri://drag-leave");
  expect(screen.queryByText("Drop your audio or video file here")).not.toBeInTheDocument();
});

it("says which file it took when several are dropped", async () => {
  render(<AudioUploadSection />);
  await waitFor(() => expect(listeners.has("tauri://drag-drop")).toBe(true));
  await fire("tauri://drag-drop", { paths: ["/audio/a.mp3", "/audio/b.mp3"], position: { x: 0, y: 0 } });
  expect(useUploadStore.getState().selectedFile?.path).toBe("/audio/a.mp3");
  expect(toast.info).toHaveBeenCalledWith("One file at a time. Only the first file you dropped was added.");
});

it("opens the file picker once from the area or its button", async () => {
  vi.mocked(open).mockResolvedValue(null);
  render(<AudioUploadSection />);
  fireEvent.click(screen.getByText("or click to browse"));
  await waitFor(() => expect(open).toHaveBeenCalledTimes(1));
  fireEvent.click(screen.getByRole("button", { name: "Select File" }));
  await waitFor(() => expect(open).toHaveBeenCalledTimes(2));
});
