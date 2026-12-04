//! Modpack import: `.mrpack` (Modrinth), CurseForge `.zip`, Prism/MultiMC
//! `.zip`, and plain "overrides-style" `.zip` files.
//!
//! Importing is two steps so the user can see what they're about to get:
//!
//! 1. [`inspect`] opens the archive, works out which format it is, and
//!    returns a [`Plan`]: what the pack is called, which Minecraft version
//!    and loader it wants, how many files it downloads and bundles. It
//!    never touches the network and never writes anything.
//! 2. [`install`] carries a plan out into an (already created, empty)
//!    instance folder: downloads first, then unpacks the bundled files on
//!    top so a pack's own config always wins over a downloaded default.
//!
//! Creating the instance, and deleting it again if the install fails, is
//! the caller's job (see `commands::import_modpack`) -- nothing in here
//! knows about `InstanceStore`, which keeps this module testable against
//! real archives without the app running.
//!
//! Everything a pack supplies is treated as hostile: archive paths are
//! checked with `enclosed_name`, download paths must stay inside the
//! instance, download hosts must be on the downloader's allow-list, and
//! every download needs a matching hash (Modrinth packs) or has one
//! checked when the platform provides it (CurseForge).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};

use crate::downloader;
use crate::error::AppError;
use crate::models::{FileHashes, Loader};
use crate::providers::ProviderRegistry;

/// `modrinth.index.json` / `manifest.json` are read into memory; a pack
/// with a 64 MiB index is already absurd.
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
/// Total size a pack may unpack to. Worlds and resource packs can make
/// legitimate packs big, but not unbounded.
const MAX_UNPACKED_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 200_000;
const DOWNLOAD_CONCURRENCY: usize = 8;
/// CurseForge's bulk lookups are happiest with modest batches.
const CF_BATCH: usize = 100;

/// Folder names that tell a plain zip's "game root" apart from a wrapper
/// folder around it.
const KNOWN_ROOT_DIRS: &[&str] = &[
    "mods",
    "config",
    "defaultconfigs",
    "resourcepacks",
    "shaderpacks",
    "saves",
    "kubejs",
    "scripts",
    "datapacks",
];

// ---------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackFormat {
    /// `.mrpack`: `modrinth.index.json` plus `overrides/`.
    Modrinth,
    /// CurseForge export: `manifest.json` plus `overrides/`.
    CurseForge,
    /// Prism / MultiMC instance export: `mmc-pack.json` plus `.minecraft/`.
    Prism,
    /// No manifest: just game folders (`mods/`, `config/`, ...). The
    /// Minecraft version and loader have to come from the user.
    Plain,
}

/// What the confirmation screen shows. Built by [`inspect`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    pub format: PackFormat,
    pub name: String,
    pub pack_version: Option<String>,
    /// `None` only for [`PackFormat::Plain`].
    pub minecraft_version: Option<String>,
    pub loader: Option<Loader>,
    pub loader_version: Option<String>,
    /// Files the pack fetches from the network.
    pub download_count: usize,
    /// Files bundled inside the archive.
    pub bundled_count: usize,
    /// True for CurseForge packs: resolving their files needs an API key.
    pub needs_curseforge_key: bool,
    /// True when the user has to pick a Minecraft version and loader.
    pub needs_details: bool,
    pub warnings: Vec<String>,
}

/// A parsed, validated pack, ready to install. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Plan {
    pub info: PackInfo,
    archive: PathBuf,
    files: Vec<PackFile>,
    cf_refs: Vec<CfRef>,
    /// Archive folders copied over the instance, in order; later ones
    /// overwrite earlier ones. `""` means the archive root.
    override_prefixes: Vec<String>,
}

#[derive(Debug, Clone)]
struct PackFile {
    rel_path: String,
    urls: Vec<String>,
    hashes: FileHashes,
    size: Option<u64>,
    /// A failed download is a warning, not an abort.
    optional: bool,
}

#[derive(Debug, Clone, Copy)]
struct CfRef {
    project_id: u32,
    file_id: u32,
    required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedFile {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct InstallReport {
    pub downloaded: usize,
    pub bundled: usize,
    pub skipped: Vec<SkippedFile>,
}

/// Payload of the `modpack-progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// "resolving", "downloading" or "unpacking".
    pub stage: &'static str,
    pub completed: u64,
    pub total: u64,
    pub detail: Option<String>,
}

// ---------------------------------------------------------------------
// Inspecting an archive
// ---------------------------------------------------------------------

/// Opens `path`, identifies the pack format, and returns the plan.
/// Blocking file I/O: call from `spawn_blocking`.
pub fn inspect(path: &Path) -> Result<Plan, AppError> {
    let file = File::open(path)
        .map_err(|e| AppError::Io(format!("couldn't open {}: {e}", path.display())))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        AppError::Internal(format!("that file isn't a readable .zip or .mrpack archive: {e}"))
    })?;
    if archive.len() > MAX_ENTRIES {
        return Err(AppError::Internal(format!(
            "that archive has {} entries, more than Blocklight will import",
            archive.len()
        )));
    }

    let names: Vec<String> = archive.file_names().map(|n| n.to_string()).collect();
    let fallback_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Imported modpack".to_string());

    if names.iter().any(|n| n == "modrinth.index.json") {
        return plan_modrinth(&mut archive, path, &names);
    }
    if names.iter().any(|n| n == "manifest.json") {
        if let Some(plan) = plan_curseforge(&mut archive, path, &names, &fallback_name)? {
            return Ok(plan);
        }
    }
    if let Some(dir) = names.iter().find_map(|n| mmc_pack_dir(n)) {
        return plan_prism(&mut archive, path, &names, &dir, &fallback_name);
    }
    plan_plain(path, &names, &fallback_name)
}

// --- Modrinth (.mrpack) -----------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrIndex {
    format_version: u32,
    game: String,
    #[serde(default)]
    version_id: Option<String>,
    name: String,
    #[serde(default)]
    files: Vec<MrFile>,
    #[serde(default)]
    dependencies: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrFile {
    path: String,
    #[serde(default)]
    hashes: MrHashes,
    #[serde(default)]
    env: Option<MrEnv>,
    #[serde(default)]
    downloads: Vec<String>,
    #[serde(default)]
    file_size: u64,
}

#[derive(Debug, Default, Deserialize)]
struct MrHashes {
    sha1: Option<String>,
    sha512: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MrEnv {
    client: Option<String>,
}

fn plan_modrinth(
    archive: &mut zip::ZipArchive<File>,
    path: &Path,
    names: &[String],
) -> Result<Plan, AppError> {
    let text = read_entry_text(archive, "modrinth.index.json")?
        .ok_or_else(|| AppError::Internal("modrinth.index.json is missing".into()))?;
    let index: MrIndex = serde_json::from_str(&text)
        .map_err(|e| AppError::Internal(format!("modrinth.index.json isn't valid: {e}")))?;

    if index.format_version != 1 {
        return Err(AppError::Internal(format!(
            "this .mrpack uses format version {}, which Blocklight doesn't support (it reads version 1)",
            index.format_version
        )));
    }
    if !index.game.eq_ignore_ascii_case("minecraft") {
        return Err(AppError::Internal(format!(
            "this pack is for \"{}\", not Minecraft",
            index.game
        )));
    }
    let minecraft_version = index
        .dependencies
        .get("minecraft")
        .cloned()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::Internal("this .mrpack doesn't say which Minecraft version it's for".into()))?;

    let mut warnings = Vec::new();
    let (loader, loader_version) = mr_loader(&index.dependencies, &mut warnings);

    let mut files = Vec::new();
    for f in index.files {
        // "unsupported" on the client means a server-only file.
        let client_env = f.env.as_ref().and_then(|e| e.client.as_deref());
        if client_env == Some("unsupported") {
            continue;
        }
        files.push(PackFile {
            rel_path: f.path,
            urls: f.downloads,
            hashes: FileHashes {
                sha1: f.hashes.sha1,
                sha512: f.hashes.sha512,
            },
            size: (f.file_size > 0).then_some(f.file_size),
            optional: client_env == Some("optional"),
        });
    }

    let override_prefixes = vec!["overrides".to_string(), "client-overrides".to_string()];
    let bundled_count = count_under(names, &override_prefixes);

    Ok(Plan {
        info: PackInfo {
            format: PackFormat::Modrinth,
            name: non_empty(index.name).unwrap_or_else(|| file_stem_or(path, "Modrinth modpack")),
            pack_version: index.version_id,
            minecraft_version: Some(minecraft_version),
            loader: Some(loader),
            loader_version,
            download_count: files.len(),
            bundled_count,
            needs_curseforge_key: false,
            needs_details: false,
            warnings,
        },
        archive: path.to_path_buf(),
        files,
        cf_refs: Vec::new(),
        override_prefixes,
    })
}

/// `.mrpack` dependency keys -> loader. Anything else besides
/// `minecraft` is reported rather than silently ignored.
fn mr_loader(deps: &HashMap<String, String>, warnings: &mut Vec<String>) -> (Loader, Option<String>) {
    const LOADERS: [(&str, Loader); 4] = [
        ("fabric-loader", Loader::Fabric),
        ("quilt-loader", Loader::Quilt),
        ("neoforge", Loader::NeoForge),
        ("forge", Loader::Forge),
    ];

    let mut found: Vec<(Loader, String)> = Vec::new();
    for (key, loader) in LOADERS {
        if let Some(v) = deps.get(key) {
            found.push((loader, v.clone()));
        }
    }
    let mut unknown: Vec<&String> = deps
        .keys()
        .filter(|k| k.as_str() != "minecraft" && !LOADERS.iter().any(|(l, _)| l == &k.as_str()))
        .collect();
    unknown.sort();
    for key in unknown {
        warnings.push(format!("This pack lists a \"{key}\" dependency, which Blocklight doesn't know how to install."));
    }

    match found.len() {
        0 => (Loader::Minecraft, None),
        1 => {
            let (l, v) = found.remove(0);
            (l, non_empty(v))
        }
        _ => {
            let (l, v) = found.remove(0);
            warnings.push(format!(
                "This pack lists more than one mod loader; using {}.",
                l.label()
            ));
            (l, non_empty(v))
        }
    }
}

// --- CurseForge (manifest.json) ---------------------------------------

#[derive(Debug, Deserialize)]
struct CfManifest {
    minecraft: CfMinecraft,
    #[serde(default)]
    name: Option<serde_json::Value>,
    #[serde(default)]
    version: Option<serde_json::Value>,
    #[serde(default)]
    files: Vec<CfManifestFile>,
    #[serde(default)]
    overrides: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CfMinecraft {
    version: String,
    #[serde(default, rename = "modLoaders")]
    mod_loaders: Vec<CfModLoader>,
}

#[derive(Debug, Deserialize)]
struct CfModLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Debug, Deserialize)]
struct CfManifestFile {
    #[serde(rename = "projectID")]
    project_id: u32,
    #[serde(rename = "fileID")]
    file_id: u32,
    #[serde(default = "default_true")]
    required: bool,
}

fn default_true() -> bool {
    true
}

/// `Ok(None)` means "there's a manifest.json, but it isn't a CurseForge
/// pack manifest" so the caller can keep looking at other formats.
fn plan_curseforge(
    archive: &mut zip::ZipArchive<File>,
    path: &Path,
    names: &[String],
    fallback_name: &str,
) -> Result<Option<Plan>, AppError> {
    let Some(text) = read_entry_text(archive, "manifest.json")? else {
        return Ok(None);
    };
    let Ok(manifest) = serde_json::from_str::<CfManifest>(&text) else {
        return Ok(None);
    };

    let (loader, loader_version) = cf_loader(&manifest.minecraft.mod_loaders)?;
    let overrides = manifest
        .overrides
        .as_deref()
        .map(|o| o.trim().trim_matches('/').to_string())
        .filter(|o| !o.is_empty())
        .unwrap_or_else(|| "overrides".to_string());
    let override_prefixes = vec![overrides];
    let bundled_count = count_under(names, &override_prefixes);

    let cf_refs: Vec<CfRef> = manifest
        .files
        .iter()
        .map(|f| CfRef {
            project_id: f.project_id,
            file_id: f.file_id,
            required: f.required,
        })
        .collect();

    Ok(Some(Plan {
        info: PackInfo {
            format: PackFormat::CurseForge,
            name: json_text(manifest.name.as_ref())
                .unwrap_or_else(|| fallback_name.to_string()),
            pack_version: json_text(manifest.version.as_ref()),
            minecraft_version: Some(manifest.minecraft.version),
            loader: Some(loader),
            loader_version,
            download_count: cf_refs.len(),
            bundled_count,
            needs_curseforge_key: !cf_refs.is_empty(),
            needs_details: false,
            warnings: Vec::new(),
        },
        archive: path.to_path_buf(),
        files: Vec::new(),
        cf_refs,
        override_prefixes,
    }))
}

/// CurseForge writes loaders as `"<loader>-<version>"`, e.g.
/// `forge-47.2.0` or `neoforge-21.1.253`. The primary one wins.
fn cf_loader(loaders: &[CfModLoader]) -> Result<(Loader, Option<String>), AppError> {
    let Some(chosen) = loaders.iter().find(|l| l.primary).or_else(|| loaders.first()) else {
        return Ok((Loader::Minecraft, None));
    };
    let (kind, version) = match chosen.id.split_once('-') {
        Some((k, v)) => (k, non_empty(v.to_string())),
        None => (chosen.id.as_str(), None),
    };
    let loader = match kind.to_ascii_lowercase().as_str() {
        "forge" => Loader::Forge,
        "neoforge" => Loader::NeoForge,
        "fabric" => Loader::Fabric,
        "quilt" => Loader::Quilt,
        _ => {
            return Err(AppError::Internal(format!(
                "this pack uses a mod loader Blocklight doesn't support ({})",
                chosen.id
            )))
        }
    };
    Ok((loader, version))
}

// --- Prism / MultiMC ---------------------------------------------------

#[derive(Debug, Deserialize)]
struct MmcPack {
    #[serde(default)]
    components: Vec<MmcComponent>,
}

#[derive(Debug, Deserialize)]
struct MmcComponent {
    uid: String,
    #[serde(default)]
    version: Option<String>,
}

/// `Some(dir)` when `name` is an `mmc-pack.json` at the archive root
/// (`""`) or directly inside one wrapper folder (`"Pack"`).
fn mmc_pack_dir(name: &str) -> Option<String> {
    if name == "mmc-pack.json" {
        return Some(String::new());
    }
    let dir = name.strip_suffix("/mmc-pack.json")?;
    (!dir.is_empty() && !dir.contains('/')).then(|| dir.to_string())
}

fn join_prefix(dir: &str, child: &str) -> String {
    if dir.is_empty() {
        child.to_string()
    } else {
        format!("{dir}/{child}")
    }
}

fn plan_prism(
    archive: &mut zip::ZipArchive<File>,
    path: &Path,
    names: &[String],
    dir: &str,
    fallback_name: &str,
) -> Result<Plan, AppError> {
    let pack_name = join_prefix(dir, "mmc-pack.json");
    let text = read_entry_text(archive, &pack_name)?
        .ok_or_else(|| AppError::Internal("mmc-pack.json is missing".into()))?;
    let pack: MmcPack = serde_json::from_str(&text)
        .map_err(|e| AppError::Internal(format!("mmc-pack.json isn't valid: {e}")))?;

    let mut minecraft_version = None;
    let mut loader = Loader::Minecraft;
    let mut loader_version = None;
    for c in &pack.components {
        let version = c.version.clone().and_then(non_empty);
        match c.uid.as_str() {
            "net.minecraft" => minecraft_version = version,
            "net.fabricmc.fabric-loader" => (loader, loader_version) = (Loader::Fabric, version),
            "org.quiltmc.quilt-loader" => (loader, loader_version) = (Loader::Quilt, version),
            "net.neoforged" => (loader, loader_version) = (Loader::NeoForge, version),
            "net.minecraftforge" => (loader, loader_version) = (Loader::Forge, version),
            _ => {}
        }
    }
    let minecraft_version = minecraft_version.ok_or_else(|| {
        AppError::Internal("this instance export doesn't say which Minecraft version it uses".into())
    })?;

    // The game folder is `.minecraft` or `minecraft` next to mmc-pack.json.
    let candidates = [join_prefix(dir, ".minecraft"), join_prefix(dir, "minecraft")];
    let game_root = candidates
        .iter()
        .find(|c| count_under(names, std::slice::from_ref(*c)) > 0)
        .cloned();
    let mut warnings = Vec::new();
    let (override_prefixes, bundled_count) = match game_root {
        Some(root) => {
            let prefixes = vec![root];
            let count = count_under(names, &prefixes);
            (prefixes, count)
        }
        None => {
            warnings.push("This export has no game files in it, so the new instance will start empty.".to_string());
            (Vec::new(), 0)
        }
    };

    // Prism stores the display name in instance.cfg (`name=...`).
    let cfg_name = read_entry_text(archive, &join_prefix(dir, "instance.cfg"))
        .ok()
        .flatten()
        .and_then(|cfg| {
            cfg.lines()
                .find_map(|l| l.strip_prefix("name="))
                .map(|n| n.trim().to_string())
        })
        .and_then(non_empty);

    Ok(Plan {
        info: PackInfo {
            format: PackFormat::Prism,
            name: cfg_name.unwrap_or_else(|| fallback_name.to_string()),
            pack_version: None,
            minecraft_version: Some(minecraft_version),
            loader: Some(loader),
            loader_version,
            download_count: 0,
            bundled_count,
            needs_curseforge_key: false,
            needs_details: false,
            warnings,
        },
        archive: path.to_path_buf(),
        files: Vec::new(),
        cf_refs: Vec::new(),
        override_prefixes,
    })
}

// --- Plain zip ---------------------------------------------------------

fn plan_plain(path: &Path, names: &[String], fallback_name: &str) -> Result<Plan, AppError> {
    let Some(root) = find_game_root(names) else {
        return Err(AppError::Internal(
            "this archive doesn't look like a modpack. Blocklight reads Modrinth (.mrpack), \
             CurseForge and Prism/MultiMC exports, or a zip with a mods/ or config/ folder in it."
                .into(),
        ));
    };
    let prefixes = vec![root];
    let bundled_count = count_under(names, &prefixes);

    Ok(Plan {
        info: PackInfo {
            format: PackFormat::Plain,
            name: fallback_name.to_string(),
            pack_version: None,
            minecraft_version: None,
            loader: None,
            loader_version: None,
            download_count: 0,
            bundled_count,
            needs_curseforge_key: false,
            needs_details: true,
            warnings: vec![
                "This zip has no manifest, so it doesn't say which Minecraft version or loader it needs. \
                 Pick the ones it was made for."
                    .to_string(),
            ],
        },
        archive: path.to_path_buf(),
        files: Vec::new(),
        cf_refs: Vec::new(),
        override_prefixes: prefixes,
    })
}

/// Finds the folder in a manifest-less zip that holds the game files:
/// the archive root, or a wrapper like `MyPack/` or `MyPack/.minecraft/`.
/// For each file, the first of its first three path segments that is a
/// well-known game folder (`mods`, `config`, ...) votes for whatever
/// precedes it; the most-voted prefix wins, the shortest on a tie.
fn find_game_root(names: &[String]) -> Option<String> {
    let mut votes: HashMap<String, usize> = HashMap::new();
    for name in names {
        if name.ends_with('/') || is_junk(name) {
            continue;
        }
        let parts: Vec<&str> = name.split('/').collect();
        for i in 0..parts.len().saturating_sub(1).min(3) {
            if KNOWN_ROOT_DIRS.contains(&parts[i].to_ascii_lowercase().as_str()) {
                *votes.entry(parts[..i].join("/")).or_insert(0) += 1;
                break;
            }
        }
    }
    votes
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.len().cmp(&a.0.len())))
        .map(|(prefix, _)| prefix)
}

// --- Shared helpers ----------------------------------------------------

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn file_stem_or(path: &Path, fallback: &str) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .and_then(non_empty)
        .unwrap_or_else(|| fallback.to_string())
}

/// Manifest `name`/`version` fields are strings in practice, but numbers
/// turn up in hand-made packs.
fn json_text(v: Option<&serde_json::Value>) -> Option<String> {
    match v? {
        serde_json::Value::String(s) => non_empty(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Reads a small text entry (a manifest) into memory. `Ok(None)` when the
/// archive has no such entry. Tolerates a UTF-8 byte-order mark, which
/// CurseForge's own exporter has been known to write.
fn read_entry_text(archive: &mut zip::ZipArchive<File>, name: &str) -> Result<Option<String>, AppError> {
    let mut entry = match archive.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => {
            return Err(AppError::Internal(format!(
                "couldn't read {name} from the pack: {e}"
            )))
        }
    };
    if entry.size() > MAX_INDEX_BYTES {
        return Err(AppError::Internal(format!("{name} is too large to read")));
    }
    let mut text = String::new();
    (&mut entry)
        .take(MAX_INDEX_BYTES)
        .read_to_string(&mut text)
        .map_err(|e| AppError::Internal(format!("{name} isn't readable text: {e}")))?;
    Ok(Some(text.trim_start_matches('\u{feff}').to_string()))
}

/// Archive junk that shouldn't count as pack content or be unpacked.
fn is_junk(name: &str) -> bool {
    name.split('/').any(|seg| seg == "__MACOSX")
        || name.rsplit('/').next().map_or(false, |f| f == ".DS_Store" || f == "Thumbs.db")
}

/// `name` relative to `prefix`, if it's inside it. `""` matches everything.
fn strip_prefix_str<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        Some(name)
    } else {
        name.strip_prefix(prefix)?.strip_prefix('/')
    }
}

/// Number of files (not folders) under any of `prefixes`.
fn count_under(names: &[String], prefixes: &[String]) -> usize {
    names
        .iter()
        .filter(|n| !n.ends_with('/') && !is_junk(n))
        .filter(|n| {
            prefixes
                .iter()
                .any(|p| strip_prefix_str(n, p).map_or(false, |rest| !rest.is_empty()))
        })
        .count()
}

// ---------------------------------------------------------------------
// Installing
// ---------------------------------------------------------------------

struct DownloadJob {
    rel_path: String,
    /// Shown in progress and in skip/failure messages.
    label: String,
    urls: Vec<String>,
    hashes: FileHashes,
    size: Option<u64>,
    required: bool,
    require_hash: bool,
}

/// Downloads a plan's files into `instance_dir`, then unpacks its bundled
/// files over them. `instance_dir` must already exist (and, ideally, be
/// empty). `progress` is called as work completes.
pub async fn install(
    http: &reqwest::Client,
    providers: &ProviderRegistry,
    plan: &Plan,
    instance_dir: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<InstallReport, AppError> {
    let mut skipped: Vec<SkippedFile> = Vec::new();

    let mut jobs: Vec<DownloadJob> = plan
        .files
        .iter()
        .map(|f| DownloadJob {
            rel_path: f.rel_path.clone(),
            label: f.rel_path.rsplit('/').next().unwrap_or(&f.rel_path).to_string(),
            urls: f.urls.clone(),
            hashes: f.hashes.clone(),
            size: f.size,
            required: !f.optional,
            require_hash: true,
        })
        .collect();

    if !plan.cf_refs.is_empty() {
        progress(Progress {
            stage: "resolving",
            completed: 0,
            total: plan.cf_refs.len() as u64,
            detail: Some("Looking up files on CurseForge".to_string()),
        });
        let (cf_jobs, cf_skipped) = resolve_curseforge(providers, &plan.cf_refs).await?;
        jobs.extend(cf_jobs);
        skipped.extend(cf_skipped);
    }

    // Downloads first, so a pack's bundled files (its tuned configs) are
    // written afterwards and win over anything the downloads dropped in.
    let total = jobs.len() as u64;
    let mut done = 0u64;
    let mut downloaded = 0usize;
    let mut results = stream::iter(jobs.into_iter().map(|job| async move {
        let outcome = downloader::download_to_relative(
            http,
            instance_dir,
            &job.rel_path,
            &job.urls,
            &job.hashes,
            job.size,
            job.require_hash,
        )
        .await;
        (job, outcome)
    }))
    .buffer_unordered(DOWNLOAD_CONCURRENCY);

    while let Some((job, outcome)) = results.next().await {
        done += 1;
        match outcome {
            Ok(_) => downloaded += 1,
            Err(err) if !job.required => skipped.push(SkippedFile {
                name: job.label.clone(),
                reason: err.to_string(),
            }),
            Err(err) => {
                return Err(AppError::Internal(format!(
                    "couldn't download {}: {err}",
                    job.label
                )))
            }
        }
        progress(Progress {
            stage: "downloading",
            completed: done,
            total,
            detail: Some(job.label),
        });
    }
    drop(results);

    progress(Progress {
        stage: "unpacking",
        completed: 0,
        total: plan.info.bundled_count as u64,
        detail: None,
    });
    let archive = plan.archive.clone();
    let prefixes = plan.override_prefixes.clone();
    let dir = instance_dir.to_path_buf();
    let bundled = tokio::task::spawn_blocking(move || extract_overrides(&archive, &prefixes, &dir))
        .await
        .map_err(|e| AppError::Internal(format!("unpacking the pack failed: {e}")))??;
    progress(Progress {
        stage: "unpacking",
        completed: bundled as u64,
        total: bundled as u64,
        detail: None,
    });

    Ok(InstallReport {
        downloaded,
        bundled,
        skipped,
    })
}

/// Turns a CurseForge manifest's (project, file) id pairs into download
/// jobs: one bulk lookup for the files, one for which kind of content
/// each project is (so a resource pack lands in `resourcepacks/`, not
/// `mods/`).
async fn resolve_curseforge(
    providers: &ProviderRegistry,
    refs: &[CfRef],
) -> Result<(Vec<DownloadJob>, Vec<SkippedFile>), AppError> {
    let cf = providers.curseforge();
    if !cf.has_api_key() {
        return Err(AppError::MissingCurseForgeKey);
    }

    let file_ids: Vec<u32> = refs.iter().map(|r| r.file_id).collect();
    let mut project_ids: Vec<u32> = refs.iter().map(|r| r.project_id).collect();
    project_ids.sort_unstable();
    project_ids.dedup();

    let mut files = HashMap::new();
    for chunk in file_ids.chunks(CF_BATCH) {
        for f in cf.files_by_ids(chunk).await? {
            files.insert(f.id, f);
        }
    }
    let mut classes: HashMap<u32, u32> = HashMap::new();
    for chunk in project_ids.chunks(CF_BATCH) {
        classes.extend(cf.class_ids_by_project_ids(chunk).await?);
    }

    let mut jobs = Vec::new();
    let mut skipped = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for r in refs {
        let Some(f) = files.get(&r.file_id) else {
            skipped.push(SkippedFile {
                name: format!("CurseForge file {} (project {})", r.file_id, r.project_id),
                reason: "CurseForge no longer lists this file".to_string(),
            });
            continue;
        };
        if f.file_name.contains('/') || f.file_name.contains('\\') {
            skipped.push(SkippedFile {
                name: f.file_name.clone(),
                reason: "its file name isn't safe to write to disk".to_string(),
            });
            continue;
        }
        let subdir = match classes.get(&r.project_id).copied() {
            Some(6) | None => "mods",
            Some(12) => "resourcepacks",
            Some(6552) => "shaderpacks",
            Some(other) => {
                skipped.push(SkippedFile {
                    name: f.file_name.clone(),
                    reason: format!("it's CurseForge content type {other}, which Blocklight can't place yet"),
                });
                continue;
            }
        };
        let rel_path = format!("{subdir}/{}", f.file_name);
        if !seen.insert(rel_path.clone()) {
            continue; // the same file listed twice
        }

        let url = match f.download_url.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => u.to_string(),
            // Mods whose authors turned off third-party distribution have
            // no `downloadUrl`, but the CDN path is still predictable.
            None => match forgecdn_url(f.id, &f.file_name) {
                Some(u) => u,
                None => {
                    skipped.push(SkippedFile {
                        name: f.file_name.clone(),
                        reason: "no download address available".to_string(),
                    });
                    continue;
                }
            },
        };

        jobs.push(DownloadJob {
            rel_path,
            label: f.file_name.clone(),
            urls: vec![url],
            hashes: FileHashes {
                sha1: f.sha1.clone(),
                sha512: None,
            },
            size: (f.size > 0).then_some(f.size),
            required: r.required,
            require_hash: false,
        });
    }
    Ok((jobs, skipped))
}

fn forgecdn_url(file_id: u32, file_name: &str) -> Option<String> {
    let mut url = url::Url::parse("https://edge.forgecdn.net/").ok()?;
    let high = (file_id / 1000).to_string();
    let low = (file_id % 1000).to_string();
    url.path_segments_mut()
        .ok()?
        .extend(["files", high.as_str(), low.as_str(), file_name]);
    Some(url.to_string())
}

/// Copies every file under `prefixes` (in order, so later ones overwrite
/// earlier ones) into `dest_dir`. Returns the number of files written.
/// Blocking file I/O.
fn extract_overrides(archive_path: &Path, prefixes: &[String], dest_dir: &Path) -> Result<usize, AppError> {
    let file = File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| AppError::Internal(format!("corrupt archive: {e}")))?;

    std::fs::create_dir_all(dest_dir)?;
    let mut written_files = 0usize;
    let mut total_bytes = 0u64;

    for prefix in prefixes {
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| AppError::Internal(format!("corrupt archive entry: {e}")))?;

            // Refuses absolute paths and `..` components.
            let Some(enclosed) = entry.enclosed_name() else {
                continue;
            };
            let enclosed = enclosed.to_string_lossy().replace('\\', "/");
            if is_junk(&enclosed) {
                continue;
            }
            let Some(rel) = strip_prefix_str(&enclosed, prefix) else {
                continue;
            };
            let rel = rel.trim_matches('/');
            if rel.is_empty() {
                continue;
            }

            // Belt and braces on top of `enclosed_name`: the joined path
            // must still be inside the instance once normalized.
            let dest_path = downloader::safe_join(dest_dir, rel)?;

            if entry.is_dir() {
                std::fs::create_dir_all(&dest_path)?;
                continue;
            }
            if let Some(parent) = dest_path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            let remaining = MAX_UNPACKED_BYTES.saturating_sub(total_bytes);
            let mut out = File::create(&dest_path)?;
            let copied = std::io::copy(&mut (&mut entry).take(remaining + 1), &mut out)?;
            total_bytes += copied;
            if total_bytes > MAX_UNPACKED_BYTES {
                return Err(AppError::Internal(
                    "this pack unpacks to more than 8 GiB, which Blocklight won't import".into(),
                ));
            }
            written_files += 1;
        }
    }
    Ok(written_files)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("blocklight-modpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn make_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::FileOptions::<()>::default();
        for (name, body) in entries {
            if name.ends_with('/') {
                zip.add_directory(*name, opts).unwrap();
            } else {
                zip.start_file(*name, opts).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    const MRPACK_INDEX: &str = r#"{
        "formatVersion": 1, "game": "minecraft", "versionId": "1.2.3", "name": "Test Pack",
        "files": [
            {"path": "mods/sodium.jar", "hashes": {"sha1": "aa", "sha512": "bb"},
             "env": {"client": "required", "server": "required"},
             "downloads": ["https://cdn.modrinth.com/data/x/versions/y/sodium.jar"], "fileSize": 10},
            {"path": "mods/server-only.jar", "hashes": {"sha1": "aa", "sha512": "bb"},
             "env": {"client": "unsupported", "server": "required"},
             "downloads": ["https://cdn.modrinth.com/data/x/versions/y/s.jar"], "fileSize": 10},
            {"path": "mods/extra.jar", "hashes": {"sha1": "aa", "sha512": "bb"},
             "env": {"client": "optional", "server": "optional"},
             "downloads": ["https://cdn.modrinth.com/data/x/versions/y/e.jar"], "fileSize": 10}
        ],
        "dependencies": {"minecraft": "1.21.1", "neoforge": "21.1.253"}
    }"#;

    #[test]
    fn mrpack_is_detected_and_server_only_files_are_dropped() {
        let dir = scratch("mrpack");
        let pack = dir.join("test.mrpack");
        make_zip(
            &pack,
            &[
                ("modrinth.index.json", MRPACK_INDEX),
                ("overrides/config/a.toml", "a=1"),
                ("client-overrides/options.txt", "x"),
                ("server-overrides/server.properties", "y"),
            ],
        );
        let plan = inspect(&pack).unwrap();
        assert_eq!(plan.info.format, PackFormat::Modrinth);
        assert_eq!(plan.info.name, "Test Pack");
        assert_eq!(plan.info.minecraft_version.as_deref(), Some("1.21.1"));
        assert_eq!(plan.info.loader, Some(Loader::NeoForge));
        assert_eq!(plan.info.loader_version.as_deref(), Some("21.1.253"));
        assert_eq!(plan.info.download_count, 2);
        // overrides/ + client-overrides/, not server-overrides/
        assert_eq!(plan.info.bundled_count, 2);
        assert!(plan.files.iter().any(|f| f.optional && f.rel_path == "mods/extra.jar"));
    }

    #[test]
    fn unsupported_mrpack_format_version_is_refused() {
        let dir = scratch("mrpack-v2");
        let pack = dir.join("v2.mrpack");
        let index = MRPACK_INDEX.replace("\"formatVersion\": 1", "\"formatVersion\": 2");
        make_zip(&pack, &[("modrinth.index.json", &index)]);
        assert!(inspect(&pack).is_err());
    }

    #[test]
    fn curseforge_manifest_is_detected_even_with_a_bom() {
        let dir = scratch("cf");
        let pack = dir.join("cf.zip");
        let manifest = "\u{feff}{\"minecraft\":{\"version\":\"1.20.1\",\"modLoaders\":[{\"id\":\"forge-47.2.0\",\"primary\":true}]},\
             \"manifestType\":\"minecraftModpack\",\"name\":\"CF Pack\",\"version\":\"2.0\",\
             \"files\":[{\"projectID\":1,\"fileID\":2,\"required\":true},{\"projectID\":3,\"fileID\":4,\"required\":false}],\
             \"overrides\":\"overrides\"}";
        make_zip(&pack, &[("manifest.json", manifest), ("overrides/config/x.cfg", "x")]);
        let plan = inspect(&pack).unwrap();
        assert_eq!(plan.info.format, PackFormat::CurseForge);
        assert_eq!(plan.info.name, "CF Pack");
        assert_eq!(plan.info.loader, Some(Loader::Forge));
        assert_eq!(plan.info.loader_version.as_deref(), Some("47.2.0"));
        assert_eq!(plan.info.download_count, 2);
        assert!(plan.info.needs_curseforge_key);
        assert_eq!(plan.info.bundled_count, 1);
        assert!(!plan.cf_refs[1].required);
    }

    #[test]
    fn prism_export_is_detected_inside_a_wrapper_folder() {
        let dir = scratch("prism");
        let pack = dir.join("prism.zip");
        make_zip(
            &pack,
            &[
                (
                    "My Instance/mmc-pack.json",
                    r#"{"components":[{"uid":"net.minecraft","version":"1.20.4"},{"uid":"net.fabricmc.fabric-loader","version":"0.15.7"}],"formatVersion":1}"#,
                ),
                ("My Instance/instance.cfg", "InstanceType=OneSix\nname=Fancy Name\n"),
                ("My Instance/.minecraft/mods/a.jar", "jar"),
                ("My Instance/.minecraft/config/b.toml", "b"),
            ],
        );
        let plan = inspect(&pack).unwrap();
        assert_eq!(plan.info.format, PackFormat::Prism);
        assert_eq!(plan.info.name, "Fancy Name");
        assert_eq!(plan.info.loader, Some(Loader::Fabric));
        assert_eq!(plan.info.bundled_count, 2);
        assert_eq!(plan.override_prefixes, vec!["My Instance/.minecraft".to_string()]);
    }

    #[test]
    fn plain_zip_finds_its_game_root_and_asks_for_details() {
        let dir = scratch("plain");
        let pack = dir.join("plain.zip");
        make_zip(
            &pack,
            &[("Wrapper/mods/a.jar", "a"), ("Wrapper/mods/b.jar", "b"), ("Wrapper/config/c.toml", "c"), ("readme.txt", "hi")],
        );
        let plan = inspect(&pack).unwrap();
        assert_eq!(plan.info.format, PackFormat::Plain);
        assert!(plan.info.needs_details);
        assert_eq!(plan.override_prefixes, vec!["Wrapper".to_string()]);
        assert_eq!(plan.info.bundled_count, 3);

        let root_pack = dir.join("root.zip");
        make_zip(&root_pack, &[("mods/a.jar", "a")]);
        assert_eq!(inspect(&root_pack).unwrap().override_prefixes, vec![String::new()]);
    }

    #[test]
    fn a_zip_that_is_not_a_modpack_is_refused() {
        let dir = scratch("notpack");
        let pack = dir.join("docs.zip");
        make_zip(&pack, &[("readme.txt", "hi"), ("photos/a.png", "png")]);
        assert!(inspect(&pack).is_err());
    }

    #[test]
    fn overrides_unpack_in_order_and_skip_unsafe_and_junk_entries() {
        let dir = scratch("extract");
        let pack = dir.join("p.zip");
        make_zip(
            &pack,
            &[
                ("overrides/config/a.toml", "from-overrides"),
                ("overrides/options.txt", "o"),
                ("client-overrides/config/a.toml", "from-client"),
                ("overrides/__MACOSX/x", "junk"),
                ("overrides/.DS_Store", "junk"),
                ("../evil.txt", "evil"),
                ("overrides/../../evil2.txt", "evil"),
                ("server-overrides/s.txt", "server"),
            ],
        );
        let dest = dir.join("instance");
        let n = extract_overrides(
            &pack,
            &["overrides".to_string(), "client-overrides".to_string()],
            &dest,
        )
        .unwrap();
        assert_eq!(n, 3); // options.txt, a.toml (twice: written, then overwritten)
        assert_eq!(std::fs::read_to_string(dest.join("config/a.toml")).unwrap(), "from-client");
        assert!(dest.join("options.txt").exists());
        assert!(!dest.join("s.txt").exists());
        assert!(!dest.join("__MACOSX").exists());
        assert!(!dir.join("evil.txt").exists());
        assert!(!dir.join("evil2.txt").exists());
    }

    async fn run_install(index: &str, extra: &[(&str, &str)], tag: &str) -> (Result<InstallReport, AppError>, PathBuf) {
        let dir = scratch(tag);
        let pack = dir.join("p.mrpack");
        let mut entries = vec![("modrinth.index.json", index)];
        entries.extend_from_slice(extra);
        make_zip(&pack, &entries);
        let plan = inspect(&pack).unwrap();
        let dest = dir.join("instance");
        std::fs::create_dir_all(&dest).unwrap();
        let providers = ProviderRegistry::new(None);
        let http = reqwest::Client::new();
        let res = install(&http, &providers, &plan, &dest, &|_| {}).await;
        (res, dest)
    }

    fn index_with(path: &str, url: &str, client_env: &str) -> String {
        format!(
            r#"{{"formatVersion":1,"game":"minecraft","name":"T","files":[{{"path":"{path}","hashes":{{"sha1":"aa","sha512":"bb"}},
            "env":{{"client":"{client_env}"}},"downloads":["{url}"],"fileSize":5}}],"dependencies":{{"minecraft":"1.21.1"}}}}"#
        )
    }

    #[tokio::test]
    async fn untrusted_host_aborts_a_required_download_but_only_warns_for_optional() {
        let (res, _) = run_install(&index_with("mods/a.jar", "https://evil.example/a.jar", "required"), &[], "evil-req").await;
        assert!(res.unwrap_err().to_string().contains("untrusted host"));

        let (res, dest) = run_install(
            &index_with("mods/a.jar", "https://evil.example/a.jar", "optional"),
            &[("overrides/config/a.toml", "x")],
            "evil-opt",
        )
        .await;
        let report = res.unwrap();
        assert_eq!(report.downloaded, 0);
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.bundled, 1); // overrides still unpacked
        assert!(dest.join("config/a.toml").exists());
        assert!(!dest.join("mods/a.jar").exists());
    }

    #[tokio::test]
    async fn pack_paths_that_escape_the_instance_are_refused() {
        for bad in ["../escape.jar", "/abs.jar", "mods/../../x.jar", "C:/x.jar", "mods\\\\x.jar"] {
            let (res, dest) = run_install(
                &index_with(bad, "https://cdn.modrinth.com/data/x/versions/y/a.jar", "required"),
                &[],
                "traversal",
            )
            .await;
            assert!(res.is_err(), "{bad} should be refused");
            assert!(!dest.parent().unwrap().join("escape.jar").exists());
        }
    }

    #[test]
    fn forgecdn_fallback_url_is_encoded_and_unpadded() {
        assert_eq!(
            forgecdn_url(4567005, "My Mod+1.0.jar").unwrap(),
            "https://edge.forgecdn.net/files/4567/5/My%20Mod+1.0.jar"
        );
    }
}
