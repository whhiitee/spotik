use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::models::RepeatMode;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Official Spotify CDN direct download URL for Windows x86_64 Soloist archive.
pub const SOLOIST_WIN_ZIP_URL: &str =
    "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip";

#[derive(Debug, Clone)]
pub enum SoloistInstallProgress {
    Connecting,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Extracting,
}

#[derive(Debug, Clone)]
pub enum SoloistEvent {
    Ready {
        #[allow(dead_code)]
        ws_url: String,
    },
    StateChanged {
        is_playing: Option<bool>,
        position_ms: Option<u64>,
        #[allow(dead_code)]
        duration_ms: Option<u64>,
        volume_percent: Option<u32>,
        shuffle: Option<bool>,
        repeat: Option<RepeatMode>,
    },
    EndOfTrack,
    Disconnected,
    Error(String),
}

#[cfg(windows)]
struct KillOnDropJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for KillOnDropJob {}

#[cfg(windows)]
impl Drop for KillOnDropJob {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn attach_kill_on_close_job(child: &Child) -> Option<KillOnDropJob> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return None;
        }
        let assigned = AssignProcessToJobObject(job, child.as_raw_handle() as _);
        if assigned == 0 {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return None;
        }
        Some(KillOnDropJob(job))
    }
}

/// Manages the official `soloist.exe` headless Spotify player process and its local WebSocket API.
pub struct SoloistEngine {
    child: Option<Child>,
    #[cfg(windows)]
    _job: Option<KillOnDropJob>,
    cmd_tx: mpsc::UnboundedSender<String>,
}

impl Drop for SoloistEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SoloistEngine {
    /// Attempts to locate `soloist.exe` in the configured path, next to `spotik.exe`,
    /// in Spotik's data directory, or on `PATH`.
    pub fn find_binary(configured: &str, data_dir: &Path) -> Option<PathBuf> {
        let trimmed = configured.trim().trim_matches('"');
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }

        let in_data = data_dir.join("soloist.exe");
        if in_data.is_file() {
            return Some(in_data);
        }

        if let Some(parent) = data_dir.parent() {
            let in_parent = parent.join("soloist.exe");
            if in_parent.is_file() {
                return Some(in_parent);
            }
        }

        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent() {
                let beside = dir.join("soloist.exe");
                if beside.is_file() {
                    return Some(beside);
                }
            }

        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("soloist.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }

        None
    }

    /// Scans the user's Downloads and Desktop folders for `soloist.exe` or a `soloist*.zip` archive.
    pub fn find_in_downloads() -> Option<PathBuf> {
        let user_dirs = directories::UserDirs::new()?;
        let mut search_dirs = Vec::new();
        if let Some(d) = user_dirs.download_dir() {
            search_dirs.push(d.to_path_buf());
        }
        if let Some(d) = user_dirs.desktop_dir() {
            search_dirs.push(d.to_path_buf());
        }

        // First prefer an already extracted soloist.exe.
        for dir in &search_dirs {
            let direct = dir.join("soloist.exe");
            if direct.is_file() {
                return Some(direct);
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.is_dir() {
                        let nested = p.join("soloist.exe");
                        if nested.is_file() {
                            return Some(nested);
                        }
                    }
                }
            }
        }

        // Fall back to a downloaded soloist*.zip archive.
        for dir in &search_dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if name.contains("soloist") && name.ends_with(".zip") {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    /// Copies `soloist.exe` (or extracts it from a `.zip` archive) into `data_dir\soloist.exe`.
    pub fn install_from_path(src: &Path, data_dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(data_dir)?;
        let dest = data_dir.join("soloist.exe");
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if ext == "zip" {
            let temp_extract = std::env::temp_dir().join("spotik_soloist_extract");
            let _ = std::fs::remove_dir_all(&temp_extract);
            std::fs::create_dir_all(&temp_extract)?;

            let zip_esc = src.to_string_lossy().replace('\'', "''");
            let out_esc = temp_extract.to_string_lossy().replace('\'', "''");
            let mut ps_cmd = Command::new("powershell.exe");
            ps_cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &format!("Expand-Archive -LiteralPath '{zip_esc}' -DestinationPath '{out_esc}' -Force"),
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                ps_cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let status = ps_cmd
                .status()
                .context("Не удалось распаковать архив Soloist")?;

            if !status.success() {
                bail!("Ошибка распаковки архива {}.", src.display());
            }

            let found = walkdir::WalkDir::new(&temp_extract)
                .into_iter()
                .filter_map(|e| e.ok())
                .map(|e| e.into_path())
                .find(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|n| n.eq_ignore_ascii_case("soloist.exe"))
                            .unwrap_or(false)
                });

            let Some(extracted_exe) = found else {
                let _ = std::fs::remove_dir_all(&temp_extract);
                bail!("Внутри архива не найден soloist.exe.");
            };

            std::fs::copy(&extracted_exe, &dest)
                .context("Не удалось скопировать soloist.exe в папку данных")?;
            let _ = std::fs::remove_dir_all(&temp_extract);
            return Ok(dest);
        }

        std::fs::copy(src, &dest)
            .with_context(|| format!("Не удалось скопировать {} в {}", src.display(), dest.display()))?;
        Ok(dest)
    }

    /// Downloads the official Windows x86_64 Soloist archive from Spotify's CDN (honoring proxy),
    /// extracts `soloist.exe` into `data_dir`, and cleans up the temporary archive.
    pub async fn download_and_install(
        configured_proxy: &str,
        data_dir: PathBuf,
        progress_tx: mpsc::UnboundedSender<SoloistInstallProgress>,
    ) -> Result<PathBuf> {
        let _ = progress_tx.send(SoloistInstallProgress::Connecting);
        let client = crate::updater::build_http_client(configured_proxy, 300);

        let mut resp = client
            .get(SOLOIST_WIN_ZIP_URL)
            .header("User-Agent", format!("Spotik/{}", crate::updater::APP_VERSION))
            .send()
            .await
            .context("Не удалось скачать Soloist с CDN Spotify")?
            .error_for_status()?;

        let total = resp.content_length();
        let mut bytes = Vec::with_capacity(total.unwrap_or(2 * 1024 * 1024) as usize);
        let mut downloaded: u64 = 0;

        while let Some(chunk) = resp
            .chunk()
            .await
            .context("Загрузка Soloist прервана")?
        {
            bytes.extend_from_slice(&chunk);
            downloaded += chunk.len() as u64;
            let _ = progress_tx.send(SoloistInstallProgress::Downloading { downloaded, total });
        }

        if bytes.is_empty() {
            bail!("Скачанный архив Soloist пуст.");
        }

        let _ = progress_tx.send(SoloistInstallProgress::Extracting);
        let zip_path = std::env::temp_dir().join("spotik_soloist_download.zip");
        tokio::fs::write(&zip_path, &bytes).await?;

        let zip_clone = zip_path.clone();
        let installed = tokio::task::spawn_blocking(move || {
            let res = SoloistEngine::install_from_path(&zip_clone, &data_dir);
            let _ = std::fs::remove_file(&zip_clone);
            res
        })
        .await??;

        Ok(installed)
    }

    /// Spawns `soloist.exe` with `--ws` enabled, stores the API key safely via `setup-api-key`
    /// over stdin (never on the command line), attaches it to a Windows Job Object, and connects WS.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        binary: PathBuf,
        api_key: String,
        device_name: String,
        data_dir: PathBuf,
        cache_dir: PathBuf,
        max_cache_mb: u64,
        initial_volume: f32,
        proxy_url: Option<String>,
        event_tx: mpsc::UnboundedSender<SoloistEvent>,
    ) -> Result<Self> {
        let key = api_key.trim();
        if key.is_empty() {
            bail!("Укажи Soloist API Key (получается в Spotify Developer Dashboard).");
        }
        if !binary.is_file() {
            bail!("Не найден файл soloist.exe: {}", binary.display());
        }

        // Run stale-instance cleanup & stdin `setup-api-key` off the async worker pool.
        let binary_for_setup = binary.clone();
        let data_dir_for_setup = data_dir.clone();
        let key_owned = key.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            stop_stale_instance(data_dir_for_setup.as_path());

            let mut key_cmd = Command::new(&binary_for_setup);
            key_cmd
                .args([
                    "setup-api-key",
                    "--data-dir",
                    &data_dir_for_setup.to_string_lossy(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                key_cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let mut key_child = key_cmd.spawn().with_context(|| {
                format!("Не удалось запустить {} setup-api-key", binary_for_setup.display())
            })?;
            if let Some(mut stdin) = key_child.stdin.take() {
                let _ = stdin.write_all(key_owned.as_bytes());
                let _ = stdin.write_all(b"\n");
            }
            let key_out = key_child
                .wait_with_output()
                .context("Ошибка сохранения Soloist API Key")?;
            if !key_out.status.success() {
                let detail = sanitize_secret(
                    &String::from_utf8_lossy(&key_out.stderr),
                    &key_owned,
                );
                let msg = if detail.is_empty() {
                    format!("setup-api-key завершился с кодом {}", key_out.status)
                } else {
                    format!("setup-api-key: {detail}")
                };
                bail!("{msg}");
            }
            Ok(())
        })
        .await
        .context("Внутренняя ошибка инициализации Soloist")??;

        // Remove stale endpoint discovery files so we wait cleanly for the new instance.
        let addr_file = data_dir.join("ws.addr");
        let port_file = data_dir.join("ws.port");
        let _ = std::fs::remove_file(&addr_file);
        let _ = std::fs::remove_file(&port_file);

        let cache_mb_arg = if max_cache_mb == 0 {
            "0".to_string()
        } else {
            max_cache_mb.max(100).to_string()
        };
        let init_vol_arg = (initial_volume.clamp(0.0, 1.0) * 100.0)
            .round()
            .to_string();

        let mut cmd = Command::new(&binary);
        cmd.args([
            "-n",
            device_name.trim(),
            "-z",
            &cache_mb_arg,
            "-i",
            &init_vol_arg,
            "--ws",
            "127.0.0.1:0",
            "-D",
            &data_dir.to_string_lossy(),
            "-C",
            &cache_dir.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        if let Some(proxy) = proxy_url.filter(|s| !s.trim().is_empty()) {
            let p = proxy.trim();
            cmd.env("HTTPS_PROXY", p);
            cmd.env("HTTP_PROXY", p);
            cmd.env("ALL_PROXY", p);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Не удалось запустить {}", binary.display()))?;

        let stderr_tail = spawn_stderr_drain(child.stderr.take());

        #[cfg(windows)]
        let job = attach_kill_on_close_job(&child);

        // Wait up to 15s for Soloist to write ws.addr / ws.port.
        let ws_url = wait_for_ws_endpoint(
            &mut child,
            &stderr_tail,
            key,
            &addr_file,
            &port_file,
            Duration::from_secs(15),
        )
        .await?;

        let (ws_stream, _) = connect_async(&ws_url)
            .await
            .with_context(|| format!("Не удалось подключиться к WebSocket Soloist ({ws_url})"))?;

        let (mut sink, mut stream) = ws_stream.split();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<String>();

        let tx_out = event_tx.clone();
        tokio::spawn(async move {
            while let Some(json_cmd) = cmd_rx.recv().await {
                if let Err(e) = sink.send(Message::Text(json_cmd.into())).await {
                    let _ = tx_out.send(SoloistEvent::Error(format!("Soloist send error: {e}")));
                    break;
                }
            }
        });

        let tx_in = event_tx.clone();
        tokio::spawn(async move {
            while let Some(msg_res) = stream.next().await {
                match msg_res {
                    Ok(Message::Text(text)) => {
                        if let Some(ev) = parse_soloist_message(&text) {
                            let _ = tx_in.send(ev);
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Err(e) => {
                        let _ = tx_in.send(SoloistEvent::Error(format!("Soloist WS error: {e}")));
                        break;
                    }
                    _ => {}
                }
            }
            let _ = tx_in.send(SoloistEvent::Disconnected);
        });

        let _ = event_tx.send(SoloistEvent::Ready { ws_url });

        Ok(Self {
            child: Some(child),
            #[cfg(windows)]
            _job: job,
            cmd_tx,
        })
    }

    fn send(&self, payload: Value) {
        let _ = self.cmd_tx.send(payload.to_string());
    }

    pub fn play_uri(&self, uri: &str) {
        self.send(json!({ "type": "command", "command": "play", "uri": uri }));
    }

    pub fn resume(&self) {
        self.send(json!({ "type": "command", "command": "play" }));
    }

    pub fn pause(&self) {
        self.send(json!({ "type": "command", "command": "pause" }));
    }

    #[allow(dead_code)]
    pub fn next(&self) {
        self.send(json!({ "type": "command", "command": "next" }));
    }

    #[allow(dead_code)]
    pub fn previous(&self) {
        self.send(json!({ "type": "command", "command": "previous" }));
    }

    pub fn seek(&self, position_ms: u64) {
        self.send(json!({
            "type": "command",
            "command": "seek",
            "position_ms": position_ms
        }));
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        let pct = if muted {
            0
        } else {
            (volume.clamp(0.0, 1.0) * 100.0).round() as u32
        };
        self.send(json!({
            "type": "command",
            "command": "set_volume",
            "volume": pct
        }));
    }

    pub fn set_shuffle(&self, shuffle: bool) {
        self.send(json!({
            "type": "command",
            "command": "set_shuffle",
            "shuffle": shuffle
        }));
    }

    pub fn set_repeat(&self, mode: RepeatMode) {
        self.send(json!({
            "type": "command",
            "command": "set_repeat",
            "repeat": mode.spotify_str()
        }));
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn stop_stale_instance(data_dir: &Path) {
    let pid_file = data_dir.join("soloist.pid");
    let Ok(raw) = std::fs::read_to_string(&pid_file) else {
        return;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return;
    };
    if pid == 0 {
        return;
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args([
                "/FI",
                "IMAGENAME eq soloist.exe",
                "/PID",
                &pid.to_string(),
                "/T",
                "/F",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        std::thread::sleep(Duration::from_millis(250));
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

fn spawn_stderr_drain(stderr: Option<std::process::ChildStderr>) -> Arc<Mutex<String>> {
    let buf = Arc::new(Mutex::new(String::new()));
    if let Some(mut reader) = stderr {
        let out = Arc::clone(&buf);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 512];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&chunk[..n]);
                if let Ok(mut guard) = out.lock() {
                    guard.push_str(&text);
                    if guard.len() > 4096 {
                        let cut = guard.len() - 4096;
                        let mut safe = cut;
                        while safe < guard.len() && !guard.is_char_boundary(safe) {
                            safe += 1;
                        }
                        guard.drain(..safe);
                    }
                }
            }
        });
    }
    buf
}

fn sanitize_secret(raw: &str, secret: &str) -> String {
    let trimmed = raw.trim();
    if secret.is_empty() {
        return trimmed.to_string();
    }
    trimmed.replace(secret, "***")
}

fn format_exit_error(status: &str, raw_stderr: &str, secret: &str) -> String {
    let detail = sanitize_secret(raw_stderr, secret);
    let lower = detail.to_ascii_lowercase();
    if lower.contains("another session is running") {
        return "Уже запущен другой процесс soloist.exe для этой папки данных. Закрой soloist.exe в диспетчере задач и попробуй снова.".to_string();
    }
    if !detail.is_empty() {
        return format!("soloist.exe завершился ({status}): {detail}");
    }
    format!("soloist.exe завершился сразу после запуска ({status}).")
}

async fn wait_for_ws_endpoint(
    child: &mut Child,
    stderr_tail: &Arc<Mutex<String>>,
    api_key: &str,
    addr_file: &Path,
    port_file: &Path,
    timeout: Duration,
) -> Result<String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let stderr = stderr_tail
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            bail!("{}", format_exit_error(&status.to_string(), &stderr, api_key));
        }

        if let (Ok(addr_raw), Ok(port_raw)) = (
            std::fs::read_to_string(addr_file),
            std::fs::read_to_string(port_file),
        )
            && let Some(url) = format_ws_url(&addr_raw, &port_raw) {
                return Ok(url);
            }

        if tokio::time::Instant::now() >= deadline {
            let stderr = stderr_tail
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let detail = sanitize_secret(&stderr, api_key);
            if detail.is_empty() {
                bail!("Истекло время ожидания WebSocket-порта от soloist.exe (15 сек).");
            }
            bail!("Истекло время ожидания WebSocket-порта от soloist.exe (15 сек): {detail}");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

pub fn format_ws_url(addr_raw: &str, port_raw: &str) -> Option<String> {
    let addr = addr_raw.trim();
    let port: u16 = port_raw.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    let host = if addr.is_empty() || addr == "0.0.0.0" {
        "127.0.0.1"
    } else {
        addr
    };
    Some(format!("ws://{host}:{port}"))
}

pub fn parse_soloist_message(text: &str) -> Option<SoloistEvent> {
    let v: Value = serde_json::from_str(text).ok()?;
    let ev_type = v
        .get("type")
        .or_else(|| v.get("event"))
        .and_then(|x| x.as_str())
        .unwrap_or_default();
    if matches!(ev_type, "end_of_track" | "track_finished" | "track_ended") {
        return Some(SoloistEvent::EndOfTrack);
    }
    let state = if v.get("state").is_some() {
        &v["state"]
    } else {
        &v
    };

    let is_playing = state
        .get("is_playing")
        .and_then(|x| x.as_bool())
        .or_else(|| state.get("playing").and_then(|x| x.as_bool()));

    let position_ms = state.get("position_ms").and_then(|x| x.as_u64());
    let duration_ms = state
        .get("duration_ms")
        .and_then(|x| x.as_u64())
        .or_else(|| state["track"]["duration_ms"].as_u64());
    let volume_percent = state
        .get("volume")
        .and_then(|x| x.as_u64())
        .or_else(|| state.get("volume_percent").and_then(|x| x.as_u64()))
        .map(|n| n as u32);
    let shuffle = state.get("shuffle").and_then(|x| x.as_bool());
    let repeat = state
        .get("repeat")
        .or_else(|| state.get("repeat_mode"))
        .and_then(|x| x.as_str())
        .map(|s| match s {
            "track" | "one" => RepeatMode::One,
            "context" | "all" => RepeatMode::All,
            _ => RepeatMode::Off,
        });

    if is_playing.is_none()
        && position_ms.is_none()
        && duration_ms.is_none()
        && volume_percent.is_none()
        && shuffle.is_none()
        && repeat.is_none()
    {
        return None;
    }

    Some(SoloistEvent::StateChanged {
        is_playing,
        position_ms,
        duration_ms,
        volume_percent,
        shuffle,
        repeat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_soloist_end_of_track_event() {
        assert!(matches!(
            parse_soloist_message(r#"{"type":"end_of_track"}"#),
            Some(SoloistEvent::EndOfTrack)
        ));
        assert!(matches!(
            parse_soloist_message(r#"{"event":"track_finished"}"#),
            Some(SoloistEvent::EndOfTrack)
        ));
    }

    #[test]
    fn formats_soloist_ws_url_cleanly() {
        assert_eq!(
            format_ws_url("127.0.0.1\n", "43210\r\n").as_deref(),
            Some("ws://127.0.0.1:43210")
        );
        assert_eq!(
            format_ws_url("0.0.0.0", "8080").as_deref(),
            Some("ws://127.0.0.1:8080")
        );
        assert_eq!(format_ws_url("127.0.0.1", "0"), None);
    }

    #[test]
    fn parses_soloist_state_event() {
        let raw = r#"{"type":"state","state":{"is_playing":true,"position_ms":12345,"volume":65,"shuffle":true,"repeat":"track"}}"#;
        let ev = parse_soloist_message(raw).expect("should parse state");
        match ev {
            SoloistEvent::StateChanged {
                is_playing,
                position_ms,
                volume_percent,
                shuffle,
                repeat,
                ..
            } => {
                assert_eq!(is_playing, Some(true));
                assert_eq!(position_ms, Some(12345));
                assert_eq!(volume_percent, Some(65));
                assert_eq!(shuffle, Some(true));
                assert_eq!(repeat, Some(RepeatMode::One));
            }
            _ => panic!("unexpected variant"),
        }
    }

    #[test]
    fn formats_soloist_exit_error_without_leaking_key() {
        let lock_msg = format_exit_error(
            "exit code: 1",
            "Error: another session is running for data directory \"C:\\data\".",
            "secret-key",
        );
        assert!(lock_msg.contains("Уже запущен другой процесс"));

        let generic = format_exit_error(
            "exit code: 1",
            "Auth failed for secret-key",
            "secret-key",
        );
        assert!(generic.contains("Auth failed for ***"));
        assert!(!generic.contains("secret-key"));
    }
}
