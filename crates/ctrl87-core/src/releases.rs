//! Listing and downloading Ctrl87 firmware releases from GitHub Releases.
//!
//! Every downloaded firmware image is verified with [`abin::parse`] and [`flashmap::check_fits`] against
//! [`BANK_A_IMAGE`], and against its SHA-256 checksum when GitHub's asset `digest` field or a `.sha256` /
//! `SHA256SUMS` sidecar is present.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::abin;
use crate::flashmap::{self, BANK_A_IMAGE};
use crate::stage::sha256_hex;
use crate::{Error, Result};

/// Default GitHub repository hosting Ctrl87 firmware releases.
pub const DEFAULT_REPO: &str = "jacerle/Ctrl87";
const DEFAULT_API_BASE: &str = "https://api.github.com";
const USER_AGENT: &str = concat!("ctrl87-companion/", env!("CARGO_PKG_VERSION"));
/// Maximum firmware download size (1 MiB — larger than any bank-A image).
const IMAGE_DOWNLOAD_LIMIT: u64 = 1 << 20;
/// Maximum checksum sidecar download size (64 KiB).
const CHECKSUM_DOWNLOAD_LIMIT: u64 = 64 << 10;
/// Maximum JSON response size for the releases list (4 MiB).
const API_DOWNLOAD_LIMIT: u64 = 4 << 20;

/// One downloadable file attached to a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    /// File name as published on the release (e.g. `ctrl87-rmk-abin.bin`).
    pub name: String,
    /// File size in bytes.
    pub size: u64,
    /// Public download URL (`browser_download_url`).
    pub download_url: String,
    /// GitHub REST API asset URL (`url`), used with `Accept: application/octet-stream` when authenticated.
    pub api_url: Option<String>,
}

/// A Ctrl87 firmware release discovered from a [`ReleaseSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Git tag (e.g. `v0.14`).
    pub tag: String,
    /// Human-readable release title (falls back to `tag` if blank).
    pub name: String,
    /// Whether this release is marked as a pre-release.
    pub prerelease: bool,
    /// ISO-8601 publication timestamp, if available.
    pub published_at: Option<String>,
    /// Web page URL for the release.
    pub html_url: String,
    /// Release notes / changelog markdown.
    pub notes: String,
    /// The Ctrl87 ABIN firmware `.bin` asset for bank A.
    pub asset: ReleaseAsset,
    /// Optional SHA-256 hex digest from GitHub's native asset `digest` field.
    pub sha256_digest: Option<String>,
    /// Optional `.sha256` or `SHA256SUMS` sidecar asset attached to the same release.
    pub sha256_asset: Option<ReleaseAsset>,
}

/// Source of Ctrl87 firmware releases (GitHub in production, in-memory stub in tests).
pub trait ReleaseSource {
    /// Lists available firmware releases, newest first.
    fn list(&self) -> Result<Vec<Release>>;

    /// Downloads and validates the ABIN firmware image for `release`.
    fn download(&self, release: &Release) -> Result<Vec<u8>>;
}

/// Selects a release from `releases`: `"latest"` picks the newest non-prerelease (or the newest release if all are
/// prereleases); any other string matches by exact `tag`.
pub fn find_release<'a>(releases: &'a [Release], selector: &str) -> Result<&'a Release> {
    if releases.is_empty() {
        return Err(Error::Release("no firmware releases found".into()));
    }
    if selector.eq_ignore_ascii_case("latest") {
        let best = releases.iter().find(|r| !r.prerelease).or_else(|| releases.first());
        return best.ok_or_else(|| Error::Release("no firmware releases found".into()));
    }
    releases
        .iter()
        .find(|r| r.tag == selector)
        .ok_or_else(|| Error::Release(format!("release tag {selector:?} not found")))
}

/// Local cache of downloaded release firmware images (`<dir>/<tag>/<asset_name>`).
#[derive(Debug, Clone)]
pub struct ReleaseCache {
    dir: PathBuf,
}

impl ReleaseCache {
    /// A cache rooted at `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Default per-user cache directory (`$XDG_DATA_HOME/ctrl87-companion/releases` or
    /// `~/.local/share/ctrl87-companion/releases`).
    #[must_use]
    pub fn default_location() -> Option<Self> {
        let env = |key| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let base = env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .or_else(|| env("LOCALAPPDATA"))?;
        Some(Self::new(base.join("ctrl87-companion").join("releases")))
    }

    fn path_for(&self, release: &Release) -> PathBuf {
        let safe_tag = sanitize_component(&release.tag);
        let safe_name = sanitize_component(&release.asset.name);
        self.dir.join(safe_tag).join(safe_name)
    }

    /// Returns cached bytes for `release` if present, valid ABIN for bank A, and matching `expected_sha256` (if any).
    #[must_use]
    pub fn load(&self, release: &Release, expected_sha256: Option<&str>) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.path_for(release)).ok()?;
        validate_firmware(&bytes, expected_sha256).ok()?;
        Some(bytes)
    }

    /// Stores validated firmware bytes for `release`.
    pub fn store(&self, release: &Release, bytes: &[u8]) -> Result<()> {
        let path = self.path_for(release);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|source| Error::Io { context: format!("creating {}", parent.display()), source })?;
        }
        std::fs::write(&path, bytes)
            .map_err(|source| Error::Io { context: format!("writing {}", path.display()), source })
    }
}

/// Fetches Ctrl87 firmware releases from the GitHub Releases REST API.
#[derive(Debug, Clone)]
pub struct GitHubReleases {
    repo: String,
    api_base: String,
    token: Option<String>,
    cache: Option<ReleaseCache>,
}

impl Default for GitHubReleases {
    fn default() -> Self {
        Self::new(DEFAULT_REPO)
    }
}

impl GitHubReleases {
    /// Creates a release source targeting `repo` (`"owner/name"`).
    #[must_use]
    pub fn new(repo: impl Into<String>) -> Self {
        Self {
            repo: repo.into(),
            api_base: DEFAULT_API_BASE.to_owned(),
            token: None,
            cache: ReleaseCache::default_location(),
        }
    }

    /// Sets a GitHub bearer token (for private repositories or higher rate limits).
    #[must_use]
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token.filter(|t| !t.is_empty());
        self
    }

    /// Overrides the local download cache (or disables caching with `None`).
    #[must_use]
    pub fn with_cache(mut self, cache: Option<ReleaseCache>) -> Self {
        self.cache = cache;
        self
    }

    /// Overrides the GitHub API base URL (mainly for tests).
    #[must_use]
    pub fn with_api_base(mut self, api_base: impl AsRef<str>) -> Self {
        api_base.as_ref().trim_end_matches('/').clone_into(&mut self.api_base);
        self
    }

    fn get_bytes(&self, url: &str, accept: &str, limit: u64) -> Result<Vec<u8>> {
        let mut req = ureq::get(url)
            .header("User-Agent", USER_AGENT)
            .header("Accept", accept)
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        let failed = |e: ureq::Error| Error::Release(format!("GET {url}: {e}"));
        req.call().map_err(failed)?.body_mut().with_config().limit(limit).read_to_vec().map_err(failed)
    }

    fn fetch_asset(&self, asset: &ReleaseAsset, limit: u64) -> Result<Vec<u8>> {
        if self.token.is_some()
            && let Some(api_url) = &asset.api_url
        {
            return self.get_bytes(api_url, "application/octet-stream", limit);
        }
        self.get_bytes(&asset.download_url, "application/octet-stream", limit)
    }

    fn expected_sha256(&self, release: &Release) -> Result<Option<String>> {
        if let Some(digest) = &release.sha256_digest {
            return Ok(Some(digest.clone()));
        }
        let Some(sidecar) = &release.sha256_asset else {
            return Ok(None);
        };
        let bytes = self.fetch_asset(sidecar, CHECKSUM_DOWNLOAD_LIMIT)?;
        let text = String::from_utf8_lossy(&bytes);
        let parsed = parse_sha256_sidecar(&text, &release.asset.name).ok_or_else(|| {
            Error::Release(format!("could not find SHA-256 for {} in {}", release.asset.name, sidecar.name))
        })?;
        Ok(Some(parsed))
    }
}

impl ReleaseSource for GitHubReleases {
    fn list(&self) -> Result<Vec<Release>> {
        let url = format!("{}/repos/{}/releases?per_page=30", self.api_base, self.repo);
        let body = self.get_bytes(&url, "application/vnd.github+json", API_DOWNLOAD_LIMIT)?;
        parse_github_releases(&body)
    }

    fn download(&self, release: &Release) -> Result<Vec<u8>> {
        let expected_sha = self.expected_sha256(release)?;
        if let Some(cache) = &self.cache
            && let Some(cached) = cache.load(release, expected_sha.as_deref())
        {
            return Ok(cached);
        }
        let bytes = self.fetch_asset(&release.asset, IMAGE_DOWNLOAD_LIMIT)?;
        validate_firmware(&bytes, expected_sha.as_deref())?;
        if let Some(cache) = &self.cache {
            // Caching is best-effort; a read-only cache directory shouldn't block flashing.
            let _ = cache.store(release, &bytes);
        }
        Ok(bytes)
    }
}

/// Validates downloaded bytes as a bank-A ABIN firmware image and (if provided) against `expected_sha256`.
pub fn validate_firmware(bytes: &[u8], expected_sha256: Option<&str>) -> Result<()> {
    if let Some(want) = expected_sha256 {
        let got = sha256_hex(bytes);
        if !got.eq_ignore_ascii_case(want) {
            return Err(Error::Release(format!("SHA-256 mismatch: expected {want}, got {got}")));
        }
    }
    let header = abin::parse(bytes)?;
    flashmap::check_fits(&header, &BANK_A_IMAGE, "bank A")?;
    Ok(())
}

/// Parses a GitHub `/repos/{owner}/{repo}/releases` JSON array into firmware [`Release`] entries.
pub fn parse_github_releases(json_bytes: &[u8]) -> Result<Vec<Release>> {
    let raw: Vec<GhRelease> =
        serde_json::from_slice(json_bytes).map_err(|e| Error::Release(format!("parsing GitHub releases JSON: {e}")))?;

    let mut out = Vec::new();
    for r in raw {
        if r.draft {
            continue;
        }
        let Some(fw) = pick_firmware_asset(&r.assets) else {
            continue;
        };
        let sha256_digest = fw.digest.as_deref().and_then(parse_github_digest);
        let sha256_asset = pick_checksum_asset(&r.assets, &fw.name).map(to_release_asset);
        let name = if r.name.as_deref().is_some_and(|n| !n.trim().is_empty()) {
            r.name.unwrap_or_default()
        } else {
            r.tag_name.clone()
        };
        out.push(Release {
            tag: r.tag_name,
            name,
            prerelease: r.prerelease,
            published_at: r.published_at,
            html_url: r.html_url,
            notes: r.body.unwrap_or_default(),
            asset: to_release_asset(fw),
            sha256_digest,
            sha256_asset,
        });
    }
    Ok(out)
}

/// Parses a `sha256sum`-format file (`<64-hex>  <filename>`) or a bare 64-char hex digest for `target_name`.
#[must_use]
pub fn parse_sha256_sidecar(text: &str, target_name: &str) -> Option<String> {
    let mut bare: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hex = parts.next()?;
        if !is_sha256_hex(hex) {
            continue;
        }
        match parts.next() {
            Some(file) => {
                let clean = file.trim_start_matches('*');
                let basename = Path::new(clean).file_name().and_then(|n| n.to_str()).unwrap_or(clean);
                if basename == target_name {
                    return Some(hex.to_ascii_lowercase());
                }
            }
            None => {
                bare.get_or_insert_with(|| hex.to_ascii_lowercase());
            }
        }
    }
    bare
}

fn parse_github_digest(digest: &str) -> Option<String> {
    let hex = digest.strip_prefix("sha256:")?;
    is_sha256_hex(hex).then(|| hex.to_ascii_lowercase())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sanitize_component(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
}

fn pick_firmware_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    let bins: Vec<&GhAsset> = assets
        .iter()
        .filter(|a| {
            Path::new(&a.name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
                && !a.name.to_ascii_lowercase().contains("dongle")
        })
        .collect();
    bins.iter()
        .copied()
        .find(|a| a.name.to_ascii_lowercase().contains("abin"))
        .or_else(|| if bins.len() == 1 { Some(bins[0]) } else { None })
}

fn pick_checksum_asset<'a>(assets: &'a [GhAsset], fw_name: &str) -> Option<&'a GhAsset> {
    let exact = format!("{fw_name}.sha256");
    assets.iter().find(|a| a.name.eq_ignore_ascii_case(&exact)).or_else(|| {
        assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower == "sha256sums" || lower == "sha256sums.txt"
        })
    })
}

fn to_release_asset(a: &GhAsset) -> ReleaseAsset {
    ReleaseAsset {
        name: a.name.clone(),
        size: a.size,
        download_url: a.browser_download_url.clone(),
        api_url: a.url.clone(),
    }
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    html_url: String,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    url: Option<String>,
    digest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_JSON: &str = r#"[
        {
            "tag_name": "v0.15-rc1",
            "name": "Ctrl87 M4 0.15 RC1",
            "draft": false,
            "prerelease": true,
            "published_at": "2026-11-30T10:00:00Z",
            "html_url": "https://github.com/jacerle/Ctrl87/releases/tag/v0.15-rc1",
            "body": "Testing release",
            "assets": [
                {
                    "name": "ctrl87-rmk-abin.bin",
                    "size": 327680,
                    "browser_download_url": "https://example.invalid/v0.15-rc1/ctrl87-rmk-abin.bin",
                    "url": "https://api.github.com/repos/jacerle/Ctrl87/releases/assets/101",
                    "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                }
            ]
        },
        {
            "tag_name": "v0.14",
            "name": "",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-11-29T14:00:00Z",
            "html_url": "https://github.com/jacerle/Ctrl87/releases/tag/v0.14",
            "body": "Stable M4 0.14",
            "assets": [
                {
                    "name": "ctrl87-dongle.bin",
                    "size": 74000,
                    "browser_download_url": "https://example.invalid/v0.14/ctrl87-dongle.bin"
                },
                {
                    "name": "ctrl87-rmk-abin.bin",
                    "size": 327680,
                    "browser_download_url": "https://example.invalid/v0.14/ctrl87-rmk-abin.bin"
                },
                {
                    "name": "SHA256SUMS",
                    "size": 96,
                    "browser_download_url": "https://example.invalid/v0.14/SHA256SUMS"
                }
            ]
        },
        {
            "tag_name": "draft-1",
            "name": "Draft",
            "draft": true,
            "prerelease": false,
            "published_at": null,
            "html_url": "https://github.com/jacerle/Ctrl87/releases/tag/draft-1",
            "body": null,
            "assets": [
                {
                    "name": "ctrl87-rmk-abin.bin",
                    "size": 327680,
                    "browser_download_url": "https://example.invalid/draft/ctrl87-rmk-abin.bin"
                }
            ]
        },
        {
            "tag_name": "docs-only",
            "name": "No binary",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-11-01T00:00:00Z",
            "html_url": "https://github.com/jacerle/Ctrl87/releases/tag/docs-only",
            "body": "",
            "assets": []
        }
    ]"#;

    #[test]
    fn parses_github_releases_and_picks_assets() {
        let rels = parse_github_releases(SAMPLE_JSON.as_bytes()).unwrap();
        assert_eq!(rels.len(), 2);

        assert_eq!(rels[0].tag, "v0.15-rc1");
        assert!(rels[0].prerelease);
        assert_eq!(rels[0].asset.name, "ctrl87-rmk-abin.bin");
        assert_eq!(
            rels[0].sha256_digest.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );

        assert_eq!(rels[1].tag, "v0.14");
        assert_eq!(rels[1].name, "v0.14", "blank name falls back to tag");
        assert!(!rels[1].prerelease);
        assert_eq!(rels[1].asset.name, "ctrl87-rmk-abin.bin");
        assert_eq!(rels[1].sha256_asset.as_ref().map(|a| a.name.as_str()), Some("SHA256SUMS"));

        // "latest" skips prereleases and picks v0.14; explicit tag picks v0.15-rc1.
        assert_eq!(find_release(&rels, "latest").unwrap().tag, "v0.14");
        assert_eq!(find_release(&rels, "v0.15-rc1").unwrap().tag, "v0.15-rc1");
        assert!(find_release(&rels, "v9.99").is_err());
    }

    #[test]
    fn parses_sha256_sidecars() {
        let hex_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let hex_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let sums = format!("# checksums\n{hex_a}  other.bin\n{hex_b}  *dist/ctrl87-rmk-abin.bin\n");
        assert_eq!(parse_sha256_sidecar(&sums, "ctrl87-rmk-abin.bin").as_deref(), Some(hex_b));
        assert_eq!(parse_sha256_sidecar(hex_a, "ctrl87-rmk-abin.bin").as_deref(), Some(hex_a));
        assert_eq!(parse_sha256_sidecar("not a checksum\n", "ctrl87-rmk-abin.bin"), None);
    }

    #[test]
    fn validates_firmware_and_caches() {
        let image = abin::synthetic(0x1000, 2);
        let sha = sha256_hex(&image);
        assert!(validate_firmware(&image, Some(&sha)).is_ok());
        assert!(validate_firmware(&image, Some(&"0".repeat(64))).is_err());
        assert!(validate_firmware(b"not an abin", None).is_err());

        let tmp = std::env::temp_dir().join(format!("ctrl87-rel-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let cache = ReleaseCache::new(tmp.clone());
        let rel = &parse_github_releases(SAMPLE_JSON.as_bytes()).unwrap()[1];

        assert!(cache.load(rel, Some(&sha)).is_none());
        cache.store(rel, &image).unwrap();
        assert_eq!(cache.load(rel, Some(&sha)).as_deref(), Some(image.as_slice()));
        assert!(cache.load(rel, Some(&"0".repeat(64))).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn github_client_lists_and_downloads_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let image = abin::synthetic(0x1000, 2);
        let sha = sha256_hex(&image);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let json_body = format!(
            r#"[{{"tag_name":"v0.14","name":"M4 0.14","draft":false,"prerelease":false,"published_at":"2026-11-29T14:00:00Z","html_url":"https://example.invalid/v0.14","body":"notes","assets":[{{"name":"ctrl87-rmk-abin.bin","size":{},"browser_download_url":"{base}/bin","digest":"sha256:{sha}"}}]}}]"#,
            image.len()
        );
        let image_for_srv = image.clone();

        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (ct, body): (&str, &[u8]) = if first_line.starts_with("GET /repos/test/repo/releases") {
                    ("application/json", json_body.as_bytes())
                } else if first_line.starts_with("GET /bin ") {
                    ("application/octet-stream", &image_for_srv)
                } else {
                    ("text/plain", b"not found")
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n\r\n", body.len());
                stream.write_all(resp.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
        });

        let gh = GitHubReleases::new("test/repo").with_api_base(&base).with_cache(None);
        let rels = gh.list().unwrap();
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].tag, "v0.14");
        let downloaded = gh.download(&rels[0]).unwrap();
        assert_eq!(downloaded, image);
        server.join().unwrap();
    }
}
