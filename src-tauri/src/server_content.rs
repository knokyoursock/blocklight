//! Plugins, mods and resource packs for dedicated servers, from Modrinth.
//!
//! What a server can take depends on its software:
//!   - Paper                    -> plugins, in `plugins/`
//!   - Fabric / Forge / NeoForge -> mods, in `mods/`
//!   - any server               -> a resource pack, which isn't a file on
//!     the server at all: players download it from a URL that is set in
//!     `server.properties` (`resource-pack` + `resource-pack-sha1`).
//!     Modrinth's CDN link and SHA-1 are exactly what that needs.
//!
//! Installs reuse the launcher's hardened download path
//! (`downloader::download_to_relative`: HTTPS + host allowlist, path
//! checks, hash verification, size cap). What was installed from where is
//! remembered in `blocklight-content.json` inside the server folder, so
//! the list can show names and versions, and so a re-install replaces the
//! old version instead of leaving two. Files that were dropped in by hand
//! still show up in the list.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tauri::State;
use tokio::io::AsyncWriteExt;

use crate::commands::AppState;
use crate::downloader::download_to_relative;
use crate::error::AppError;
use crate::models::{DependencyKind, Platform, Project, ProjectVersion};
use crate::servers::{Server, ServerPhase, ServerSoftware};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerContentKind {
    Plugin,
    Mod,
    ResourcePack,
}

fn available_kinds(software: ServerSoftware) -> Vec<ServerContentKind> {
    match software {
        ServerSoftware::Vanilla => vec![ServerContentKind::ResourcePack],
        ServerSoftware::Paper => vec![ServerContentKind::Plugin, ServerContentKind::ResourcePack],
        ServerSoftware::Fabric | ServerSoftware::Forge | ServerSoftware::NeoForge => {
            vec![ServerContentKind::Mod, ServerContentKind::ResourcePack]
        }
    }
}

/// Modrinth "loader" tags a version must carry to run on this server.
/// Paper runs Spigot and Bukkit plugins too.
fn loader_ids(software: ServerSoftware) -> &'static [&'static str] {
    match software {
        ServerSoftware::Vanilla => &[],
        ServerSoftware::Paper => &["paper", "spigot", "bukkit"],
        ServerSoftware::Fabric => &["fabric"],
        ServerSoftware::Forge => &["forge"],
        ServerSoftware::NeoForge => &["neoforge"],
    }
}

/// The folder a server's plugins or mods live in, if it has one.
fn content_folder(software: ServerSoftware) -> Option<&'static str> {
    match software {
        ServerSoftware::Paper => Some("plugins"),
        ServerSoftware::Fabric | ServerSoftware::Forge | ServerSoftware::NeoForge => Some("mods"),
        ServerSoftware::Vanilla => None,
    }
}

// ---------------------------------------------------------------------
// What was installed from where
// ---------------------------------------------------------------------

const INDEX_FILE: &str = "blocklight-content.json";

/// Serializes read-modify-write cycles on the index. Held only across
/// synchronous file work (never an `.await`).
static INDEX_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ContentIndex {
    #[serde(default)]
    items: Vec<IndexedItem>,
    #[serde(default)]
    resource_pack: Option<IndexedPack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexedItem {
    /// The enabled name (`x.jar`), even while the file is disabled.
    filename: String,
    project_id: String,
    project_name: String,
    icon_url: Option<String>,
    version_number: String,
    /// Installed automatically because another project required it.
    #[serde(default)]
    dependency: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexedPack {
    project_id: String,
    project_name: String,
    icon_url: Option<String>,
    version_number: String,
    url: String,
}

fn read_index(dir: &Path) -> ContentIndex {
    std::fs::read_to_string(dir.join(INDEX_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), AppError> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn with_index<T>(dir: &Path, f: impl FnOnce(&mut ContentIndex) -> T) -> Result<T, AppError> {
    let _guard = INDEX_LOCK.lock().unwrap();
    let mut index = read_index(dir);
    let out = f(&mut index);
    let json = serde_json::to_string_pretty(&index).map_err(|e| AppError::Internal(e.to_string()))?;
    write_atomic(&dir.join(INDEX_FILE), &json)?;
    Ok(out)
}

// ---------------------------------------------------------------------
// server.properties
// ---------------------------------------------------------------------

/// The key of a `key=value` line, or `None` for blanks and comments.
fn property_key(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
        return None;
    }
    let end = t
        .find(|c: char| c == '=' || c == ':' || c.is_whitespace())
        .unwrap_or(t.len());
    Some(&t[..end])
}

/// Sets each `(key, value)`, replacing the existing line or appending a
/// new one, and leaves every other line (including comments) alone.
fn upsert_properties(existing: &str, updates: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = existing.lines().map(|l| l.to_string()).collect();
    for &(key, value) in updates {
        let new_line = format!("{key}={value}");
        match lines.iter().position(|l| property_key(l) == Some(key)) {
            Some(i) => lines[i] = new_line,
            None => lines.push(new_line),
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn unescape_property(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The value of `key` (the last occurrence wins, as in Java).
fn read_property(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter(|l| property_key(l) == Some(key))
        .last()
        .map(|line| {
            let t = line.trim_start();
            let rest = t[key.len()..].trim_start();
            let rest = rest.strip_prefix(|c: char| c == '=' || c == ':').unwrap_or(rest);
            unescape_property(rest.trim_start())
        })
}

// ---------------------------------------------------------------------
// Picking versions
// ---------------------------------------------------------------------

fn is_compatible(version: &ProjectVersion, loaders: &[&str], minecraft_version: &str) -> bool {
    version.game_versions.iter().any(|g| g == minecraft_version)
        && (loaders.is_empty() || version.loaders.iter().any(|l| loaders.contains(&l.as_str())))
}

/// The newest compatible version, preferring releases over betas over
/// alphas. `versions` is newest-first, and `min_by_key` keeps the first
/// of equals, so ties go to the newer one.
fn compatible_version<'a>(
    versions: &'a [ProjectVersion],
    loaders: &[&str],
    minecraft_version: &str,
) -> Option<&'a ProjectVersion> {
    versions
        .iter()
        .filter(|v| is_compatible(v, loaders, minecraft_version))
        .min_by_key(|v| v.release_type)
}

// ---------------------------------------------------------------------
// Results the frontend sees
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledServerContent {
    /// The name on disk (ends in `.jar.disabled` while switched off).
    pub filename: String,
    pub enabled: bool,
    pub size_bytes: u64,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub version_number: Option<String>,
    pub icon_url: Option<String>,
    pub dependency: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerResourcePack {
    pub url: String,
    pub name: Option<String>,
    pub version_number: Option<String>,
    pub icon_url: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerContentList {
    pub available_kinds: Vec<ServerContentKind>,
    pub items: Vec<InstalledServerContent>,
    pub resource_pack: Option<ServerResourcePack>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInstallOutcome {
    /// Names (with versions) of what was installed or set.
    pub installed: Vec<String>,
    /// Things worth telling the person: missing dependencies, a version
    /// that isn't tagged for this Minecraft version, a needed restart.
    pub notes: Vec<String>,
}

fn list_items(dir: &Path, software: ServerSoftware) -> Vec<InstalledServerContent> {
    let Some(folder) = content_folder(software) else {
        return Vec::new();
    };
    let index = read_index(dir);
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir.join(folder)) else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let (base, enabled) = if let Some(base) = name.strip_suffix(".jar.disabled") {
            (format!("{base}.jar"), false)
        } else if name.ends_with(".jar") {
            (name.clone(), true)
        } else {
            continue;
        };
        let known = index.items.iter().find(|i| i.filename == base);
        out.push(InstalledServerContent {
            filename: name,
            enabled,
            size_bytes: meta.len(),
            project_id: known.map(|k| k.project_id.clone()),
            project_name: known.map(|k| k.project_name.clone()),
            version_number: known.map(|k| k.version_number.clone()),
            icon_url: known.and_then(|k| k.icon_url.clone()),
            dependency: known.map(|k| k.dependency).unwrap_or(false),
        });
    }
    out.sort_by_key(|i| i.filename.to_ascii_lowercase());
    out
}

fn current_resource_pack(dir: &Path) -> Option<ServerResourcePack> {
    let props = std::fs::read_to_string(dir.join("server.properties")).ok()?;
    let url = read_property(&props, "resource-pack").filter(|u| !u.trim().is_empty())?;
    let required = read_property(&props, "require-resource-pack")
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let known = read_index(dir).resource_pack.filter(|p| p.url == url);
    Some(ServerResourcePack {
        url,
        name: known.as_ref().map(|k| k.project_name.clone()),
        version_number: known.as_ref().map(|k| k.version_number.clone()),
        icon_url: known.and_then(|k| k.icon_url),
        required,
    })
}

// ---------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------

fn ensure_stopped(state: &AppState, server: &Server) -> Result<(), AppError> {
    if state.server_processes.phase(&server.id) != ServerPhase::Off {
        return Err(AppError::Internal(format!(
            "Stop {} before changing its plugins, mods or resource pack.",
            server.name
        )));
    }
    Ok(())
}

fn ensure_kind(server: &Server, kind: ServerContentKind) -> Result<(), AppError> {
    if available_kinds(server.software).contains(&kind) {
        Ok(())
    } else {
        Err(AppError::Internal(format!(
            "{} servers can't use that kind of content.",
            server.software.label()
        )))
    }
}

/// A jar's name as it appears in the list: one plain file name, never a
/// path.
fn plain_jar_name(name: &str) -> Result<(), AppError> {
    let ok = !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && (name.ends_with(".jar") || name.ends_with(".jar.disabled"));
    if ok {
        Ok(())
    } else {
        Err(AppError::PathTraversal(name.to_string()))
    }
}

// ---------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------

/// Modrinth search narrowed to what this server can run. An empty query
/// returns the most downloaded matches; pasting a Modrinth project link
/// returns that project. `match_version` limits results to projects that
/// list the server's Minecraft version.
#[tauri::command]
pub async fn search_server_content(
    state: State<'_, AppState>,
    server_id: String,
    kind: ServerContentKind,
    query: String,
    match_version: bool,
    limit: Option<u32>,
) -> Result<Vec<Project>, AppError> {
    if !state.network.is_online() {
        return Err(AppError::Offline);
    }
    let server = state.servers.get(&server_id)?;
    ensure_kind(&server, kind)?;

    if let Some(slug) = modrinth_slug_from_link(&query) {
        let project = state
            .providers
            .for_platform(Platform::Modrinth)
            .get_project(&slug)
            .await?;
        return Ok(vec![project]);
    }

    let (types, loaders, server_side_only): (&[&str], &[&str], bool) = match kind {
        // Plugins are filed as "mod" projects in Modrinth's v2 search;
        // "plugin" is listed too in case that changes.
        ServerContentKind::Plugin => (&["mod", "plugin"], loader_ids(server.software), false),
        ServerContentKind::Mod => (&["mod"], loader_ids(server.software), true),
        ServerContentKind::ResourcePack => (&["resourcepack"], &[], false),
    };
    state
        .providers
        .modrinth()
        .search_filtered(
            &query,
            types,
            loaders,
            match_version.then_some(server.minecraft_version.as_str()),
            server_side_only,
            limit.unwrap_or(24),
        )
        .await
}

/// `https://modrinth.com/plugin/luckperms` -> `luckperms`.
fn modrinth_slug_from_link(input: &str) -> Option<String> {
    let url = url::Url::parse(input.trim()).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "modrinth.com" && host != "www.modrinth.com" {
        return None;
    }
    let mut segments = url.path_segments()?;
    let kind = segments.next()?;
    if !matches!(kind, "mod" | "plugin" | "resourcepack" | "datapack" | "shader" | "modpack") {
        return None;
    }
    segments.next().filter(|s| !s.is_empty()).map(|s| s.to_string())
}

#[tauri::command]
pub fn list_server_content(state: State<AppState>, server_id: String) -> Result<ServerContentList, AppError> {
    let server = state.servers.get(&server_id)?;
    let dir = PathBuf::from(&server.server_dir);
    Ok(ServerContentList {
        available_kinds: available_kinds(server.software),
        items: list_items(&dir, server.software),
        resource_pack: current_resource_pack(&dir),
    })
}

/// Installs a plugin or mod (plus the dependencies it requires), or sets
/// a resource pack. For packs, `require_pack` makes the server insist
/// that players use it.
#[tauri::command]
pub async fn install_server_content(
    state: State<'_, AppState>,
    server_id: String,
    kind: ServerContentKind,
    project_id: String,
    require_pack: Option<bool>,
) -> Result<ServerInstallOutcome, AppError> {
    if !state.network.is_online() {
        return Err(AppError::Offline);
    }
    let server = state.servers.get(&server_id)?;
    ensure_kind(&server, kind)?;
    ensure_stopped(&state, &server)?;

    match kind {
        ServerContentKind::ResourcePack => {
            install_resource_pack(&state, &server, &project_id, require_pack.unwrap_or(false)).await
        }
        _ => install_jars(&state, &server, &project_id).await,
    }
}

async fn install_jars(
    state: &AppState,
    server: &Server,
    project_ref: &str,
) -> Result<ServerInstallOutcome, AppError> {
    let folder = content_folder(server.software)
        .ok_or_else(|| AppError::Internal("this server can't use plugins or mods".into()))?;
    let dir = PathBuf::from(&server.server_dir);
    let loaders = loader_ids(server.software);
    let provider = state.providers.for_platform(Platform::Modrinth);
    let already = read_index(&dir);

    // (project, pinned version, installed only as a dependency)
    let mut queue: VecDeque<(String, Option<String>, bool)> = VecDeque::new();
    queue.push_back((project_ref.to_string(), None, false));
    let mut seen: HashSet<String> = HashSet::new();
    let mut installed: Vec<IndexedItem> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    while let Some((pid, pinned, is_dependency)) = queue.pop_front() {
        if installed.len() >= 25 {
            notes.push("Stopped after 25 files. Check that nothing important is missing.".into());
            break;
        }

        let project = match provider.get_project(&pid).await {
            Ok(p) => p,
            Err(e) if is_dependency => {
                notes.push(format!("Couldn't look up a required dependency ({pid}): {e}"));
                continue;
            }
            Err(e) => return Err(e),
        };
        if !seen.insert(project.id.clone()) {
            continue;
        }
        // A dependency that's already there is left alone (and not
        // replaced by a newer one behind the person's back).
        if is_dependency {
            let present = already.items.iter().any(|i| {
                i.project_id == project.id
                    && (dir.join(folder).join(&i.filename).exists()
                        || dir.join(folder).join(format!("{}.disabled", i.filename)).exists())
            });
            if present {
                continue;
            }
        }

        let versions = match provider.list_versions(&project).await {
            Ok(v) => v,
            Err(e) if is_dependency => {
                notes.push(format!("Couldn't load versions of {}: {e}", project.name));
                continue;
            }
            Err(e) => return Err(e),
        };
        let version = pinned
            .as_deref()
            .and_then(|id| versions.iter().find(|v| v.id == id))
            .filter(|v| is_compatible(v, loaders, &server.minecraft_version))
            .or_else(|| compatible_version(&versions, loaders, &server.minecraft_version));
        let Some(version) = version else {
            let msg = format!(
                "{} has no version for {} on Minecraft {}.",
                project.name,
                server.software.label(),
                server.minecraft_version
            );
            if is_dependency {
                notes.push(format!("{msg} Whatever needs it may not start without it."));
                continue;
            }
            return Err(AppError::Internal(msg));
        };

        let file = version
            .primary_file()
            .ok_or_else(|| AppError::Internal(format!("{} has no downloadable file.", project.name)))?;
        if !file.filename.to_ascii_lowercase().ends_with(".jar") {
            return Err(AppError::Internal(format!(
                "{} isn't a .jar file, so it can't go in a server's {folder} folder.",
                file.filename
            )));
        }

        download_to_relative(
            &state.http,
            &dir,
            &format!("{folder}/{}", file.filename),
            &[file.download_url.clone()],
            &file.hashes,
            (file.size_bytes > 0).then_some(file.size_bytes),
            true,
        )
        .await?;

        installed.push(IndexedItem {
            filename: file.filename.clone(),
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            icon_url: project.icon_url.clone(),
            version_number: version.version_number.clone(),
            dependency: is_dependency,
        });

        for dep in &version.dependencies {
            if dep.kind == DependencyKind::Required && !dep.project_id.is_empty() {
                queue.push_back((dep.project_id.clone(), dep.version_id.clone(), true));
            }
        }
    }

    // Remember what came from where, and clear out the older file of any
    // project that was just updated.
    let to_record = installed.clone();
    let replaced: Vec<String> = with_index(&dir, move |index| {
        let mut replaced = Vec::new();
        for item in to_record {
            index.items.retain(|old| {
                let same = old.project_id == item.project_id;
                if same && old.filename != item.filename {
                    replaced.push(old.filename.clone());
                }
                !same
            });
            index.items.push(item);
        }
        replaced
    })?;
    for old in replaced {
        let _ = std::fs::remove_file(dir.join(folder).join(&old));
        let _ = std::fs::remove_file(dir.join(folder).join(format!("{old}.disabled")));
    }

    notes.push("Start the server to load it.".to_string());
    Ok(ServerInstallOutcome {
        installed: installed
            .iter()
            .map(|i| format!("{} {}", i.project_name, i.version_number))
            .collect(),
        notes,
    })
}

async fn install_resource_pack(
    state: &AppState,
    server: &Server,
    project_ref: &str,
    require: bool,
) -> Result<ServerInstallOutcome, AppError> {
    let provider = state.providers.for_platform(Platform::Modrinth);
    let project = provider.get_project(project_ref).await?;
    let versions = provider.list_versions(&project).await?;
    let mut notes = Vec::new();

    let version = match compatible_version(&versions, &[], &server.minecraft_version) {
        Some(v) => v,
        None => {
            let newest = versions.first().ok_or(AppError::NoCompatibleVersion)?;
            notes.push(format!(
                "{} isn't tagged for Minecraft {}; using its newest version, which may not match.",
                project.name, server.minecraft_version
            ));
            newest
        }
    };
    let file = version
        .primary_file()
        .ok_or_else(|| AppError::Internal(format!("{} has no downloadable file.", project.name)))?;

    // The server hands this URL to every player, so only Modrinth's own
    // CDN over HTTPS is accepted, and the hash is required.
    let parsed = url::Url::parse(&file.download_url)?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("cdn.modrinth.com") {
        return Err(AppError::InvalidLink(
            "refusing a resource pack that isn't hosted on Modrinth's CDN".into(),
        ));
    }
    let sha1 = file
        .hashes
        .sha1
        .clone()
        .ok_or_else(|| AppError::IntegrityCheckFailed { file: file.filename.clone() })?;

    let dir = PathBuf::from(&server.server_dir);
    apply_pack_properties(&dir, &file.download_url, &sha1, require)?;

    let pack = IndexedPack {
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        icon_url: project.icon_url.clone(),
        version_number: version.version_number.clone(),
        url: file.download_url.clone(),
    };
    with_index(&dir, move |index| index.resource_pack = Some(pack))?;

    notes.push("Restart the server for players to get the new pack.".to_string());
    Ok(ServerInstallOutcome {
        installed: vec![format!("{} {}", project.name, version.version_number)],
        notes,
    })
}

/// Points `server.properties` at a resource pack. The file may not
/// exist yet (a server that has never run): a file holding only these
/// keys is fine, the server fills in the rest on its first start.
fn apply_pack_properties(dir: &Path, url: &str, sha1: &str, require: bool) -> Result<(), AppError> {
    std::fs::create_dir_all(dir)?;
    let props_path = dir.join("server.properties");
    let existing = std::fs::read_to_string(&props_path).unwrap_or_default();
    let updated = upsert_properties(
        &existing,
        &[
            ("resource-pack", url),
            ("resource-pack-sha1", sha1),
            ("require-resource-pack", if require { "true" } else { "false" }),
        ],
    );
    write_atomic(&props_path, &updated)
}

// ---------------------------------------------------------------------
// Your own resource pack (any link, not just Modrinth)
// ---------------------------------------------------------------------

/// Minecraft refuses server resource packs over 250 MiB.
const MAX_PACK_BYTES: u64 = 250 * 1024 * 1024;

/// A pack link that is safe to hand to every player: http(s), a host,
/// and no embedded username or password (they'd be written into
/// `server.properties` and sent to everyone who joins).
fn validate_pack_url(raw: &str) -> Result<url::Url, AppError> {
    let url = url::Url::parse(raw.trim())
        .map_err(|_| AppError::InvalidLink("that doesn't look like a link".into()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AppError::InvalidLink("use an http:// or https:// link".into()));
    }
    if url.host_str().is_none() {
        return Err(AppError::InvalidLink("the link has no website address in it".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::InvalidLink(
            "remove the username and password from the link; players would see them".into(),
        ));
    }
    if url.as_str().len() > 2000 {
        return Err(AppError::InvalidLink("that link is too long".into()));
    }
    Ok(url)
}

/// Checks that a downloaded file is a zip with `pack.mcmeta` at its top
/// level, which is what Minecraft requires of a resource pack. The usual
/// way to get this wrong is a share-page link (Dropbox, Google Drive)
/// that returns a web page instead of the file.
fn check_pack_zip(path: &Path) -> Result<(), AppError> {
    let file = std::fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| {
        AppError::Internal(
            "That link didn't give back a zip file. Links to a web page (like a Dropbox or Google \
             Drive share page) don't work; you need a direct download link."
                .into(),
        )
    })?;
    if archive.by_name("pack.mcmeta").is_err() {
        return Err(AppError::Internal(
            "That zip has no pack.mcmeta at its top level, so Minecraft won't accept it as a \
             resource pack. If the files are inside a folder in the zip, zip the folder's contents \
             instead."
                .into(),
        ));
    }
    Ok(())
}

struct PackCheck {
    sha1: String,
}

/// Downloads the pack to a temporary file (capped at Minecraft's own
/// limit), hashes it, and checks it's really a resource pack. The server
/// needs the SHA-1 and the player's game needs a valid pack, so this is
/// done up front instead of finding out when someone joins.
async fn inspect_pack(client: &reqwest::Client, url: &url::Url) -> Result<PackCheck, AppError> {
    let tmp = std::env::temp_dir().join(format!("blocklight-pack-{}.zip", uuid::Uuid::new_v4()));

    let fetched = tokio::time::timeout(Duration::from_secs(180), async {
        let resp = client.get(url.clone()).send().await?.error_for_status().map_err(AppError::from)?;
        if resp.content_length().map_or(false, |n| n > MAX_PACK_BYTES) {
            return Err(AppError::Internal("That pack is bigger than Minecraft's 250 MB limit.".into()));
        }
        let mut stream = resp.bytes_stream();
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut hasher = Sha1::new();
        let mut size: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            size += chunk.len() as u64;
            if size > MAX_PACK_BYTES {
                return Err(AppError::Internal("That pack is bigger than Minecraft's 250 MB limit.".into()));
            }
            hasher.update(&chunk[..]);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(hex::encode(hasher.finalize()))
    })
    .await;

    let result = match fetched {
        Err(_) => Err(AppError::NetworkFailure("timed out downloading the pack".into())),
        Ok(Err(e)) => Err(e),
        Ok(Ok(sha1)) => {
            let path = tmp.clone();
            match tokio::task::spawn_blocking(move || check_pack_zip(&path)).await {
                Ok(Ok(())) => Ok(PackCheck { sha1 }),
                Ok(Err(e)) => Err(e),
                Err(e) => Err(AppError::Internal(e.to_string())),
            }
        }
    };
    let _ = tokio::fs::remove_file(&tmp).await;
    result
}

/// A readable name for a pack that has none: the file name in the link
/// (without `.zip`), else the host.
fn default_pack_name(url: &url::Url) -> String {
    let from_path = url
        .path_segments()
        .and_then(|segs| segs.filter(|s| !s.is_empty()).last())
        .map(|s| s.strip_suffix(".zip").unwrap_or(s).to_string())
        .filter(|s| !s.is_empty());
    from_path.unwrap_or_else(|| url.host_str().unwrap_or("Custom pack").to_string())
}

/// Sets a resource pack from any direct link. Blocklight downloads it
/// once to work out the SHA-1 the server must send to players, and to
/// check it is a real pack; it doesn't keep the file.
#[tauri::command]
pub async fn set_custom_server_resource_pack(
    state: State<'_, AppState>,
    server_id: String,
    url: String,
    name: Option<String>,
    require_pack: Option<bool>,
) -> Result<ServerInstallOutcome, AppError> {
    let server = state.servers.get(&server_id)?;
    ensure_stopped(&state, &server)?;
    let url = validate_pack_url(&url)?;

    let check = inspect_pack(&state.http, &url).await?;

    let dir = PathBuf::from(&server.server_dir);
    apply_pack_properties(&dir, url.as_str(), &check.sha1, require_pack.unwrap_or(false))?;

    let label = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| default_pack_name(&url));
    let pack = IndexedPack {
        project_id: "custom".to_string(),
        project_name: label.clone(),
        icon_url: None,
        version_number: "Custom link".to_string(),
        url: url.as_str().to_string(),
    };
    with_index(&dir, move |index| index.resource_pack = Some(pack))?;

    let mut notes = vec!["Restart the server for players to get the new pack.".to_string()];
    notes.push(
        "Players are told this pack's exact fingerprint. If you replace the file at that link, \
         set the pack again so it's recalculated."
            .to_string(),
    );
    if url.scheme() == "http" {
        notes.push("This link isn't encrypted (http). Players can still use it, and the fingerprint keeps the file from being swapped.".to_string());
    }
    Ok(ServerInstallOutcome {
        installed: vec![label],
        notes,
    })
}

/// Stops the server from offering a resource pack.
#[tauri::command]
pub fn clear_server_resource_pack(state: State<AppState>, server_id: String) -> Result<(), AppError> {
    let server = state.servers.get(&server_id)?;
    ensure_stopped(&state, &server)?;
    let dir = PathBuf::from(&server.server_dir);
    let props_path = dir.join("server.properties");
    if let Ok(existing) = std::fs::read_to_string(&props_path) {
        let updated = upsert_properties(
            &existing,
            &[
                ("resource-pack", ""),
                ("resource-pack-sha1", ""),
                ("require-resource-pack", "false"),
            ],
        );
        write_atomic(&props_path, &updated)?;
    }
    with_index(&dir, |index| index.resource_pack = None)?;
    Ok(())
}

/// Deletes a plugin or mod jar (enabled or disabled).
#[tauri::command]
pub fn remove_server_content(
    state: State<AppState>,
    server_id: String,
    filename: String,
) -> Result<(), AppError> {
    plain_jar_name(&filename)?;
    let server = state.servers.get(&server_id)?;
    ensure_stopped(&state, &server)?;
    let folder = content_folder(server.software)
        .ok_or_else(|| AppError::Internal("this server has no plugins or mods folder".into()))?;
    let dir = PathBuf::from(&server.server_dir);

    let base = filename.strip_suffix(".disabled").unwrap_or(&filename).to_string();
    let on = dir.join(folder).join(&base);
    let off = dir.join(folder).join(format!("{base}.disabled"));
    for path in [on, off] {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
    }
    with_index(&dir, |index| index.items.retain(|i| i.filename != base))?;
    Ok(())
}

/// Turns a plugin or mod off without deleting it, by renaming it to
/// `*.jar.disabled`, or back on.
#[tauri::command]
pub fn set_server_content_enabled(
    state: State<AppState>,
    server_id: String,
    filename: String,
    enabled: bool,
) -> Result<(), AppError> {
    plain_jar_name(&filename)?;
    let server = state.servers.get(&server_id)?;
    ensure_stopped(&state, &server)?;
    let folder = content_folder(server.software)
        .ok_or_else(|| AppError::Internal("this server has no plugins or mods folder".into()))?;
    let dir = PathBuf::from(&server.server_dir).join(folder);

    let base = filename.strip_suffix(".disabled").unwrap_or(&filename).to_string();
    let on = dir.join(&base);
    let off = dir.join(format!("{base}.disabled"));
    if enabled {
        if off.exists() {
            if on.exists() {
                return Err(AppError::Internal(format!("{base} already exists next to its disabled copy.")));
            }
            std::fs::rename(&off, &on)?;
        }
    } else if on.exists() {
        std::fs::rename(&on, &off)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ReleaseChannel;

    fn version(id: &str, games: &[&str], loaders: &[&str], channel: ReleaseChannel) -> ProjectVersion {
        ProjectVersion {
            id: id.to_string(),
            project_id: "p".to_string(),
            version_number: id.to_string(),
            game_versions: games.iter().map(|s| s.to_string()).collect(),
            loaders: loaders.iter().map(|s| s.to_string()).collect(),
            dependencies: Vec::new(),
            files: Vec::new(),
            date_published: String::new(),
            release_type: channel,
        }
    }

    #[test]
    fn picks_newest_release_for_the_loader_and_game_version() {
        let versions = vec![
            version("newest-beta", &["1.21.1"], &["paper"], ReleaseChannel::Beta),
            version("newest-release", &["1.21.1"], &["paper"], ReleaseChannel::Release),
            version("older-release", &["1.21.1"], &["paper"], ReleaseChannel::Release),
            version("wrong-game", &["1.20.4"], &["paper"], ReleaseChannel::Release),
            version("wrong-loader", &["1.21.1"], &["fabric"], ReleaseChannel::Release),
        ];
        let got = compatible_version(&versions, &["paper", "spigot", "bukkit"], "1.21.1").unwrap();
        assert_eq!(got.id, "newest-release");
    }

    #[test]
    fn falls_back_to_a_beta_when_there_is_no_release() {
        let versions = vec![version("b", &["1.21.1"], &["fabric"], ReleaseChannel::Beta)];
        assert_eq!(compatible_version(&versions, &["fabric"], "1.21.1").unwrap().id, "b");
    }

    #[test]
    fn no_match_means_none() {
        let versions = vec![version("a", &["1.20.1"], &["fabric"], ReleaseChannel::Release)];
        assert!(compatible_version(&versions, &["fabric"], "1.21.1").is_none());
        assert!(compatible_version(&versions, &["neoforge"], "1.20.1").is_none());
    }

    #[test]
    fn resource_packs_ignore_the_loader() {
        let versions = vec![version("pack", &["1.21.1"], &["minecraft"], ReleaseChannel::Release)];
        assert!(compatible_version(&versions, &[], "1.21.1").is_some());
    }

    #[test]
    fn properties_are_updated_in_place_and_extended() {
        let existing = "#Minecraft server properties\nmotd=Hi there\nresource-pack=\nport=25565\n";
        let out = upsert_properties(
            existing,
            &[("resource-pack", "https://cdn.modrinth.com/a.zip"), ("resource-pack-sha1", "abc")],
        );
        assert_eq!(
            out,
            "#Minecraft server properties\nmotd=Hi there\nresource-pack=https://cdn.modrinth.com/a.zip\nport=25565\nresource-pack-sha1=abc\n"
        );
    }

    #[test]
    fn properties_work_when_the_file_does_not_exist_yet() {
        assert_eq!(upsert_properties("", &[("resource-pack", "u")]), "resource-pack=u\n");
    }

    #[test]
    fn commented_keys_are_not_mistaken_for_settings() {
        let out = upsert_properties("# resource-pack=old\n", &[("resource-pack", "new")]);
        assert_eq!(out, "# resource-pack=old\nresource-pack=new\n");
    }

    #[test]
    fn reads_values_the_way_minecraft_writes_them() {
        let text = "resource-pack=https\\://cdn.modrinth.com/data/x/y.zip\nrequire-resource-pack=true\n";
        assert_eq!(
            read_property(text, "resource-pack").as_deref(),
            Some("https://cdn.modrinth.com/data/x/y.zip")
        );
        assert_eq!(read_property(text, "require-resource-pack").as_deref(), Some("true"));
        assert_eq!(read_property(text, "missing"), None);
    }

    #[test]
    fn modrinth_links_become_slugs() {
        assert_eq!(
            modrinth_slug_from_link("https://modrinth.com/plugin/luckperms/versions").as_deref(),
            Some("luckperms")
        );
        assert_eq!(modrinth_slug_from_link("https://example.com/mod/sodium"), None);
        assert_eq!(modrinth_slug_from_link("luckperms"), None);
    }

    #[test]
    fn jar_names_must_be_plain() {
        assert!(plain_jar_name("Sodium-1.0.jar").is_ok());
        assert!(plain_jar_name("Sodium-1.0.jar.disabled").is_ok());
        assert!(plain_jar_name("../evil.jar").is_err());
        assert!(plain_jar_name("a/b.jar").is_err());
        assert!(plain_jar_name("notes.txt").is_err());
    }

    #[test]
    fn each_software_gets_the_right_kinds() {
        assert!(available_kinds(ServerSoftware::Paper).contains(&ServerContentKind::Plugin));
        assert!(!available_kinds(ServerSoftware::Paper).contains(&ServerContentKind::Mod));
        assert!(available_kinds(ServerSoftware::Fabric).contains(&ServerContentKind::Mod));
        assert_eq!(available_kinds(ServerSoftware::Vanilla), vec![ServerContentKind::ResourcePack]);
        assert_eq!(content_folder(ServerSoftware::Paper), Some("plugins"));
        assert_eq!(content_folder(ServerSoftware::NeoForge), Some("mods"));
    }

    fn write_zip(path: &Path, files: &[&str]) {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for name in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"{}").unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn a_real_pack_passes_the_zip_check() {
        let path = std::env::temp_dir().join(format!("bl-test-{}-ok.zip", uuid::Uuid::new_v4()));
        write_zip(&path, &["pack.mcmeta", "assets/minecraft/lang/en_us.json"]);
        assert!(check_pack_zip(&path).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_zip_without_pack_mcmeta_at_the_top_is_refused() {
        let path = std::env::temp_dir().join(format!("bl-test-{}-nested.zip", uuid::Uuid::new_v4()));
        write_zip(&path, &["MyPack/pack.mcmeta"]);
        assert!(check_pack_zip(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_web_page_is_not_a_pack() {
        let path = std::env::temp_dir().join(format!("bl-test-{}-html.zip", uuid::Uuid::new_v4()));
        std::fs::write(&path, "<html><body>Sign in to Dropbox</body></html>").unwrap();
        let err = check_pack_zip(&path).unwrap_err().to_string();
        assert!(err.contains("direct download link"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn pack_links_are_checked() {
        assert!(validate_pack_url("https://example.com/packs/cool.zip").is_ok());
        assert!(validate_pack_url("http://192.168.1.20:8000/cool.zip").is_ok());
        assert!(validate_pack_url("ftp://example.com/cool.zip").is_err());
        assert!(validate_pack_url("https://user:secret@example.com/cool.zip").is_err());
        assert!(validate_pack_url("not a link").is_err());
    }

    #[test]
    fn pack_names_come_from_the_link() {
        let url = url::Url::parse("https://example.com/downloads/Faithful-64x.zip?dl=1").unwrap();
        assert_eq!(default_pack_name(&url), "Faithful-64x");
        let bare = url::Url::parse("https://packs.example.com/").unwrap();
        assert_eq!(default_pack_name(&bare), "packs.example.com");
    }

    /// Serves `body` once over plain HTTP on a free local port.
    async fn serve_once(body: Vec<u8>) -> url::Url {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(&body).await.unwrap();
            let _ = sock.shutdown().await;
        });
        url::Url::parse(&format!("http://127.0.0.1:{port}/MyPack.zip")).unwrap()
    }

    fn zip_bytes(files: &[&str]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"{}").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[tokio::test]
    async fn inspecting_a_link_returns_the_files_sha1() {
        let bytes = zip_bytes(&["pack.mcmeta"]);
        let expected = hex::encode(Sha1::digest(&bytes));
        let url = serve_once(bytes).await;
        let client = reqwest::Client::new();
        let check = inspect_pack(&client, &url).await.unwrap();
        assert_eq!(check.sha1, expected);
    }

    #[tokio::test]
    async fn inspecting_a_link_that_is_not_a_pack_fails() {
        let url = serve_once(b"<html>nope</html>".to_vec()).await;
        let client = reqwest::Client::new();
        assert!(inspect_pack(&client, &url).await.is_err());
    }
}
