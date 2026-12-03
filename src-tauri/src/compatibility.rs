use std::collections::BTreeSet;

use crate::models::{
    CompatibilityResult, ContentType, Instance, ProjectVersion, ReleaseChannel, VersionSummary,
};

/// Steps 6-7 of the spec's URL Resolution flow: compare available files
/// against the current instance and pick the most appropriate one.
/// Never falls back to an incompatible version -- if nothing matches,
/// `compatible` is false and the caller must not install anything.
///
/// Stable releases are preferred: the newest compatible *release* wins
/// even when a newer beta or alpha exists, and a beta/alpha is only
/// chosen when no compatible release does (the reason text says so).
///
/// Resource packs and shader packs aren't tied to Fabric/NeoForge/etc.
/// -- providers tag them "minecraft", "iris", "optifine" or nothing at
/// all -- so only the Minecraft version is checked for them. (Whether a
/// shader mod such as Iris is installed is a separate question, answered
/// by `dependencies`.)
pub fn evaluate(
    instance: &Instance,
    content_type: ContentType,
    versions: &[ProjectVersion],
) -> CompatibilityResult {
    let loader_matters = matches!(content_type, ContentType::Mod | ContentType::Modpack);
    let mut candidates: Vec<&ProjectVersion> = versions
        .iter()
        .filter(|v| {
            v.supports_game_version(&instance.minecraft_version)
                && (!loader_matters || v.supports_loader(instance.loader))
        })
        .collect();

    // Best first: release before beta before alpha, then newest first.
    // Sorted explicitly (rather than trusting provider ordering) so
    // neither a provider reordering nor a newer prerelease can change
    // which version is picked.
    candidates.sort_by(|a, b| {
        a.release_type
            .cmp(&b.release_type)
            .then_with(|| b.date_published.cmp(&a.date_published))
    });

    if let Some(best) = candidates.first() {
        let mut reason = if loader_matters {
            format!(
                "Matches your instance: Minecraft {} on {}.",
                instance.minecraft_version,
                instance.loader.label()
            )
        } else {
            format!("Matches your instance: Minecraft {}.", instance.minecraft_version)
        };
        if best.release_type != ReleaseChannel::Release {
            reason.push_str(&format!(
                " No stable release is available for it, so this is the newest {} version.",
                best.release_type.label()
            ));
        }
        return CompatibilityResult {
            compatible: true,
            selected_version: Some((*best).clone()),
            reason,
            available_alternatives: Vec::new(),
        };
    }

    // Build a de-duplicated summary of what *is* available, so the "no
    // compatible version" state can show real alternatives instead of a
    // dead end.
    let mut seen = BTreeSet::new();
    let mut alternatives = Vec::new();
    for v in versions {
        for gv in &v.game_versions {
            let loaders: Vec<&String> = if v.loaders.is_empty() {
                vec![]
            } else {
                v.loaders.iter().collect()
            };
            if loaders.is_empty() {
                let key = (gv.clone(), "minecraft".to_string());
                if seen.insert(key.clone()) {
                    alternatives.push(VersionSummary {
                        minecraft_version: gv.clone(),
                        loader: "Minecraft".to_string(),
                    });
                }
            } else {
                for loader in loaders {
                    let key = (gv.clone(), loader.to_ascii_lowercase());
                    if seen.insert(key) {
                        alternatives.push(VersionSummary {
                            minecraft_version: gv.clone(),
                            loader: capitalize(loader),
                        });
                    }
                }
            }
        }
    }
    // Cap it: this is a summary for a small "Available:" list, not a full
    // version table.
    alternatives.truncate(6);

    CompatibilityResult {
        compatible: false,
        selected_version: None,
        reason: if loader_matters {
            format!(
                "This project does not currently provide a version compatible with Minecraft {} on {}.",
                instance.minecraft_version,
                instance.loader.label()
            )
        } else {
            format!(
                "This project does not currently provide a version for Minecraft {}.",
                instance.minecraft_version
            )
        },
        available_alternatives: alternatives,
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FileHashes, Loader, Platform, ProjectFile, ReleaseChannel};

    fn instance() -> Instance {
        Instance {
            id: "inst-1".into(),
            name: "Modded Survival".into(),
            minecraft_version: "1.21.1".into(),
            loader: Loader::Fabric,
            loader_version: None,
            java_major_version: Some(21),
            instance_dir: "/tmp/inst-1".into(),
            memory_mb: None,
            jvm_args: None,
            installed: vec![],
        }
    }

    fn version(id: &str, mc: &str, loader: &str, date: &str) -> ProjectVersion {
        ProjectVersion {
            id: id.into(),
            project_id: "proj".into(),
            version_number: format!("v-{id}"),
            game_versions: vec![mc.into()],
            loaders: vec![loader.into()],
            dependencies: vec![],
            files: vec![ProjectFile {
                filename: "file.jar".into(),
                download_url: "https://example.invalid/file.jar".into(),
                size_bytes: 1,
                hashes: FileHashes {
                    sha1: None,
                    sha512: None,
                },
                primary: true,
            }],
            date_published: date.into(),
            release_type: ReleaseChannel::Release,
        }
    }

    fn typed(mut v: ProjectVersion, channel: ReleaseChannel) -> ProjectVersion {
        v.release_type = channel;
        v
    }

    #[test]
    fn picks_matching_version_over_others() {
        let versions = vec![
            version("v1", "1.20.1", "forge", "2024-01-01T00:00:00Z"),
            version("v2", "1.21.1", "fabric", "2024-06-01T00:00:00Z"),
            version("v3", "1.21.1", "neoforge", "2024-05-01T00:00:00Z"),
        ];
        let result = evaluate(&instance(), ContentType::Mod, &versions);
        assert!(result.compatible);
        assert_eq!(result.selected_version.unwrap().id, "v2");
    }

    #[test]
    fn reports_incompatible_with_alternatives() {
        let versions = vec![
            version("v1", "1.20.1", "forge", "2024-01-01T00:00:00Z"),
            version("v3", "1.21.1", "neoforge", "2024-05-01T00:00:00Z"),
        ];
        let result = evaluate(&instance(), ContentType::Mod, &versions);
        assert!(!result.compatible);
        assert!(result.selected_version.is_none());
        assert_eq!(result.available_alternatives.len(), 2);
    }

    #[test]
    fn prefers_release_over_newer_beta_and_alpha() {
        let versions = vec![
            typed(version("alpha", "1.21.1", "fabric", "2024-09-01T00:00:00Z"), ReleaseChannel::Alpha),
            typed(version("beta", "1.21.1", "fabric", "2024-08-01T00:00:00Z"), ReleaseChannel::Beta),
            version("old-release", "1.21.1", "fabric", "2024-02-01T00:00:00Z"),
            version("new-release", "1.21.1", "fabric", "2024-03-01T00:00:00Z"),
        ];
        let result = evaluate(&instance(), ContentType::Mod, &versions);
        assert_eq!(result.selected_version.unwrap().id, "new-release");
        assert!(!result.reason.contains("No stable release"));
    }

    #[test]
    fn falls_back_to_newest_beta_when_no_release_exists() {
        let versions = vec![
            typed(version("alpha", "1.21.1", "fabric", "2024-09-01T00:00:00Z"), ReleaseChannel::Alpha),
            typed(version("beta1", "1.21.1", "fabric", "2024-07-01T00:00:00Z"), ReleaseChannel::Beta),
            typed(version("beta2", "1.21.1", "fabric", "2024-08-01T00:00:00Z"), ReleaseChannel::Beta),
            // A release for a different Minecraft version doesn't count.
            version("wrong-mc", "1.20.1", "fabric", "2024-10-01T00:00:00Z"),
        ];
        let result = evaluate(&instance(), ContentType::Mod, &versions);
        assert_eq!(result.selected_version.unwrap().id, "beta2");
        assert!(result.reason.contains("newest beta"));
    }

    #[test]
    fn shader_packs_ignore_the_mod_loader_but_mods_do_not() {
        let shader = version("s1", "1.21.1", "iris", "2024-06-01T00:00:00Z");
        let mut neo = instance();
        neo.loader = Loader::NeoForge;

        let as_shader = evaluate(&neo, ContentType::ShaderPack, &[shader.clone()]);
        assert!(as_shader.compatible);
        assert!(!as_shader.reason.contains("NeoForge"));

        // A version with no loader tags at all (common on CurseForge).
        let mut untagged = version("s2", "1.21.1", "x", "2024-06-01T00:00:00Z");
        untagged.loaders.clear();
        assert!(evaluate(&neo, ContentType::ResourcePack, &[untagged]).compatible);

        // Same data as a mod must still be rejected, and the Minecraft
        // version is still enforced for packs.
        assert!(!evaluate(&neo, ContentType::Mod, &[shader.clone()]).compatible);
        let mut other_mc = neo.clone();
        other_mc.minecraft_version = "1.20.1".into();
        assert!(!evaluate(&other_mc, ContentType::ShaderPack, &[shader]).compatible);
    }

    #[test]
    fn ignores_platform_unused_field() {
        // Platform isn't consulted by the matcher; this just documents that
        // compatibility is loader/version based, independent of provider.
        let _ = Platform::Modrinth;
    }
}
