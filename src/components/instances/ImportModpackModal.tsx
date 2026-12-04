import { useEffect, useMemo, useState } from "react";
import { importModpack, listMinecraftVersions, onModpackProgress, pickModpack } from "@/lib/tauri";
import type { AppError, ImportResult, Loader, McVersion, ModpackProgress, PackFormat, PackInfo } from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Badge, Button } from "../shared/Primitives";

const LOADER_OPTIONS: { value: Loader; label: string }[] = [
  { value: "fabric", label: "Fabric" },
  { value: "forge", label: "Forge" },
  { value: "neoforge", label: "NeoForge" },
  { value: "quilt", label: "Quilt" },
  { value: "minecraft", label: "Minecraft (vanilla)" },
];

const FORMAT_LABELS: Record<PackFormat, string> = {
  modrinth: "Modrinth (.mrpack)",
  curseforge: "CurseForge",
  prism: "Prism / MultiMC",
  plain: "Plain zip",
};

const STAGE_LABELS: Record<ModpackProgress["stage"], string> = {
  resolving: "Looking up files",
  downloading: "Downloading",
  unpacking: "Unpacking bundled files",
};

function loaderLabel(loader: Loader | null): string {
  return LOADER_OPTIONS.find((o) => o.value === loader)?.label ?? "Minecraft (vanilla)";
}

/**
 * Import a .mrpack or .zip modpack: pick a file, confirm what it is, then
 * install it into a new instance. The pack is remembered by the backend
 * between "pick" and "import", so no file path passes through here.
 */
export function ImportModpackModal({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: (instance: ImportResult["instance"]) => void;
}) {
  const [pack, setPack] = useState<PackInfo | null>(null);
  const [name, setName] = useState("");
  // Only used for plain zips.
  const [minecraftVersion, setMinecraftVersion] = useState("");
  const [loader, setLoader] = useState<Loader>("fabric");
  const [loaderVersion, setLoaderVersion] = useState("");
  const [mcVersions, setMcVersions] = useState<McVersion[] | null>(null);

  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<ModpackProgress | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [error, setError] = useState<AppError | null>(null);

  const needsDetails = pack?.needsDetails ?? false;

  // Minecraft versions, only if a plain zip needs one chosen.
  useEffect(() => {
    if (!needsDetails || mcVersions) return;
    let cancelled = false;
    listMinecraftVersions()
      .then((list) => {
        if (cancelled) return;
        setMcVersions(list);
        const newest = list.find((v) => v.kind === "release");
        setMinecraftVersion((cur) => cur || (newest ? newest.id : ""));
      })
      .catch(() => {
        if (!cancelled) setMcVersions([]);
      });
    return () => {
      cancelled = true;
    };
  }, [needsDetails, mcVersions]);

  // Progress events while importing.
  useEffect(() => {
    if (!busy) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    onModpackProgress((p) => setProgress(p)).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [busy]);

  const releaseVersions = useMemo(
    () => (mcVersions ?? []).filter((v) => v.kind === "release"),
    [mcVersions]
  );

  function toAppError(e: unknown): AppError {
    return isAppError(e) ? e : { kind: "internal", message: String(e) };
  }

  async function handlePick() {
    setPicking(true);
    setError(null);
    try {
      const info = await pickModpack();
      if (info) {
        setPack(info);
        setName(info.name);
      }
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setPicking(false);
    }
  }

  async function handleImport() {
    if (!pack) return;
    setBusy(true);
    setError(null);
    setProgress(null);
    try {
      const res = await importModpack({
        name: name.trim() || pack.name,
        ...(needsDetails
          ? {
              minecraftVersion: minecraftVersion.trim(),
              loader,
              loaderVersion: loaderVersion.trim() || undefined,
            }
          : {}),
      });
      setResult(res);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(false);
    }
  }

  const canImport = !!pack && !busy && (!needsDetails || minecraftVersion.trim().length > 0);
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
        style={{ width: 440, maxHeight: "85vh", overflowY: "auto", boxShadow: "var(--shadow-panel)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 style={{ fontSize: 16 }}>Import Modpack</h3>

        {result ? (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Created <strong>{result.instance.name}</strong>: {result.downloaded} downloaded,{" "}
              {result.bundled} bundled files unpacked.
            </p>
            {result.warnings.map((w) => (
              <p key={w} className="state-body" style={{ marginTop: 10, color: "var(--warn)" }}>
                {w}
              </p>
            ))}
            {result.skipped.length > 0 && (
              <div style={{ marginTop: 12 }}>
                <p className="field-label">Skipped ({result.skipped.length})</p>
                <ul style={{ margin: "4px 0 0", paddingLeft: 18, maxHeight: 140, overflowY: "auto" }}>
                  {result.skipped.map((s) => (
                    <li key={s.name + s.reason} className="list-row-meta">
                      {s.name}: {s.reason}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div style={{ marginTop: 16 }}>
              <Button variant="primary" onClick={() => onImported(result.instance)}>
                Done
              </Button>
            </div>
          </>
        ) : (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Import a Modrinth <code>.mrpack</code>, a CurseForge or Prism/MultiMC export, or a plain
              <code> .zip</code> of game folders. It becomes a new instance.
            </p>

            {!pack && (
              <div style={{ marginTop: 14 }}>
                <Button variant="primary" onClick={handlePick} disabled={picking}>
                  {picking ? "Reading…" : "Choose file…"}
                </Button>
              </div>
            )}

            {pack && (
              <div style={{ marginTop: 14, display: "flex", flexDirection: "column", gap: 12 }}>
                <div className="meta-row">
                  <Badge tone="info">{FORMAT_LABELS[pack.format]}</Badge>
                  {pack.packVersion && <span className="list-row-meta">v{pack.packVersion}</span>}
                </div>

                <div>
                  <label className="field-label" htmlFor="pack-name">
                    Instance name
                  </label>
                  <input
                    id="pack-name"
                    className="text-input"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    disabled={busy}
                  />
                </div>

                {needsDetails ? (
                  <>
                    <div style={{ display: "flex", gap: 10 }}>
                      <div style={{ flex: 1 }}>
                        <label className="field-label" htmlFor="pack-mc">
                          Minecraft version
                        </label>
                        {mcVersions && mcVersions.length === 0 ? (
                          <input
                            id="pack-mc"
                            className="text-input"
                            placeholder="1.21.1"
                            value={minecraftVersion}
                            onChange={(e) => setMinecraftVersion(e.target.value)}
                            disabled={busy}
                          />
                        ) : (
                          <select
                            id="pack-mc"
                            className="text-input"
                            value={minecraftVersion}
                            onChange={(e) => setMinecraftVersion(e.target.value)}
                            disabled={busy || !mcVersions}
                          >
                            {releaseVersions.map((v) => (
                              <option key={v.id} value={v.id}>
                                {v.id}
                              </option>
                            ))}
                          </select>
                        )}
                      </div>
                      <div style={{ flex: 1 }}>
                        <label className="field-label" htmlFor="pack-loader">
                          Loader
                        </label>
                        <select
                          id="pack-loader"
                          className="text-input"
                          value={loader}
                          onChange={(e) => setLoader(e.target.value as Loader)}
                          disabled={busy}
                        >
                          {LOADER_OPTIONS.map((o) => (
                            <option key={o.value} value={o.value}>
                              {o.label}
                            </option>
                          ))}
                        </select>
                      </div>
                    </div>
                    {loader !== "minecraft" && (
                      <div>
                        <label className="field-label" htmlFor="pack-loader-version">
                          Loader version (optional)
                        </label>
                        <input
                          id="pack-loader-version"
                          className="text-input"
                          placeholder="Leave blank if unsure"
                          value={loaderVersion}
                          onChange={(e) => setLoaderVersion(e.target.value)}
                          disabled={busy}
                        />
                      </div>
                    )}
                  </>
                ) : (
                  <p className="list-row-meta">
                    Minecraft {pack.minecraftVersion} · {loaderLabel(pack.loader)}
                    {pack.loaderVersion ? ` ${pack.loaderVersion}` : ""}
                  </p>
                )}

                <p className="list-row-meta">
                  {pack.downloadCount} files to download · {pack.bundledCount} bundled
                </p>

                {pack.warnings.map((w) => (
                  <p key={w} className="state-body" style={{ color: "var(--warn)" }}>
                    {w}
                  </p>
                ))}
              </div>
            )}

            {busy && (
              <div style={{ marginTop: 12 }}>
                <div className="meta-row" style={{ marginBottom: 6 }}>
                  <span>{progress ? STAGE_LABELS[progress.stage] : "Starting…"}</span>
                  {progress && progress.stage === "downloading" && (
                    <span className="tabular">
                      {progress.completed}/{progress.total}
                    </span>
                  )}
                </div>
                <div style={{ height: 6, borderRadius: 4, background: "var(--surface-raised)", overflow: "hidden" }}>
                  <div
                    style={{
                      height: "100%",
                      width: `${progress?.stage === "downloading" ? pct : 0}%`,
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
            )}

            {error && (
              <p className="state-body" style={{ color: "var(--danger)", marginTop: 12 }}>
                {error.message}
              </p>
            )}

            <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
              {pack && (
                <Button variant="primary" onClick={handleImport} disabled={!canImport}>
                  {busy ? "Importing…" : "Import"}
                </Button>
              )}
              {pack && !busy && (
                <Button variant="secondary" onClick={handlePick} disabled={picking}>
                  Choose another…
                </Button>
              )}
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
