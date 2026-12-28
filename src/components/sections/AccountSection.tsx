import { PageHeader, SettingsPage } from "@/components/settings/settings-ui";
import { useLicense } from "@/contexts/LicenseContext";
import { ask } from "@tauri-apps/plugin-dialog";

import { useEffect, useRef, useState } from "react";
import { LicenseKeyDialog } from "@/components/LicenseKeyDialog";
import { ActivateLicenseCard } from "@/components/sections/ActivateLicenseCard";
import { LicenseStatusCard } from "@/components/sections/LicenseStatusCard";
import { useLicenseReason } from "@/lib/license-reason";
import { isMacOS } from "@/lib/platform";

export function AccountSection({ embedded = false }: { embedded?: boolean } = {}) {
  const {
    status: lastStatus,
    checkFailed,
    isLoading,
    checkStatus,
    revalidateLicense,
    startTrial,
    activateLicense,
    deactivateLicense,
    openPurchasePage,
  } = useLicense();
  // A failed check never shows an older trial or expiry as current; only a paid licence keeps its last state.
  const status = checkFailed && lastStatus?.status !== "licensed" ? null : lastStatus;
  const [licenseKey, setLicenseKey] = useState("");
  const [isActivating, setIsActivating] = useState(false);
  const [keyWindowOpen, setKeyWindowOpen] = useState(false);

  const handleActivate = async () => {
    if (!licenseKey.trim()) return;

    setIsActivating(true);
    const error = await activateLicense(licenseKey.trim());
    setIsActivating(false);
    if (!error) setLicenseKey("");
  };

  const handleDeactivate = async () => {
    const confirmed = await ask("Dictation stops on this computer until you activate a license again. Your license stays yours: use the same key here or on another computer any time.", {
      title: "Deactivate License",
      kind: "warning",
      okLabel: "Deactivate",
      cancelLabel: "Cancel",
    });

    if (confirmed) {
      await deactivateLicense();
    }
  };

  // After a failed check, Buy now and the key field stay while a recheck runs.
  const isUnlicensed = status ? status.status !== "licensed" : !isLoading || checkFailed;

  // Opening the page rechecks the licence once, so it shows what recording sees now.
  const recheckOnOpen = useRef(checkStatus);
  useEffect(() => {
    void recheckOnOpen.current();
  }, []);
  const reason = useLicenseReason();

  return (
    <SettingsPage
      className={`${embedded ? "!p-0" : ""} gap-[18px] [&_button[data-slot=button]]:rounded-[10px] [&_input]:rounded-[10px]`}
    >
      {!embedded && (
        <PageHeader title="License" description="Trial status and lifetime Pro license." />
      )}
      {reason === "shortcut-before-trial" && status?.status === "none" && (
        <p className="text-[14.5px] text-foreground">
          You pressed your shortcut. Dictation starts with a 7-day trial or a license.
        </p>
      )}

      <LicenseStatusCard
        status={status}
        isLoading={isLoading}
        onCheckStatus={checkStatus}
        onRevalidate={revalidateLicense}
        onStartTrial={startTrial}
        onDeactivate={() => {
          void handleDeactivate();
        }}
      />

      {isUnlicensed && (
        <ActivateLicenseCard
          licenseKey={licenseKey}
          isActivating={isActivating}
          onLicenseKeyChange={setLicenseKey}
          onActivate={() => {
            void handleActivate();
          }}
          onPurchase={() => {
            void openPurchasePage();
            setKeyWindowOpen(true);
          }}
        />
      )}
      <LicenseKeyDialog
        open={keyWindowOpen}
        onOpenChange={setKeyWindowOpen}
        onActivate={(key) => activateLicense(key, { quiet: true })}
        onRecheck={checkStatus}
      />
    </SettingsPage>
  );
}
