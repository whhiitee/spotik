use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use tokio::sync::mpsc;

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

#[derive(Debug, Clone)]
pub enum UpdateProgress {
    Connecting,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying,
    Installing,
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

/// Resolves the effective proxy URL: explicit config value takes priority,
/// otherwise falls back to `HTTPS_PROXY`, `HTTP_PROXY`, or `ALL_PROXY`.
pub fn effective_proxy_url(configured: &str) -> Option<String> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return Some(trimmed.to_string());
    }
    for var in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "https_proxy", "http_proxy", "all_proxy"] {
        if let Ok(val) = std::env::var(var) {
            let v = val.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Builds a `reqwest::Client` honoring configured proxy, env vars, and Windows system proxy.
pub fn build_http_client(configured_proxy: &str, timeout_secs: u64) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(timeout_secs));

    if let Some(proxy_str) = effective_proxy_url(configured_proxy) {
        match reqwest::Proxy::all(&proxy_str) {
            Ok(proxy) => {
                builder = builder.proxy(proxy);
            }
            Err(e) => {
                tracing::warn!("Invalid proxy URL '{proxy_str}': {e}");
            }
        }
    }

    builder.build().unwrap_or_else(|_| reqwest::Client::new())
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
        .context("Не удалось связаться с GitHub Releases")?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        bail!("GitHub API вернул HTTP {}", resp.status());
    }

    let release: GithubRelease = resp.json().await?;
    if !is_newer_version(APP_VERSION, &release.tag_name) {
        return Ok(None);
    }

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

/// Downloads the update installer through the active proxy with real streaming progress,
/// verifies SHA-256 against `SHA256SUMS.txt`, and writes it to `%TEMP%`.
pub async fn download_update(
    configured_proxy: &str,
    info: &UpdateInfo,
    progress_tx: mpsc::UnboundedSender<UpdateProgress>,
) -> Result<PathBuf> {
    let _ = progress_tx.send(UpdateProgress::Connecting);
    let dl_client = build_http_client(configured_proxy, 300);

    let mut resp = dl_client
        .get(&info.installer_url)
        .header("User-Agent", format!("Spotik/{APP_VERSION}"))
        .send()
        .await
        .context("Не удалось скачать установщик обновления")?
        .error_for_status()?;

    let total = resp.content_length();
    let mut bytes = Vec::with_capacity(total.unwrap_or(1024 * 1024) as usize);
    let mut downloaded: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .context("Загрузка прервана при чтении файла установщика")?
    {
        bytes.extend_from_slice(&chunk);
        downloaded += chunk.len() as u64;
        let _ = progress_tx.send(UpdateProgress::Downloading { downloaded, total });
    }

    if bytes.is_empty() {
        bail!("Скачанный файл обновления пуст");
    }

    let _ = progress_tx.send(UpdateProgress::Verifying);

    let Some(ref sums_url) = info.checksums_url else {
        bail!("В релизе {} отсутствует файл SHA256SUMS.txt — установка отменена ради безопасности.", info.tag_name);
    };
    {
        let sums_resp = dl_client
            .get(sums_url)
            .header("User-Agent", format!("Spotik/{APP_VERSION}"))
            .send()
            .await
            .context("Не удалось загрузить SHA256SUMS.txt для проверки целостности")?
            .error_for_status()
            .context("Сервер вернул ошибку при загрузке SHA256SUMS.txt")?;

        let sums_text = sums_resp
            .text()
            .await
            .context("Не удалось прочитать SHA256SUMS.txt")?;

        let expected = find_expected_sha256(&sums_text, &info.installer_name)
            .with_context(|| format!("В SHA256SUMS.txt нет записи для {}", info.installer_name))?;

        let actual = hex_sha256(&bytes);
        if !actual.eq_ignore_ascii_case(&expected) {
            bail!(
                "Ошибка контрольной суммы SHA-256 для {}",
                info.installer_name
            );
        }
    }

    let safe_name = std::path::Path::new(&info.installer_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .context("Некорректное имя файла установщика")?;
    let out_path = std::env::temp_dir().join(safe_name);
    tokio::fs::write(&out_path, &bytes)
        .await
        .context("Не удалось сохранить установщик во временную папку")?;

    let _ = progress_tx.send(UpdateProgress::Installing);
    Ok(out_path)
}

/// Launches the Inno Setup installer silently and guarantees Spotik restarts right after completion.
#[cfg(windows)]
pub fn launch_installer(path: &std::path::Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.contains("setup") {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let installer_escaped = path.to_string_lossy().replace('\'', "''");
        let current_exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "%LOCALAPPDATA%\\Programs\\Spotik\\spotik.exe".to_string());
        let exe_escaped = current_exe.replace('\'', "''");
        let pid = std::process::id();

        // Detached helper waits for this exact Spotik PID to exit, runs silent install, then relaunches Spotik.
        let ps_script = format!(
            "Wait-Process -Id {pid} -Timeout 15 -ErrorAction SilentlyContinue; \
             Start-Sleep -Milliseconds 250; \
             $p = Start-Process -FilePath '{installer_escaped}' -ArgumentList '/VERYSILENT','/CLOSEAPPLICATIONS','/NORESTART' -Wait -PassThru; \
             $target = '{exe_escaped}'; \
             if (-not (Test-Path $target)) {{ $target = Join-Path $env:LOCALAPPDATA 'Programs\\Spotik\\spotik.exe' }}; \
             if (Test-Path $target) {{ Start-Process -FilePath $target }}"
        );

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps_script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("Не удалось запустить установщик обновления")?;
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
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let name = name_raw.trim_start_matches('*');
        if name.eq_ignore_ascii_case(filename)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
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
# Release checksums

0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Spotik-Setup-0.2.0-x64.exe
not-a-valid-hash  fake.exe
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
        assert_eq!(find_expected_sha256(sample, "fake.exe"), None);
        assert_eq!(find_expected_sha256(sample, "missing.exe"), None);
    }
}
