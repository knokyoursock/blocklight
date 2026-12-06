//! Bring content over from an existing `.minecraft` folder (the vanilla
//! launcher's, or any launcher that uses one): mods, worlds, shader packs
//! and resource packs, copied into a Blocklight instance.
//!
//! Two steps, like the modpack importer: [`scan`] lists what's there so
//! the user can tick what they want, then [`import`] copies exactly those
//! items. The source folder is only ever *read*; nothing is moved or
//! deleted, so switching launchers can't cost anyone their old setup.
//!
//! The names the user ticks come back from the webview, so `import`
//! never trusts them: each must be a bare file/folder name that appeared
//! in the scan, and the destination is built from the instance's own
//! folder, so nothing can be written outside it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::AppError;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceItem {
    /// File or folder name inside its category folder.
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MinecraftScan {
    /// The folder that was scanned, for display.
    pub root: String,
    pub mods: Vec<SourceItem>,
    pub worlds: Vec<SourceItem>,
    pub shader_packs: Vec<SourceItem>,
    pub resource_packs: Vec<SourceItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    #[serde(default)]
    pub mods: Vec<String>,
    #[serde(default)]
    pub worlds: Vec<String>,
    #[serde(default)]
    pub shader_packs: Vec<String>,
    #[serde(default)]
    pub resource_packs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub mods: usize,
    pub worlds: usize,
    pub shader_packs: usize,
    pub resource_packs: usize,
    pub skipped: Vec<SkippedItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Mods,
    Worlds,
    ShaderPacks,
    ResourcePacks,
}

impl Category {
    /// Folder name, both in `.minecraft` and in a Blocklight instance.
    fn dir(self) -> &'static str {
        match self {
            Category::Mods => "mods",
            Category::Worlds => "saves",
            Category::ShaderPacks => "shaderpacks",
            Category::ResourcePacks => "resourcepacks",
        }
    }
}

/// Where the vanilla launcher keeps its game folder on this system.
pub fn default_minecraft_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        dirs::data_dir().map(|d| d.join(".minecraft"))
    }
    #[cfg(target_os = "macos")]
    {
        dirs::data_dir().map(|d| d.join("minecraft"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        dirs::home_dir().map(|d| d.join(".minecraft"))
    }
}

fn is_junk(name: &str) -> bool {
    name.starts_with('.') || name == "Thumbs.db" || name == "desktop.ini"
}

/// Lists importable content in `root`. Blocking file I/O (it sizes
/// worlds), so call it from `spawn_blocking`.
pub fn scan(root: &Path) -> Result<MinecraftScan, AppError> {
    if !root.is_dir() {
        return Err(AppError::Internal(format!(
            "{} isn't a folder",
            root.display()
        )));
    }
    let any_known = [Category::Mods, Category::Worlds, Category::ShaderPacks, Category::ResourcePacks]
        .iter()
        .any(|c| root.join(c.dir()).is_dir());
    if !any_known {
        return Err(AppError::Internal(format!(
            "{} doesn't look like a Minecraft folder (no mods, saves, shaderpacks or resourcepacks inside)",
            root.display()
        )));
    }

    Ok(MinecraftScan {
        root: root.display().to_string(),
        mods: list_category(root, Category::Mods),
        worlds: list_category(root, Category::Worlds),
        shader_packs: list_category(root, Category::ShaderPacks),
        resource_packs: list_category(root, Category::ResourcePacks),
    })
}

fn list_category(root: &Path, category: Category) -> Vec<SourceItem> {
    let Ok(entries) = std::fs::read_dir(root.join(category.dir())) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_junk(&name) {
            continue;
        }
        // `symlink_metadata`: a link could point anywhere, so links are not listed.
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let size_bytes = match category {
            Category::Mods => {
                if !meta.is_file() || !lower.ends_with(".jar") {
                    continue;
                }
                meta.len()
            }
            Category::Worlds => {
                if !meta.is_dir() || !entry.path().join("level.dat").is_file() {
                    continue;
                }
                dir_size(&entry.path())
            }
            // Packs are `.zip` files or unpacked folders.
            Category::ShaderPacks | Category::ResourcePacks => {
                if meta.is_file() {
                    if !lower.ends_with(".zip") {
                        continue;
                    }
                    meta.len()
                } else if meta.is_dir() {
                    dir_size(&entry.path())
                } else {
                    continue;
                }
            }
        };
        items.push(SourceItem { name, size_bytes });
    }
    items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    items
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}

/// Copies the selected items from `root` into `instance_dir`. Never
/// overwrites: an item that already exists in the instance is skipped and
/// reported. Each item is copied to a temporary name and renamed into
/// place, so a failure can't leave a half-copied world that looks valid.
/// Blocking file I/O. `progress(done, total, name)` is called before each item.
pub fn import(
    root: &Path,
    scan: &MinecraftScan,
    instance_dir: &Path,
    selection: &Selection,
    progress: &dyn Fn(usize, usize, &str),
) -> Result<ImportSummary, AppError> {
    std::fs::create_dir_all(instance_dir)?;
    // Importing a folder into itself (or into a parent/child of itself)
    // would recurse or clobber, so refuse it outright.
    let src = root.canonicalize()?;
    let dst = instance_dir.canonicalize()?;
    if dst.starts_with(&src) || src.starts_with(&dst) {
        return Err(AppError::Internal(
            "that's the instance's own folder (or contains it), so there's nothing to import".into(),
        ));
    }

    let mut jobs: Vec<(Category, String)> = Vec::new();
    let mut summary = ImportSummary::default();
    let mut queue = |category: Category, known: &[SourceItem], wanted: &[String]| {
        let known: HashSet<&str> = known.iter().map(|i| i.name.as_str()).collect();
        let mut seen = HashSet::new();
        for name in wanted {
            if !seen.insert(name.as_str()) {
                continue;
            }
            if !is_bare_name(name) || !known.contains(name.as_str()) {
                summary.skipped.push(SkippedItem {
                    name: name.clone(),
                    reason: "it wasn't in the scanned folder".to_string(),
                });
                continue;
            }
            jobs.push((category, name.clone()));
        }
    };
    queue(Category::Mods, &scan.mods, &selection.mods);
    queue(Category::Worlds, &scan.worlds, &selection.worlds);
    queue(Category::ShaderPacks, &scan.shader_packs, &selection.shader_packs);
    queue(Category::ResourcePacks, &scan.resource_packs, &selection.resource_packs);

    let total = jobs.len();
    for (done, (category, name)) in jobs.into_iter().enumerate() {
        progress(done, total, &name);

        let from = root.join(category.dir()).join(&name);
        let to_dir = instance_dir.join(category.dir());
        let to = to_dir.join(&name);

        if std::fs::symlink_metadata(&to).is_ok() {
            summary.skipped.push(SkippedItem {
                name,
                reason: "it already exists in the instance".to_string(),
            });
            continue;
        }

        match copy_into_place(&from, &to_dir, &name) {
            Ok(()) => match category {
                Category::Mods => summary.mods += 1,
                Category::Worlds => summary.worlds += 1,
                Category::ShaderPacks => summary.shader_packs += 1,
                Category::ResourcePacks => summary.resource_packs += 1,
            },
            Err(err) => summary.skipped.push(SkippedItem {
                name,
                reason: err.to_string(),
            }),
        }
    }
    progress(total, total, "");
    Ok(summary)
}

/// A single path segment: no separators, no `.`/`..`, no drive prefix.
fn is_bare_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
        && !name.contains('\0')
}

fn copy_into_place(from: &Path, to_dir: &Path, name: &str) -> Result<(), AppError> {
    std::fs::create_dir_all(to_dir)?;
    let tmp = to_dir.join(format!("{name}.importing"));
    let final_path = to_dir.join(name);
    let _ = remove_any(&tmp);

    let meta = std::fs::symlink_metadata(from)?;
    let result = if meta.is_dir() {
        copy_tree(from, &tmp)
    } else {
        std::fs::copy(from, &tmp).map(|_| ()).map_err(AppError::from)
    };
    match result {
        Ok(()) => {
            std::fs::rename(&tmp, &final_path)?;
            Ok(())
        }
        Err(e) => {
            let _ = remove_any(&tmp);
            Err(e)
        }
    }
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// Recursive copy that skips symlinks and Minecraft's `session.lock`.
fn copy_tree(src: &Path, dest: &Path) -> Result<(), AppError> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "session.lock" {
            continue;
        }
        let ty = entry.file_type()?;
        let to = dest.join(&name);
        if ty.is_symlink() {
            continue;
        } else if ty.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("blocklight-mcimport-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn put(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn sample_minecraft(tag: &str) -> PathBuf {
        let root = scratch(tag).join(".minecraft");
        put(&root, "mods/a.jar", "aaaa");
        put(&root, "mods/b.JAR", "bb");
        put(&root, "mods/notes.txt", "not a mod");
        put(&root, "mods/.hidden.jar", "x");
        put(&root, "saves/World One/level.dat", "lvl");
        put(&root, "saves/World One/region/r.0.0.mca", "region");
        put(&root, "saves/World One/session.lock", "lock");
        put(&root, "saves/not-a-world/readme.txt", "no level.dat");
        put(&root, "shaderpacks/Cool.zip", "zip");
        put(&root, "shaderpacks/Unpacked/shaders/a.fsh", "glsl");
        put(&root, "resourcepacks/Faithful.zip", "rp");
        put(&root, "resourcepacks/readme.md", "ignored");
        put(&root, "logs/latest.log", "ignored");
        root
    }

    fn names(items: &[SourceItem]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn scan_lists_only_importable_content() {
        let root = sample_minecraft("scan");
        let s = scan(&root).unwrap();
        assert_eq!(names(&s.mods), vec!["a.jar", "b.JAR"]);
        assert_eq!(names(&s.worlds), vec!["World One"]);
        assert_eq!(names(&s.shader_packs), vec!["Cool.zip", "Unpacked"]);
        assert_eq!(names(&s.resource_packs), vec!["Faithful.zip"]);
        assert_eq!(s.mods[0].size_bytes, 4);
        // level.dat + region file + session.lock
        assert_eq!(s.worlds[0].size_bytes, 3 + 6 + 4);
    }

    #[test]
    fn a_folder_that_is_not_minecraft_is_refused() {
        let dir = scratch("notmc");
        put(&dir, "photos/a.png", "x");
        assert!(scan(&dir).is_err());
        assert!(scan(&dir.join("missing")).is_err());
    }

    #[test]
    fn import_copies_exactly_the_selection_and_leaves_the_source_alone() {
        let root = sample_minecraft("import");
        let s = scan(&root).unwrap();
        let instance = scratch("import-inst").join("instance");
        let sel = Selection {
            mods: vec!["a.jar".into()],
            worlds: vec!["World One".into()],
            shader_packs: vec!["Unpacked".into()],
            resource_packs: vec![],
        };
        let calls = std::cell::RefCell::new(Vec::new());
        let summary = import(&root, &s, &instance, &sel, &|d, t, n| calls.borrow_mut().push((d, t, n.to_string()))).unwrap();

        assert_eq!((summary.mods, summary.worlds, summary.shader_packs, summary.resource_packs), (1, 1, 1, 0));
        assert!(summary.skipped.is_empty());
        assert_eq!(std::fs::read_to_string(instance.join("mods/a.jar")).unwrap(), "aaaa");
        assert!(!instance.join("mods/b.JAR").exists());
        assert!(instance.join("saves/World One/region/r.0.0.mca").exists());
        assert!(!instance.join("saves/World One/session.lock").exists());
        assert!(instance.join("shaderpacks/Unpacked/shaders/a.fsh").exists());
        assert!(!instance.join("resourcepacks").exists());
        // no leftovers from the temp-name step
        assert!(!instance.join("mods/a.jar.importing").exists());
        // source untouched
        assert!(root.join("mods/a.jar").exists());
        assert!(root.join("saves/World One/session.lock").exists());
        assert_eq!(calls.borrow().first().unwrap().1, 3);
        assert_eq!(calls.borrow().last().unwrap().0, 3);
    }

    #[test]
    fn existing_items_are_never_overwritten() {
        let root = sample_minecraft("existing");
        let s = scan(&root).unwrap();
        let instance = scratch("existing-inst").join("instance");
        put(&instance, "mods/a.jar", "MINE");
        let sel = Selection { mods: vec!["a.jar".into(), "b.JAR".into()], ..Selection::default() };
        let summary = import(&root, &s, &instance, &sel, &|_, _, _| {}).unwrap();
        assert_eq!(summary.mods, 1);
        assert_eq!(summary.skipped.len(), 1);
        assert_eq!(summary.skipped[0].name, "a.jar");
        assert_eq!(std::fs::read_to_string(instance.join("mods/a.jar")).unwrap(), "MINE");
    }

    #[test]
    fn names_that_were_not_scanned_or_escape_are_refused() {
        let root = sample_minecraft("evil");
        let s = scan(&root).unwrap();
        let instance = scratch("evil-inst").join("instance");
        let sel = Selection {
            mods: vec!["../../escape.jar".into(), "mods/a.jar".into(), "..".into(), "ghost.jar".into(), "C:evil.jar".into()],
            worlds: vec!["not-a-world".into()],
            ..Selection::default()
        };
        let summary = import(&root, &s, &instance, &sel, &|_, _, _| {}).unwrap();
        assert_eq!(summary.mods + summary.worlds, 0);
        assert_eq!(summary.skipped.len(), 6);
        assert!(!instance.join("mods").exists());
        assert!(!instance.parent().unwrap().join("escape.jar").exists());
    }

    #[test]
    fn importing_into_the_source_itself_is_refused() {
        let root = sample_minecraft("self");
        let s = scan(&root).unwrap();
        let sel = Selection { mods: vec!["a.jar".into()], ..Selection::default() };
        assert!(import(&root, &s, &root, &sel, &|_, _, _| {}).is_err());
        assert!(import(&root, &s, &root.join("nested-instance"), &sel, &|_, _, _| {}).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_neither_listed_nor_followed() {
        let root = sample_minecraft("symlink");
        let outside = scratch("symlink-outside");
        put(&outside, "secret.jar", "secret");
        std::os::unix::fs::symlink(outside.join("secret.jar"), root.join("mods/link.jar")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("saves/World One/linkdir")).unwrap();

        let s = scan(&root).unwrap();
        assert!(!names(&s.mods).contains(&"link.jar"));

        let instance = scratch("symlink-inst").join("instance");
        let sel = Selection { worlds: vec!["World One".into()], ..Selection::default() };
        import(&root, &s, &instance, &sel, &|_, _, _| {}).unwrap();
        assert!(!instance.join("saves/World One/linkdir").exists());
    }
}
