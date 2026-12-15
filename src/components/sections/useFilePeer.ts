import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type FilePeer = { id: string; binding: string | null };

export function readFilePeer() {
  return invoke<FilePeer | null>("get_file_peer").catch(() => undefined);
}

export function useFilePeer() {
  const [active, setActive] = useState<FilePeer | null>();
  useEffect(() => {
    let read = 0;
    const refresh = async () => {
      const current = ++read;
      setActive(undefined);
      const peer = await readFilePeer();
      if (read === current) setActive(peer);
    };
    void refresh();
    const subscriptions = ["model-changed", "sharing-status-changed", "remote-server-status-changed"]
      .map((event) => listen(event, refresh));
    return () => {
      ++read;
      for (const unlisten of subscriptions) void unlisten.then((fn) => fn());
    };
  }, []);
  return active;
}
