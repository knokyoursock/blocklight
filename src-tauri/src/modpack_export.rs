//! Modpack export: package an instance as a Modrinth `.mrpack`, a
//! CurseForge `.zip`, a Prism/MultiMC instance `.zip`, or a plain `.zip`
//! of game folders. The mirror image of [`crate::modpack`].
//!
//! What goes in is an allow-list, not "everything in the folder": the
//! game's content folders (`mods`, `config`, `resourcepacks`, ...), plus
//! worlds and `options.txt` only when asked for. Logs, crash reports,
//! screenshots, `servers.dat` and anything else the game or launcher
//! leaves around stay out, so an export never leaks them.
//!
//! The two platform formats keep file size down by *linking* instead of
//! bundling: each mod/resource pack/shader is looked up by hash on the
//! platform (Modrinth by SHA-512, CurseForge by its murmur2 fingerprint),
//! and only the ones the platform recognises are listed in the manifest.
//! Everything else is bundled in `overrides/`, so the pack still works.
//!
//! Like the importer, this module knows nothing about `InstanceStore` or
//! Tauri; the command layer picks the destination file and reports
//! progress.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha512};

use crate::error::AppError;
use crate::models::Loader;
use crate::modpack::Progress;
use crate::providers::ProviderRegistry;

/// Content folders copied into every export.
const EXPORT_DIRS: &[&str] = &[
    "mods",
    "config",
    "defaultconfigs",
    "resourcepacks",
    "shaderpacks",
    "kubejs",
    "scripts",
    "datapacks",
];
const WORLDS_DIR: &str = "saves";
const OPTIONS_FILES: &[&str] = &["options.txt", "optionsshaders.txt"];
/// Folders whose top-level `.jar`/`.zip` files can be matched on a platform.
const MATCHABLE_DIRS: &[&str] = &["mods", "resourcepacks", "shaderpacks"];
/// Hash lookups go to the platforms in batches.
const LOOKUP_BATCH: usize = 200;
const MAX_LISTED_NAMES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Modrinth,
    CurseForge,
    Prism,
    Plain,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Modrinth => "mrpack",
            _ => "zip",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Modrinth => "Modrinth modpack (.mrpack)",
            ExportFormat::CurseForge => "CurseForge modpack (.zip)",
            ExportFormat::Prism => "Prism / MultiMC instance (.zip)",
            ExportFormat::Plain => "Zip archive (.zip)",
        }
    }

    /// Formats that link files on a platform need internet access.
    pub fn needs_network(self) -> bool {
        matches!(self, ExportFormat::Modrinth | ExportFormat::CurseForge)
    }

    /// Formats that name the loader version in their manifest.
    fn needs_loader_version(self) -> bool {
        !matches!(self, ExportFormat::Plain)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub name: String,
    pub version: String,
    /// Needed by every format but the plain zip when the instance doesn't
    /// pin one (it then follows "latest"); the UI prefills it.
    pub loader_version: Option<String>,
    pub include_worlds: bool,
    pub include_options: bool,
}

/// What the manifest says about the instance.
#[derive(Debug, Clone)]
pub struct PackMeta {
    pub name: String,
    pub version: String,
    pub minecraft_version: String,
    pub loader: Loader,
    pub loader_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub path: String,
    pub format: ExportFormat,
    /// Files referenced by link instead of bundled.
    pub linked: usize,
    /// Files stored inside the archive.
    pub bundled: usize,
    pub size_bytes: u64,
    /// Mods that no platform recognised and so were bundled (platform
    /// formats only; capped).
    pub bundled_mods: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ExportFile {
    /// Path relative to the instance, `/`-separated.
    pub rel: String,
    pub abs: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone)]
struct Candidate {
    rel: String,
    sha1: String,
    sha512: String,
    size: u64,
    fingerprint: u32,
}

/// A file Modrinth recognised.
#[derive(Debug, Clone)]
pub struct ModrinthLink {
    pub url: String,
}

/// Files the platform recognised, keyed by their path in the instance.
#[derive(Debug, Default)]
struct Links {
    modrinth: HashMap<String, ModrinthLink>,
    /// (project id, file id)
    curseforge: HashMap<String, (u32, u32)>,
}

// ---------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------

/// Exports `instance_dir` to `dest`. The archive is written to a `.part`
/// file first and renamed on success, so a failure never leaves a
/// half-written pack at the chosen path.
pub async fn export(
    providers: &ProviderRegistry,
    meta: PackMeta,
    options: &ExportOptions,
    instance_dir: &Path,
    dest: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<ExportResult, AppError> {
    let format = options.format;
    if format.needs_loader_version() && meta.loader != Loader::Minecraft && meta.loader_version.is_none() {
        return Err(AppError::Internal(
            "choose a loader version first: this format records which one the pack needs".into(),
        ));
    }

    progress(Progress {
        stage: "scanning",
        completed: 0,
        total: 0,
        detail: None,
    });
    let scan_dir = instance_dir.to_path_buf();
    let (include_worlds, include_options) = (options.include_worlds, options.include_options);
    let (files, candidates) = tokio::task::spawn_blocking(move || {
        let files = collect_files(&scan_dir, include_worlds, include_options)?;
        let candidates = if format.needs_network() {
            hash_candidates(&files, format)?
        } else {
            Vec::new()
        };
        Ok::<_, AppError>((files, candidates))
    })
    .await
    .map_err(|e| AppError::Internal(format!("scanning the instance failed: {e}")))??;

    if files.is_empty() {
        return Err(AppError::Internal(
            "this instance has nothing to export yet (no mods, configs or other content)".into(),
        ));
    }

    let links = match format {
        ExportFormat::Modrinth => {
            progress(Progress {
                stage: "matching",
                completed: 0,
                total: candidates.len() as u64,
                detail: Some("Looking up files on Modrinth".to_string()),
            });
            Links {
                modrinth: match_modrinth(providers, &candidates).await?,
                ..Links::default()
            }
        }
        ExportFormat::CurseForge => {
            progress(Progress {
                stage: "matching",
                completed: 0,
                total: candidates.len() as u64,
                detail: Some("Looking up files on CurseForge".to_string()),
            });
            Links {
                curseforge: match_curseforge(providers, &candidates).await?,
                ..Links::default()
            }
        }
        _ => Links::default(),
    };

    let linked = links.modrinth.len() + links.curseforge.len();
    let bundled = files.len() - linked.min(files.len());
    let bundled_mods: Vec<String> = if format.needs_network() {
        files
            .iter()
            .filter(|f| is_matchable(&f.rel) && f.rel.starts_with("mods/"))
            .filter(|f| !links.modrinth.contains_key(&f.rel) && !links.curseforge.contains_key(&f.rel))
            .map(|f| f.rel.trim_start_matches("mods/").to_string())
            .take(MAX_LISTED_NAMES)
            .collect()
    } else {
        Vec::new()
    };

    progress(Progress {
        stage: "writing",
        completed: 0,
        total: bundled as u64,
        detail: None,
    });
    let dest_owned = dest.to_path_buf();
    let meta_owned = meta.clone();
    let size_bytes = tokio::task::spawn_blocking(move || {
        write_archive(&dest_owned, format, &meta_owned, &files, &candidates, &links)
    })
    .await
    .map_err(|e| AppError::Internal(format!("writing the pack failed: {e}")))??;
    progress(Progress {
        stage: "writing",
        completed: bundled as u64,
        total: bundled as u64,
        detail: None,
    });

    let mut warnings = Vec::new();
    if format.needs_network() && !bundled_mods.is_empty() {
        warnings.push(format!(
            "{} mod{} weren't found on {} and are bundled in the pack instead. \
             Check you're allowed to redistribute them.",
            bundled_mods.len(),
            if bundled_mods.len() == 1 { "" } else { "s" },
            if format == ExportFormat::Modrinth { "Modrinth" } else { "CurseForge" },
        ));
    }
    if options.include_worlds {
        warnings.push("Worlds are included, so the pack may be large.".to_string());
    }

    Ok(ExportResult {
        path: dest.display().to_string(),
        format,
        linked,
        bundled,
        size_bytes,
        bundled_mods,
        warnings,
    })
}

// ---------------------------------------------------------------------
// Collecting and hashing
// ---------------------------------------------------------------------

fn is_junk(name: &str) -> bool {
    name == ".DS_Store" || name == "Thumbs.db" || name == "session.lock" || name.ends_with(".part")
}

/// `mods/x.jar`, `resourcepacks/y.zip`, `shaderpacks/z.zip`: a platform
/// might know these. Subfolders and `.disabled` files don't qualify.
fn is_matchable(rel: &str) -> bool {
    let mut parts = rel.split('/');
    let (Some(dir), Some(file), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let lower = file.to_ascii_lowercase();
    MATCHABLE_DIRS.contains(&dir) && (lower.ends_with(".jar") || lower.ends_with(".zip"))
}

/// Walks the allow-listed parts of an instance. Symlinks are skipped, not
/// followed, so a link can't pull in files from outside the instance.
/// Blocking file I/O.
pub fn collect_files(
    instance_dir: &Path,
    include_worlds: bool,
    include_options: bool,
) -> Result<Vec<ExportFile>, AppError> {
    let mut out = Vec::new();

    let mut dirs: Vec<&str> = EXPORT_DIRS.to_vec();
    if include_worlds {
        dirs.push(WORLDS_DIR);
    }
    for dir in dirs {
        let root = instance_dir.join(dir);
        if root.is_dir() {
            walk(&root, dir, &mut out)?;
        }
    }

    if include_options {
        for name in OPTIONS_FILES {
            let abs = instance_dir.join(name);
            if let Ok(meta) = std::fs::symlink_metadata(&abs) {
                if meta.is_file() {
                    out.push(ExportFile {
                        rel: (*name).to_string(),
                        abs,
                        size: meta.len(),
                    });
                }
            }
        }
    }

    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

fn walk(dir: &Path, rel_prefix: &str, out: &mut Vec<ExportFile>) -> Result<(), AppError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if is_junk(&name) {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = format!("{rel_prefix}/{name}");
        if meta.is_dir() {
            walk(&entry.path(), &rel, out)?;
        } else if meta.is_file() {
            out.push(ExportFile {
                rel,
                abs: entry.path(),
                size: meta.len(),
            });
        }
    }
    Ok(())
}

/// Hashes every file a platform could recognise. One read per file.
fn hash_candidates(files: &[ExportFile], format: ExportFormat) -> Result<Vec<Candidate>, AppError> {
    let mut out = Vec::new();
    for f in files.iter().filter(|f| is_matchable(&f.rel)) {
        let data = std::fs::read(&f.abs)?;
        let (sha1, sha512, fingerprint) = match format {
            ExportFormat::Modrinth => (hex_sha1(&data), hex_sha512(&data), 0),
            ExportFormat::CurseForge => (String::new(), String::new(), curseforge_fingerprint(&data)),
            _ => continue,
        };
        out.push(Candidate {
            rel: f.rel.clone(),
            sha1,
            sha512,
            size: f.size,
            fingerprint,
        });
    }
    Ok(out)
}

fn hex_sha1(data: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn hex_sha512(data: &[u8]) -> String {
    let mut h = Sha512::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// CurseForge's file fingerprint: 32-bit MurmurHash2 (seed 1) over the
/// file with tab, line feed, carriage return and space bytes removed.
pub fn curseforge_fingerprint(data: &[u8]) -> u32 {
    let filtered: Vec<u8> = data
        .iter()
        .copied()
        .filter(|b| !matches!(b, 9 | 10 | 13 | 32))
        .collect();
    murmur2(&filtered, 1)
}

fn murmur2(data: &[u8], seed: u32) -> u32 {
    const M: u32 = 0x5bd1_e995;
    const R: u32 = 24;

    let mut h: u32 = seed ^ (data.len() as u32);
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        let mut k = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h = h.wrapping_mul(M);
        h ^= k;
    }
    let rest = chunks.remainder();
    if rest.len() >= 3 {
        h ^= (rest[2] as u32) << 16;
    }
    if rest.len() >= 2 {
        h ^= (rest[1] as u32) << 8;
    }
    if !rest.is_empty() {
        h ^= rest[0] as u32;
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^= h >> 15;
    h
}

// ---------------------------------------------------------------------
// Platform matching
// ---------------------------------------------------------------------

async fn match_modrinth(
    providers: &ProviderRegistry,
    candidates: &[Candidate],
) -> Result<HashMap<String, ModrinthLink>, AppError> {
    let mut by_hash: HashMap<String, Vec<&Candidate>> = HashMap::new();
    for c in candidates {
        by_hash.entry(c.sha512.clone()).or_default().push(c);
    }
    let hashes: Vec<String> = by_hash.keys().cloned().collect();

    let mut links = HashMap::new();
    for chunk in hashes.chunks(LOOKUP_BATCH) {
        let hits = providers.modrinth().files_by_sha512(chunk).await?;
        for (hash, url) in hits {
            for c in by_hash.get(&hash).into_iter().flatten() {
                links.insert(c.rel.clone(), ModrinthLink { url: url.clone() });
            }
        }
    }
    Ok(links)
}

async fn match_curseforge(
    providers: &ProviderRegistry,
    candidates: &[Candidate],
) -> Result<HashMap<String, (u32, u32)>, AppError> {
    let cf = providers.curseforge();
    if !cf.has_api_key() {
        return Err(AppError::MissingCurseForgeKey);
    }
    let mut by_print: HashMap<u32, Vec<&Candidate>> = HashMap::new();
    for c in candidates {
        by_print.entry(c.fingerprint).or_default().push(c);
    }
    let prints: Vec<u32> = by_print.keys().copied().collect();

    let mut links = HashMap::new();
    for chunk in prints.chunks(LOOKUP_BATCH) {
        for (print, ids) in cf.files_by_fingerprints(chunk).await? {
            for c in by_print.get(&print).into_iter().flatten() {
                links.insert(c.rel.clone(), ids);
            }
        }
    }
    Ok(links)
}

// ---------------------------------------------------------------------
// Writing archives
// ---------------------------------------------------------------------

fn write_archive(
    dest: &Path,
    format: ExportFormat,
    meta: &PackMeta,
    files: &[ExportFile],
    candidates: &[Candidate],
    links: &Links,
) -> Result<u64, AppError> {
    let tmp = {
        let mut name = dest
            .file_name()
            .map(|n| n.to_os_string())
            .ok_or_else(|| AppError::Internal("the export destination has no file name".into()))?;
        name.push(".part");
        dest.with_file_name(name)
    };

    let result = (|| -> Result<u64, AppError> {
        let file = File::create(&tmp)?;
        let mut zip = zip::ZipWriter::new(file);
        write_entries(&mut zip, format, meta, files, candidates, links)?;
        let file = zip
            .finish()
            .map_err(|e| AppError::Internal(format!("couldn't finish the archive: {e}")))?;
        file.sync_all().ok();
        Ok(file.metadata()?.len())
    })();

    match result {
        Ok(size) => {
            // Windows' rename won't replace an existing file.
            if dest.exists() {
                std::fs::remove_file(dest)?;
            }
            std::fs::rename(&tmp, dest)?;
            Ok(size)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn zip_err(e: zip::result::ZipError) -> AppError {
    AppError::Internal(format!("couldn't write the archive: {e}"))
}

fn text_options() -> zip::write::FileOptions<'static, ()> {
    zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated)
}

fn write_text(zip: &mut zip::ZipWriter<File>, name: &str, body: &str) -> Result<(), AppError> {
    zip.start_file(name, text_options()).map_err(zip_err)?;
    zip.write_all(body.as_bytes())?;
    Ok(())
}

/// Streams a file from disk into the archive. Already-compressed
/// formats are stored, not re-deflated.
fn write_file(zip: &mut zip::ZipWriter<File>, entry_name: &str, f: &ExportFile) -> Result<(), AppError> {
    let lower = f.rel.to_ascii_lowercase();
    let stored = [".jar", ".zip", ".png", ".jpg", ".ogg", ".mca"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    let opts = zip::write::FileOptions::<()>::default()
        .compression_method(if stored {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        })
        .large_file(f.size >= 0xFFFF_FFFF);
    zip.start_file(entry_name, opts).map_err(zip_err)?;
    let mut src = File::open(&f.abs)?;
    std::io::copy(&mut src, zip)?;
    Ok(())
}

fn write_entries(
    zip: &mut zip::ZipWriter<File>,
    format: ExportFormat,
    meta: &PackMeta,
    files: &[ExportFile],
    candidates: &[Candidate],
    links: &Links,
) -> Result<(), AppError> {
    let is_linked = |rel: &str| links.modrinth.contains_key(rel) || links.curseforge.contains_key(rel);

    match format {
        ExportFormat::Modrinth => {
            write_text(zip, "modrinth.index.json", &mrpack_index(meta, candidates, links)?)?;
            for f in files.iter().filter(|f| !is_linked(&f.rel)) {
                write_file(zip, &format!("overrides/{}", f.rel), f)?;
            }
        }
        ExportFormat::CurseForge => {
            write_text(zip, "manifest.json", &curseforge_manifest(meta, links)?)?;
            for f in files.iter().filter(|f| !is_linked(&f.rel)) {
                write_file(zip, &format!("overrides/{}", f.rel), f)?;
            }
        }
        ExportFormat::Prism => {
            write_text(zip, "instance.cfg", &prism_cfg(meta))?;
            write_text(zip, "mmc-pack.json", &prism_pack(meta)?)?;
            for f in files {
                write_file(zip, &format!(".minecraft/{}", f.rel), f)?;
            }
        }
        ExportFormat::Plain => {
            for f in files {
                write_file(zip, &f.rel, f)?;
            }
        }
    }
    Ok(())
}

fn json_string(value: &serde_json::Value) -> Result<String, AppError> {
    serde_json::to_string_pretty(value).map_err(|e| AppError::Internal(format!("couldn't build the manifest: {e}")))
}

fn mrpack_index(meta: &PackMeta, candidates: &[Candidate], links: &Links) -> Result<String, AppError> {
    let mut files = Vec::new();
    for c in candidates {
        if let Some(link) = links.modrinth.get(&c.rel) {
            files.push(serde_json::json!({
                "path": c.rel,
                "hashes": { "sha1": c.sha1, "sha512": c.sha512 },
                "downloads": [link.url],
                "fileSize": c.size,
            }));
        }
    }

    let mut deps = serde_json::Map::new();
    deps.insert("minecraft".into(), meta.minecraft_version.clone().into());
    if let Some(version) = &meta.loader_version {
        let key = match meta.loader {
            Loader::Fabric => Some("fabric-loader"),
            Loader::Quilt => Some("quilt-loader"),
            Loader::Forge => Some("forge"),
            Loader::NeoForge => Some("neoforge"),
            Loader::Minecraft => None,
        };
        if let Some(key) = key {
            deps.insert(key.into(), version.clone().into());
        }
    }

    json_string(&serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": meta.version,
        "name": meta.name,
        "files": files,
        "dependencies": deps,
    }))
}

fn curseforge_manifest(meta: &PackMeta, links: &Links) -> Result<String, AppError> {
    let mut seen = std::collections::HashSet::new();
    let mut ids: Vec<(u32, u32)> = links.curseforge.values().copied().collect();
    ids.sort_unstable();
    let files: Vec<serde_json::Value> = ids
        .into_iter()
        .filter(|ids| seen.insert(*ids))
        .map(|(project, file)| {
            serde_json::json!({ "projectID": project, "fileID": file, "required": true })
        })
        .collect();

    let mod_loaders: Vec<serde_json::Value> = match (meta.loader, &meta.loader_version) {
        (Loader::Minecraft, _) | (_, None) => Vec::new(),
        (loader, Some(version)) => {
            let prefix = match loader {
                Loader::Fabric => "fabric",
                Loader::Quilt => "quilt",
                Loader::Forge => "forge",
                Loader::NeoForge => "neoforge",
                Loader::Minecraft => unreachable!("handled above"),
            };
            vec![serde_json::json!({ "id": format!("{prefix}-{version}"), "primary": true })]
        }
    };

    json_string(&serde_json::json!({
        "minecraft": { "version": meta.minecraft_version, "modLoaders": mod_loaders },
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": meta.name,
        "version": meta.version,
        "author": "",
        "files": files,
        "overrides": "overrides",
    }))
}

fn prism_cfg(meta: &PackMeta) -> String {
    // A newline in the name would start a new setting.
    let name: String = meta.name.chars().filter(|c| !c.is_control()).collect();
    format!("InstanceType=OneSix\nname={name}\n")
}

fn prism_pack(meta: &PackMeta) -> Result<String, AppError> {
    let mut components = vec![serde_json::json!({
        "important": true,
        "uid": "net.minecraft",
        "version": meta.minecraft_version,
    })];
    if let Some(version) = &meta.loader_version {
        let uid = match meta.loader {
            Loader::Fabric => Some("net.fabricmc.fabric-loader"),
            Loader::Quilt => Some("org.quiltmc.quilt-loader"),
            Loader::Forge => Some("net.minecraftforge"),
            Loader::NeoForge => Some("net.neoforged"),
            Loader::Minecraft => None,
        };
        if let Some(uid) = uid {
            components.push(serde_json::json!({ "uid": uid, "version": version }));
        }
    }
    json_string(&serde_json::json!({ "components": components, "formatVersion": 1 }))
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modpack::{self, PackFormat};

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("blocklight-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn put(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn sample_instance(tag: &str) -> PathBuf {
        let dir = scratch(tag).join("instance");
        put(&dir, "mods/a.jar", "jar-a");
        put(&dir, "mods/b.jar.disabled", "disabled");
        put(&dir, "config/c.toml", "c=1");
        put(&dir, "resourcepacks/r.zip", "rp");
        put(&dir, "logs/latest.log", "secret");
        put(&dir, "servers.dat", "ips");
        put(&dir, "options.txt", "fov:70");
        put(&dir, "saves/World/level.dat", "level");
        put(&dir, "saves/World/session.lock", "lock");
        dir
    }

    fn meta(loader: Loader, version: Option<&str>) -> PackMeta {
        PackMeta {
            name: "My Pack".into(),
            version: "1.0.0".into(),
            minecraft_version: "1.21.1".into(),
            loader,
            loader_version: version.map(String::from),
        }
    }

    fn opts(format: ExportFormat) -> ExportOptions {
        ExportOptions {
            format,
            name: "My Pack".into(),
            version: "1.0.0".into(),
            loader_version: None,
            include_worlds: false,
            include_options: false,
        }
    }

    #[test]
    fn murmur2_matches_reference_vectors() {
        // Generated with the independent `murmurhash2` package (seed 1).
        for (input, want) in [
            (&b""[..], 1540447798u32),
            (b"a", 626045324),
            (b"abc", 1621425345),
            (b"abcd", 3376380438),
            (b"hello world", 2213174766),
            (b"The quick brown fox jumps", 3701600172),
        ] {
            assert_eq!(murmur2(input, 1), want, "{:?}", String::from_utf8_lossy(input));
        }
    }

    #[test]
    fn curseforge_fingerprint_ignores_whitespace_bytes() {
        assert_eq!(curseforge_fingerprint(b"hello world"), murmur2(b"helloworld", 1));
        assert_eq!(curseforge_fingerprint(b"a\tb\r\nc d"), curseforge_fingerprint(b"abcd"));
    }

    #[test]
    fn collect_uses_an_allow_list() {
        let dir = sample_instance("collect");
        let rels = |worlds, options| -> Vec<String> {
            collect_files(&dir, worlds, options).unwrap().into_iter().map(|f| f.rel).collect()
        };
        let base = rels(false, false);
        assert_eq!(base, vec!["config/c.toml", "mods/a.jar", "mods/b.jar.disabled", "resourcepacks/r.zip"]);
        assert!(rels(false, true).contains(&"options.txt".to_string()));
        let with_worlds = rels(true, false);
        assert!(with_worlds.contains(&"saves/World/level.dat".to_string()));
        assert!(!with_worlds.iter().any(|r| r.ends_with("session.lock")));
        assert!(!with_worlds.iter().any(|r| r.starts_with("logs/") || r == "servers.dat"));
    }

    #[test]
    fn only_top_level_jars_and_zips_are_matchable() {
        assert!(is_matchable("mods/a.jar"));
        assert!(is_matchable("resourcepacks/R.ZIP"));
        assert!(!is_matchable("mods/sub/a.jar"));
        assert!(!is_matchable("mods/a.jar.disabled"));
        assert!(!is_matchable("config/a.jar"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed_out_of_the_instance() {
        let dir = sample_instance("symlink");
        let outside = scratch("symlink-outside");
        put(&outside, "secret.txt", "nope");
        std::os::unix::fs::symlink(outside.join("secret.txt"), dir.join("config/link.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("config/linkdir")).unwrap();
        let rels: Vec<String> = collect_files(&dir, false, false).unwrap().into_iter().map(|f| f.rel).collect();
        assert!(!rels.iter().any(|r| r.contains("link")));
    }

    #[test]
    fn exports_round_trip_through_the_importer() {
        let dir = sample_instance("roundtrip");
        let files = collect_files(&dir, false, true).unwrap();
        let out = scratch("roundtrip-out");

        for (format, pack_format, tag) in [
            (ExportFormat::Modrinth, PackFormat::Modrinth, "m.mrpack"),
            (ExportFormat::CurseForge, PackFormat::CurseForge, "c.zip"),
            (ExportFormat::Prism, PackFormat::Prism, "p.zip"),
        ] {
            let dest = out.join(tag);
            let m = meta(Loader::NeoForge, Some("21.1.253"));
            write_archive(&dest, format, &m, &files, &[], &Links::default()).unwrap();
            assert!(!out.join(format!("{tag}.part")).exists());

            let plan = modpack::inspect(&dest).unwrap();
            assert_eq!(plan.info.format, pack_format);
            assert_eq!(plan.info.name, "My Pack");
            assert_eq!(plan.info.minecraft_version.as_deref(), Some("1.21.1"));
            assert_eq!(plan.info.loader, Some(Loader::NeoForge));
            assert_eq!(plan.info.loader_version.as_deref(), Some("21.1.253"));
            assert_eq!(plan.info.bundled_count, files.len());
        }
    }

    #[test]
    fn plain_zip_round_trips_as_a_plain_pack() {
        let dir = sample_instance("plain");
        let files = collect_files(&dir, false, false).unwrap();
        let dest = scratch("plain-out").join("p.zip");
        write_archive(&dest, ExportFormat::Plain, &meta(Loader::Fabric, None), &files, &[], &Links::default()).unwrap();
        let plan = modpack::inspect(&dest).unwrap();
        assert_eq!(plan.info.format, PackFormat::Plain);
        assert_eq!(plan.info.bundled_count, files.len());
    }

    #[test]
    fn linked_files_leave_overrides_and_land_in_the_manifest() {
        let dir = sample_instance("linked");
        let files = collect_files(&dir, false, false).unwrap();
        let candidates = hash_candidates(&files, ExportFormat::Modrinth).unwrap();
        assert_eq!(candidates.len(), 2); // a.jar and r.zip; not the .disabled one

        let mut links = Links::default();
        links.modrinth.insert(
            "mods/a.jar".into(),
            ModrinthLink { url: "https://cdn.modrinth.com/data/p/versions/v/a.jar".into() },
        );
        let dest = scratch("linked-out").join("l.mrpack");
        write_archive(&dest, ExportFormat::Modrinth, &meta(Loader::Fabric, Some("0.16.9")), &files, &candidates, &links).unwrap();

        let plan = modpack::inspect(&dest).unwrap();
        assert_eq!(plan.info.download_count, 1);
        // 4 files total, 1 linked -> 3 bundled
        assert_eq!(plan.info.bundled_count, 3);

        let mut zip = zip::ZipArchive::new(File::open(&dest).unwrap()).unwrap();
        assert!(zip.by_name("overrides/mods/a.jar").is_err());
        assert!(zip.by_name("overrides/config/c.toml").is_ok());
        let index: serde_json::Value = {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut zip.by_name("modrinth.index.json").unwrap(), &mut s).unwrap();
            serde_json::from_str(&s).unwrap()
        };
        let want_sha512 = hex_sha512(b"jar-a");
        assert_eq!(index["files"][0]["hashes"]["sha512"], want_sha512);
        assert_eq!(index["files"][0]["fileSize"], 5);
        assert_eq!(index["dependencies"]["fabric-loader"], "0.16.9");
    }

    #[test]
    fn curseforge_manifest_lists_each_file_once() {
        let mut links = Links::default();
        links.curseforge.insert("mods/a.jar".into(), (10, 20));
        links.curseforge.insert("mods/a-copy.jar".into(), (10, 20));
        links.curseforge.insert("mods/b.jar".into(), (11, 21));
        let json: serde_json::Value =
            serde_json::from_str(&curseforge_manifest(&meta(Loader::Forge, Some("47.2.0")), &links).unwrap()).unwrap();
        assert_eq!(json["files"].as_array().unwrap().len(), 2);
        assert_eq!(json["minecraft"]["modLoaders"][0]["id"], "forge-47.2.0");
    }

    #[test]
    fn prism_instance_name_cannot_inject_settings() {
        let mut m = meta(Loader::Fabric, Some("0.16.9"));
        m.name = "Evil\nOverrideJavaPath=/bin/sh".into();
        assert_eq!(prism_cfg(&m).lines().count(), 2);
    }

    #[tokio::test]
    async fn a_loader_without_a_version_is_refused_for_manifest_formats() {
        let dir = sample_instance("nover");
        let out = scratch("nover-out").join("x.zip");
        let providers = ProviderRegistry::new(None);
        let err = export(&providers, meta(Loader::Fabric, None), &opts(ExportFormat::Prism), &dir, &out, &|_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loader version"));
        // ...but a plain zip doesn't care.
        let ok = export(&providers, meta(Loader::Fabric, None), &opts(ExportFormat::Plain), &dir, &out, &|_| {}).await;
        assert!(ok.is_ok());
    }

    #[tokio::test]
    async fn an_empty_instance_is_refused() {
        let dir = scratch("empty").join("instance");
        std::fs::create_dir_all(&dir).unwrap();
        let out = scratch("empty-out").join("x.zip");
        let providers = ProviderRegistry::new(None);
        let err = export(&providers, meta(Loader::Minecraft, None), &opts(ExportFormat::Plain), &dir, &out, &|_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("nothing to export"));
    }
}
