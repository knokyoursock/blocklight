import { useEffect, useState } from "react";
import { exportModpack, listLoaderVersions, onModpackExportProgress } from "@/lib/tauri";
import type { AppError, ExportFormat, ExportProgress, ExportResult, Instance } from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Button } from "../shared/Primitives";

export const EXPORT_FORMATS: { value: ExportFormat; label: string; blurb: string }[] = [
  {
    value: "modrinth",
    label: "Modrinth (.mrpack)",
    blurb: "Smallest file. Mods found on Modrinth are linked, the rest are bundled. Needs internet.",
  },
  {
    value: "curseforge",
    label: "CurseForge (.zip)",
    blurb: "Mods found on CurseForge are linked, the rest are bundled. Needs internet and a CurseForge API key.",
  },
  {
    value: "prism",
    label: "Prism / MultiMC (.zip)",
    blurb: "Everything bundled, as an instance export Prism and MultiMC can import.",
  },
  {
    value: "plain",
    label: "Plain zip (.zip)",
    blurb: "Just the game folders, everything bundled. Doesn't record the Minecraft version or loader.",
  },
];

const STAGE_LABELS: Record<ExportProgress["stage"], string> = {
  scanning: "Reading the instance",
  matching: "Matching files on the platform",
  writing: "Writing the pack",
};

function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

/**
 * Export an instance as a modpack. The destination is chosen in a native
 * "save as" dialog opened by the backend, after the options are confirmed.
 */
export function ExportModpackModal({
  instance,
  initialFormat = "modrinth",
  onClose,
}: {
  instance: Instance;
  initialFormat?: ExportFormat;
  onClose: () => void;
}) {
  const [format, setFormat] = useState<ExportFormat>(initialFormat);
  const [name, setName] = useState(instance.name);
  const [version, setVersion] = useState("1.0.0");
  const [loaderVersion, setLoaderVersion] = useState(instance.loaderVersion ?? "");
  const [includeWorlds, setIncludeWorlds] = useState(false);
  const [includeOptions, setIncludeOptions] = useState(false);

  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<ExportProgress | null>(null);
  const [result, setResult] = useState<ExportResult | null>(null);
  const [error, setError] = useState<AppError | null>(null);

  const needsLoaderVersion = instance.loader !== "minecraft" && format !== "plain";

  // An instance that follows "latest" has no pinned loader version, but
  // the pack format has to name one: prefill the newest stable build.
  useEffect(() => {
    if (instance.loaderVersion || instance.loader === "minecraft") return;
    let cancelled = false;
    listLoaderVersions(instance.loader, instance.minecraftVersion)
      .then((list) => {
        if (cancelled) return;
        const pick = list.find((v) => v.stable) ?? list[0];
        if (pick) setLoaderVersion((cur) => cur || pick.version);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [instance.loader, instance.loaderVersion, instance.minecraftVersion]);

  useEffect(() => {
    if (!busy) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    onModpackExportProgress((p) => setProgress(p)).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [busy]);

  async function handleExport() {
    setBusy(true);
    setError(null);
    setProgress(null);
    try {
      const res = await exportModpack(instance.id, {
        format,
        name: name.trim(),
        version: version.trim(),
        loaderVersion: loaderVersion.trim() || undefined,
        includeWorlds,
        includeOptions,
      });
      // null: the save dialog was dismissed. Stay open so they can adjust.
      if (res) setResult(res);
    } catch (e) {
      setError(isAppError(e) ? e : { kind: "internal", message: String(e) });
    } finally {
      setBusy(false);
    }
  }

  const canExport =
    !busy && name.trim().length > 0 && version.trim().length > 0 && (!needsLoaderVersion || loaderVersion.trim().length > 0);
  const pct = progress && progress.total > 0 ? Math.round((progress.completed / progress.total) * 100) : 0;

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
        style={{ width: 460, maxHeight: "85vh", overflowY: "auto", boxShadow: "var(--shadow-panel)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 style={{ fontSize: 16 }}>Export Modpack</h3>

        {result ? (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Saved {formatBytes(result.sizeBytes)} to
            </p>
            <p className="state-body" style={{ marginTop: 4, wordBreak: "break-all" }}>
              {result.path}
            </p>
            <p className="list-row-meta" style={{ marginTop: 8 }}>
              {result.linked > 0 ? `${result.linked} files linked · ` : ""}
              {result.bundled} bundled
            </p>
            {result.warnings.map((w) => (
              <p key={w} className="state-body" style={{ marginTop: 8, color: "var(--warn)" }}>
                {w}
              </p>
            ))}
            {result.bundledMods.length > 0 && (
              <div style={{ marginTop: 10 }}>
                <p className="field-label">Bundled mods ({result.bundledMods.length})</p>
                <ul style={{ margin: "4px 0 0", paddingLeft: 18, maxHeight: 140, overflowY: "auto" }}>
                  {result.bundledMods.map((m) => (
                    <li key={m} className="list-row-meta">
                      {m}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div style={{ marginTop: 16 }}>
              <Button variant="primary" onClick={onClose}>
                Done
              </Button>
            </div>
          </>
        ) : (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Package <strong>{instance.name}</strong> so it can be shared or moved to another launcher.
            </p>

            <div style={{ marginTop: 14, display: "flex", flexDirection: "column", gap: 12 }}>
              <div role="radiogroup" aria-label="Pack format" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {EXPORT_FORMATS.map((f) => (
                  <label
                    key={f.value}
                    style={{
                      display: "flex",
                      gap: 10,
                      alignItems: "flex-start",
                      padding: "8px 10px",
                      borderRadius: 6,
                      border: `1px solid ${format === f.value ? "var(--ember)" : "var(--border, rgba(255,255,255,0.1))"}`,
                      cursor: busy ? "default" : "pointer",
                    }}
                  >
                    <input
                      type="radio"
                      name="export-format"
                      checked={format === f.value}
                      onChange={() => setFormat(f.value)}
                      disabled={busy}
                      style={{ marginTop: 3 }}
                    />
                    <span>
                      <span style={{ display: "block", fontWeight: 600 }}>{f.label}</span>
                      <span className="list-row-meta">{f.blurb}</span>
                    </span>
                  </label>
                ))}
              </div>

              <div style={{ display: "flex", gap: 10 }}>
                <div style={{ flex: 2 }}>
                  <label className="field-label" htmlFor="export-name">
                    Pack name
                  </label>
                  <input
                    id="export-name"
                    className="text-input"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    disabled={busy}
                  />
                </div>
                <div style={{ flex: 1 }}>
                  <label className="field-label" htmlFor="export-version">
                    Version
                  </label>
                  <input
                    id="export-version"
                    className="text-input"
                    value={version}
                    onChange={(e) => setVersion(e.target.value)}
                    disabled={busy}
                  />
                </div>
              </div>

              {needsLoaderVersion && (
                <div>
                  <label className="field-label" htmlFor="export-loader-version">
                    Loader version
                  </label>
                  <input
                    id="export-loader-version"
                    className="text-input"
                    value={loaderVersion}
                    onChange={(e) => setLoaderVersion(e.target.value)}
                    disabled={busy}
                  />
                  <p className="list-row-meta" style={{ marginTop: 4 }}>
                    The pack records which {instance.loader} build it needs.
                  </p>
                </div>
              )}

              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <label style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <input
                    type="checkbox"
                    checked={includeOptions}
                    onChange={(e) => setIncludeOptions(e.target.checked)}
                    disabled={busy}
                  />
                  <span>Include game settings (options.txt)</span>
                </label>
                <label style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <input
                    type="checkbox"
                    checked={includeWorlds}
                    onChange={(e) => setIncludeWorlds(e.target.checked)}
                    disabled={busy}
                  />
                  <span>Include worlds (can make the pack large)</span>
                </label>
                <p className="list-row-meta">
                  Mods, configs, resource packs and shaders are always included. Logs, screenshots and server
                  lists never are. Config files are copied as-is, so check them for anything private.
                </p>
              </div>
            </div>

            {busy && (
              <div style={{ marginTop: 12 }}>
                <div className="meta-row" style={{ marginBottom: 6 }}>
                  <span>{progress ? STAGE_LABELS[progress.stage] : "Choose where to save…"}</span>
                </div>
                <div style={{ height: 6, borderRadius: 4, background: "var(--surface-raised)", overflow: "hidden" }}>
                  <div
                    style={{
                      height: "100%",
                      width: `${progress?.stage === "writing" ? pct : 0}%`,
                      background: "var(--ember)",
                      transition: "width 200ms ease",
                    }}
                  />
                </div>
              </div>
            )}

            {error && (
              <p className="state-body" style={{ color: "var(--danger)", marginTop: 12 }}>
                {error.message}
              </p>
            )}

            <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
              <Button variant="primary" onClick={handleExport} disabled={!canExport}>
                {busy ? "Exporting…" : "Export…"}
              </Button>
              <Button variant="ghost" onClick={onClose} disabled={busy}>
                Cancel
              </Button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
