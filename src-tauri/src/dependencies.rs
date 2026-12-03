use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use crate::compatibility;
use crate::error::AppError;
use crate::models::{Dependency, DependencyCheck, DependencyKind, Instance};
use crate::performance;
use crate::providers::ProviderRegistry;

/// What's physically in an instance's `mods/` folder, read once per
/// dependency check. This is what lets a dependency count as installed
/// even when Blocklight didn't install it (a hand-added Iris jar, a mod
/// from a different launcher): `Instance::installed` only knows about
/// files Blocklight itself downloaded.
#[derive(Default)]
struct InstalledScan {
    /// Normalized mod ids declared inside the jars' metadata files.
    mod_ids: HashSet<String>,
    /// File names of every `.jar`, for jars whose metadata we couldn't read.
    file_names: Vec<String>,
}

impl InstalledScan {
    fn new(instance: &Instance) -> Self {
        let mut scan = InstalledScan::default();
        let Ok(entries) = fs::read_dir(Path::new(&instance.instance_dir).join("mods")) else {
            return scan;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.to_ascii_lowercase().ends_with(".jar") {
                continue;
            }
            for id in read_mod_ids(&entry.path()) {
                scan.mod_ids.insert(normalize_id(&id));
            }
            scan.file_names.push(name);
        }
        scan
    }

    /// True if a jar declares this project's slug as a mod id (or
    /// provides it), or a jar's file name is clearly that mod's.
    fn contains(&self, slug: &str) -> bool {
        if slug.is_empty() {
            return false;
        }
        self.mod_ids.contains(&normalize_id(slug))
            || self
                .file_names
                .iter()
                .any(|n| performance::file_name_matches(n, slug))
    }
}

/// Mod ids are compared ignoring case and `-`/`_` (a project slug of
/// `cloth-config` and a mod id of `cloth_config` are the same mod).
fn normalize_id(id: &str) -> String {
    id.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// The mod ids a jar declares, from the metadata file each loader
/// requires. Only a mod's *own* ids: Forge-style `[[dependencies...]]`
/// tables also contain `modId` keys, but those name other mods and must
/// not count as installed.
fn read_mod_ids(path: &Path) -> Vec<String> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    let mut ids = Vec::new();

    if let Some(text) = read_entry(&mut zip, "fabric.mod.json") {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            push_str(&mut ids, &json["id"]);
            if let Some(provides) = json["provides"].as_array() {
                provides.iter().for_each(|p| push_str(&mut ids, p));
            }
        }
    }
    if let Some(text) = read_entry(&mut zip, "quilt.mod.json") {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            let loader = &json["quilt_loader"];
            push_str(&mut ids, &loader["id"]);
            if let Some(provides) = loader["provides"].as_array() {
                for p in provides {
                    push_str(&mut ids, if p.is_object() { &p["id"] } else { p });
                }
            }
        }
    }
    for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Some(text) = read_entry(&mut zip, name) {
            ids.extend(toml_mod_ids(&text));
        }
    }
    ids
}

fn push_str(out: &mut Vec<String>, value: &serde_json::Value) {
    if let Some(s) = value.as_str() {
        out.push(s.to_string());
    }
}

/// `modId = "..."` lines inside `[[mods]]` tables only.
fn toml_mod_ids(text: &str) -> Vec<String> {
    let mut in_mods = false;
    let mut ids = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_mods = line.starts_with("[[mods]]");
        } else if in_mods && line.starts_with("modId") {
            let Some((_, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
                if let Some(end) = value[1..].find(quote) {
                    ids.push(value[1..1 + end].to_string());
                }
            }
        }
    }
    ids
}

fn read_entry(zip: &mut zip::ZipArchive<fs::File>, name: &str) -> Option<String> {
    let mut entry = zip.by_name(name).ok()?;
    if entry.size() > 2 * 1024 * 1024 {
        return None;
    }
    let mut text = String::new();
    entry.read_to_string(&mut text).ok()?;
    Some(text)
}

/// Resolves every required/optional dependency of a version into a full
/// `DependencyCheck`: what project it is, which version would be
/// installed, whether it's already present, and whether it's compatible.
/// Incompatible/embedded dependencies are skipped -- "incompatible" is a
/// conflict warning rather than something to install, and "embedded"
/// dependencies already ship inside the main file.
pub async fn resolve_all(
    registry: &ProviderRegistry,
    instance: &Instance,
    dependencies: &[Dependency],
) -> Vec<DependencyCheck> {
    let mut out = Vec::new();

    // One scan of the mods folder serves every dependency. It's blocking
    // file I/O, so keep it off the async workers; if it fails, fall back
    // to Blocklight's own install records only.
    let scan_instance = instance.clone();
    let scan = tokio::task::spawn_blocking(move || InstalledScan::new(&scan_instance))
        .await
        .unwrap_or_default();

    for dep in dependencies {
        if matches!(dep.kind, DependencyKind::Incompatible | DependencyKind::Embedded) {
            continue;
        }
        if dep.project_id.is_empty() {
            continue;
        }

        out.push(resolve_one(registry, instance, dep, &scan).await);
    }

    out
}

async fn resolve_one(
    registry: &ProviderRegistry,
    instance: &Instance,
    dep: &Dependency,
    scan: &InstalledScan,
) -> DependencyCheck {
    // A dependency belongs to the same platform as the version that
    // declared it; the caller passes dependencies already scoped to one
    // provider, so we try both providers is unnecessary -- the registry
    // call below is keyed by whichever platform originally supplied
    // `dep`. We infer that from context by trying Modrinth first only
    // when the id looks like a Modrinth base62 id, else CurseForge. In
    // practice `resolve_all` is always called once per provider per
    // install, so platform is threaded in by the caller via `dep` itself
    // being platform-homogeneous.
    let platform = infer_platform(&dep.project_id);
    let provider = registry.for_platform(platform);

    let recorded = instance
        .installed
        .iter()
        .any(|i| i.project_id == dep.project_id);

    let project = match provider.get_project(&dep.project_id).await {
        Ok(p) => p,
        Err(_) => {
            return DependencyCheck {
                dependency: dep.clone(),
                resolved_project: None,
                resolved_version: None,
                already_installed: recorded,
                compatible: false,
            }
        }
    };

    // Installed by Blocklight, or found in the mods folder by its mod id
    // or file name (needs the project's slug, hence checked here).
    let already_installed = recorded || scan.contains(&project.slug);

    let versions = provider.list_versions(&project).await.unwrap_or_default();
    let compat = compatibility::evaluate(instance, project.content_type, &versions);

    DependencyCheck {
        dependency: dep.clone(),
        resolved_project: Some(project),
        resolved_version: compat.selected_version.clone(),
        already_installed,
        compatible: compat.compatible,
    }
}

/// Modrinth ids are base62 and always exactly 8 characters; CurseForge ids
/// are purely numeric. This is enough to disambiguate without threading an
/// explicit platform through every dependency record.
fn infer_platform(id: &str) -> crate::models::Platform {
    if id.chars().all(|c| c.is_ascii_digit()) {
        crate::models::Platform::CurseForge
    } else {
        crate::models::Platform::Modrinth
    }
}

pub fn all_compatible(checks: &[DependencyCheck]) -> Result<(), AppError> {
    if checks.iter().any(|c| !c.already_installed && !c.compatible) {
        return Err(AppError::NoCompatibleVersion);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_ids_come_only_from_the_mods_table() {
        let toml = r#"
modLoader="javafml"
[[mods]]
modId = "iris" # the mod itself
version="1.8.0"
[[mods]]
modId='iris_extra'
[[dependencies.iris]]
modId="sodium"
type="required"
[[dependencies.iris]]
    modId="neoforge"
"#;
        assert_eq!(toml_mod_ids(toml), vec!["iris", "iris_extra"]);
    }

    #[test]
    fn scan_matches_slugs_loosely_but_not_by_substring() {
        let mut scan = InstalledScan::default();
        scan.mod_ids.insert(normalize_id("cloth_config"));
        scan.mod_ids.insert(normalize_id("iris"));
        scan.file_names.push("sodium-fabric-0.6.0+mc1.21.1.jar".into());
        scan.file_names.push("sodium-extra-0.6.jar".into());

        assert!(scan.contains("cloth-config"));
        assert!(scan.contains("Iris"));
        assert!(scan.contains("sodium"));
        assert!(!scan.contains("extra"));
        assert!(!scan.contains("ir"));
        assert!(!scan.contains(""));
    }
}
