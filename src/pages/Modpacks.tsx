import { useState } from "react";
import { loaderLabel } from "@/lib/format";
import type { ExportFormat, Instance } from "@/lib/types";
import { Button } from "@/components/shared/Primitives";
import { ImportModpackModal } from "@/components/instances/ImportModpackModal";
import { EXPORT_FORMATS, ExportModpackModal } from "@/components/instances/ExportModpackModal";
import { useLaunch } from "@/hooks/useLaunch";

const IMPORT_FORMATS = [
  { label: "Modrinth (.mrpack)", blurb: "Downloads the listed files and unpacks the pack's own configs." },
  { label: "CurseForge (.zip)", blurb: "Looks files up through the CurseForge API (needs your API key)." },
  { label: "Prism / MultiMC (.zip)", blurb: "Reads the instance export's Minecraft version, loader and game folder." },
  { label: "Plain zip (.zip)", blurb: "A zip of game folders with no manifest. You pick the version and loader." },
];

/** Import a modpack into a new instance, or export an instance as one. */
export function ModpacksPage({
  instances,
  selected,
  selectedId,
  onSelect,
  onInstanceCreated,
}: {
  instances: Instance[];
  selected: Instance | null;
  selectedId: string | null;
  onSelect: (id: string) => void;
  onInstanceCreated: (instance: Instance) => void | Promise<void>;
}) {
  const [importing, setImporting] = useState(false);

  return (
    <div className="page">
      <div className="page-header">
        <div>
          <h1 className="page-title">Modpacks</h1>
          <p className="page-subtitle">Import a modpack as a new instance, or export an instance to share it.</p>
        </div>
      </div>

      <div className="section-title">Import</div>
      <div className="panel" style={{ marginBottom: 24 }}>
        <p className="page-subtitle" style={{ marginTop: 0 }}>
          Choose a modpack file and Blocklight creates a new instance from it: it downloads the pack's mods and
          unpacks its bundled files. You'll get to review it before anything is installed.
        </p>
        <ul style={{ margin: "10px 0 14px", paddingLeft: 18 }}>
          {IMPORT_FORMATS.map((f) => (
            <li key={f.label} className="list-row-meta">
              <strong>{f.label}:</strong> {f.blurb}
            </li>
          ))}
        </ul>
        <Button variant="primary" onClick={() => setImporting(true)}>
          Import Modpack…
        </Button>
      </div>

      <div className="section-title">Export</div>
      {selected ? (
        <ExportPanel
          instance={selected}
          instances={instances}
          selectedId={selectedId}
          onSelect={onSelect}
        />
      ) : (
        <div className="panel">
          <p className="page-subtitle" style={{ marginTop: 0 }}>
            Create an instance (or import a modpack) first, then you can export it here.
          </p>
        </div>
      )}

      {importing && (
        <ImportModpackModal
          onClose={() => setImporting(false)}
          onImported={(instance) => {
            setImporting(false);
            void onInstanceCreated(instance);
          }}
        />
      )}
    </div>
  );
}

function ExportPanel({
  instance,
  instances,
  selectedId,
  onSelect,
}: {
  instance: Instance;
  instances: Instance[];
  selectedId: string | null;
  onSelect: (id: string) => void;
}) {
  const [format, setFormat] = useState<ExportFormat | null>(null);
  const launch = useLaunch(instance.id);
  const busy = launch.state.kind === "preparing" || launch.state.kind === "running";

  return (
    <div className="panel">
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
        <div>
          <div style={{ fontWeight: 600 }}>{instance.name}</div>
          <div className="meta-row" style={{ marginTop: 4 }}>
            <span>Minecraft {instance.minecraftVersion}</span>
            <span className="meta-sep">•</span>
            <span>{loaderLabel(instance.loader)}</span>
          </div>
        </div>
        {instances.length > 1 && selectedId && (
          <select
            className="text-input"
            style={{ width: 200 }}
            value={selectedId}
            onChange={(e) => onSelect(e.target.value)}
            aria-label="Instance to export"
          >
            {instances.map((i) => (
              <option key={i.id} value={i.id}>
                {i.name}
              </option>
            ))}
          </select>
        )}
      </div>

      <p className="page-subtitle" style={{ marginTop: 12 }}>
        Pick a format. You'll choose a name, a version and where to save it next.
      </p>
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fill, minmax(220px, 1fr))",
          gap: 10,
          marginTop: 8,
        }}
      >
        {EXPORT_FORMATS.map((f) => (
          <button
            key={f.value}
            type="button"
            className="tile"
            disabled={busy}
            onClick={() => setFormat(f.value)}
            style={{ textAlign: "left", padding: 12, cursor: busy ? "default" : "pointer" }}
          >
            <span style={{ display: "block", fontWeight: 600 }}>{f.label}</span>
            <span className="list-row-meta">{f.blurb}</span>
          </button>
        ))}
      </div>
      {busy && (
        <p className="list-row-meta" style={{ marginTop: 10 }}>
          Close the game before exporting this instance.
        </p>
      )}

      {format && <ExportModpackModal instance={instance} initialFormat={format} onClose={() => setFormat(null)} />}
    </div>
  );
}
