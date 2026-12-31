import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { QRCodeSVG } from "qrcode.react";
import { QrCode } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";

export function PairPhone({ syncEnabled }: { syncEnabled: boolean }) {
  const [uri, setUri] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  async function reveal() {
    setBusy(true);
    setFailed(false);
    try {
      setUri(await invoke<string>("plugin:mobile-pairing|get_remote_pairing_qr_payload"));
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-3 px-4 py-3">
      <div className="flex items-center justify-between gap-4">
        <p className="text-xs text-muted-foreground">
          This QR code contains your sharing password. Only show it to devices you trust.
          {syncEnabled && " Anyone with the password can read and update your writing profile."}
        </p>
        <Button
          variant="outline"
          size="sm"
          disabled={busy}
          aria-expanded={Boolean(uri)}
          onClick={() => (uri ? setUri("") : void reveal())}
        >
          <QrCode className="size-3.5" />
          {uri ? "Hide" : "Pair phone"}
        </Button>
      </div>
      {failed && (
        <p role="alert" className="text-sm">
          Couldn’t create a code. Check your network and sharing settings.
        </p>
      )}
      {uri && (
        <div className="flex flex-col items-center gap-2 text-sm">
          <QRCodeSVG
            value={uri}
            size={320}
            marginSize={4}
            role="img"
            aria-label="Phone pairing code"
            className="h-auto max-w-full"
          />
          <p>Open Pair Desktop on your phone and scan this code.</p>
        </div>
      )}
    </div>
  );
}
