import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AccountState,
  AddResult,
  ExportOptions,
  ExportProgress,
  ExportResult,
  SkinStatus,
  DiscordPresenceStatus,
  ConnectivityState,
  ContentType,
  GameExited,
  GameLogLine,
  ImportModpackRequest,
  ImportResult,
  Instance,
  InstallHistoryEntry,
  InstallSummary,
  InstalledItem,
  Loader,
  LoaderVersionOption,
  McVersion,
  MinecraftImportProgress,
  MinecraftImportResult,
  MinecraftScan,
  MinecraftSelection,
  ModpackProgress,
  MsaPrompt,
  OfflineProfile,
  OfflineReadiness,
  PackInfo,
  PerformancePackEntry,
  PerformancePackResult,
  Platform,
  PrepareProgress,
  Project,
  ResolvedInstall,
  Server,
  ServerContentKind,
  ServerContentList,
  ServerExited,
  ServerInstallOutcome,
  ServerLogLine,
  ServerPhase,
  ServerProgress,
  ServerSoftware,
  WorldSummary,
} from "./types";

// Every function here corresponds 1:1 to a `#[tauri::command]` in
// src-tauri/src/commands.rs. Components should never call `invoke`
// directly -- going through this module keeps the IPC surface typed and
// in one place if a command's signature ever changes.

export function listInstances(): Promise<Instance[]> {
  return invoke("list_instances");
}

export function getInstance(instanceId: string): Promise<Instance> {
  return invoke("get_instance", { instanceId });
}

export function createInstance(input: {
  name: string;
  minecraftVersion: string;
  loader: Loader;
  loaderVersion?: string | null;
  javaMajorVersion?: number | null;
  memoryMb?: number | null;
  jvmArgs?: string | null;
}): Promise<Instance> {
  return invoke("create_instance", {
    name: input.name,
    minecraftVersion: input.minecraftVersion,
    loader: input.loader,
    loaderVersion: input.loaderVersion ?? null,
    javaMajorVersion: input.javaMajorVersion ?? null,
    memoryMb: input.memoryMb ?? null,
    jvmArgs: input.jvmArgs ?? null,
  });
}

/** Removes the instance and permanently deletes its folder. */
export function removeInstance(instanceId: string): Promise<void> {
  return invoke("remove_instance", { instanceId });
}

/** Opens the instance's folder in the system file manager. */
export function openInstanceFolder(instanceId: string): Promise<void> {
  return invoke("open_instance_folder", { instanceId });
}

/** Saves custom JVM arguments for an instance; blank/null clears them. */
export function setInstanceJvmArgs(
  instanceId: string,
  jvmArgs: string | null
): Promise<Instance> {
  return invoke("set_instance_jvm_args", { instanceId, jvmArgs });
}

/** What's in the instance's mods, resourcepacks or shaderpacks folder. */
export function listInstalledContent(
  instanceId: string,
  contentType: ContentType
): Promise<InstalledItem[]> {
  return invoke("list_installed_content", { instanceId, contentType });
}

/** Permanently deletes one entry (file or pack folder) from the instance. */
export function removeInstalledContent(
  instanceId: string,
  contentType: ContentType,
  fileName: string
): Promise<void> {
  return invoke("remove_installed_content", { instanceId, contentType, fileName });
}

/** Opens a native file picker and copies the chosen .jar/.zip files into the instance. */
export function addLocalContent(
  instanceId: string,
  contentType: ContentType
): Promise<AddResult> {
  return invoke("add_local_content", { instanceId, contentType });
}

/** Opens the instance's mods/resourcepacks/shaderpacks folder in the file manager. */
export function openContentFolder(instanceId: string, contentType: ContentType): Promise<void> {
  return invoke("open_content_folder", { instanceId, contentType });
}

export function validateLink(
  url: string
): Promise<{ platform: Platform; contentType: string }> {
  return invoke("validate_link", { url });
}

export function previewLinkInstall(
  url: string,
  instanceId: string
): Promise<ResolvedInstall> {
  return invoke("preview_link_install", { url, instanceId });
}

export function confirmLinkInstall(
  url: string,
  instanceId: string
): Promise<InstallSummary> {
  return invoke("confirm_link_install", { url, instanceId });
}

export function searchContent(
  query: string,
  platform?: Platform
): Promise<Project[]> {
  return invoke("search_content", { query, platform: platform ?? null });
}

export function listTrendingModrinth(
  contentType: ContentType,
  limit = 12
): Promise<Project[]> {
  return invoke("list_trending_modrinth", { contentType, limit });
}

export function listInstallHistory(limit = 50): Promise<InstallHistoryEntry[]> {
  return invoke("list_install_history", { limit });
}

export function clearInstallHistory(): Promise<void> {
  return invoke("clear_install_history");
}

export function getConnectivity(): Promise<ConnectivityState> {
  return invoke("get_connectivity");
}

export function checkOfflineReadiness(instanceId: string): Promise<OfflineReadiness> {
  return invoke("check_offline_readiness", { instanceId });
}

export function listWorlds(instanceId: string): Promise<WorldSummary[]> {
  return invoke("list_worlds", { instanceId });
}

export function backupWorld(instanceId: string, folderName: string): Promise<string> {
  return invoke("backup_world", { instanceId, folderName });
}

export function launchInstance(instanceId: string): Promise<void> {
  return invoke("launch_instance", { instanceId });
}

export function stopInstance(instanceId: string): Promise<void> {
  return invoke("stop_instance", { instanceId });
}

export function isInstanceRunning(instanceId: string): Promise<boolean> {
  return invoke("is_instance_running", { instanceId });
}

export function listMinecraftVersions(): Promise<McVersion[]> {
  return invoke("list_minecraft_versions");
}

export function listLoaderVersions(
  loader: Loader,
  minecraftVersion: string
): Promise<LoaderVersionOption[]> {
  return invoke("list_loader_versions", { loader, minecraftVersion });
}

/** The Java major version Mojang says this Minecraft version needs, if it says. */
export function recommendedJava(minecraftVersion: string): Promise<number | null> {
  return invoke("recommended_java", { minecraftVersion });
}

export function performancePackInfo(instanceId: string): Promise<PerformancePackEntry[]> {
  return invoke("performance_pack_info", { instanceId });
}

export function installPerformancePack(instanceId: string): Promise<PerformancePackResult> {
  return invoke("install_performance_pack", { instanceId });
}

export function getAccountState(): Promise<AccountState> {
  return invoke("get_account_state");
}

export function createOfflineProfile(displayName: string): Promise<OfflineProfile> {
  return invoke("create_offline_profile", { displayName });
}

export function listOfflineProfiles(): Promise<OfflineProfile[]> {
  return invoke("list_offline_profiles");
}

export function activateOfflineProfile(profileId: string): Promise<AccountState> {
  return invoke("activate_offline_profile", { profileId });
}

export function deleteOfflineProfile(profileId: string): Promise<AccountState> {
  return invoke("delete_offline_profile", { profileId });
}

export function switchToMicrosoft(): Promise<AccountState> {
  return invoke("switch_to_microsoft");
}

export function getDiscordPresenceStatus(): Promise<DiscordPresenceStatus> {
  return invoke("get_discord_presence_status");
}

export function setDiscordPresenceEnabled(enabled: boolean): Promise<DiscordPresenceStatus> {
  return invoke("set_discord_presence_enabled", { enabled });
}

export function getSkinStatus(): Promise<SkinStatus> {
  return invoke("get_skin_status");
}

/** Downloads the skin behind a SkinMC link (for preview); returns PNG bytes. */
export function fetchSkinFromLink(link: string): Promise<number[]> {
  return invoke("fetch_skin_from_link", { link });
}

/** Validates a skin file (PNG, 64x64 or 64x32) without applying it. */
export function inspectSkinPng(bytes: number[]): Promise<void> {
  return invoke("inspect_skin_png", { bytes });
}

/** Uploads the skin to the active Microsoft account. */
export function applySkin(bytes: number[], variant: "classic" | "slim"): Promise<void> {
  return invoke("apply_skin", { bytes, variant });
}

export function signInWithMicrosoft(): Promise<AccountState> {
  return invoke("sign_in_with_microsoft");
}

export function setCurseForgeApiKey(apiKey: string | null): Promise<void> {
  return invoke("set_curseforge_api_key", { apiKey });
}

export function hasCurseForgeApiKey(): Promise<boolean> {
  return invoke("has_curseforge_api_key");
}

// --- Events -----------------------------------------------------------

export function onConnectivityChanged(
  cb: (state: ConnectivityState) => void
): Promise<UnlistenFn> {
  return listen<ConnectivityState>("connectivity-changed", (event) => cb(event.payload));
}

export function onMsaPrompt(cb: (prompt: MsaPrompt) => void): Promise<UnlistenFn> {
  return listen<MsaPrompt>("msa-prompt", (event) => cb(event.payload));
}

export function onPrepareProgress(cb: (progress: PrepareProgress) => void): Promise<UnlistenFn> {
  return listen<PrepareProgress>("prepare-progress", (event) => cb(event.payload));
}

export function onGameLog(cb: (line: GameLogLine) => void): Promise<UnlistenFn> {
  return listen<GameLogLine>("game-log", (event) => cb(event.payload));
}

export function onGameExited(cb: (exit: GameExited) => void): Promise<UnlistenFn> {
  return listen<GameExited>("game-exited", (event) => cb(event.payload));
}

// --- Modpack import ---

/** Opens a native file picker; resolves null if it was dismissed. */
export function pickModpack(): Promise<PackInfo | null> {
  return invoke<PackInfo | null>("pick_modpack");
}

/** Imports the pack last returned by pickModpack into a new instance. */
export function importModpack(request: ImportModpackRequest): Promise<ImportResult> {
  return invoke<ImportResult>("import_modpack", { request });
}

export function onModpackProgress(cb: (progress: ModpackProgress) => void): Promise<UnlistenFn> {
  return listen<ModpackProgress>("modpack-progress", (event) => cb(event.payload));
}

// --- Modpack export ---

/** Opens a "save as" dialog, then exports; resolves null if it was dismissed. */
export function exportModpack(instanceId: string, options: ExportOptions): Promise<ExportResult | null> {
  return invoke<ExportResult | null>("export_modpack", { instanceId, options });
}

export function onModpackExportProgress(cb: (progress: ExportProgress) => void): Promise<UnlistenFn> {
  return listen<ExportProgress>("modpack-export-progress", (event) => cb(event.payload));
}

// --- Import from an existing .minecraft folder ---

/** Scans the default .minecraft (or, with choose, one the user picks). Null if the picker was dismissed. */
export function scanMinecraftFolder(choose: boolean): Promise<MinecraftScan | null> {
  return invoke<MinecraftScan | null>("scan_minecraft_folder", { choose });
}

export function importFromMinecraft(
  instanceId: string,
  selection: MinecraftSelection
): Promise<MinecraftImportResult> {
  return invoke<MinecraftImportResult>("import_from_minecraft", { instanceId, selection });
}

export function onMinecraftImportProgress(
  cb: (progress: MinecraftImportProgress) => void
): Promise<UnlistenFn> {
  return listen<MinecraftImportProgress>("minecraft-import-progress", (event) => cb(event.payload));
}

// --- Dedicated servers ---

export function listServers(): Promise<Server[]> {
  return invoke("list_servers");
}

export function listServerSoftwareVersions(
  software: ServerSoftware,
  minecraftVersion: string
): Promise<LoaderVersionOption[]> {
  return invoke("list_server_software_versions", { software, minecraftVersion });
}

export function createServer(input: {
  name: string;
  minecraftVersion: string;
  software: ServerSoftware;
  softwareVersion?: string | null;
  memoryMb?: number | null;
  port?: number | null;
  eulaAccepted: boolean;
}): Promise<Server> {
  return invoke("create_server", {
    name: input.name,
    minecraftVersion: input.minecraftVersion,
    software: input.software,
    softwareVersion: input.softwareVersion ?? null,
    memoryMb: input.memoryMb ?? null,
    port: input.port ?? null,
    eulaAccepted: input.eulaAccepted,
  });
}

/** Removes the server and permanently deletes its folder (including the world). */
export function removeServer(serverId: string): Promise<void> {
  return invoke("remove_server", { serverId });
}

export function openServerFolder(serverId: string): Promise<void> {
  return invoke("open_server_folder", { serverId });
}

export function getServerPhase(serverId: string): Promise<ServerPhase> {
  return invoke("get_server_phase", { serverId });
}

/** Installs the server if needed and starts it; resolves once it has started. */
export function startServer(serverId: string): Promise<void> {
  return invoke("start_server", { serverId });
}

/** Graceful stop by default; `force` kills the process immediately. */
export function stopServer(serverId: string, force = false): Promise<void> {
  return invoke("stop_server", { serverId, force });
}

export function sendServerCommand(serverId: string, command: string): Promise<void> {
  return invoke("send_server_command", { serverId, command });
}

export function onServerLog(cb: (line: ServerLogLine) => void): Promise<UnlistenFn> {
  return listen<ServerLogLine>("server-log", (event) => cb(event.payload));
}

export function onServerProgress(cb: (progress: ServerProgress) => void): Promise<UnlistenFn> {
  return listen<ServerProgress>("server-progress", (event) => cb(event.payload));
}

export function onServerExited(cb: (exit: ServerExited) => void): Promise<UnlistenFn> {
  return listen<ServerExited>("server-exited", (event) => cb(event.payload));
}

// --- Server plugins, mods and resource packs ---

export function searchServerContent(input: {
  serverId: string;
  kind: ServerContentKind;
  query: string;
  matchVersion: boolean;
  limit?: number;
}): Promise<Project[]> {
  return invoke("search_server_content", {
    serverId: input.serverId,
    kind: input.kind,
    query: input.query,
    matchVersion: input.matchVersion,
    limit: input.limit ?? null,
  });
}

export function listServerContent(serverId: string): Promise<ServerContentList> {
  return invoke("list_server_content", { serverId });
}

/** Installs a plugin/mod (with required dependencies) or sets a resource pack. */
export function installServerContent(input: {
  serverId: string;
  kind: ServerContentKind;
  projectId: string;
  requirePack?: boolean;
}): Promise<ServerInstallOutcome> {
  return invoke("install_server_content", {
    serverId: input.serverId,
    kind: input.kind,
    projectId: input.projectId,
    requirePack: input.requirePack ?? null,
  });
}

export function removeServerContent(serverId: string, filename: string): Promise<void> {
  return invoke("remove_server_content", { serverId, filename });
}

export function setServerContentEnabled(
  serverId: string,
  filename: string,
  enabled: boolean
): Promise<void> {
  return invoke("set_server_content_enabled", { serverId, filename, enabled });
}

export function clearServerResourcePack(serverId: string): Promise<void> {
  return invoke("clear_server_resource_pack", { serverId });
}

/** Sets a resource pack from any direct link (not just Modrinth). */
export function setCustomServerResourcePack(input: {
  serverId: string;
  url: string;
  name?: string | null;
  requirePack?: boolean;
}): Promise<ServerInstallOutcome> {
  return invoke("set_custom_server_resource_pack", {
    serverId: input.serverId,
    url: input.url,
    name: input.name ?? null,
    requirePack: input.requirePack ?? null,
  });
}
