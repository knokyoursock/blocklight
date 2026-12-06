import { useEffect, useSyncExternalStore } from "react";
import {
  getServerPhase,
  onServerExited,
  onServerLog,
  onServerProgress,
  sendServerCommand,
  startServer,
  stopServer,
} from "./tauri";
import type { AppError, ServerProgress } from "./types";
import { isAppError } from "./types";

export type ServerRunState =
  | { kind: "idle" }
  | { kind: "installing"; progress: ServerProgress | null }
  | { kind: "running" }
  | { kind: "exited"; exitCode: number | null }
  | { kind: "error"; error: AppError };

export interface ServerRuntime {
  state: ServerRunState;
  logs: string[];
  stopping: boolean;
}

const MAX_LOG_LINES = 1500;
const IDLE: ServerRuntime = { state: { kind: "idle" }, logs: [], stopping: false };

// Kept at module level (not in a component) so a server's console and
// state survive switching pages: the server keeps running either way.
const runtimes = new Map<string, ServerRuntime>();
const listeners = new Set<() => void>();
let listening = false;

function get(id: string): ServerRuntime {
  return runtimes.get(id) ?? IDLE;
}

function update(id: string, fn: (prev: ServerRuntime) => ServerRuntime) {
  runtimes.set(id, fn(get(id)));
  listeners.forEach((l) => l());
}

function appendLog(prev: ServerRuntime, line: string): ServerRuntime {
  const logs = [...prev.logs, line];
  return { ...prev, logs: logs.length > MAX_LOG_LINES ? logs.slice(logs.length - MAX_LOG_LINES) : logs };
}

function ensureListening() {
  if (listening) return;
  listening = true;
  void onServerLog((l) => update(l.serverId, (p) => appendLog(p, l.line)));
  void onServerProgress((progress) =>
    update(progress.serverId, (p) =>
      p.state.kind === "installing" ? { ...p, state: { kind: "installing", progress } } : p
    )
  );
  void onServerExited((exit) =>
    update(exit.serverId, (p) => ({
      ...p,
      stopping: false,
      state: { kind: "exited", exitCode: exit.exitCode },
    }))
  );
}

function toAppError(err: unknown): AppError {
  return isAppError(err) ? err : { kind: "internal", message: String(err) };
}

export function useServerRuntime(serverId: string | null) {
  ensureListening();

  const runtime = useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
    () => (serverId ? get(serverId) : IDLE)
  );

  // After an app reload the backend may already have this server going.
  useEffect(() => {
    if (!serverId) return;
    let cancelled = false;
    getServerPhase(serverId)
      .then((phase) => {
        if (cancelled || phase === "off") return;
        update(serverId, (p) =>
          p.state.kind === "idle" || p.state.kind === "exited" || p.state.kind === "error"
            ? { ...p, state: phase === "running" ? { kind: "running" } : { kind: "installing", progress: null } }
            : p
        );
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [serverId]);

  async function start() {
    if (!serverId) return;
    update(serverId, () => ({ state: { kind: "installing", progress: null }, logs: [], stopping: false }));
    try {
      await startServer(serverId);
      // The process may already have exited by the time this resolves.
      update(serverId, (p) => (p.state.kind === "installing" ? { ...p, state: { kind: "running" } } : p));
    } catch (err) {
      update(serverId, (p) => ({ ...p, state: { kind: "error", error: toAppError(err) } }));
    }
  }

  async function stop(force = false) {
    if (!serverId) return;
    update(serverId, (p) => ({ ...p, stopping: true }));
    try {
      await stopServer(serverId, force);
    } catch (err) {
      update(serverId, (p) => ({
        ...appendLog(p, `[Blocklight] ${toAppError(err).message}`),
        stopping: false,
      }));
    }
  }

  async function sendCommand(command: string) {
    if (!serverId || !command.trim()) return;
    update(serverId, (p) => appendLog(p, `> ${command.trim()}`));
    try {
      await sendServerCommand(serverId, command);
    } catch (err) {
      update(serverId, (p) => appendLog(p, `[Blocklight] ${toAppError(err).message}`));
    }
  }

  function dismiss() {
    if (!serverId) return;
    update(serverId, (p) => ({ ...p, state: { kind: "idle" } }));
  }

  return { ...runtime, start, stop, sendCommand, dismiss };
}
