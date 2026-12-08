// Mirrors src-tauri/src/models.rs. Field names use camelCase because the
// Rust structs are annotated with #[serde(rename_all = "camelCase")].

export type Platform = "modrinth" | "curseforge";

export type ContentType = "mod" | "resource_pack" | "shader_pack" | "modpack";

export type Loader = "fabric" | "forge" | "neoforge" | "quilt" | "minecraft";

export type DependencyKind = "required" | "optional" | "incompatible" | "embedded";

export type ActiveAccountKind = "microsoft" | "offline";

export type ConnectivityState = "online" | "offline";

export interface InstalledContent {
  platform: Platform;
  projectId: string;
  projectSlug: string;
  contentType: ContentType;
  versionId: string;
  versionNumber: string;
  fileName: string;
}

export interface Instance {
  id: string;
  name: string;
  minecraftVersion: string;
  loader: Loader;
  loaderVersion: string | null;
  javaMajorVersion: number | null;
  instanceDir: string;
  memoryMb: number | null;
  jvmArgs: string | null;
  installed: InstalledContent[];
}

/** An entry in an instance's mods/resourcepacks/shaderpacks folder (see src-tauri/src/local_content.rs). */
export interface InstalledItem {
  fileName: string;
  /** Resource and shader packs may be unzipped folders. */
  isFolder: boolean;
  /** Null for folders. */
  sizeBytes: number | null;
  modified: string | null;
  /** Set when Blocklight installed it from a provider; null if added by hand. */
  platform: Platform | null;
  projectSlug: string | null;
  versionNumber: string | null;
}

export interface AddResult {
  added: { fileName: string; warning: string | null }[];
  skipped: { fileName: string; reason: string }[];
  /** The file picker was dismissed without choosing anything. */
  cancelled: boolean;
}

export interface Project {
  platform: Platform;
  id: string;
  slug: string;
  name: string;
  author: string;
  summary: string;
  iconUrl: string | null;
  contentType: ContentType;
  projectUrl: string;
}

export interface FileHashes {
  sha1: string | null;
  sha512: string | null;
}

export interface ProjectFile {
  filename: string;
  downloadUrl: string;
  sizeBytes: number;
  hashes: FileHashes;
  primary: boolean;
}

export interface Dependency {
  projectId: string;
  versionId: string | null;
  projectName: string | null;
  kind: DependencyKind;
}

export interface ProjectVersion {
  id: string;
  projectId: string;
  versionNumber: string;
  gameVersions: string[];
  loaders: string[];
  dependencies: Dependency[];
  files: ProjectFile[];
  datePublished: string;
  /** "release", "beta" or "alpha". Releases are preferred when picking a version. */
  releaseType: "release" | "beta" | "alpha";
}

export interface VersionSummary {
  minecraftVersion: string;
  loader: string;
}

export interface CompatibilityResult {
  compatible: boolean;
  selectedVersion: ProjectVersion | null;
  reason: string;
  availableAlternatives: VersionSummary[];
}

export interface DependencyCheck {
  dependency: Dependency;
  resolvedProject: Project | null;
  resolvedVersion: ProjectVersion | null;
  alreadyInstalled: boolean;
  compatible: boolean;
}

export interface ResolvedInstall {
  project: Project;
  instanceId: string;
  compatibility: CompatibilityResult;
  alreadyInstalled: InstalledContent | null;
  dependencies: DependencyCheck[];
}

export interface InstallHistoryEntry {
  id: string;
  projectName: string;
  platform: Platform;
  contentType: ContentType;
  versionNumber: string;
  instanceId: string;
  installedAt: string;
}

export interface InstallSummary {
  installed: InstallHistoryEntry[];
  instance: Instance;
}

export interface OfflineProfile {
  id: string;
  displayName: string;
  createdAt: string;
}

export interface AccountState {
  activeKind: ActiveAccountKind;
  microsoftSignedIn: boolean;
  microsoftGamertag: string | null;
  offlineProfile: OfflineProfile | null;
}

export interface DiscordPresenceStatus {
  /** The user's choice (off by default). */
  enabled: boolean;
  /** Whether this build has a usable Discord application id. */
  configured: boolean;
  /** When not configured: why (nothing set, or not a valid id). */
  configProblem: string | null;
}

/** Whether the active account can change its skin right now. */
export interface SkinStatus {
  canChange: boolean;
  needsSignIn: boolean;
  /** Why not (or how to fix it), when `canChange` is false. */
  reason: string | null;
}

export interface OfflineReadiness {
  ready: boolean;
  missing: string[];
}

export interface WorldSummary {
  name: string;
  folderName: string;
  savePath: string;
  lastPlayed: string | null;
}

export interface MsaPrompt {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
}

export interface PrepareProgress {
  instanceId: string;
  stage: "client" | "libraries" | "assets" | "natives" | "neoforge_libraries" | "neoforge_install";
  completed: number;
  total: number;
  detail: string | null;
}

export interface GameLogLine {
  instanceId: string;
  stream: "stdout" | "stderr";
  line: string;
}

export interface GameExited {
  instanceId: string;
  exitCode: number | null;
}

// Mirrors src-tauri/src/error.rs's SerializableAppError.
export type AppErrorKind =
  | "unsupported_link"
  | "invalid_link"
  | "project_unavailable"
  | "no_compatible_version"
  | "network_failure"
  | "offline"
  | "integrity_check_failed"
  | "path_traversal"
  | "missing_curseforge_key"
  | "minecraft_not_owned"
  | "sign_in_required"
  | "database"
  | "io"
  | "internal";

export interface AppError {
  kind: AppErrorKind;
  message: string;
}

export function isAppError(value: unknown): value is AppError {
  return (
    typeof value === "object" &&
    value !== null &&
    "kind" in value &&
    "message" in value
  );
}

/** One mod in the Performance Pack for an instance's loader (src-tauri/src/performance.rs). */
export interface PerformancePackEntry {
  slug: string;
  label: string;
  purpose: string;
  alreadyInstalled: boolean;
}

export interface PerformancePackResult {
  /** Display names of everything newly installed, dependencies included. */
  installed: string[];
  skipped: { label: string; reason: string }[];
  instance: Instance;
}

/** One row of Mojang's version list (src-tauri/src/launch/manifest.rs). */
export interface McVersion {
  id: string;
  /** "release", "snapshot", "old_beta" or "old_alpha". */
  kind: string;
  releaseTime: string;
}

/** One selectable loader build (src-tauri/src/version_catalog.rs). */
export interface LoaderVersionOption {
  version: string;
  stable: boolean;
}
// --- Modpack import (.mrpack / .zip) ---

export type PackFormat = "modrinth" | "curseforge" | "prism" | "plain";

export interface PackInfo {
  format: PackFormat;
  name: string;
  packVersion: string | null;
  /** null only for plain zips, which don't say. */
  minecraftVersion: string | null;
  loader: Loader | null;
  loaderVersion: string | null;
  downloadCount: number;
  bundledCount: number;
  needsCurseforgeKey: boolean;
  /** The user has to pick a Minecraft version and loader. */
  needsDetails: boolean;
  warnings: string[];
}

export interface ImportModpackRequest {
  name: string;
  minecraftVersion?: string;
  loader?: Loader;
  loaderVersion?: string;
}

export interface ImportResult {
  instance: Instance;
  downloaded: number;
  bundled: number;
  skipped: { name: string; reason: string }[];
  warnings: string[];
}

export interface ModpackProgress {
  stage: "resolving" | "downloading" | "unpacking";
  completed: number;
  total: number;
  detail: string | null;
}

// --- Modpack export ---

export type ExportFormat = PackFormat;

export interface ExportOptions {
  format: ExportFormat;
  name: string;
  version: string;
  loaderVersion?: string;
  includeWorlds: boolean;
  includeOptions: boolean;
}

export interface ExportResult {
  path: string;
  format: ExportFormat;
  /** Files referenced by link instead of bundled. */
  linked: number;
  bundled: number;
  sizeBytes: number;
  /** Mods no platform recognised, so they were bundled. */
  bundledMods: string[];
  warnings: string[];
}

export interface ExportProgress {
  stage: "scanning" | "matching" | "writing";
  completed: number;
  total: number;
  detail: string | null;
}

// --- Import from an existing .minecraft folder ---

export interface SourceItem {
  name: string;
  sizeBytes: number;
}

export interface MinecraftScan {
  root: string;
  mods: SourceItem[];
  worlds: SourceItem[];
  shaderPacks: SourceItem[];
  resourcePacks: SourceItem[];
}

export interface MinecraftSelection {
  mods: string[];
  worlds: string[];
  shaderPacks: string[];
  resourcePacks: string[];
}

export interface MinecraftImportResult {
  mods: number;
  worlds: number;
  shaderPacks: number;
  resourcePacks: number;
  skipped: { name: string; reason: string }[];
}

export interface MinecraftImportProgress {
  completed: number;
  total: number;
  detail: string;
}

// --- Dedicated servers (src-tauri/src/servers.rs) ---

export type ServerSoftware = "vanilla" | "paper" | "fabric" | "forge" | "neoforge";

export type ServerPhase = "off" | "installing" | "running";

export interface Server {
  id: string;
  name: string;
  minecraftVersion: string;
  software: ServerSoftware;
  /** Paper build, Fabric loader, Forge/NeoForge version. Null for vanilla. */
  softwareVersion: string | null;
  javaMajorVersion: number | null;
  serverDir: string;
  memoryMb: number | null;
  port: number | null;
  eulaAccepted: boolean;
}

export interface ServerProgress {
  serverId: string;
  stage: "download" | "install";
  completed: number;
  total: number;
  detail: string | null;
}

export interface ServerLogLine {
  serverId: string;
  stream: "stdout" | "stderr";
  line: string;
}

export interface ServerExited {
  serverId: string;
  exitCode: number | null;
}

// --- Server plugins, mods and resource packs (src-tauri/src/server_content.rs) ---

export type ServerContentKind = "plugin" | "mod" | "resource_pack";

export interface InstalledServerContent {
  /** Name on disk; ends in `.jar.disabled` while switched off. */
  filename: string;
  enabled: boolean;
  sizeBytes: number;
  projectId: string | null;
  projectName: string | null;
  versionNumber: string | null;
  iconUrl: string | null;
  /** Installed automatically because something else required it. */
  dependency: boolean;
}

export interface ServerResourcePack {
  url: string;
  name: string | null;
  versionNumber: string | null;
  iconUrl: string | null;
  required: boolean;
}

export interface ServerContentList {
  availableKinds: ServerContentKind[];
  items: InstalledServerContent[];
  resourcePack: ServerResourcePack | null;
}

export interface ServerInstallOutcome {
  installed: string[];
  notes: string[];
}
