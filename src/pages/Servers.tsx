import { useCallback, useEffect, useState } from "react";
import { listServers, openServerFolder, removeServer } from "@/lib/tauri";
import { useServerRuntime } from "@/lib/serverRuntime";
import type { AppError, Server, ServerContentKind } from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Badge, Button, StateBlock } from "@/components/shared/Primitives";
import { ErrorState } from "@/components/shared/ErrorState";
import { NewServerModal, softwareLabel } from "@/components/servers/NewServerModal";
import { ServerConsole } from "@/components/servers/ServerConsole";
import { KIND_LABELS, ServerContentPanel } from "@/components/servers/ServerContentPanel";

const STAGE_LABELS: Record<string, string> = {
  download: "Downloading",
  install: "Installing",
};

export function ServersPage() {
  const [servers, setServers] = useState<Server[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [removing, setRemoving] = useState<Server | null>(null);

  const refresh = useCallback(async () => {
    const list = await listServers();
    setServers(list);
    setSelectedId((current) => (current && list.some((s) => s.id === current) ? current : list[0]?.id ?? null));
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const selected = servers.find((s) => s.id === selectedId) ?? null;

  return (
    <div className="page">
      <div className="page-header">
        <div>
          <h1 className="page-title">Servers</h1>
          <p className="page-subtitle">Run your own Minecraft server: pick the game version, loader and build.</p>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          {servers.length > 1 && selectedId && (
            <select
              className="text-input"
              style={{ width: 200 }}
              value={selectedId}
              onChange={(e) => setSelectedId(e.target.value)}
            >
              {servers.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name}
                </option>
              ))}
            </select>
          )}
          <Button variant="secondary" size="sm" onClick={() => setCreating(true)}>
            New Server
          </Button>
        </div>
      </div>

      {selected ? (
        <ServerTile key={selected.id} server={selected} onRequestRemove={() => setRemoving(selected)} />
      ) : (
        <StateBlock
          title="No servers yet"
          body="Create one to host a world for you and your friends."
          action={
            <Button variant="primary" size="sm" onClick={() => setCreating(true)}>
              New Server
            </Button>
          }
        />
      )}

      {removing && (
        <RemoveServerModal
          server={removing}
          onClose={() => setRemoving(null)}
          onRemoved={() => {
            setRemoving(null);
            void refresh();
          }}
        />
      )}

      {creating && (
        <NewServerModal
          onClose={() => setCreating(false)}
          onCreated={async (server) => {
            setCreating(false);
            await refresh();
            setSelectedId(server.id);
          }}
        />
      )}
    </div>
  );
}

function ServerTile({ server, onRequestRemove }: { server: Server; onRequestRemove: () => void }) {
  const runtime = useServerRuntime(server.id);
  const [folderError, setFolderError] = useState<string | null>(null);
  const { state } = runtime;
  const [tab, setTab] = useState<"console" | ServerContentKind>("console");
  // Plugins/mods apply to some loaders only; vanilla gets just a pack.
  const contentTabs: ServerContentKind[] =
    server.software === "paper"
      ? ["plugin", "resource_pack"]
      : server.software === "vanilla"
        ? ["resource_pack"]
        : ["mod", "resource_pack"];
  const installing = state.kind === "installing";
  const running = state.kind === "running";
  const busy = installing || running;

  return (
    <div className="tile notched" style={{ padding: 20 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start" }}>
        <div>
          <h2 style={{ fontSize: 17 }}>{server.name}</h2>
          <div className="meta-row" style={{ marginTop: 6 }}>
            <span>Minecraft {server.minecraftVersion}</span>
            <span className="meta-sep">•</span>
            <span>
              {softwareLabel(server.software)}
              {server.softwareVersion
                ? ` ${server.software === "paper" ? "build " : ""}${server.softwareVersion}`
                : ""}
            </span>
            {server.javaMajorVersion && (
              <>
                <span className="meta-sep">•</span>
                <span>Java {server.javaMajorVersion}</span>
              </>
            )}
            <span className="meta-sep">•</span>
            <span>Port {server.port ?? 25565}</span>
          </div>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setFolderError(null);
              openServerFolder(server.id).catch((err) =>
                setFolderError(isAppError(err) ? err.message : String(err))
              );
            }}
          >
            Show Folder
          </Button>
          <Button variant="ghost" size="sm" onClick={onRequestRemove} disabled={busy}>
            Remove
          </Button>
          {!busy && (
            <Button variant="primary" onClick={() => void runtime.start()}>
              Start
            </Button>
          )}
          {running && !runtime.stopping && (
            <Button variant="danger" onClick={() => void runtime.stop()}>
              Stop
            </Button>
          )}
          {running && runtime.stopping && (
            <Button variant="danger" onClick={() => void runtime.stop(true)}>
              Force stop
            </Button>
          )}
        </div>
      </div>

      {folderError && (
        <p className="state-body" style={{ color: "var(--danger)", marginTop: 10 }}>
          {folderError}
        </p>
      )}

      <div style={{ marginTop: 14, display: "flex", alignItems: "center", gap: 8 }}>
        {state.kind === "idle" && <Badge>Stopped</Badge>}
        {installing && <Badge tone="info" dot>Setting up</Badge>}
        {running && (
          <Badge tone="success" dot>
            {runtime.stopping ? "Stopping…" : "Running"}
          </Badge>
        )}
        {state.kind === "exited" && (
          <>
            <Badge tone={state.exitCode === 0 ? "neutral" : "danger"}>
              Stopped{state.exitCode !== null ? ` (code ${state.exitCode})` : ""}
            </Badge>
            <Button size="sm" variant="ghost" onClick={runtime.dismiss}>
              Dismiss
            </Button>
          </>
        )}
      </div>

      {state.kind === "error" && (
        <div style={{ marginTop: 12 }}>
          <ErrorState error={state.error as AppError} />
        </div>
      )}

      {installing && <InstallProgress progress={state.progress} />}

      <div style={{ display: "flex", gap: 6, marginTop: 16 }}>
        <Button size="sm" variant={tab === "console" ? "primary" : "ghost"} onClick={() => setTab("console")}>
          Console
        </Button>
        {contentTabs.map((k) => (
          <Button key={k} size="sm" variant={tab === k ? "primary" : "ghost"} onClick={() => setTab(k)}>
            {KIND_LABELS[k]}
          </Button>
        ))}
      </div>

      {tab === "console" ? (
        (busy || runtime.logs.length > 0) && (
          <ServerConsole lines={runtime.logs} canSend={running} onSend={(c) => void runtime.sendCommand(c)} />
        )
      ) : (
        <ServerContentPanel key={`${server.id}:${tab}`} server={server} kind={tab} locked={busy} />
      )}

      {running && (
        <p className="list-row-meta" style={{ marginTop: 10 }}>
          Friends on your network can join at your local IP and port {server.port ?? 25565}. To play over the
          internet you'll need to forward that port on your router.
        </p>
      )}
    </div>
  );
}

function InstallProgress({
  progress,
}: {
  progress: { stage: string; completed: number; total: number; detail: string | null } | null;
}) {
  const pct = progress && progress.total > 0 ? Math.round((progress.completed / progress.total) * 100) : 0;
  return (
    <div style={{ marginTop: 12 }}>
      <div className="meta-row" style={{ marginBottom: 6 }}>
        <span>{progress ? STAGE_LABELS[progress.stage] ?? progress.stage : "Preparing…"}</span>
        {progress && progress.stage === "download" && progress.total > 0 && (
          <span className="tabular">{pct}%</span>
        )}
      </div>
      <div style={{ height: 6, borderRadius: 4, background: "var(--surface-raised)", overflow: "hidden" }}>
        <div
          style={{
            height: "100%",
            width: `${progress?.stage === "install" ? 100 : pct}%`,
            background: "var(--ember)",
            transition: "width 200ms ease",
          }}
        />
      </div>
      {progress?.detail && (
        <p className="list-row-meta" style={{ marginTop: 6 }}>
          {progress.detail}
        </p>
      )}
    </div>
  );
}

function RemoveServerModal({
  server,
  onClose,
  onRemoved,
}: {
  server: Server;
  onClose: () => void;
  onRemoved: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);

  async function handleRemove() {
    setBusy(true);
    setError(null);
    try {
      await removeServer(server.id);
      onRemoved();
    } catch (err) {
      setError(isAppError(err) ? err : { kind: "internal", message: String(err) });
      setBusy(false);
    }
  }

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        background: "rgba(0,0,0,0.5)",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        zIndex: 50,
      }}
      onClick={busy ? undefined : onClose}
    >
      <div
        className="panel"
        style={{ width: 400, boxShadow: "var(--shadow-panel)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 style={{ fontSize: 16 }}>Remove “{server.name}”?</h3>
        <p className="page-subtitle" style={{ marginTop: 8 }}>
          This permanently deletes the server's folder, including its world, mods, plugins and settings. This
          can't be undone.
        </p>
        <p className="page-subtitle" style={{ marginTop: 8, wordBreak: "break-all", opacity: 0.8 }}>
          {server.serverDir}
        </p>
        {error && (
          <p className="state-body" style={{ color: "var(--danger)", marginTop: 12 }}>
            {error.message}
          </p>
        )}
        <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
          <Button variant="danger" onClick={() => void handleRemove()} disabled={busy}>
            {busy ? "Removing…" : "Remove and delete files"}
          </Button>
          <Button variant="ghost" onClick={onClose} disabled={busy}>
            Cancel
          </Button>
        </div>
      </div>
    </div>
  );
}