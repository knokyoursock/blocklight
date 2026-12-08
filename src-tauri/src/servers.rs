//! Dedicated Minecraft servers: pick a game version, a server loader
//! (Vanilla, Paper, Fabric, Forge or NeoForge) and a build of that
//! loader, then install and run it with a live console.
//!
//! Servers live in their own list (`servers.json`) and their own folder
//! (`servers/<name>`), separate from client instances: a server has no
//! account, no assets and no natives, and it needs a console (stdin)
//! that the game launch path doesn't have.
//!
//! How each loader is installed (all on first start, then cached):
//!   - Vanilla: Mojang's `server.jar` from the version JSON.
//!   - Paper:   the build's `server:default` download from PaperMC's
//!              Fill v3 API.
//!   - Fabric:  Fabric's meta server-launcher jar (it fetches the
//!              vanilla server itself on first run).
//!   - Forge / NeoForge: the loader's own installer, run with
//!              `--installServer`, which produces the libraries and the
//!              `unix_args.txt` / `win_args.txt` file the server is
//!              started from (the same thing the loader's run.sh does).
//!
//! Like `launch/neoforge.rs`, this was written against the documented
//! behaviour of those tools, not against a live run of every one of
//! them. If an installer step fails, the error carries the installer's
//! last output lines and the full output is in the console panel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use tauri::{AppHandle, Emitter, State};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::commands::AppState;
use crate::db::app_data_dir;
use crate::error::AppError;
use crate::proc_util::NoWindow;
use crate::launch::java::DetectedJava;
use crate::launch::loader_profile::{self, LoaderVersionOption};
use crate::launch::{manifest, neoforge};
use crate::models::Loader;

// ---------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------

/// The server software a server runs. Serialized lowercase, which is
/// the same spelling the frontend uses (`"neoforge"`, `"paper"`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerSoftware {
    Vanilla,
    Paper,
    Fabric,
    Forge,
    NeoForge,
}

impl ServerSoftware {
    pub fn label(&self) -> &'static str {
        match self {
            ServerSoftware::Vanilla => "Vanilla",
            ServerSoftware::Paper => "Paper",
            ServerSoftware::Fabric => "Fabric",
            ServerSoftware::Forge => "Forge",
            ServerSoftware::NeoForge => "NeoForge",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub minecraft_version: String,
    pub software: ServerSoftware,
    /// The build of the server software (Paper build number, Fabric
    /// loader version, Forge/NeoForge version). `None` for Vanilla,
    /// whose "build" is the Minecraft version itself.
    pub software_version: Option<String>,
    pub java_major_version: Option<u32>,
    pub server_dir: String,
    pub memory_mb: Option<u32>,
    pub port: Option<u16>,
    /// Whether the person agreed to Mojang's EULA when creating the
    /// server. Blocklight writes `eula.txt` from this; it never accepts
    /// on someone's behalf.
    pub eula_accepted: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct ServersFile {
    servers: Vec<Server>,
}

pub struct ServerStore {
    path: PathBuf,
    servers: Mutex<Vec<Server>>,
}

impl ServerStore {
    pub fn load() -> Result<Self, AppError> {
        let path = app_data_dir()?.join("servers.json");
        let servers = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<ServersFile>(&raw) {
                Ok(file) => file.servers,
                Err(_) => {
                    // Keep the unreadable file around instead of
                    // silently overwriting it on the next save.
                    let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Ok(ServerStore {
            path,
            servers: Mutex::new(servers),
        })
    }

    fn persist(&self) -> Result<(), AppError> {
        let servers = self.servers.lock().unwrap().clone();
        let json = serde_json::to_string_pretty(&ServersFile { servers })
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn list(&self) -> Vec<Server> {
        self.servers.lock().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Result<Server, AppError> {
        self.servers
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| AppError::Internal(format!("unknown server: {id}")))
    }

    fn insert(&self, server: Server) -> Result<(), AppError> {
        self.servers.lock().unwrap().push(server);
        self.persist()
    }

    fn remove(&self, id: &str) -> Result<Server, AppError> {
        let removed = {
            let mut guard = self.servers.lock().unwrap();
            let pos = guard
                .iter()
                .position(|s| s.id == id)
                .ok_or_else(|| AppError::Internal(format!("unknown server: {id}")))?;
            guard.remove(pos)
        };
        self.persist()?;
        Ok(removed)
    }

    fn unique_slug(&self, base: &str) -> String {
        let taken: Vec<String> = self
            .list()
            .iter()
            .filter_map(|s| {
                PathBuf::from(&s.server_dir)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
            .collect();
        if !taken.iter().any(|t| t == base) {
            return base.to_string();
        }
        let mut n = 2;
        loop {
            let candidate = format!("{base}-{n}");
            if !taken.iter().any(|t| t == &candidate) {
                return candidate;
            }
            n += 1;
        }
    }
}

// ---------------------------------------------------------------------
// Running servers
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerPhase {
    Off,
    /// Downloading and installing; no process to talk to yet.
    Installing,
    Running,
}

struct Entry {
    phase: ServerPhase,
    pid: Option<u32>,
    stdin: Option<mpsc::UnboundedSender<String>>,
}

/// Which servers are installing or running, plus a way to reach each
/// running server's console. Same idea as `launch::process::RunningProcesses`,
/// plus the stdin channel servers need.
pub struct ServerProcesses {
    entries: Mutex<HashMap<String, Entry>>,
}

impl ServerProcesses {
    pub fn new() -> Self {
        ServerProcesses {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn phase(&self, id: &str) -> ServerPhase {
        self.entries
            .lock()
            .unwrap()
            .get(id)
            .map(|e| e.phase)
            .unwrap_or(ServerPhase::Off)
    }

    fn pid(&self, id: &str) -> Option<u32> {
        self.entries.lock().unwrap().get(id).and_then(|e| e.pid)
    }

    /// Claims the server for installing/starting. Fails if it's already
    /// installing or running, so two clicks can't start two processes.
    fn begin(&self, id: &str) -> Result<(), AppError> {
        let mut guard = self.entries.lock().unwrap();
        if guard.contains_key(id) {
            return Err(AppError::Internal("this server is already starting or running".into()));
        }
        guard.insert(
            id.to_string(),
            Entry {
                phase: ServerPhase::Installing,
                pid: None,
                stdin: None,
            },
        );
        Ok(())
    }

    fn attach(&self, id: &str, pid: u32, stdin: mpsc::UnboundedSender<String>) {
        if let Some(entry) = self.entries.lock().unwrap().get_mut(id) {
            entry.phase = ServerPhase::Running;
            entry.pid = Some(pid);
            entry.stdin = Some(stdin);
        }
    }

    fn finish(&self, id: &str) {
        self.entries.lock().unwrap().remove(id);
    }

    fn send(&self, id: &str, line: String) -> Result<(), AppError> {
        let guard = self.entries.lock().unwrap();
        match guard.get(id).and_then(|e| e.stdin.as_ref()) {
            Some(tx) => tx
                .send(line)
                .map_err(|_| AppError::Internal("the server's console is closed".into())),
            None => Err(AppError::Internal("this server isn't running".into())),
        }
    }
}

impl Default for ServerProcesses {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerLogLine {
    server_id: String,
    stream: &'static str,
    line: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerExited {
    server_id: String,
    exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerProgress {
    server_id: String,
    stage: String,
    completed: u64,
    total: u64,
    detail: Option<String>,
}

fn emit_progress(
    app: &AppHandle,
    server_id: &str,
    stage: &str,
    completed: u64,
    total: u64,
    detail: Option<String>,
) {
    let _ = app.emit(
        "server-progress",
        ServerProgress {
            server_id: server_id.to_string(),
            stage: stage.to_string(),
            completed,
            total,
            detail,
        },
    );
}

fn emit_log(app: &AppHandle, server_id: &str, line: String) {
    let _ = app.emit(
        "server-log",
        ServerLogLine {
            server_id: server_id.to_string(),
            stream: "stdout",
            line,
        },
    );
}

// ---------------------------------------------------------------------
// Version lookups
// ---------------------------------------------------------------------

const PAPER_API: &str = "https://fill.papermc.io/v3/projects/paper";
const FABRIC_META: &str = "https://meta.fabricmc.net";

#[derive(Debug, Deserialize)]
struct PaperBuild {
    id: u64,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    downloads: HashMap<String, PaperDownload>,
}

#[derive(Debug, Deserialize)]
struct PaperDownload {
    url: String,
    #[serde(default)]
    checksums: Option<PaperChecksums>,
}

#[derive(Debug, Deserialize)]
struct PaperChecksums {
    sha256: Option<String>,
}

/// Paper's builds for a Minecraft version, newest first (the API's own
/// order). Empty when Paper doesn't publish that version.
async fn paper_builds(client: &reqwest::Client, minecraft_version: &str) -> Result<Vec<PaperBuild>, AppError> {
    let url = format!("{PAPER_API}/versions/{minecraft_version}/builds");
    let resp = client.get(&url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let builds: Vec<PaperBuild> = resp.error_for_status().map_err(AppError::from)?.json().await?;
    Ok(builds)
}

#[derive(Debug, Deserialize)]
struct FabricInstallerEntry {
    version: String,
    #[serde(default)]
    stable: bool,
}

async fn fabric_installer_version(client: &reqwest::Client) -> Result<String, AppError> {
    let entries: Vec<FabricInstallerEntry> = client
        .get(format!("{FABRIC_META}/v2/versions/installer"))
        .send()
        .await?
        .error_for_status()
        .map_err(AppError::from)?
        .json()
        .await?;
    entries
        .iter()
        .find(|e| e.stable)
        .or_else(|| entries.first())
        .map(|e| e.version.clone())
        .ok_or_else(|| AppError::Internal("Fabric published no installer version".into()))
}

/// Builds of `software` available for a Minecraft version, newest
/// first. Vanilla has none (its build is the Minecraft version).
async fn list_software_versions(
    client: &reqwest::Client,
    software: ServerSoftware,
    minecraft_version: &str,
) -> Result<Vec<LoaderVersionOption>, AppError> {
    match software {
        ServerSoftware::Vanilla => Ok(Vec::new()),
        ServerSoftware::Paper => {
            let builds = paper_builds(client, minecraft_version).await?;
            Ok(builds
                .into_iter()
                .map(|b| LoaderVersionOption {
                    version: b.id.to_string(),
                    stable: b.channel.eq_ignore_ascii_case("STABLE")
                        || b.channel.eq_ignore_ascii_case("RECOMMENDED"),
                })
                .collect())
        }
        ServerSoftware::Fabric => {
            loader_profile::list_loader_versions(client, Loader::Fabric, minecraft_version).await
        }
        ServerSoftware::NeoForge => neoforge::list_neoforge_versions(client, minecraft_version).await,
        ServerSoftware::Forge => Ok(crate::version_catalog::list_forge_versions(client, minecraft_version).await),
    }
}

/// The build to use when the person leaves "server version" on its
/// default: the newest stable one, else the newest. Resolved when the
/// server is created and stored, so a server never silently changes
/// build between starts.
async fn pick_default_version(
    client: &reqwest::Client,
    software: ServerSoftware,
    minecraft_version: &str,
) -> Result<Option<String>, AppError> {
    if software == ServerSoftware::Vanilla {
        return Ok(None);
    }
    let list = list_software_versions(client, software, minecraft_version).await?;
    match list.iter().find(|v| v.stable).or_else(|| list.first()) {
        Some(v) => Ok(Some(v.version.clone())),
        None => Err(AppError::Internal(format!(
            "{} doesn't publish a server for Minecraft {minecraft_version}. Pick a different \
             game version or server loader.",
            software.label()
        ))),
    }
}

/// Version strings end up in URLs and folder names, so only a plain
/// character set is accepted.
fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

/// `1.21.1` -> `Some(21)`. `None` for anything that isn't `1.x[.y]`
/// (snapshots, and Mojang's newer year-based version names).
fn mc_minor(minecraft_version: &str) -> Option<u32> {
    let mut parts = minecraft_version.split('.');
    if parts.next()? != "1" {
        return None;
    }
    parts.next()?.parse().ok()
}

fn check_combination(software: ServerSoftware, minecraft_version: &str) -> Result<(), AppError> {
    if software == ServerSoftware::Forge {
        if let Some(minor) = mc_minor(minecraft_version) {
            if minor < 17 {
                return Err(AppError::Internal(
                    "Forge servers for Minecraft older than 1.17 aren't supported (they start \
                     differently from newer ones). Use 1.17 or newer, or pick another loader."
                        .into(),
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Downloading
// ---------------------------------------------------------------------

/// Every host a server download may come from. Same posture as the
/// launch pipeline's list: a URL from a JSON response is still refused
/// if it points somewhere unexpected.
const ALLOWED_HOSTS: &[&str] = &[
    "piston-data.mojang.com",
    "piston-meta.mojang.com",
    "launcher.mojang.com",
    "fill.papermc.io",
    "fill-data.papermc.io",
    "meta.fabricmc.net",
    "maven.fabricmc.net",
    "maven.minecraftforge.net",
    "maven.neoforged.net",
];

async fn download_to(
    app: &AppHandle,
    client: &reqwest::Client,
    server_id: &str,
    label: &str,
    url: &str,
    dest: &Path,
    expected_sha1: Option<&str>,
    expected_sha256: Option<&str>,
) -> Result<(), AppError> {
    let parsed = url::Url::parse(url)?;
    if parsed.scheme() != "https" {
        return Err(AppError::InvalidLink("refusing a non-HTTPS server download URL".into()));
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err(AppError::InvalidLink(format!(
            "refusing to download a server from untrusted host: {host}"
        )));
    }

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    let tmp = dest.with_file_name(format!("{file_name}.part"));

    let resp = client.get(url).send().await?.error_for_status().map_err(AppError::from)?;
    let total = resp.content_length().unwrap_or(0);
    let mut stream = resp.bytes_stream();
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut done: u64 = 0;
    let mut last_emit = Instant::now();

    emit_progress(app, server_id, "download", 0, total, Some(label.to_string()));
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        file.write_all(&chunk[..]).await?;
        sha1.update(&chunk[..]);
        sha256.update(&chunk[..]);
        done += chunk.len() as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(app, server_id, "download", done, total, Some(label.to_string()));
            last_emit = Instant::now();
        }
    }
    file.flush().await?;
    drop(file);

    let mismatch = |expected: &str, actual: String| !expected.eq_ignore_ascii_case(&actual);
    if let Some(expected) = expected_sha1 {
        if mismatch(expected, hex::encode(sha1.finalize())) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::IntegrityCheckFailed { file: file_name });
        }
    }
    if let Some(expected) = expected_sha256 {
        if mismatch(expected, hex::encode(sha256.finalize())) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::IntegrityCheckFailed { file: file_name });
        }
    }

    tokio::fs::rename(&tmp, dest).await?;
    emit_progress(app, server_id, "download", total.max(done), total.max(done), Some(label.to_string()));
    Ok(())
}

// ---------------------------------------------------------------------
// Installing
// ---------------------------------------------------------------------

const STAMP_FILE: &str = ".blocklight-server";

fn install_key(server: &Server) -> String {
    format!(
        "{}|{}|{}",
        server.software.label(),
        server.minecraft_version,
        server.software_version.as_deref().unwrap_or("")
    )
}

fn args_file_rel(server: &Server) -> String {
    let name = if cfg!(windows) { "win_args.txt" } else { "unix_args.txt" };
    let version = server.software_version.as_deref().unwrap_or("");
    match server.software {
        ServerSoftware::Forge => format!(
            "libraries/net/minecraftforge/forge/{}-{version}/{name}",
            server.minecraft_version
        ),
        _ => format!("libraries/net/neoforged/neoforge/{version}/{name}"),
    }
}

/// The JVM arguments that start the installed server (everything after
/// the memory flags and before `nogui`).
fn launch_args(server: &Server, dir: &Path) -> Result<Vec<String>, AppError> {
    match server.software {
        ServerSoftware::Vanilla | ServerSoftware::Paper => Ok(vec!["-jar".into(), "server.jar".into()]),
        ServerSoftware::Fabric => Ok(vec!["-jar".into(), "fabric-server-launch.jar".into()]),
        ServerSoftware::Forge | ServerSoftware::NeoForge => {
            let rel = args_file_rel(server);
            if !dir.join(&rel).exists() {
                return Err(AppError::Internal(format!(
                    "The {} installer finished, but the launch file {rel} wasn't created. Delete \
                     this server's folder contents (keep your world) and start again, or check the \
                     console output above for what the installer reported.",
                    server.software.label()
                )));
            }
            Ok(vec![format!("@{rel}")])
        }
    }
}

/// Starts a line-by-line reader that forwards output to the console and
/// optionally remembers the last lines (for error messages).
fn spawn_line_pump<R>(
    app: AppHandle,
    server_id: String,
    reader: R,
    stream: &'static str,
    tail: Option<Arc<Mutex<Vec<String>>>>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(tail) = &tail {
                let mut t = tail.lock().unwrap();
                t.push(line.clone());
                if t.len() > 40 {
                    t.remove(0);
                }
            }
            let _ = app.emit(
                "server-log",
                ServerLogLine {
                    server_id: server_id.clone(),
                    stream,
                    line,
                },
            );
        }
    })
}

async fn run_installer(
    app: &AppHandle,
    server: &Server,
    java: &DetectedJava,
    dir: &Path,
    installer: &Path,
) -> Result<(), AppError> {
    emit_progress(
        app,
        &server.id,
        "install",
        0,
        1,
        Some(format!("Running the {} installer. This can take a few minutes.", server.software.label())),
    );

    let mut cmd = Command::new(&java.executable);
    cmd.arg("-jar")
        .arg(installer)
        .arg("--installServer")
        .arg(".")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .no_window();
    let mut child = cmd.spawn()?;

    let tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut pumps = Vec::new();
    if let Some(out) = child.stdout.take() {
        pumps.push(spawn_line_pump(app.clone(), server.id.clone(), out, "stdout", Some(tail.clone())));
    }
    if let Some(err) = child.stderr.take() {
        pumps.push(spawn_line_pump(app.clone(), server.id.clone(), err, "stderr", Some(tail.clone())));
    }

    let status = child.wait().await?;
    for pump in pumps {
        let _ = pump.await;
    }

    if !status.success() {
        let last = tail.lock().unwrap().iter().rev().take(12).cloned().collect::<Vec<_>>();
        let last: Vec<String> = last.into_iter().rev().collect();
        return Err(AppError::Internal(format!(
            "The {} installer failed ({}). Last output:\n{}",
            server.software.label(),
            status
                .code()
                .map(|c| format!("exit code {c}"))
                .unwrap_or_else(|| "terminated".to_string()),
            last.join("\n")
        )));
    }

    emit_progress(app, &server.id, "install", 1, 1, None);
    Ok(())
}

/// Downloads/installs the server if that hasn't been done yet, and
/// returns the arguments that start it.
async fn ensure_installed(
    app: &AppHandle,
    client: &reqwest::Client,
    online: bool,
    server: &Server,
    java: &DetectedJava,
) -> Result<Vec<String>, AppError> {
    let dir = PathBuf::from(&server.server_dir);
    tokio::fs::create_dir_all(&dir).await?;

    let stamp_path = dir.join(STAMP_FILE);
    let key = install_key(server);
    let installed = tokio::fs::read_to_string(&stamp_path)
        .await
        .map(|s| s.trim() == key)
        .unwrap_or(false);

    if !installed {
        if !online {
            return Err(AppError::Offline);
        }
        let mc = server.minecraft_version.as_str();
        let version = server.software_version.as_deref().unwrap_or("");

        match server.software {
            ServerSoftware::Vanilla => {
                let json = manifest::fetch_vanilla_version_json(client, mc).await?;
                let entry = json.downloads.and_then(|d| d.server).ok_or_else(|| {
                    AppError::Internal(format!("Mojang doesn't publish a server download for Minecraft {mc}"))
                })?;
                download_to(
                    app,
                    client,
                    &server.id,
                    &format!("Minecraft {mc} server"),
                    &entry.url,
                    &dir.join("server.jar"),
                    entry.sha1.as_deref(),
                    None,
                )
                .await?;
            }
            ServerSoftware::Paper => {
                let builds = paper_builds(client, mc).await?;
                let build = builds
                    .into_iter()
                    .find(|b| b.id.to_string() == version)
                    .ok_or_else(|| {
                        AppError::Internal(format!("Paper build {version} isn't published for Minecraft {mc}"))
                    })?;
                let download = build.downloads.get("server:default").ok_or_else(|| {
                    AppError::Internal(format!("Paper build {version} has no server download"))
                })?;
                let sha256 = download.checksums.as_ref().and_then(|c| c.sha256.as_deref());
                download_to(
                    app,
                    client,
                    &server.id,
                    &format!("Paper {mc} build {version}"),
                    &download.url,
                    &dir.join("server.jar"),
                    None,
                    sha256,
                )
                .await?;
            }
            ServerSoftware::Fabric => {
                let installer = fabric_installer_version(client).await?;
                let url = format!("{FABRIC_META}/v2/versions/loader/{mc}/{version}/{installer}/server/jar");
                download_to(
                    app,
                    client,
                    &server.id,
                    &format!("Fabric {version} for {mc}"),
                    &url,
                    &dir.join("fabric-server-launch.jar"),
                    None,
                    None,
                )
                .await?;
            }
            ServerSoftware::Forge | ServerSoftware::NeoForge => {
                let url = if server.software == ServerSoftware::Forge {
                    format!(
                        "https://maven.minecraftforge.net/net/minecraftforge/forge/{mc}-{version}/forge-{mc}-{version}-installer.jar"
                    )
                } else {
                    format!(
                        "https://maven.neoforged.net/releases/net/neoforged/neoforge/{version}/neoforge-{version}-installer.jar"
                    )
                };
                let installer = dir.join("installer.jar");
                download_to(
                    app,
                    client,
                    &server.id,
                    &format!("{} {version} installer", server.software.label()),
                    &url,
                    &installer,
                    None,
                    None,
                )
                .await?;
                run_installer(app, server, java, &dir, &installer).await?;
                let _ = tokio::fs::remove_file(&installer).await;
            }
        }
    }

    // Checked before the stamp is written, so an install that didn't
    // really produce a launchable server is retried next time.
    let args = launch_args(server, &dir)?;
    if !installed {
        tokio::fs::write(&stamp_path, &key).await?;
    }
    Ok(args)
}

// ---------------------------------------------------------------------
// Starting and stopping
// ---------------------------------------------------------------------

fn spawn_server(
    app: AppHandle,
    procs: Arc<ServerProcesses>,
    server: &Server,
    java: &DetectedJava,
    args: Vec<String>,
) -> Result<(), AppError> {
    let mut cmd = Command::new(&java.executable);
    cmd.args(&args)
        .current_dir(&server.server_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .no_window();

    let mut child = cmd.spawn()?;
    let pid = child.id().unwrap_or(0);
    let server_id = server.id.clone();

    // One task owns the child's stdin and writes whatever the console
    // sends it, one line at a time.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if let Some(mut stdin) = child.stdin.take() {
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });
    }
    procs.attach(&server_id, pid, tx);

    if let Some(out) = child.stdout.take() {
        spawn_line_pump(app.clone(), server_id.clone(), out, "stdout", None);
    }
    if let Some(err) = child.stderr.take() {
        spawn_line_pump(app.clone(), server_id.clone(), err, "stderr", None);
    }

    tokio::spawn(async move {
        let status = child.wait().await.ok();
        procs.finish(&server_id);
        let _ = app.emit(
            "server-exited",
            ServerExited {
                server_id,
                exit_code: status.and_then(|s| s.code()),
            },
        );
    });

    Ok(())
}

async fn start_inner(app: &AppHandle, state: &AppState, server: &Server) -> Result<(), AppError> {
    let java = crate::launch::java::require_java(server.java_major_version).await?;
    let args = ensure_installed(app, &state.http, state.network.is_online(), server, &java).await?;

    let dir = PathBuf::from(&server.server_dir);
    tokio::fs::write(
        dir.join("eula.txt"),
        "# Accepted in Blocklight when this server was created (https://aka.ms/MinecraftEULA)\neula=true\n",
    )
    .await?;

    let memory = server.memory_mb.unwrap_or_else(crate::launch::args::default_memory_mb);
    let mut full_args = vec![format!("-Xms{}M", memory.min(1024)), format!("-Xmx{memory}M")];
    full_args.extend(args);
    full_args.push("nogui".to_string());
    if let Some(port) = server.port {
        full_args.push("--port".to_string());
        full_args.push(port.to_string());
    }

    emit_log(
        app,
        &server.id,
        format!("[Blocklight] Starting {} {} ...", server.software.label(), server.minecraft_version),
    );
    spawn_server(app.clone(), state.server_processes.clone(), server, &java, full_args)
}

// ---------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------

#[tauri::command]
pub fn list_servers(state: State<AppState>) -> Vec<Server> {
    state.servers.list()
}

/// Builds of a server loader for one game version, for the "server
/// version" dropdown. Empty for Vanilla and when none are published.
#[tauri::command]
pub async fn list_server_software_versions(
    state: State<'_, AppState>,
    software: ServerSoftware,
    minecraft_version: String,
) -> Result<Vec<LoaderVersionOption>, AppError> {
    if !state.network.is_online() {
        return Err(AppError::Offline);
    }
    if !valid_token(&minecraft_version) {
        return Err(AppError::Internal("that isn't a valid Minecraft version".into()));
    }
    list_software_versions(&state.http, software, &minecraft_version).await
}

#[tauri::command]
pub async fn create_server(
    state: State<'_, AppState>,
    name: String,
    minecraft_version: String,
    software: ServerSoftware,
    software_version: Option<String>,
    memory_mb: Option<u32>,
    port: Option<u16>,
    eula_accepted: bool,
) -> Result<Server, AppError> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::Internal("server name can't be empty".into()));
    }
    let minecraft_version = minecraft_version.trim().to_string();
    if !valid_token(&minecraft_version) {
        return Err(AppError::Internal("pick a valid Minecraft version".into()));
    }
    if !eula_accepted {
        return Err(AppError::Internal(
            "You need to agree to the Minecraft EULA to run a server".into(),
        ));
    }
    if let Some(mb) = memory_mb {
        if mb < 512 {
            return Err(AppError::Internal("a server needs at least 512 MB of memory".into()));
        }
    }
    if port == Some(0) {
        return Err(AppError::Internal("the port can't be 0".into()));
    }
    check_combination(software, &minecraft_version)?;
    if !state.network.is_online() {
        return Err(AppError::Offline);
    }

    // Also proves the game version exists: an unknown one fails here
    // with Mojang's "isn't a version Mojang currently distributes".
    let java_major_version = manifest::recommended_java(&state.http, &minecraft_version).await?;

    let requested = software_version
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let software_version = if software == ServerSoftware::Vanilla {
        None
    } else {
        match requested {
            Some(v) => {
                if !valid_token(&v) {
                    return Err(AppError::Internal("that isn't a valid server version".into()));
                }
                Some(v)
            }
            None => pick_default_version(&state.http, software, &minecraft_version).await?,
        }
    };

    let root = app_data_dir()?.join("servers");
    let slug = state.servers.unique_slug(&slugify(&name));
    let dir = root.join(&slug);
    std::fs::create_dir_all(&dir)?;

    let server = Server {
        id: Uuid::new_v4().to_string(),
        name,
        minecraft_version,
        software,
        software_version,
        java_major_version,
        server_dir: dir.to_string_lossy().to_string(),
        memory_mb,
        port,
        eula_accepted,
    };
    state.servers.insert(server.clone())?;
    Ok(server)
}

#[tauri::command]
pub fn remove_server(state: State<AppState>, server_id: String) -> Result<(), AppError> {
    if state.server_processes.phase(&server_id) != ServerPhase::Off {
        return Err(AppError::Internal("stop the server before removing it".into()));
    }
    let server = state.servers.get(&server_id)?;
    let root = app_data_dir()?.join("servers");
    let to_delete = crate::instances::deletable_instance_dir(&PathBuf::from(&server.server_dir), &root)
        .map_err(AppError::Internal)?;

    state.servers.remove(&server_id)?;

    if let Some(dir) = to_delete {
        std::fs::remove_dir_all(&dir).map_err(|e| {
            AppError::Internal(format!(
                "the server was removed, but its folder couldn't be fully deleted ({e}). \
                 You can delete it manually: {}",
                dir.display()
            ))
        })?;
    }
    Ok(())
}

#[tauri::command]
pub fn open_server_folder(
    app: AppHandle,
    state: State<AppState>,
    server_id: String,
) -> Result<(), AppError> {
    use tauri_plugin_opener::OpenerExt;

    let server = state.servers.get(&server_id)?;
    let dir = PathBuf::from(&server.server_dir);
    std::fs::create_dir_all(&dir)?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| AppError::Internal(format!("couldn't open the server folder: {e}")))
}

#[tauri::command]
pub fn get_server_phase(state: State<AppState>, server_id: String) -> ServerPhase {
    state.server_processes.phase(&server_id)
}

/// Installs the server if needed, then starts it. Returns once the
/// process has started; output arrives as `server-log` events and
/// `server-exited` fires when it ends.
#[tauri::command]
pub async fn start_server(
    app: AppHandle,
    state: State<'_, AppState>,
    server_id: String,
) -> Result<(), AppError> {
    let server = state.servers.get(&server_id)?;
    if !server.eula_accepted {
        return Err(AppError::Internal("this server hasn't accepted the Minecraft EULA".into()));
    }
    state.server_processes.begin(&server_id)?;

    let result = start_inner(&app, &state, &server).await;
    if result.is_err() {
        state.server_processes.finish(&server_id);
    }
    result
}

/// Graceful stop: sends `stop` to the server's console so it saves the
/// world, and force-kills it if it's still alive a minute later.
/// `force` skips straight to killing the process.
#[tauri::command]
pub fn stop_server(state: State<AppState>, server_id: String, force: bool) -> Result<(), AppError> {
    match state.server_processes.phase(&server_id) {
        ServerPhase::Off => Ok(()),
        ServerPhase::Installing => Err(AppError::Internal(
            "the server is still being set up. Wait for it to finish starting.".into(),
        )),
        ServerPhase::Running => {
            let pid = state.server_processes.pid(&server_id);
            if force {
                return match pid {
                    Some(pid) => crate::launch::process::kill_pid(pid),
                    None => Ok(()),
                };
            }
            state.server_processes.send(&server_id, "stop".to_string())?;
            if let Some(pid) = pid {
                let procs = state.server_processes.clone();
                let id = server_id.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    if procs.pid(&id) == Some(pid) {
                        let _ = crate::launch::process::kill_pid(pid);
                    }
                });
            }
            Ok(())
        }
    }
}

/// Sends one line to a running server's console (what you'd type into
/// a terminal running the server), e.g. `op Steve` or `say hello`.
#[tauri::command]
pub fn send_server_command(
    state: State<AppState>,
    server_id: String,
    command: String,
) -> Result<(), AppError> {
    let command = command.trim().trim_start_matches('/').to_string();
    if command.is_empty() {
        return Ok(());
    }
    if command.contains('\n') || command.contains('\r') {
        return Err(AppError::Internal("send one command at a time".into()));
    }
    state.server_processes.send(&server_id, command)
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_was_dash = true;
    for ch in input.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_was_dash = false;
        } else if !last_was_dash {
            out.push('-');
            last_was_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "server".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(software: ServerSoftware, mc: &str, version: Option<&str>) -> Server {
        Server {
            id: "id".into(),
            name: "n".into(),
            minecraft_version: mc.into(),
            software,
            software_version: version.map(|v| v.to_string()),
            java_major_version: None,
            server_dir: "/tmp/x".into(),
            memory_mb: None,
            port: None,
            eula_accepted: true,
        }
    }

    #[test]
    fn tokens_reject_path_and_url_characters() {
        assert!(valid_token("1.21.1"));
        assert!(valid_token("21.1.77-beta"));
        assert!(!valid_token("../etc"));
        assert!(!valid_token("1.21 1"));
        assert!(!valid_token(""));
    }

    #[test]
    fn minor_version_parsing() {
        assert_eq!(mc_minor("1.21.1"), Some(21));
        assert_eq!(mc_minor("1.16"), Some(16));
        assert_eq!(mc_minor("24w14a"), None);
    }

    #[test]
    fn old_forge_is_refused_but_new_is_fine() {
        assert!(check_combination(ServerSoftware::Forge, "1.16.5").is_err());
        assert!(check_combination(ServerSoftware::Forge, "1.20.1").is_ok());
        assert!(check_combination(ServerSoftware::Paper, "1.16.5").is_ok());
    }

    #[test]
    fn args_files_point_at_the_loader_libraries() {
        let forge = server(ServerSoftware::Forge, "1.20.1", Some("47.2.0"));
        assert!(args_file_rel(&forge).starts_with("libraries/net/minecraftforge/forge/1.20.1-47.2.0/"));
        let neo = server(ServerSoftware::NeoForge, "1.21.1", Some("21.1.77"));
        assert!(args_file_rel(&neo).starts_with("libraries/net/neoforged/neoforge/21.1.77/"));
    }

    #[test]
    fn slugs_are_folder_safe() {
        assert_eq!(slugify("My Survival Server!"), "my-survival-server");
        assert_eq!(slugify("***"), "server");
    }
}
