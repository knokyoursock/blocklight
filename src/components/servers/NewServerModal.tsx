import { useEffect, useMemo, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { createServer, listMinecraftVersions, listServerSoftwareVersions } from "@/lib/tauri";
import type { AppError, LoaderVersionOption, McVersion, Server, ServerSoftware } from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Button } from "../shared/Primitives";

export const SOFTWARE_OPTIONS: { value: ServerSoftware; label: string; hint: string }[] = [
  { value: "vanilla", label: "Vanilla", hint: "Mojang's own server, no mods or plugins." },
  { value: "paper", label: "Paper", hint: "Fast vanilla-compatible server that runs plugins." },
  { value: "fabric", label: "Fabric", hint: "Runs Fabric mods. Put them in the server's mods folder." },
  { value: "forge", label: "Forge", hint: "Runs Forge mods (Minecraft 1.17 and newer)." },
  { value: "neoforge", label: "NeoForge", hint: "Runs NeoForge mods. Put them in the server's mods folder." },
];

export function softwareLabel(software: ServerSoftware): string {
  return SOFTWARE_OPTIONS.find((o) => o.value === software)?.label ?? software;
}

export function NewServerModal({
  onClose,
  onCreated,
}: {
  onClose: () => void;
  onCreated: (server: Server) => void;
}) {
  const [name, setName] = useState("");
  const [minecraftVersion, setMinecraftVersion] = useState("");
  const [software, setSoftware] = useState<ServerSoftware>("paper");
  const [softwareVersion, setSoftwareVersion] = useState("");
  const [mcVersions, setMcVersions] = useState<McVersion[] | null>(null);
  const [mcListFailed, setMcListFailed] = useState(false);
  const [showSnapshots, setShowSnapshots] = useState(false);
  // null while loading; [] when none are published or the lookup failed.
  const [builds, setBuilds] = useState<LoaderVersionOption[] | null>([]);
  const [buildsError, setBuildsError] = useState<string | null>(null);
  const [memoryMb, setMemoryMb] = useState("");
  const [port, setPort] = useState("");
  const [eula, setEula] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);

  useEffect(() => {
    let cancelled = false;
    listMinecraftVersions()
      .then((list) => {
        if (!cancelled) setMcVersions(list);
      })
      .catch(() => {
        if (!cancelled) setMcListFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const visibleVersions = useMemo(
    () => (mcVersions ?? []).filter((v) => showSnapshots || v.kind === "release"),
    [mcVersions, showSnapshots]
  );

  useEffect(() => {
    if (!mcVersions) return;
    if (visibleVersions.some((v) => v.id === minecraftVersion)) return;
    const newest = mcVersions.find((v) => v.kind === "release") ?? visibleVersions[0];
    setMinecraftVersion(newest ? newest.id : "");
  }, [mcVersions, visibleVersions, minecraftVersion]);

  // Builds of the chosen server loader for the chosen game version.
  useEffect(() => {
    setSoftwareVersion("");
    setBuildsError(null);
    if (software === "vanilla" || !minecraftVersion.trim()) {
      setBuilds([]);
      return;
    }
    let cancelled = false;
    setBuilds(null);
    const timer = setTimeout(() => {
      listServerSoftwareVersions(software, minecraftVersion.trim())
        .then((list) => {
          if (!cancelled) setBuilds(list);
        })
        .catch((err) => {
          if (cancelled) return;
          setBuilds([]);
          setBuildsError(isAppError(err) ? err.message : String(err));
        });
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [software, minecraftVersion]);

  // Loaders other than vanilla need at least one published build.
  const hasBuild = software === "vanilla" || (builds !== null && builds.length > 0);
  const canSubmit =
    name.trim().length > 0 && minecraftVersion.trim().length > 0 && hasBuild && eula && !busy;

  async function handleSubmit() {
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      const server = await createServer({
        name,
        minecraftVersion,
        software,
        softwareVersion: softwareVersion.trim() || null,
        memoryMb: memoryMb.trim() ? Number(memoryMb.trim()) : null,
        port: port.trim() ? Number(port.trim()) : null,
        eulaAccepted: eula,
      });
      onCreated(server);
    } catch (err) {
      setError(isAppError(err) ? err : { kind: "internal", message: String(err) });
    } finally {
      setBusy(false);
    }
  }

  const hint = SOFTWARE_OPTIONS.find((o) => o.value === software)?.hint;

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
        style={{ width: 420, maxHeight: "90vh", overflowY: "auto", boxShadow: "var(--shadow-panel)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 style={{ fontSize: 16 }}>New Server</h3>
        <p className="page-subtitle" style={{ marginTop: 4 }}>
          Creates a dedicated server. It's downloaded and installed the first time you start it.
        </p>

        <div style={{ marginTop: 14, display: "flex", flexDirection: "column", gap: 12 }}>
          <div>
            <label className="field-label" htmlFor="server-name">
              Name
            </label>
            <input
              id="server-name"
              className="text-input"
              placeholder="Friends Survival"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
            />
          </div>

          <div style={{ display: "flex", gap: 10 }}>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="server-mc-version">
                Game version
              </label>
              {mcListFailed ? (
                <input
                  id="server-mc-version"
                  className="text-input"
                  placeholder="1.21.1"
                  value={minecraftVersion}
                  onChange={(e) => setMinecraftVersion(e.target.value)}
                />
              ) : (
                <select
                  id="server-mc-version"
                  className="text-input"
                  value={minecraftVersion}
                  disabled={!mcVersions}
                  onChange={(e) => setMinecraftVersion(e.target.value)}
                >
                  {!mcVersions && <option value="">Loading…</option>}
                  {visibleVersions.map((v) => (
                    <option key={v.id} value={v.id}>
                      {v.id}
                      {v.kind === "snapshot" ? " (snapshot)" : ""}
                    </option>
                  ))}
                </select>
              )}
              {!mcListFailed && (
                <label
                  className="page-subtitle"
                  style={{ display: "flex", gap: 6, alignItems: "center", marginTop: 4 }}
                >
                  <input
                    type="checkbox"
                    checked={showSnapshots}
                    onChange={(e) => setShowSnapshots(e.target.checked)}
                  />
                  Show snapshots
                </label>
              )}
            </div>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="server-software">
                Server loader
              </label>
              <select
                id="server-software"
                className="text-input"
                value={software}
                onChange={(e) => setSoftware(e.target.value as ServerSoftware)}
              >
                {SOFTWARE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
          </div>
          {hint && (
            <p className="page-subtitle" style={{ marginTop: -4 }}>
              {hint}
            </p>
          )}

          <div>
            <label className="field-label" htmlFor="server-software-version">
              Server version
            </label>
            <select
              id="server-software-version"
              className="text-input"
              value={softwareVersion}
              disabled={software === "vanilla" || builds === null}
              onChange={(e) => setSoftwareVersion(e.target.value)}
            >
              {software === "vanilla" ? (
                <option value="">Same as game version</option>
              ) : builds === null ? (
                <option value="">Loading…</option>
              ) : (
                <>
                  <option value="">Latest (recommended)</option>
                  {builds.map((b) => (
                    <option key={b.version} value={b.version}>
                      {software === "paper" ? `Build ${b.version}` : b.version}
                      {b.stable ? "" : " (beta)"}
                    </option>
                  ))}
                </>
              )}
            </select>
            {software !== "vanilla" && builds !== null && builds.length === 0 && (
              <p className="state-body" style={{ color: "var(--danger)", marginTop: 4 }}>
                {buildsError ??
                  `${softwareLabel(software)} has no server for Minecraft ${minecraftVersion}. Try another game version or loader.`}
              </p>
            )}
          </div>

          <div style={{ display: "flex", gap: 10 }}>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="server-memory">
                Memory (MB) <span style={{ opacity: 0.6 }}>(optional)</span>
              </label>
              <input
                id="server-memory"
                className="text-input"
                placeholder="Auto"
                inputMode="numeric"
                value={memoryMb}
                onChange={(e) => setMemoryMb(e.target.value.replace(/[^0-9]/g, ""))}
              />
            </div>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="server-port">
                Port <span style={{ opacity: 0.6 }}>(optional)</span>
              </label>
              <input
                id="server-port"
                className="text-input"
                placeholder="25565"
                inputMode="numeric"
                value={port}
                onChange={(e) => setPort(e.target.value.replace(/[^0-9]/g, "").slice(0, 5))}
              />
            </div>
          </div>

          <label className="page-subtitle" style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
            <input
              type="checkbox"
              checked={eula}
              onChange={(e) => setEula(e.target.checked)}
              style={{ marginTop: 3 }}
            />
            <span>
              I agree to the{" "}
              <a
                href="https://aka.ms/MinecraftEULA"
                onClick={(e) => {
                  e.preventDefault();
                  void openUrl("https://aka.ms/MinecraftEULA");
                }}
              >
                Minecraft EULA
              </a>
              . Blocklight writes it into the server's eula.txt for you.
            </span>
          </label>
        </div>

        {error && (
          <p className="state-body" style={{ color: "var(--danger)", marginTop: 12 }}>
            {error.message}
          </p>
        )}

        <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
          <Button variant="primary" onClick={() => void handleSubmit()} disabled={!canSubmit}>
            {busy ? "Creating…" : "Create Server"}
          </Button>
          <Button variant="ghost" onClick={onClose} disabled={busy}>
            Cancel
          </Button>
        </div>
      </div>
    </div>
  );
}
