import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { TinyAsrPacks, packList, type Pack } from "@/components/sections/models/TinyAsrPacks";
import catalog from "../../../../src-tauri/src/tinyasr/catalog.json";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));
const packs: Pack[] = catalog.packs.map(({ id, languages, sizeBytes }) => ({
  id,
  languages,
  downloadBytes: sizeBytes,
  diskBytes: 0,
  installed: false,
}));

describe("TinyASR packs", () => {
  it("finds all 73 languages, prioritizing installed matches and supporting Bangla aliases", () => {
    expect(packs).toHaveLength(38);
    const codes = new Set(packs.flatMap((p) => p.languages));
    expect(codes.size).toBe(73);
    for (const code of codes) expect(packList(packs, code, "")[0].languages).toContain(code);
    expect(packList(packs, "bn", "Bangla")[0].id).toBe("bn");
    const installed = packs.map((p) => ({ ...p, installed: p.id.startsWith("gu-") }));
    expect(packList(installed, "bn", "bengali")[0].installed).toBe(true);
    expect(packList(packs, "hi", "Japanese").map((p) => p.id)).toEqual(["ja"]);
  });
  it("shows a missing pack and updates its actual disk size after download and removal", async () => {
    let installed = false;
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "change_tinyasr_pack") {
        installed = (args as { download: boolean }).download;
        return;
      }
      return packs.map((p) =>
        p.id === "bn" && installed ? { ...p, installed, diskBytes: 42000000 } : p,
      );
    });
    const refresh = vi.fn().mockResolvedValue(undefined);
    render(<TinyAsrPacks active language="bn" select={vi.fn()} refresh={refresh} />);
    expect(await screen.findByText("Download a pack for Bangla (Bengali).")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Search TinyASR languages"), {
      target: { value: "Bangla" },
    });
    fireEvent.click(screen.getByLabelText("Download Bangla (Bengali)"));
    expect(await screen.findByText("42.0 MB installed")).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "bn", download: true });
    fireEvent.click(screen.getByLabelText("Remove Bangla (Bengali)"));
    await waitFor(() => expect(refresh).toHaveBeenCalledTimes(2));
    expect(screen.queryByText("42.0 MB installed")).toBeNull();
  });
});
