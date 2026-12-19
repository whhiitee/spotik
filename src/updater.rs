use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_LATEST_URL: &str = "https://api.github.com/repos/whhiitee/spotik/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub tag_name: String,
    pub release_url: String,
    pub notes: String,
    pub installer_name: String,
    pub installer_url: String,
    pub checksums_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Parses a semantic version string like `"v1.2.3"` or `"1.2.3-beta"` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(c), Some(n)) => n > c,
        _ => false,
    }
}

/// Checks GitHub Releases for a newer version than `APP_VERSION`.
pub async fn check_for_update(client: &reqwest::Client) -> Result<Option<UpdateInfo>> {
    let resp = client
        .get(RELEASES_LATEST_URL)
        .header("User-Agent", format!("Spotik/{APP_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .header("Cache-Control", "no-cache")
        .send()
        .await
        .context("Failed to contact GitHub Releases")?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        bail!("GitHub API returned HTTP {}", resp.status());
    }

    let release: GithubRelease = resp.json().await?;
    if !is_newer_version(APP_VERSION, &release.tag_name) {
        return Ok(None);
    }

    // Prefer the Inno Setup installer asset; fall back to portable exe.
    let asset = release
        .assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("setup") && a.name.ends_with(".exe"))
        .or_else(|| release.assets.iter().find(|a| a.name.ends_with(".exe")));

    let Some(installer) = asset else {
        return Ok(None);
    };

    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone());

    let version = release
        .tag_name
        .trim_start_matches(['v', 'V'])
        .to_string();

    Ok(Some(UpdateInfo {
        version,
        tag_name: release.tag_name,
        release_url: release.html_url,
        notes: release.body.unwrap_or_default(),
        installer_name: installer.name.clone(),
        installer_url: installer.browser_download_url.clone(),
        checksums_url,
    }))
}

/// Downloads the update installer to `%TEMP%`, verifies SHA-256 if available, and returns its path.
pub async fn download_update(_client: &reqwest::Client, info: &UpdateInfo) -> Result<PathBuf> {
    // Use a dedicated client with a generous download timeout so large installers
    // never abort mid-stream due to the short API request timeout.
    let dl_client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .context("Failed to initialize download client")?;

    let bytes = dl_client
        .get(&info.installer_url)
        .header("User-Agent", format!("Spotik/{APP_VERSION}"))
        .send()
        .await
        .context("Failed to download update installer")?
        .error_for_status()?
        .bytes()
        .await
        .context("Download interrupted while reading installer body")?;

    if bytes.is_empty() {
        bail!("Downloaded update file is empty");
    }

    // Verify SHA-256 checksum when SHA256SUMS.txt is present in the release.
    if let Some(ref sums_url) = info.checksums_url {
        if let Ok(resp) = dl_client
            .get(sums_url)
            .header("User-Agent", format!("Spotik/{APP_VERSION}"))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(sums_text) = resp.text().await {
                    if let Some(expected) = find_expected_sha256(&sums_text, &info.installer_name) {
                        let actual = hex_sha256(&bytes);
                        if !actual.eq_ignore_ascii_case(&expected) {
                            bail!(
                                "SHA-256 mismatch for {}: expected {expected}, got {actual}",
                                info.installer_name
                            );
                        }
                    }
                }
            }
        }
    }

    let out_path = std::env::temp_dir().join(&info.installer_name);
    tokio::fs::write(&out_path, &bytes)
        .await
        .context("Failed to write update installer to temp directory")?;
    Ok(out_path)
}

/// Launches the downloaded Inno Setup installer silently and restarts Spotik after upgrade.
#[cfg(windows)]
pub fn launch_installer(path: &std::path::Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.contains("setup") {
        std::process::Command::new(path)
            .args([
                "/VERYSILENT",
                "/CLOSEAPPLICATIONS",
                "/RESTARTAPPLICATIONS",
                "/NORESTART",
            ])
            .spawn()
            .context("Failed to launch Spotik installer")?;
    } else {
        let _ = open::that(path);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn launch_installer(path: &std::path::Path) -> Result<()> {
    let _ = open::that(path);
    Ok(())
}

pub fn find_expected_sha256(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name.eq_ignore_ascii_case(filename) && hash.len() == 64 {
            return Some(hash.to_string());
        }
    }
    None
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_correctly() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));
    }

    #[test]
    fn parses_sha256_sums_manifest() {
        let sample = "\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Spotik-Setup-0.2.0-x64.exe
fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *spotik-0.2.0-x64-portable.exe
";
        assert_eq!(
            find_expected_sha256(sample, "Spotik-Setup-0.2.0-x64.exe").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            find_expected_sha256(sample, "spotik-0.2.0-x64-portable.exe").as_deref(),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        assert_eq!(find_expected_sha256(sample, "missing.exe"), None);
    }
}
