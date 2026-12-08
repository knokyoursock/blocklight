import { useCallback, useEffect, useState } from "react";
import {
  clearServerResourcePack,
  installServerContent,
  listServerContent,
  removeServerContent,
  searchServerContent,
  setCustomServerResourcePack,
  setServerContentEnabled,
} from "@/lib/tauri";
import type {
  InstalledServerContent,
  Project,
  Server,
  ServerContentKind,
  ServerContentList,
} from "@/lib/types";
import { isAppError } from "@/lib/types";
import { Badge, Button, Spinner } from "../shared/Primitives";

export const KIND_LABELS: Record<ServerContentKind, string> = {
  plugin: "Plugins",
  mod: "Mods",
  resource_pack: "Resource Pack",
};

const SINGULAR: Record<ServerContentKind, string> = {
  plugin: "plugin",
  mod: "mod",
  resource_pack: "resource pack",
};

type Message = { tone: "ok" | "error"; text: string; notes: string[] };

function errorText(err: unknown): string {
  return isAppError(err) ? err.message : String(err);
}

function formatSize(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

export function ServerContentPanel({
  server,
  kind,
  locked,
  onLoaded,
}: {
  server: Server;
  kind: ServerContentKind;
  /** The server is installing or running, so files can't be changed. */
  locked: boolean;
  /** Reports which kinds this server supports, once known. */
  onLoaded?: (list: ServerContentList) => void;
}) {
  const isPack = kind === "resource_pack";
  const [list, setList] = useState<ServerContentList | null>(null);
  const [query, setQuery] = useState("");
  const [submitted, setSubmitted] = useState("");
  // Resource packs are tagged loosely, so don't hide them by default.
  const [matchVersion, setMatchVersion] = useState(!isPack);
  const [results, setResults] = useState<Project[] | null>(null);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [requirePack, setRequirePack] = useState(false);
  const [message, setMessage] = useState<Message | null>(null);
  const [customUrl, setCustomUrl] = useState("");
  const [customName, setCustomName] = useState("");
  const [customBusy, setCustomBusy] = useState(false);

  const refreshList = useCallback(async () => {
    try {
      const next = await listServerContent(server.id);
      setList(next);
      onLoaded?.(next);
    } catch (err) {
      setMessage({ tone: "error", text: errorText(err), notes: [] });
    }
  }, [server.id, onLoaded]);

  useEffect(() => {
    void refreshList();
  }, [refreshList]);

  useEffect(() => {
    setMatchVersion(kind !== "resource_pack");
    setQuery("");
    setSubmitted("");
    setMessage(null);
  }, [kind, server.id]);

  // Empty search = the most downloaded matches for this server.
  useEffect(() => {
    let cancelled = false;
    setResults(null);
    setSearchError(null);
    searchServerContent({ serverId: server.id, kind, query: submitted, matchVersion })
      .then((hits) => {
        if (!cancelled) setResults(hits);
      })
      .catch((err) => {
        if (cancelled) return;
        setResults([]);
        setSearchError(errorText(err));
      });
    return () => {
      cancelled = true;
    };
  }, [server.id, kind, submitted, matchVersion]);

  async function handleInstall(project: Project) {
    setBusyId(project.id);
    setMessage(null);
    try {
      const outcome = await installServerContent({
        serverId: server.id,
        kind,
        projectId: project.id,
        requirePack,
      });
      setMessage({
        tone: "ok",
        text: isPack
          ? `${outcome.installed[0] ?? project.name} is now the server's resource pack.`
          : `Installed ${outcome.installed.join(", ")}.`,
        notes: outcome.notes,
      });
      await refreshList();
    } catch (err) {
      setMessage({ tone: "error", text: errorText(err), notes: [] });
    } finally {
      setBusyId(null);
    }
  }

  async function handleCustomPack() {
    if (!customUrl.trim()) return;
    setCustomBusy(true);
    setMessage(null);
    try {
      const outcome = await setCustomServerResourcePack({
        serverId: server.id,
        url: customUrl,
        name: customName.trim() || null,
        requirePack,
      });
      setMessage({
        tone: "ok",
        text: `${outcome.installed[0] ?? "Your pack"} is now the server's resource pack.`,
        notes: outcome.notes,
      });
      setCustomUrl("");
      setCustomName("");
      await refreshList();
    } catch (err) {
      setMessage({ tone: "error", text: errorText(err), notes: [] });
    } finally {
      setCustomBusy(false);
    }
  }

  async function run(action: () => Promise<void>) {
    setMessage(null);
    try {
      await action();
      await refreshList();
    } catch (err) {
      setMessage({ tone: "error", text: errorText(err), notes: [] });
    }
  }

  const installedProjectIds = new Set(
    (list?.items ?? []).map((i) => i.projectId).filter((id): id is string => !!id)
  );

  return (
    <div style={{ marginTop: 12 }}>
      {locked && (
        <p className="list-row-meta" style={{ marginBottom: 10 }}>
          Stop the server to change its {KIND_LABELS[kind].toLowerCase()}.
        </p>
      )}

      {message && (
        <div style={{ marginBottom: 10 }}>
          <p
            className="state-body"
            style={{ color: message.tone === "error" ? "var(--danger)" : undefined, margin: 0 }}
          >
            {message.text}
          </p>
          {message.notes.map((note, i) => (
            <p key={i} className="list-row-meta" style={{ marginTop: 2 }}>
              {note}
            </p>
          ))}
        </div>
      )}

      {isPack ? (
        <>
          <CurrentPack list={list} locked={locked} onClear={() => void run(() => clearServerResourcePack(server.id))} />
          <label className="list-row-meta" style={{ display: "flex", gap: 6, alignItems: "center", marginTop: 10 }}>
            <input type="checkbox" checked={requirePack} onChange={(e) => setRequirePack(e.target.checked)} />
            Require players to use whichever pack I set below
          </label>
          <div className="section-title" style={{ margin: "16px 0 8px" }}>
            Use your own pack
          </div>
          <p className="list-row-meta" style={{ marginBottom: 8 }}>
            Players download the pack from a link, so host your .zip somewhere with a direct download link (a
            GitHub release, your own site or a file host) and paste it here. Blocklight checks it's a real pack
            and works out the fingerprint the server needs.
          </p>
          <div className="input-row">
            <input
              className="text-input"
              placeholder="https://example.com/my-pack.zip"
              value={customUrl}
              disabled={locked || customBusy}
              spellCheck={false}
              onChange={(e) => setCustomUrl(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleCustomPack();
              }}
            />
            <input
              className="text-input"
              style={{ maxWidth: 200 }}
              placeholder="Name (optional)"
              value={customName}
              disabled={locked || customBusy}
              onChange={(e) => setCustomName(e.target.value)}
            />
            <Button
              size="sm"
              variant="secondary"
              disabled={locked || customBusy || !customUrl.trim()}
              onClick={() => void handleCustomPack()}
            >
              {customBusy ? "Checking…" : "Use link"}
            </Button>
          </div>
        </>
      ) : (
        <InstalledList
          items={list?.items ?? []}
          loading={list === null}
          locked={locked}
          onToggle={(item) =>
            void run(() => setServerContentEnabled(server.id, item.filename, !item.enabled))
          }
          onRemove={(item) => void run(() => removeServerContent(server.id, item.filename))}
        />
      )}

      <div className="section-title" style={{ margin: "16px 0 8px" }}>
        {submitted.trim() ? "Results" : `Top ${KIND_LABELS[kind].toLowerCase()} on Modrinth`}
      </div>
      <div className="input-row">
        <input
          className="text-input"
          placeholder={`Search ${KIND_LABELS[kind].toLowerCase()} or paste a Modrinth link…`}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") setSubmitted(query);
          }}
        />
        <Button size="sm" variant="secondary" onClick={() => setSubmitted(query)}>
          Search
        </Button>
      </div>
      <div style={{ display: "flex", gap: 16, flexWrap: "wrap", marginTop: 8 }}>
        <label className="list-row-meta" style={{ display: "flex", gap: 6, alignItems: "center" }}>
          <input type="checkbox" checked={matchVersion} onChange={(e) => setMatchVersion(e.target.checked)} />
          Only for Minecraft {server.minecraftVersion}
        </label>
      </div>

      <div style={{ marginTop: 12 }}>
        {results === null ? (
          <Spinner label="Searching Modrinth…" />
        ) : searchError ? (
          <p className="state-body" style={{ color: "var(--danger)" }}>
            {searchError}
          </p>
        ) : results.length === 0 ? (
          <p className="page-subtitle">
            Nothing found
            {submitted.trim() ? ` for “${submitted.trim()}”` : ""}.
            {matchVersion ? " Try turning off the Minecraft version filter." : ""}
          </p>
        ) : (
          <div className="tile-row">
            {results.map((project) => (
              <ContentCard
                key={project.id}
                project={project}
                installed={installedProjectIds.has(project.id)}
                disabled={locked || busyId !== null}
                busy={busyId === project.id}
                actionLabel={isPack ? "Use pack" : installedProjectIds.has(project.id) ? "Update" : "Install"}
                busyLabel={isPack ? "Setting…" : "Installing…"}
                onInstall={() => void handleInstall(project)}
              />
            ))}
          </div>
        )}
      </div>
      <p className="list-row-meta" style={{ marginTop: 12 }}>
        {isPack
          ? "Players download the pack from Modrinth when they join. It's set in the server's server.properties."
          : `Installs the newest ${SINGULAR[kind]} version that works on ${server.minecraftVersion}, plus anything it requires.`}
      </p>
    </div>
  );
}

function InstalledList({
  items,
  loading,
  locked,
  onToggle,
  onRemove,
}: {
  items: InstalledServerContent[];
  loading: boolean;
  locked: boolean;
  onToggle: (item: InstalledServerContent) => void;
  onRemove: (item: InstalledServerContent) => void;
}) {
  const [confirming, setConfirming] = useState<string | null>(null);
  return (
    <div>
      <div className="section-title" style={{ marginBottom: 4 }}>
        Installed ({items.length})
      </div>
      {loading ? (
        <Spinner label="Loading…" />
      ) : items.length === 0 ? (
        <p className="list-row-meta">Nothing installed yet.</p>
      ) : (
        <div>
          {items.map((item) => (
            <div className="list-row" key={item.filename}>
              <div style={{ display: "flex", gap: 10, alignItems: "center", minWidth: 0 }}>
                {item.iconUrl ? (
                  <img
                    src={item.iconUrl}
                    alt=""
                    width={28}
                    height={28}
                    style={{ borderRadius: 6, flexShrink: 0, background: "var(--surface-raised)" }}
                  />
                ) : (
                  <div
                    style={{ width: 28, height: 28, borderRadius: 6, background: "var(--surface-raised)", flexShrink: 0 }}
                  />
                )}
                <div className="list-row-main">
                  <div className="list-row-title" style={{ opacity: item.enabled ? 1 : 0.55 }}>
                    {item.projectName ?? item.filename.replace(/\.disabled$/, "")}
                  </div>
                  <div className="list-row-meta">
                    {item.versionNumber ? `${item.versionNumber} • ` : ""}
                    {formatSize(item.sizeBytes)}
                  </div>
                </div>
              </div>
              <div style={{ display: "flex", gap: 6, alignItems: "center", flexShrink: 0 }}>
                {!item.enabled && <Badge tone="warn">Disabled</Badge>}
                {item.dependency && <Badge tone="neutral">Dependency</Badge>}
                {!item.projectId && <Badge tone="neutral">Added manually</Badge>}
                <Button size="sm" variant="ghost" disabled={locked} onClick={() => onToggle(item)}>
                  {item.enabled ? "Disable" : "Enable"}
                </Button>
                {confirming === item.filename ? (
                  <Button
                    size="sm"
                    variant="danger"
                    disabled={locked}
                    onClick={() => {
                      setConfirming(null);
                      onRemove(item);
                    }}
                  >
                    Confirm
                  </Button>
                ) : (
                  <Button size="sm" variant="ghost" disabled={locked} onClick={() => setConfirming(item.filename)}>
                    Remove
                  </Button>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function CurrentPack({
  list,
  locked,
  onClear,
}: {
  list: ServerContentList | null;
  locked: boolean;
  onClear: () => void;
}) {
  const pack = list?.resourcePack ?? null;
  return (
    <div>
      <div className="section-title" style={{ marginBottom: 4 }}>
        Current resource pack
      </div>
      {list === null ? (
        <Spinner label="Loading…" />
      ) : !pack ? (
        <p className="list-row-meta">This server doesn't offer a resource pack.</p>
      ) : (
        <div className="list-row">
          <div style={{ display: "flex", gap: 10, alignItems: "center", minWidth: 0 }}>
            {pack.iconUrl && (
              <img
                src={pack.iconUrl}
                alt=""
                width={28}
                height={28}
                style={{ borderRadius: 6, flexShrink: 0, background: "var(--surface-raised)" }}
              />
            )}
            <div className="list-row-main">
              <div className="list-row-title">{pack.name ?? "Custom resource pack"}</div>
              <div className="list-row-meta" style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                {pack.versionNumber ? `${pack.versionNumber} • ` : ""}
                {pack.required ? "Required for players" : "Optional for players"}
                {!pack.name ? ` • ${pack.url}` : ""}
              </div>
            </div>
          </div>
          <Button size="sm" variant="ghost" disabled={locked} onClick={onClear}>
            Remove pack
          </Button>
        </div>
      )}
    </div>
  );
}

function ContentCard({
  project,
  installed,
  disabled,
  busy,
  actionLabel,
  busyLabel,
  onInstall,
}: {
  project: Project;
  installed: boolean;
  disabled: boolean;
  busy: boolean;
  actionLabel: string;
  busyLabel: string;
  onInstall: () => void;
}) {
  return (
    <div className="tile">
      <div style={{ display: "flex", gap: 10, alignItems: "flex-start" }}>
        {project.iconUrl ? (
          <img
            src={project.iconUrl}
            alt=""
            width={36}
            height={36}
            style={{ borderRadius: 7, flexShrink: 0, background: "var(--surface-raised)" }}
          />
        ) : (
          <div style={{ width: 36, height: 36, borderRadius: 7, background: "var(--surface-raised)", flexShrink: 0 }} />
        )}
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 13.5, fontWeight: 600 }}>{project.name}</div>
          <div className="list-row-meta" style={{ marginTop: 2 }}>
            by {project.author}
          </div>
        </div>
      </div>
      <p
        className="state-body"
        style={{
          fontSize: 12.5,
          marginTop: 8,
          overflow: "hidden",
          display: "-webkit-box",
          WebkitLineClamp: 2,
          WebkitBoxOrient: "vertical",
        }}
      >
        {project.summary}
      </p>
      <div style={{ display: "flex", gap: 8, marginTop: 10, alignItems: "center" }}>
        <Button size="sm" variant="primary" disabled={disabled} onClick={onInstall}>
          {busy ? busyLabel : actionLabel}
        </Button>
        {installed && <Badge tone="success">Installed</Badge>}
      </div>
    </div>
  );
}
