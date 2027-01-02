import { AddServerModal } from "../AddServerModal";
import { ComputerTile, RemoteModelFact, RemoteServerCard } from "@/components/RemoteServerCard";
import { Spinner } from "@/components/ui/spinner";
import { machineName } from "@/lib/engine-switch";
import { emit } from "@tauri-apps/api/event";
import { useId, useState, type ReactNode } from "react";
import { SourceFacts, SourceRow, SourceRowButton } from "./SourceRow";
import type { RemoteServersManager } from "./useRemoteServers";

function Section({ title, action, children }: { title: string; action: ReactNode; children?: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id}>
      <div className="flex items-center justify-between gap-3 pb-1.5">
        <h3
          id={id}
          className="text-[10.5px] font-semibold uppercase leading-[13px] tracking-[0.6px] text-muted-foreground"
        >
          {title}
        </h3>
        {action}
      </div>
      {children}
    </section>
  );
}

function HeaderLink({ disabled, onClick, children }: { disabled: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className="inline-flex items-center gap-1.5 rounded-sm text-xs font-medium text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50"
    >
      {children}
    </button>
  );
}

const LIST = "divide-y divide-border overflow-hidden rounded-[14px] border border-border bg-card";

const nameKey = (name: string | null, host: string, port: number) =>
  (name || `${host}:${port}`).toLowerCase();

interface RemoteServersBlockProps {
  remotes: RemoteServersManager;
  visible: boolean;
  /** Why other computers are off, when they are. */
  blocked?: string;
}

export function RemoteServersBlock({ remotes, visible, blocked }: RemoteServersBlockProps) {
  const {
    remoteServers,
    activeRemoteServer,
    discoveredServers,
    isDiscoveringServers,
    isRefreshingServers,
    addServerModalOpen,
    setAddServerModalOpen,
    editingServer,
    setEditingServer,
    selectedDiscoveredServer,
    setSelectedDiscoveredServer,
    discoverRemoteServers,
    handleSelectRemoteServer,
    handleDeselectRemoteServer,
    handleRemoveRemoteServer,
    handleEditServer,
    handleServerAdded,
    handleAddDiscoveredServer,
    refreshRemoteServers,
  } = remotes;
  // A finished search turns "Find computers" into "Search again".
  const searching = Boolean(isDiscoveringServers);
  const [wasSearching, setWasSearching] = useState(searching);
  const [hasSearched, setHasSearched] = useState(false);
  if (wasSearching !== searching) {
    setWasSearching(searching);
    if (!searching) setHasSearched(true);
  }

  const found = discoveredServers.filter(
    (server) => !remoteServers.some((saved) => saved.host === server.host && saved.port === server.port),
  );
  // Addresses are shown only where two computers would otherwise look the same.
  const names = [...remoteServers, ...found].map((server) => nameKey(server.name, server.host, server.port));
  const collides = (key: string) => names.indexOf(key) !== names.lastIndexOf(key);

  return (
    <>
      {visible && blocked ? (
        <p role="status" className="text-xs font-medium text-foreground">
          {blocked}
        </p>
      ) : null}
      {visible && (
        <>
          <p className="text-xs text-muted-foreground">
            Your audio goes to Voicetypr on that computer, over your network. It is not sent to the cloud.
          </p>
          <Section
            title="Your computers"
            action={
              <HeaderLink
                disabled={Boolean(blocked)}
                onClick={() => {
                  setSelectedDiscoveredServer(null);
                  setAddServerModalOpen(true);
                }}
              >
                Add manually
              </HeaderLink>
            }
          >
            <div className={blocked ? `${LIST} opacity-60` : LIST} inert={Boolean(blocked)}>
              {remoteServers.length > 0 ? (
                remoteServers.map((server) => (
                  <RemoteServerCard
                    key={server.id}
                    server={server}
                    isActive={!blocked && activeRemoteServer === server.id}
                    showAddress={collides(nameKey(server.name, server.host, server.port))}
                    onSelect={handleSelectRemoteServer}
                    onDeselect={handleDeselectRemoteServer}
                    onRemove={handleRemoveRemoteServer}
                    onEdit={handleEditServer}
                    isRefreshing={isRefreshingServers}
                    onServerUpdated={refreshRemoteServers}
                  />
                ))
              ) : (
                <div className="px-4 py-4 text-xs text-muted-foreground">
                  <p className="font-medium text-foreground">No other computers yet</p>
                  <p className="mt-0.5">
                    Connect another Voicetypr device to use its local model from this {machineName()}.
                  </p>
                </div>
              )}
            </div>
          </Section>
          <Section
            title="Found on your network"
            action={
              <HeaderLink
                disabled={searching || Boolean(blocked)}
                onClick={() => void discoverRemoteServers(true)}
              >
                {searching ? <Spinner className="size-3" /> : null}
                {hasSearched || discoveredServers.length > 0 ? "Search again" : "Find computers"}
              </HeaderLink>
            }
          >
            {found.length > 0 ? (
              <div className={blocked ? `${LIST} opacity-60` : LIST} inert={Boolean(blocked)}>
                {found.map((server) => {
                  const address = `${server.host}:${server.port}`;
                  const name = server.name || address;
                  const addressShown = Boolean(server.name) && collides(nameKey(server.name, server.host, server.port));
                  return (
                    <SourceRow
                      key={`${server.machine_id}:${address}`}
                      tile={<ComputerTile />}
                      name={name}
                      facts={
                        <SourceFacts>
                          {server.model ? <RemoteModelFact model={server.model} /> : null}
                          {server.auth_required ? <span className="shrink-0">Needs a password</span> : null}
                          {addressShown ? <span className="shrink-0">{address}</span> : null}
                        </SourceFacts>
                      }
                      action={
                        <SourceRowButton
                          aria-label={`Add ${addressShown ? `${name} (${address})` : name}`}
                          onClick={() => void handleAddDiscoveredServer(server)}
                        >
                          Add
                        </SourceRowButton>
                      }
                    />
                  );
                })}
              </div>
            ) : hasSearched && !searching ? (
              <p className="text-xs text-muted-foreground">No other computers found.</p>
            ) : null}
          </Section>
        </>
      )}
      {visible && (
        <p className="text-xs text-muted-foreground">
          Want to share this {machineName()} instead?{" "}
          <button
            type="button"
            className="underline underline-offset-2 hover:text-foreground"
            onClick={() => void emit("navigate-to-section", "network")}
          >
            Open Network sharing
          </button>
        </p>
      )}
      <AddServerModal
        open={addServerModalOpen}
        onOpenChange={(open) => {
          setAddServerModalOpen(open);
          if (!open) {
            setEditingServer(null);
            setSelectedDiscoveredServer(null);
          }
        }}
        onServerAdded={handleServerAdded}
        editServer={editingServer}
        initialServer={
          selectedDiscoveredServer
            ? {
                host: selectedDiscoveredServer.host,
                port: selectedDiscoveredServer.port,
                name: selectedDiscoveredServer.name,
                authRequired: selectedDiscoveredServer.auth_required,
                tlsFingerprint: selectedDiscoveredServer.tls_fingerprint,
              }
            : null
        }
      />
    </>
  );
}
