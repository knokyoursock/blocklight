import { useEffect, useState } from "react";
import { checkOfflineReadiness, openInstanceFolder } from "@/lib/tauri";
import { loaderLabel } from "@/lib/format";
import type { ConnectivityState, Instance, OfflineReadiness } from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Badge, Button } from "@/components/shared/Primitives";
import { PasteLinkPanel } from "@/components/link-import/PasteLinkPanel";
import { LinkFlowResult } from "@/components/link-import/LinkFlowResult";
import { InstallHistoryList } from "@/components/history/InstallHistoryList";
import { WorldsList } from "@/components/history/WorldsList";
import { ImportFromMinecraftModal } from "@/components/instances/ImportFromMinecraftModal";
import { NewInstanceModal } from "@/components/instances/NewInstanceModal";
import { LaunchPanel } from "@/components/instances/LaunchPanel";
import { JvmArgsEditor } from "@/components/instances/JvmArgsEditor";
import { PerformancePackPanel } from "@/components/instances/PerformancePackPanel";
import { RemoveInstanceModal } from "@/components/instances/RemoveInstanceModal";
import { useLinkInstallFlow } from "@/hooks/useLinkInstallFlow";
import { useLaunch } from "@/hooks/useLaunch";

export function HomePage({
  instances,
  selected,
  selectedId,
  onSelect,
  connectivity,
  onInstanceCreated,
  onInstanceUpdated,
}: {
  instances: Instance[];
  selected: Instance | null;
  selectedId: string | null;
  onSelect: (id: string) => void;
  connectivity: ConnectivityState;
  onInstanceCreated: (instance: Instance) => void;
  onInstanceUpdated: () => void;
}) {
  const [installKey, setInstallKey] = useState(0);
  const [creatingInstance, setCreatingInstance] = useState(false);
  const [importingMinecraft, setImportingMinecraft] = useState(false);
  const [removingInstance, setRemovingInstance] = useState<Instance | null>(null);
  const flow = useLinkInstallFlow(selectedId, () => setInstallKey((k) => k + 1));

  return (
    <div className="page">
      <div className="page-header">
        <div>
          <h1 className="page-title">Home</h1>
          <p className="page-subtitle">
            {connectivity === "offline"
              ? "Playing locally — internet connection not required."
              : "Your instances, mods, and worlds, all in one place."}
          </p>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          {instances.length > 1 && selectedId && (
            <select
              className="text-input"
              style={{ width: 200 }}
              value={selectedId}
              onChange={(e) => onSelect(e.target.value)}
            >
              {instances.map((i) => (
                <option key={i.id} value={i.id}>
                  {i.name}
                </option>
              ))}
            </select>
          )}
          <Button variant="secondary" size="sm" onClick={() => setCreatingInstance(true)}>
            New Instance
          </Button>
          <Button variant="secondary" size="sm" onClick={() => setImportingMinecraft(true)}>
            Import from .minecraft
          </Button>
        </div>
      </div>

      {selected && <InstanceTile
          instance={selected}
          refreshKey={installKey}
          onUpdated={onInstanceUpdated}
          onRequestRemove={() => setRemovingInstance(selected)}
        />}

      <PasteLinkPanel instanceId={selectedId} flow={flow} />
      <LinkFlowResult flow={flow} />

      {selected && <WorldsList key={`${selected.id}-${installKey}`} instanceId={selected.id} />}

      <InstallHistoryList refreshKey={installKey} />

      {removingInstance && (
        <RemoveInstanceModal
          instance={removingInstance}
          onClose={() => setRemovingInstance(null)}
          onRemoved={() => {
            setRemovingInstance(null);
            onInstanceUpdated();
          }}
        />
      )}

      {importingMinecraft && (
        <ImportFromMinecraftModal
          instances={instances}
          initialInstanceId={selectedId}
          onClose={() => setImportingMinecraft(false)}
          onImported={() => setInstallKey((k) => k + 1)}
        />
      )}

      {creatingInstance && (
        <NewInstanceModal
          onClose={() => setCreatingInstance(false)}
          onCreated={(instance) => {
            setCreatingInstance(false);
            onInstanceCreated(instance);
          }}
        />
      )}
    </div>
  );
}

function InstanceTile({
  instance,
  refreshKey,
  onUpdated,
  onRequestRemove,
}: {
  instance: Instance;
  refreshKey: number;
  onUpdated: () => void;
  onRequestRemove: () => void;
}) {
  const [readiness, setReadiness] = useState<OfflineReadiness | null>(null);
  const [folderError, setFolderError] = useState<string | null>(null);
  const launch = useLaunch(instance.id);
  const busy = launch.state.kind === "preparing" || launch.state.kind === "running";

  useEffect(() => {
    setFolderError(null);
  }, [instance.id]);

  useEffect(() => {
    checkOfflineReadiness(instance.id).then(setReadiness).catch(() => {});
  }, [instance.id, instance.installed.length, refreshKey]);

  return (
    <div className="tile notched" style={{ padding: 20 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start" }}>
        <div>
          <h2 style={{ fontSize: 17 }}>{instance.name}</h2>
          <div className="meta-row" style={{ marginTop: 6 }}>
            <span>Minecraft {instance.minecraftVersion}</span>
            <span className="meta-sep">•</span>
            <span>{loaderLabel(instance.loader)}</span>
            <span className="meta-sep">•</span>
            <span>{instance.installed.length} mods</span>
            {instance.javaMajorVersion && (
              <>
                <span className="meta-sep">•</span>
                <span>Java {instance.javaMajorVersion}</span>
              </>
            )}
          </div>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setFolderError(null);
              openInstanceFolder(instance.id).catch((err) =>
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
            <Button variant="primary" onClick={() => void launch.launch()}>
              Play
            </Button>
          )}
        </div>
      </div>

      {folderError && (
        <p className="state-body" style={{ color: "var(--danger)", marginTop: 10 }}>
          {folderError}
        </p>
      )}

      <PerformancePackPanel instance={instance} disabled={busy} onInstalled={onUpdated} />

      <div style={{ marginTop: 14 }}>
        {readiness === null ? null : readiness.ready ? (
          <Badge tone="success" dot>
            Ready for offline play
          </Badge>
        ) : (
          <Badge tone="warn" dot>
            Offline launch unavailable — missing {readiness.missing.length} file
            {readiness.missing.length === 1 ? "" : "s"}
          </Badge>
        )}
      </div>

      <JvmArgsEditor instance={instance} disabled={busy} onSaved={onUpdated} />

      <LaunchPanel
        state={launch.state}
        logLines={launch.logLines}
        onStop={() => void launch.stop()}
        onReset={launch.reset}
      />
    </div>
  );
}
