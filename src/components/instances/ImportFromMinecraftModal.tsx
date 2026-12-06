import { useEffect, useMemo, useState } from "react";
import { importFromMinecraft, onMinecraftImportProgress, scanMinecraftFolder } from "@/lib/tauri";
import { formatFileSize, loaderLabel } from "@/lib/format";
import type {
  AppError,
  Instance,
  MinecraftImportProgress,
  MinecraftImportResult,
  MinecraftScan,
  MinecraftSelection,
  SourceItem,
} from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Button } from "../shared/Primitives";

type Category = keyof MinecraftSelection;

const SECTIONS: { key: Category; title: string }[] = [
  { key: "mods", title: "Mods" },
  { key: "worlds", title: "Worlds" },
  { key: "shaderPacks", title: "Shader packs" },
  { key: "resourcePacks", title: "Resource packs" },
];

function allSelected(scan: MinecraftScan): MinecraftSelection {
  return {
    mods: scan.mods.map((i) => i.name),
    worlds: scan.worlds.map((i) => i.name),
    shaderPacks: scan.shaderPacks.map((i) => i.name),
    resourcePacks: scan.resourcePacks.map((i) => i.name),
  };
}

function toAppError(e: unknown): AppError {
  return isAppError(e) ? e : { kind: "internal", message: String(e) };
}

/**
 * Copy mods, worlds, shader packs and resource packs from an existing
 * .minecraft folder into an instance. The source is only read, never
 * changed. The folder is scanned by the backend, which also remembers
 * it, so no path passes through here.
 */
export function ImportFromMinecraftModal({
  instances,
  initialInstanceId,
  onClose,
  onImported,
}: {
  instances: Instance[];
  initialInstanceId: string | null;
  onClose: () => void;
  onImported: () => void;
}) {
  const [instanceId, setInstanceId] = useState(initialInstanceId ?? instances[0]?.id ?? "");
  const [scan, setScan] = useState<MinecraftScan | null>(null);
  const [selection, setSelection] = useState<MinecraftSelection | null>(null);
  const [scanning, setScanning] = useState(true);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<MinecraftImportProgress | null>(null);
  const [result, setResult] = useState<MinecraftImportResult | null>(null);
  const [error, setError] = useState<AppError | null>(null);

  const instance = instances.find((i) => i.id === instanceId) ?? null;

  function applyScan(next: MinecraftScan) {
    setScan(next);
    setSelection(allSelected(next));
  }

  // Look in the default .minecraft location as soon as the dialog opens.
  useEffect(() => {
    let cancelled = false;
    scanMinecraftFolder(false)
      .then((res) => {
        if (!cancelled && res) applyScan(res);
      })
      .catch((e) => {
        if (!cancelled) setError(toAppError(e));
      })
      .finally(() => {
        if (!cancelled) setScanning(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!busy) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    onMinecraftImportProgress((p) => setProgress(p)).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [busy]);

  async function handleChoose() {
    setScanning(true);
    setError(null);
    try {
      const res = await scanMinecraftFolder(true);
      if (res) applyScan(res);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setScanning(false);
    }
  }

  async function handleImport() {
    if (!selection || !instance) return;
    setBusy(true);
    setError(null);
    setProgress(null);
    try {
      const res = await importFromMinecraft(instance.id, selection);
      setResult(res);
      onImported();
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(false);
    }
  }

  function toggle(key: Category, name: string, on: boolean) {
    setSelection((cur) => {
      if (!cur) return cur;
      const rest = cur[key].filter((n) => n !== name);
      return { ...cur, [key]: on ? [...rest, name] : rest };
    });
  }

  function toggleAll(key: Category, items: SourceItem[], on: boolean) {
    setSelection((cur) => (cur ? { ...cur, [key]: on ? items.map((i) => i.name) : [] } : cur));
  }

  const { count, bytes } = useMemo(() => {
    if (!scan || !selection) return { count: 0, bytes: 0 };
    let count = 0;
    let bytes = 0;
    for (const { key } of SECTIONS) {
      const chosen = new Set(selection[key]);
      for (const item of scan[key]) {
        if (chosen.has(item.name)) {
          count += 1;
          bytes += item.sizeBytes;
        }
      }
    }
    return { count, bytes };
  }, [scan, selection]);

  const pct = progress && progress.total > 0 ? Math.round((progress.completed / progress.total) * 100) : 0;
  const canImport = !!scan && !!instance && count > 0 && !busy;
  const nothingFound = !!scan && SECTIONS.every(({ key }) => scan[key].length === 0);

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
        style={{ width: 500, maxHeight: "88vh", overflowY: "auto", boxShadow: "var(--shadow-panel)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 style={{ fontSize: 16 }}>Import from .minecraft</h3>

        {result ? (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Copied into <strong>{instance?.name}</strong>: {result.mods} mods, {result.worlds} worlds,{" "}
              {result.shaderPacks} shader packs, {result.resourcePacks} resource packs. Your original files
              weren't touched.
            </p>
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
              <Button variant="primary" onClick={onClose}>
                Done
              </Button>
            </div>
          </>
        ) : (
          <>
            <p className="page-subtitle" style={{ marginTop: 4 }}>
              Copy your mods, worlds, shader packs and resource packs from an existing Minecraft folder into
              Blocklight. Nothing is moved or deleted from the original.
            </p>

            {instances.length === 0 ? (
              <p className="state-body" style={{ marginTop: 14 }}>
                Create an instance first (New Instance), using the Minecraft version and loader your mods are
                for. Then come back and import into it.
              </p>
            ) : (
              <>
                <div style={{ marginTop: 14 }}>
                  <label className="field-label" htmlFor="mc-import-instance">
                    Import into
                  </label>
                  <select
                    id="mc-import-instance"
                    className="text-input"
                    value={instanceId}
                    onChange={(e) => setInstanceId(e.target.value)}
                    disabled={busy}
                  >
                    {instances.map((i) => (
                      <option key={i.id} value={i.id}>
                        {i.name} ({loaderLabel(i.loader)} · Minecraft {i.minecraftVersion})
                      </option>
                    ))}
                  </select>
                  {instance && (
                    <p className="list-row-meta" style={{ marginTop: 4 }}>
                      Mods only work if they're built for Minecraft {instance.minecraftVersion} and{" "}
                      {loaderLabel(instance.loader)}. Worlds from a newer Minecraft version can't be opened in
                      an older one.
                    </p>
                  )}
                </div>

                <div style={{ marginTop: 14 }}>
                  {scanning && <p className="list-row-meta">Looking for your .minecraft folder…</p>}

                  {scan && (
                    <div className="meta-row" style={{ justifyContent: "space-between", gap: 8 }}>
                      <span className="list-row-meta" style={{ wordBreak: "break-all" }}>
                        {scan.root}
                      </span>
                      <Button variant="ghost" size="sm" onClick={handleChoose} disabled={busy || scanning}>
                        Choose another…
                      </Button>
                    </div>
                  )}

                  {!scan && !scanning && (
                    <Button variant="secondary" size="sm" onClick={handleChoose}>
                      Choose folder…
                    </Button>
                  )}
                </div>

                {scan && selection && nothingFound && (
                  <p className="state-body" style={{ marginTop: 12 }}>
                    That folder has no mods, worlds, shader packs or resource packs to import.
                  </p>
                )}

                {scan &&
                  selection &&
                  SECTIONS.filter(({ key }) => scan[key].length > 0).map(({ key, title }) => {
                    const items = scan[key];
                    const chosen = new Set(selection[key]);
                    const everything = chosen.size === items.length;
                    return (
                      <div key={key} style={{ marginTop: 14 }}>
                        <label style={{ display: "flex", gap: 8, alignItems: "center" }}>
                          <input
                            type="checkbox"
                            checked={everything}
                            ref={(el) => {
                              if (el) el.indeterminate = !everything && chosen.size > 0;
                            }}
                            onChange={(e) => toggleAll(key, items, e.target.checked)}
                            disabled={busy}
                          />
                          <span className="field-label" style={{ margin: 0 }}>
                            {title} ({chosen.size}/{items.length})
                          </span>
                        </label>
                        <div style={{ maxHeight: 150, overflowY: "auto", marginTop: 4, paddingLeft: 22 }}>
                          {items.map((item) => (
                            <label
                              key={item.name}
                              style={{ display: "flex", gap: 8, alignItems: "center", padding: "2px 0" }}
                            >
                              <input
                                type="checkbox"
                                checked={chosen.has(item.name)}
                                onChange={(e) => toggle(key, item.name, e.target.checked)}
                                disabled={busy}
                              />
                              <span style={{ flex: 1, wordBreak: "break-all" }}>{item.name}</span>
                              <span className="list-row-meta tabular">{formatFileSize(item.sizeBytes)}</span>
                            </label>
                          ))}
                        </div>
                      </div>
                    );
                  })}

                {scan && !nothingFound && (
                  <p className="list-row-meta" style={{ marginTop: 12 }}>
                    {count} selected · {formatFileSize(bytes)}. Close Minecraft first so worlds aren't copied
                    mid-save. Items that already exist in the instance are skipped.
                  </p>
                )}
              </>
            )}

            {busy && (
              <div style={{ marginTop: 12 }}>
                <div className="meta-row" style={{ marginBottom: 6 }}>
                  <span>Copying…</span>
                  {progress && (
                    <span className="tabular">
                      {progress.completed}/{progress.total}
                    </span>
                  )}
                </div>
                <div style={{ height: 6, borderRadius: 4, background: "var(--surface-raised)", overflow: "hidden" }}>
                  <div
                    style={{
                      height: "100%",
                      width: `${pct}%`,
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
              {instances.length > 0 && (
                <Button variant="primary" onClick={handleImport} disabled={!canImport}>
                  {busy ? "Importing…" : "Import"}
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
