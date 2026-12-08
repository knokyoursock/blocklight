use std::collections::HashMap;

use async_trait::async_trait;
use serde::Deserialize;

use crate::error::AppError;
use crate::models::{
    ContentType, Dependency, DependencyKind, FileHashes, Platform, Project, ProjectFile,
    ProjectVersion, ReleaseChannel,
};

use super::ContentProvider;

const API_BASE: &str = "https://api.modrinth.com/v2";

/// Modrinth requires "a uniquely-identifying User-Agent header with all
/// API requests" and blocks generic ones. This identifies Blocklight and
/// a contact point, per their API guidelines.
const USER_AGENT: &str = "CraftGamer9651/blocklight/0.1.0 (https://craftgamer9651.github.io/)";

pub struct ModrinthProvider {
    client: reqwest::Client,
}

impl ModrinthProvider {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .expect("failed to build reqwest client");
        ModrinthProvider { client }
    }

    fn project_url(slug_or_id: &str) -> String {
        format!("{API_BASE}/project/{slug_or_id}")
    }
}

impl Default for ModrinthProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ContentProvider for ModrinthProvider {
    fn platform(&self) -> Platform {
        Platform::Modrinth
    }

    async fn get_project(&self, project_ref: &str) -> Result<Project, AppError> {
        let resp = self
            .client
            .get(Self::project_url(project_ref))
            .send()
            .await?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(AppError::ProjectUnavailable);
        }
        let resp = resp.error_for_status().map_err(AppError::from)?;
        let raw: RawProject = resp.json().await?;

        let author = self.resolve_author(&raw.id).await.unwrap_or_default();

        Ok(raw.into_project(author))
    }

    async fn list_versions(&self, project: &Project) -> Result<Vec<ProjectVersion>, AppError> {
        let url = format!("{API_BASE}/project/{}/version", project.id);
        let resp = self.client.get(url).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(AppError::ProjectUnavailable);
        }
        let resp = resp.error_for_status().map_err(AppError::from)?;
        let raw: Vec<RawVersion> = resp.json().await?;
        Ok(raw.into_iter().map(RawVersion::into_version).collect())
    }

    async fn get_version(
        &self,
        _project: &Project,
        version_ref: &str,
    ) -> Result<ProjectVersion, AppError> {
        let url = format!("{API_BASE}/version/{version_ref}");
        let resp = self.client.get(url).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(AppError::ProjectUnavailable);
        }
        let resp = resp.error_for_status().map_err(AppError::from)?;
        let raw: RawVersion = resp.json().await?;
        Ok(raw.into_version())
    }

    async fn search(&self, query: &str, limit: u32) -> Result<Vec<Project>, AppError> {
        let url = format!("{API_BASE}/search");
        let resp = self
            .client
            .get(url)
            .query(&[
                ("query", query.to_string()),
                ("limit", limit.min(50).to_string()),
            ])
            .send()
            .await?
            .error_for_status()
            .map_err(AppError::from)?;

        let raw: RawSearchResponse = resp.json().await?;
        Ok(raw.hits.into_iter().map(RawSearchHit::into_project).collect())
    }
}

impl ModrinthProvider {
    /// Modrinth-specific "top downloaded" browse list for one content
    /// type -- not part of `ContentProvider` since it's not a capability
    /// CurseForge exposes the same way and isn't needed generically
    /// elsewhere. Empty query + a `project_type` facet + sorting by
    /// downloads is Modrinth's documented way to get a popularity-ranked
    /// list without a search term.
    pub async fn list_trending(&self, content_type: ContentType, limit: u32) -> Result<Vec<Project>, AppError> {
        let project_type = match content_type {
            ContentType::Mod => "mod",
            ContentType::ResourcePack => "resourcepack",
            ContentType::ShaderPack => "shader",
            ContentType::Modpack => "modpack",
        };
        // Modrinth's `facets` param is a JSON array of arrays of
        // "key:value" strings (inner arrays are OR'd, outer AND'd); a
        // single filter is just one outer entry with one inner entry.
        let facets = format!(r#"[["project_type:{project_type}"]]"#);

        let url = format!("{API_BASE}/search");
        let resp = self
            .client
            .get(url)
            .query(&[
                ("query", String::new()),
                ("facets", facets),
                ("index", "downloads".to_string()),
                ("limit", limit.min(50).to_string()),
            ])
            .send()
            .await?
            .error_for_status()
            .map_err(AppError::from)?;

        let raw: RawSearchResponse = resp.json().await?;
        Ok(raw.hits.into_iter().map(RawSearchHit::into_project).collect())
    }

    /// Search narrowed for a dedicated server: one kind of project, the
    /// server's loader(s), its Minecraft version, and (for mods) only
    /// projects that work on a server. Modrinth's `facets` param is a
    /// JSON array of arrays of "key:value" strings: inner arrays are
    /// OR'd, outer ones AND'd. Loaders are filed under `categories`.
    /// An empty query sorts by downloads (a "top" list); otherwise by
    /// relevance.
    pub async fn search_filtered(
        &self,
        query: &str,
        project_types: &[&str],
        loader_categories: &[&str],
        game_version: Option<&str>,
        server_side_only: bool,
        limit: u32,
    ) -> Result<Vec<Project>, AppError> {
        let mut facets: Vec<Vec<String>> = Vec::new();
        facets.push(project_types.iter().map(|t| format!("project_type:{t}")).collect());
        if !loader_categories.is_empty() {
            facets.push(loader_categories.iter().map(|c| format!("categories:{c}")).collect());
        }
        if let Some(v) = game_version {
            facets.push(vec![format!("versions:{v}")]);
        }
        if server_side_only {
            facets.push(vec!["server_side:required".to_string(), "server_side:optional".to_string()]);
        }
        let facets_json = serde_json::to_string(&facets).map_err(|e| AppError::Internal(e.to_string()))?;

        let index = if query.trim().is_empty() { "downloads" } else { "relevance" };
        let resp = self
            .client
            .get(format!("{API_BASE}/search"))
            .query(&[
                ("query", query.trim().to_string()),
                ("facets", facets_json),
                ("index", index.to_string()),
                ("limit", limit.min(50).to_string()),
            ])
            .send()
            .await?
            .error_for_status()
            .map_err(AppError::from)?;

        let raw: RawSearchResponse = resp.json().await?;
        Ok(raw.hits.into_iter().map(RawSearchHit::into_project).collect())
    }

    /// The project endpoint only returns a team id, not an author name, so
    /// resolve the team owner's username with one extra request. Best
    /// effort: a failure here shouldn't fail the whole lookup.
    async fn resolve_author(&self, project_id: &str) -> Option<String> {
        let url = format!("{API_BASE}/project/{project_id}/members");
        let resp = self.client.get(url).send().await.ok()?;
        let members: Vec<RawMember> = resp.json().await.ok()?;
        members
            .iter()
            .find(|m| m.role.eq_ignore_ascii_case("owner"))
            .or_else(|| members.first())
            .map(|m| m.user.username.clone())
    }
}

fn map_project_type(raw: &str) -> ContentType {
    match raw {
        "mod" | "plugin" => ContentType::Mod,
        "resourcepack" | "datapack" => ContentType::ResourcePack,
        "shader" => ContentType::ShaderPack,
        "modpack" => ContentType::Modpack,
        _ => ContentType::Mod,
    }
}

fn map_dependency_kind(raw: &str) -> DependencyKind {
    match raw {
        "required" => DependencyKind::Required,
        "optional" => DependencyKind::Optional,
        "incompatible" => DependencyKind::Incompatible,
        "embedded" => DependencyKind::Embedded,
        _ => DependencyKind::Optional,
    }
}

#[derive(Debug, Deserialize)]
struct RawProject {
    id: String,
    slug: String,
    title: String,
    description: String,
    icon_url: Option<String>,
    project_type: String,
}

impl RawProject {
    fn into_project(self, author: String) -> Project {
        Project {
            platform: Platform::Modrinth,
            id: self.id.clone(),
            slug: self.slug.clone(),
            name: self.title,
            author,
            summary: self.description,
            icon_url: self.icon_url,
            content_type: map_project_type(&self.project_type),
            project_url: format!(
                "https://modrinth.com/{}/{}",
                project_type_path(&self.project_type),
                self.slug
            ),
        }
    }
}

fn project_type_path(raw: &str) -> &str {
    match raw {
        "mod" => "mod",
        "resourcepack" => "resourcepack",
        "shader" => "shader",
        "modpack" => "modpack",
        "plugin" => "plugin",
        other => other,
    }
}

#[derive(Debug, Deserialize)]
struct RawMember {
    role: String,
    user: RawUser,
}

#[derive(Debug, Deserialize)]
struct RawUser {
    username: String,
}

#[derive(Debug, Deserialize)]
struct RawVersion {
    id: String,
    project_id: String,
    version_number: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    dependencies: Vec<RawDependency>,
    files: Vec<RawFile>,
    date_published: String,
    /// "release", "beta" or "alpha".
    #[serde(default)]
    version_type: Option<String>,
}

impl RawVersion {
    fn into_version(self) -> ProjectVersion {
        ProjectVersion {
            id: self.id,
            project_id: self.project_id,
            version_number: self.version_number,
            game_versions: self.game_versions,
            loaders: self.loaders,
            dependencies: self.dependencies.into_iter().map(RawDependency::into_dependency).collect(),
            files: self.files.into_iter().map(RawFile::into_file).collect(),
            date_published: self.date_published,
            release_type: self
                .version_type
                .as_deref()
                .map(ReleaseChannel::from_modrinth)
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawDependency {
    version_id: Option<String>,
    project_id: Option<String>,
    dependency_type: String,
}

impl RawDependency {
    fn into_dependency(self) -> Dependency {
        Dependency {
            project_id: self.project_id.unwrap_or_default(),
            version_id: self.version_id,
            project_name: None,
            kind: map_dependency_kind(&self.dependency_type),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawFile {
    hashes: RawHashes,
    url: String,
    filename: String,
    primary: bool,
    size: u64,
}

impl RawFile {
    fn into_file(self) -> ProjectFile {
        ProjectFile {
            filename: self.filename,
            download_url: self.url,
            size_bytes: self.size,
            hashes: FileHashes {
                sha1: self.hashes.sha1,
                sha512: self.hashes.sha512,
            },
            primary: self.primary,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawHashes {
    sha1: Option<String>,
    sha512: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSearchResponse {
    hits: Vec<RawSearchHit>,
}

#[derive(Debug, Deserialize)]
struct RawSearchHit {
    project_id: String,
    slug: String,
    title: String,
    author: String,
    description: String,
    icon_url: Option<String>,
    project_type: String,
}

impl RawSearchHit {
    fn into_project(self) -> Project {
        Project {
            platform: Platform::Modrinth,
            id: self.project_id,
            slug: self.slug.clone(),
            name: self.title,
            author: self.author,
            summary: self.description,
            icon_url: self.icon_url,
            content_type: map_project_type(&self.project_type),
            project_url: format!(
                "https://modrinth.com/{}/{}",
                project_type_path(&self.project_type),
                self.slug
            ),
        }
    }
}

impl ModrinthProvider {
    /// Identifies files by SHA-512 (`POST /v2/version_files`). Returns a
    /// map from hash to the file's download URL for every hash Modrinth
    /// recognises; unknown hashes are simply absent. Used to export an
    /// instance as a `.mrpack` that links mods instead of bundling them.
    pub async fn files_by_sha512(&self, hashes: &[String]) -> Result<HashMap<String, String>, AppError> {
        let resp = self
            .client
            .post(format!("{API_BASE}/version_files"))
            .json(&serde_json::json!({ "hashes": hashes, "algorithm": "sha512" }))
            .send()
            .await?
            .error_for_status()
            .map_err(AppError::from)?;
        let parsed: HashMap<String, RawHashedVersion> = resp.json().await?;

        let mut out = HashMap::new();
        for (hash, version) in parsed {
            // A version can have several files; take the one that has this hash.
            if let Some(file) = version
                .files
                .into_iter()
                .find(|f| f.hashes.sha512.as_deref().map_or(false, |h| h.eq_ignore_ascii_case(&hash)))
            {
                out.insert(hash, file.url);
            }
        }
        Ok(out)
    }
}

// Lean structs, like the CurseForge pack lookups: only what an export needs.
#[derive(Debug, Deserialize)]
struct RawHashedVersion {
    #[serde(default)]
    files: Vec<RawHashedFile>,
}

#[derive(Debug, Deserialize)]
struct RawHashedFile {
    url: String,
    #[serde(default)]
    hashes: RawHashedHashes,
}

#[derive(Debug, Default, Deserialize)]
struct RawHashedHashes {
    sha512: Option<String>,
}

#[cfg(test)]
mod hash_lookup_tests {
    use super::*;

    #[test]
    fn version_files_response_parses() {
        let json = r#"{"abc123": {"id":"v1","project_id":"p1","files":[
            {"url":"https://cdn.modrinth.com/data/p1/versions/v1/other.jar","hashes":{"sha1":"x","sha512":"zzz"}},
            {"url":"https://cdn.modrinth.com/data/p1/versions/v1/a.jar","hashes":{"sha1":"y","sha512":"ABC123"},"primary":true}
        ],"extra":"ignored"}}"#;
        let parsed: HashMap<String, RawHashedVersion> = serde_json::from_str(json).unwrap();
        let v = parsed.into_iter().next().unwrap();
        let hit = v.1.files.into_iter().find(|f| f.hashes.sha512.as_deref().map_or(false, |h| h.eq_ignore_ascii_case(&v.0)));
        assert!(hit.unwrap().url.ends_with("/a.jar"));
    }
}
