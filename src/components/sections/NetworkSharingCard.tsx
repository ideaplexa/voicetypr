import { PairPhone } from "./network-sharing/PairPhone";
import { SharingControls } from "./network-sharing/SharingControls";
import { SharingStatusHeader } from "./network-sharing/SharingStatusHeader";
import { useSharingControls } from "./network-sharing/useSharingControls";
import { useSharingStatus } from "./network-sharing/useSharingStatus";
import { blockedNotice, useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { ConnectionSettingsPanel } from "./network-sharing/ConnectionSettingsPanel";
import { StartPasswordRow } from "./network-sharing/StartPasswordRow";
import { NO_NETWORK_SENTINEL, generateSharingPassword } from "./network-sharing/sharingUtils";
import { SettingsPaneCard, SettingsPaneRow } from "@/components/settings/settings-ui";
import { Button } from "@/components/settings/SettingsButton";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";
import { isMacOS, isWindows } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { useState } from "react";
import { ChevronDown, Copy, ShieldAlert } from "lucide-react";

const log = createLogger("network");

export function NetworkSharingCard({ pane = false }: { pane?: boolean } = {}) {
  const sharing = useSharingStatus();
  const { policy } = useEnterprisePolicy();
  const blocked = policy.disable_network_sharing ? blockedNotice(policy) : undefined;
  // A server still listed as running was stopped when the restriction began.
  const sharingOn = !blocked && sharing.status.enabled;
  const actions = useSharingControls({
    status: sharing.status,
    setStatus: sharing.setStatus,
    port: sharing.port,
    setPort: sharing.setPort,
    password: sharing.password,
    setPassword: sharing.setPassword,
    setShowPassword: sharing.setShowPassword,
    savedPort: sharing.savedPort,
    setSavedPort: sharing.setSavedPort,
    savedPassword: sharing.savedPassword,
    setSavedPassword: sharing.setSavedPassword,
    setLoading: sharing.setLoading,
    setSavingPort: sharing.setSavingPort,
    setSavingPassword: sharing.setSavingPassword,
    setSavingModelControl: sharing.setSavingModelControl,
    setSavingRemotePaste: sharing.setSavingRemotePaste,
    fetchStatus: sharing.fetchStatus,
    fetchFirewallStatus: sharing.fetchFirewallStatus,
    updateSettings: sharing.updateSettings,
  });

  // Sharing starts with a password unless the user turns it off or already saved one.
  const [startPassword, setStartPassword] = useState(generateSharingPassword);
  const [noPassword, setNoPassword] = useState(false);
  // The password this session started with, so it can still be read on the other computer.
  const [issuedPassword, setIssuedPassword] = useState<string | null>(null);
  const needsStartPassword =
    !blocked && !sharing.status.enabled && sharing.statusRead === "ready" && !sharing.status.password_configured;
  const toggleFromPane = async (checked: boolean) => {
    const issued = checked && needsStartPassword && !noPassword ? startPassword.trim() : "";
    const changed = await actions.handleToggleSharing(checked, issued);
    if (!changed) return;
    setIssuedPassword(issued || null);
    setStartPassword(generateSharingPassword());
  };

  const computer = isMacOS ? "Mac" : "PC";
  const primaryBinding = sharing.status.binding_results.find(
    (result) => result.success && result.ip !== "127.0.0.1" && result.ip !== NO_NETWORK_SENTINEL,
  );
  const primaryAddress = primaryBinding ? `${primaryBinding.ip}:${sharing.savedPort}` : null;
  const connectionSettingsProps = {
    enabled: sharing.status.enabled,
    port: sharing.port,
    savedPort: sharing.savedPort,
    password: sharing.password,
    savedPassword: sharing.savedPassword,
    showPassword: sharing.showPassword,
    savingPort: sharing.savingPort,
    savingPassword: sharing.savingPassword,
    savingModelControl: sharing.savingModelControl,
    savingRemotePaste: sharing.savingRemotePaste,
    passwordConfigured: sharing.status.password_configured,
    allowModelControl: sharing.status.allow_model_control,
    allowRemotePaste: sharing.status.allow_remote_paste,
    onPortChange: sharing.setPort,
    onPasswordChange: sharing.setPassword,
    onTogglePasswordVisibility: () => sharing.setShowPassword(!sharing.showPassword),
    onSavePort: () => {
      void actions.handleSavePort();
    },
    onSavePassword: async () => {
      const saved = await actions.handleSavePassword();
      if (saved) setIssuedPassword(null);
      return saved;
    },
    onToggleModelControl: (checked: boolean) => {
      void actions.handleToggleModelControl(checked);
    },
    onToggleRemotePaste: (checked: boolean) => {
      void actions.handleToggleRemotePaste(checked);
    },
  };

  const pairing = sharingOn && sharing.status.password_configured &&
    !sharing.loading && !sharing.savingPassword && !sharing.savingPort && (
      <PairPhone key={sharing.status.port} syncEnabled={!policy.disable_sync} />
    );
  const fingerprint = sharingOn && sharing.status.tls_fingerprint && (
    <div className="space-y-1 px-4 py-3 text-sm">
      <p>Server fingerprint (SHA-256)</p>
      <code className="block select-text break-all text-xs">{sharing.status.tls_fingerprint}</code>
    </div>
  );

  // A firewall that may be in the way is shown with the address, not tucked away.
  const firewallAttention =
    sharing.firewallCheck.state === "blocked" || sharing.firewallCheck.state === "unknown";
  const firewallRow = (
    <SettingsPaneRow
      title="Firewall"
      description={
        <span
          data-firewall-status={sharing.firewallCheck.state}
          className="inline-flex items-center gap-2 text-foreground"
        >
          <span
            aria-hidden
            className={cn(
              "size-1.5 rounded-full",
              sharing.firewallCheck.state === "blocked" ||
                sharing.firewallCheck.state === "unknown"
                ? "bg-warn"
                : sharing.firewallCheck.state === "allowed"
                  ? "bg-sage"
                  : "bg-muted-foreground",
            )}
          />
          {sharing.firewallCheck.state === "checking"
            ? "Checking firewall…"
            : sharing.firewallCheck.state === "blocked"
              ? "Firewall may block connections"
              : sharing.firewallCheck.state === "unknown"
                ? "Couldn't check the firewall"
                : "Incoming connections are allowed."}
        </span>
      }
      control={
        <div className="flex gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={async () => {
              try {
                await invoke("open_firewall_settings");
              } catch (error) {
                log.error("Failed to open firewall settings:", error);
                const settingsPath = isMacOS
                  ? "System Settings > Network > Firewall"
                  : isWindows
                    ? "Control Panel > Windows Firewall"
                    : "your firewall settings";
                toast.error(
                  `Could not open Firewall settings. Please open ${settingsPath} manually.`,
                );
              }
            }}
          >
            Open
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              toast.info("Checking firewall status...");
              void sharing.fetchFirewallStatus();
            }}
          >
            Check again
          </Button>
        </div>
      }
    />
  );

  if (pane)
    return (
      <div className="flex flex-col gap-3">
        <SettingsPaneCard>
          <SharingStatusHeader
            pane
            blocked={blocked}
            enabled={sharing.status.enabled}
            loading={
              sharing.loading ||
              sharing.statusRead === "loading" ||
              (needsStartPassword && !noPassword && !startPassword.trim())
            }
            hostLicenseRefusal={sharing.status.host_license_refusal}
            activeRemoteServer={sharing.activeRemoteServer}
            hasShareableModel={sharing.hasShareableModel}
            currentSelectionShareable={sharing.currentSelectionShareable}
            modelDisplayName={sharing.modelDisplayName}
            onToggleSharing={(checked) => {
              void toggleFromPane(checked);
            }}
          />
          {needsStartPassword ? (
            <StartPasswordRow
              password={startPassword}
              noPassword={noPassword}
              disabled={sharing.loading}
              onPasswordChange={setStartPassword}
              onNoPasswordChange={setNoPassword}
              onCopy={() => void actions.copyPassword(startPassword.trim())}
            />
          ) : !blocked && !sharing.status.enabled && sharing.status.password_configured ? (
            <SettingsPaneRow
              title="Password"
              description="Your saved password will be used. You can change it once sharing is on."
            />
          ) : null}
          {sharingOn ? (
            <>
              <SettingsPaneRow
                title={sharing.status.server_name ?? `This ${computer}`}
                description={primaryAddress ?? "No network address available"}
                control={
                  <Button
                    variant="outline"
                    size="sm"
                    aria-label={primaryAddress ? `Copy address ${primaryAddress}` : "Copy address"}
                    disabled={!primaryBinding}
                    onClick={() => {
                      if (primaryBinding) actions.copyAddress(primaryBinding.ip);
                    }}
                  >
                    <Copy className="size-3.5" />
                    Copy address
                  </Button>
                }
              />
              {issuedPassword ? (
                <SettingsPaneRow
                  title="Password for the other computer"
                  description={<code className="select-text font-mono text-foreground">{issuedPassword}</code>}
                  control={
                    <Button
                      variant="outline"
                      size="sm"
                      aria-label="Copy password"
                      onClick={() => void actions.copyPassword(issuedPassword)}
                    >
                      <Copy className="size-3.5" />
                      Copy
                    </Button>
                  }
                />
              ) : null}
              {pairing}
              <ConnectionSettingsPanel pane rows="password" {...connectionSettingsProps} />
              <SettingsPaneRow
                title="Connected devices"
                description={
                  sharing.status.active_connections === 0
                    ? "No devices connected."
                    : sharing.status.active_connections === 1
                      ? `Using ${sharing.sharedModelDisplayName ?? "the selected model"} on this ${computer}.`
                      : `${sharing.status.active_connections} devices are using this ${computer}.`
                }
                control={
                  <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                    <span
                      aria-hidden
                      className={cn(
                        "size-1.5 rounded-full",
                        sharing.status.active_connections > 0 ? "bg-sage" : "bg-muted-foreground",
                      )}
                    />
                    {sharing.status.active_connections > 0 ? "Connected" : "None"}
                  </span>
                }
              />
              {firewallAttention ? (
                <>
                  {firewallRow}
                  <p className="pb-3 text-xs text-muted-foreground">
                    If the other computer can&apos;t connect:{" "}
                    {isMacOS
                      ? "press Open, choose Options, and set Voicetypr to Allow incoming connections."
                      : "press Open, choose Allow an app through the firewall, and tick Voicetypr for Private networks."}
                  </p>
                </>
              ) : null}
            </>
          ) : null}
        </SettingsPaneCard>

        {sharingOn ? (
          <div className="flex gap-3 rounded-[12px] border border-warn/25 bg-warn-bg px-4 py-3 text-[12.5px] leading-[18px] text-foreground">
            <ShieldAlert className="mt-0.5 size-4 shrink-0 text-warn" />
            <div>
              <p className="font-medium">Only share on a network you trust</p>
              <p className="mt-0.5 text-muted-foreground">
                {sharing.status.password_configured
                  ? "The first time you connect, check that the security code matches on both computers."
                  : "Without a password, anyone who can reach this computer can use it. The first time you connect, check that the security code matches on both computers."}
              </p>
            </div>
          </div>
        ) : null}

        {sharingOn ? (() => {
          const externalBindings = sharing.status.binding_results.filter(
            (result) => result.ip !== "127.0.0.1" && result.ip !== NO_NETWORK_SENTINEL,
          );
          const hasFailedBinding = externalBindings.some((result) => !result.success);
          const detailsSummary = hasFailedBinding
            ? "Some network addresses could not be used."
            : "Security code, firewall check, model changes";
          return (
          <SettingsPaneCard className="py-0">
            <Collapsible>
              <CollapsibleTrigger
                aria-label="Connection details"
                className="flex w-full items-center justify-between gap-4 py-4 text-left [&[aria-expanded=true]>svg]:rotate-180"
              >
                <span>
                  <span className="flex items-center gap-2 text-[13.5px] font-medium text-foreground">
                    Connection details
                    {hasFailedBinding ? (
                      <span aria-hidden className="size-1.5 rounded-full bg-warn" />
                    ) : null}
                  </span>
                  <span
                    className={cn(
                      "mt-0.5 block text-xs",
                      hasFailedBinding ? "text-warn" : "text-muted-foreground",
                    )}
                  >
                    {detailsSummary}
                  </span>
                </span>
                <ChevronDown className="size-4 shrink-0 text-muted-foreground" aria-hidden />
              </CollapsibleTrigger>
              <CollapsibleContent>
                <div className="pb-2">
                  {sharing.status.tls_fingerprint ? (
                    <SettingsPaneRow
                      title="Security code"
                      description={
                        <code className="block select-text break-all font-mono text-xs">
                          {sharing.status.tls_fingerprint}
                        </code>
                      }
                    />
                  ) : null}
                  <div className="border-t border-border py-3">
                    <p className="text-[13.5px] font-medium text-foreground">Network addresses</p>
                    <div className="mt-2 space-y-1.5">
                      {externalBindings.length === 0 ? (
                        <p className="text-xs text-muted-foreground">
                          No local network addresses found. Connect to Wi-Fi or Ethernet.
                        </p>
                      ) : (
                        externalBindings.map((result) => (
                          <div
                            key={`${result.ip}:${result.interface_name ?? ""}`}
                            className="flex items-center justify-between gap-3 text-xs"
                          >
                            <code className="font-mono text-foreground">
                              {result.ip}:{sharing.savedPort}
                            </code>
                            <div className="flex items-center gap-2">
                              <span
                                className={result.success ? "text-muted-foreground" : "text-warn"}
                              >
                                {result.success
                                  ? (result.interface_name ?? "Available")
                                  : (result.error ?? "Could not use this address")}
                              </span>
                              {result.success ? (
                                <Button
                                  variant="ghost"
                                  size="sm"
                                  className="h-6 px-2 text-xs"
                                  aria-label={`Copy ${result.ip}:${sharing.savedPort}`}
                                  onClick={() => actions.copyAddress(result.ip)}
                                >
                                  <Copy className="size-3" />
                                  Copy
                                </Button>
                              ) : null}
                            </div>
                          </div>
                        ))
                      )}
                    </div>
                  </div>
                  <ConnectionSettingsPanel pane rows="advanced" {...connectionSettingsProps} />
                  {firewallAttention ? null : firewallRow}
                </div>
              </CollapsibleContent>
            </Collapsible>
          </SettingsPaneCard>
          );
        })() : null}

        <p className="px-1 text-xs text-muted-foreground">
          On the other computer, open Transcription, then Another computer.
        </p>
      </div>
    );

  return (
    <div className="rounded-lg border border-border/50 bg-card">
      <SharingStatusHeader
        blocked={blocked}
        enabled={sharing.status.enabled}
        loading={sharing.loading}
        hostLicenseRefusal={sharing.status.host_license_refusal}
        activeRemoteServer={sharing.activeRemoteServer}
        hasShareableModel={sharing.hasShareableModel}
        currentSelectionShareable={sharing.currentSelectionShareable}
        modelDisplayName={sharing.modelDisplayName}
        onToggleSharing={(checked) => {
          void actions.handleToggleSharing(checked);
        }}
      />

      {fingerprint}
      {pairing}
      {sharingOn && (
        <SharingControls
          status={sharing.status}
          firewallCheck={sharing.firewallCheck}
          sharedModelDisplayName={sharing.sharedModelDisplayName}
          port={sharing.port}
          savedPort={sharing.savedPort}
          password={sharing.password}
          savedPassword={sharing.savedPassword}
          showPassword={sharing.showPassword}
          savingPort={sharing.savingPort}
          savingPassword={sharing.savingPassword}
          savingModelControl={sharing.savingModelControl}
          savingRemotePaste={sharing.savingRemotePaste}
          onPortChange={sharing.setPort}
          onPasswordChange={sharing.setPassword}
          onTogglePasswordVisibility={() => sharing.setShowPassword(!sharing.showPassword)}
          onSavePort={() => {
            void actions.handleSavePort();
          }}
          onSavePassword={() => actions.handleSavePassword()}
          onToggleModelControl={(checked) => {
            void actions.handleToggleModelControl(checked);
          }}
          onToggleRemotePaste={(checked) => {
            void actions.handleToggleRemotePaste(checked);
          }}
          onCopyAddress={actions.copyAddress}
          onRecheckFirewall={sharing.fetchFirewallStatus}
        />
      )}
    </div>
  );
}
