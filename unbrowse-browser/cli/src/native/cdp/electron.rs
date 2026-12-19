use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::discovery::discover_cdp_url_with_timeout;

const ELECTRON_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const ELECTRON_PROBE_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_LOG_LINES: usize = 40;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElectronAppInfo {
    pub name: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub app_path: PathBuf,
    pub executable_path: PathBuf,
    pub profile_dir: PathBuf,
    pub state_path: PathBuf,
    pub session_name: String,
    pub has_persisted_session: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_cdp_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElectronSessionMeta {
    pub app_name: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub executable_path: PathBuf,
    pub profile_dir: PathBuf,
    pub state_path: PathBuf,
    pub session_name: String,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cdp_port: Option<u16>,
    pub ws_url: String,
    pub updated_at_epoch_s: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ElectronLaunchOptions {
    pub app: Option<String>,
    pub executable_path: Option<String>,
    pub profile: Option<String>,
    pub args: Vec<String>,
    pub proxy: Option<String>,
    pub proxy_bypass: Option<String>,
    pub ignore_https_errors: bool,
}

pub struct ElectronProcess {
    child: Child,
    pub ws_url: String,
    pub app_info: ElectronAppInfo,
    #[cfg(unix)]
    pgid: Option<i32>,
    _log_drainers: Vec<std::thread::JoinHandle<()>>,
}

impl ElectronProcess {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)) | Err(_))
    }

    /// Gracefully stop Electron (SIGTERM first so it flushes cookies/IndexedDB/userData
    /// to its persistent profile directory), then force-kill the process group if needed.
    pub fn wait_or_kill(&mut self, timeout: Duration) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        let _ = self.child.kill();

        let start = Instant::now();
        while start.elapsed() < timeout {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        self.kill();
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        let _ = self.child.wait();
    }
}

impl Drop for ElectronProcess {
    fn drop(&mut self) {
        self.wait_or_kill(Duration::from_secs(2));
        // Note: never delete profile_dir or state_path on drop; Electron sessions persist across restarts.
    }
}

/// Convert an Electron app display name or filename into a stable, filesystem-safe slug.
pub fn slugify_app_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "electron-app".to_string()
    } else {
        trimmed
    }
}

/// Base directory where agent-browser persists per-Electron-app profiles, state, and metadata.
pub fn electron_storage_root() -> PathBuf {
    if let Ok(custom) = std::env::var("AGENT_BROWSER_ELECTRON_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    home.join(".agent-browser").join("electron")
}

pub fn electron_app_dir(slug: &str) -> PathBuf {
    electron_storage_root().join(slug)
}

pub fn electron_profile_dir(slug: &str) -> PathBuf {
    electron_app_dir(slug).join("profile")
}

pub fn electron_state_path(slug: &str) -> PathBuf {
    electron_app_dir(slug).join("state.json")
}

pub fn electron_meta_path(slug: &str) -> PathBuf {
    electron_app_dir(slug).join("session.json")
}

pub fn electron_capture_dir(slug: &str) -> PathBuf {
    electron_app_dir(slug).join("captures")
}

pub fn electron_routes_dir(slug: &str) -> PathBuf {
    electron_app_dir(slug).join("routes")
}

pub fn default_electron_session_name(slug: &str) -> String {
    format!("electron-{}", slug)
}

fn dir_has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

fn has_saved_session_state_file(session_name: &str) -> bool {
    let sessions_dir = crate::native::state::get_sessions_dir();
    let prefix = format!("{}-", session_name);
    std::fs::read_dir(sessions_dir)
        .ok()
        .map(|entries| {
            entries.flatten().any(|e| {
                e.file_name()
                    .to_str()
                    .map(|n| n.starts_with(&prefix) && n.ends_with(".json"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

fn build_app_info(
    name: String,
    bundle_id: Option<String>,
    app_path: PathBuf,
    executable_path: PathBuf,
) -> ElectronAppInfo {
    let slug = slugify_app_name(&name);
    let profile_dir = electron_profile_dir(&slug);
    let state_path = electron_state_path(&slug);
    let session_name = default_electron_session_name(&slug);
    let has_persisted_session = state_path.is_file()
        || electron_meta_path(&slug).is_file()
        || dir_has_entries(&profile_dir)
        || has_saved_session_state_file(&session_name);
    ElectronAppInfo {
        name,
        slug,
        bundle_id,
        app_path,
        executable_path,
        profile_dir,
        state_path,
        session_name,
        has_persisted_session,
        running_cdp_url: None,
    }
}

/// Extract `CFBundleExecutable` and `CFBundleIdentifier` from a macOS `Info.plist`.
/// Supports both XML and binary plists (using `plutil` on macOS when binary).
#[cfg(target_os = "macos")]
fn read_macos_bundle_plist(plist_path: &Path) -> (Option<String>, Option<String>) {
    let xml = match std::fs::read(plist_path) {
        Ok(bytes) => {
            if bytes.starts_with(b"bplist") {
                Command::new("plutil")
                    .args(["-convert", "xml1", "-o", "-"])
                    .arg(plist_path)
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| String::from_utf8(o.stdout).ok())
            } else {
                String::from_utf8(bytes).ok()
            }
        }
        Err(_) => None,
    };

    let Some(text) = xml else {
        return (None, None);
    };
    (
        extract_plist_string(&text, "CFBundleExecutable"),
        extract_plist_string(&text, "CFBundleIdentifier"),
    )
}

pub(crate) fn extract_plist_string(xml: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{}</key>", key);
    let start = xml.find(&key_tag)? + key_tag.len();
    let rest = &xml[start..];
    let str_open = rest.find("<string>")?;
    let val_start = str_open + "<string>".len();
    let str_close = rest[val_start..].find("</string>")?;
    let val = rest[val_start..val_start + str_close].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

#[cfg(target_os = "macos")]
fn inspect_macos_app_bundle(bundle_path: &Path) -> Option<ElectronAppInfo> {
    let framework_dir = bundle_path
        .join("Contents")
        .join("Frameworks")
        .join("Electron Framework.framework");
    if !framework_dir.is_dir() {
        return None;
    }

    let fallback_name = bundle_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Electron")
        .to_string();

    let plist_path = bundle_path.join("Contents").join("Info.plist");
    let (exe_name, bundle_id) = read_macos_bundle_plist(&plist_path);
    let exe_file = exe_name.unwrap_or_else(|| fallback_name.clone());
    let executable_path = bundle_path.join("Contents").join("MacOS").join(&exe_file);
    if !executable_path.is_file() {
        return None;
    }

    Some(build_app_info(
        fallback_name,
        bundle_id,
        bundle_path.to_path_buf(),
        executable_path,
    ))
}

/// Discover all installed Electron apps on the current computer without hardcoding any app names.
pub fn discover_electron_apps() -> Vec<ElectronAppInfo> {
    let mut apps = Vec::new();
    let mut seen_execs = std::collections::HashSet::new();

    #[cfg(target_os = "macos")]
    {
        let mut search_dirs = vec![PathBuf::from("/Applications")];
        if let Ok(home) = std::env::var("HOME") {
            let home_path = PathBuf::from(&home);
            search_dirs.push(home_path.join("Applications"));
            // Also discover Squirrel/updater-managed Electron apps installed under
            // ~/Library/Application Support/<app>/app-<ver>/<App>.app (pick newest version first).
            let app_support = home_path.join("Library/Application Support");
            if let Ok(app_dirs) = std::fs::read_dir(&app_support) {
                for app_dir in app_dirs.flatten() {
                    let path = app_dir.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let mut version_dirs: Vec<PathBuf> = std::fs::read_dir(&path)
                        .ok()
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_dir()
                                && p.file_name()
                                    .and_then(|n| n.to_str())
                                    .map(|n| n.starts_with("app-"))
                                    .unwrap_or(false)
                        })
                        .collect();
                    version_dirs.sort();
                    version_dirs.reverse();
                    if let Some(latest) = version_dirs.into_iter().next() {
                        search_dirs.push(latest);
                    }
                }
            }
        }
        let mut seen_slugs = std::collections::HashSet::new();
        for dir in search_dirs {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("app") {
                    continue;
                }
                if let Some(info) = inspect_macos_app_bundle(&path) {
                    if seen_slugs.insert(info.slug.clone())
                        && seen_execs.insert(info.executable_path.clone())
                    {
                        apps.push(info);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let mut search_dirs = vec![PathBuf::from("/opt")];
        if let Ok(home) = std::env::var("HOME") {
            search_dirs.push(PathBuf::from(&home).join(".local/opt"));
        }
        for root in search_dirs {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let has_asar = dir.join("resources/app.asar").is_file()
                    || dir.join("resources/app").is_dir();
                if !has_asar {
                    continue;
                }
                let name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("electron-app")
                    .to_string();
                let candidate_exe = dir.join(&name);
                if candidate_exe.is_file() && seen_execs.insert(candidate_exe.clone()) {
                    apps.push(build_app_info(name, None, dir, candidate_exe));
                }
            }
        }
    }

    #[cfg(windows)]
    {
        let mut search_dirs = Vec::new();
        for env_key in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Ok(v) = std::env::var(env_key) {
                search_dirs.push(PathBuf::from(v));
            }
        }
        for root in search_dirs {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let has_asar = dir.join("resources").join("app.asar").is_file()
                    || dir.join("resources").join("app").is_dir();
                if !has_asar {
                    continue;
                }
                let name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("electron-app")
                    .to_string();
                if let Ok(files) = std::fs::read_dir(&dir) {
                    if let Some(exe) = files.flatten().map(|e| e.path()).find(|p| {
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("exe"))
                            .unwrap_or(false)
                            && !p
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains("uninstall")
                    }) {
                        if seen_execs.insert(exe.clone()) {
                            apps.push(build_app_info(name, None, dir, exe));
                        }
                    }
                }
            }
        }
    }

    apps.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    apps
}

/// Resolve an Electron app from a display name, slug, bundle ID, `.app` bundle path, or executable path.
pub fn resolve_electron_app(query: &str) -> Result<ElectronAppInfo, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("Electron app name or path cannot be empty.".to_string());
    }

    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_default();
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    #[cfg(target_os = "macos")]
    if expanded.is_dir() && expanded.extension().and_then(|e| e.to_str()) == Some("app") {
        if let Some(info) = inspect_macos_app_bundle(&expanded) {
            return Ok(info);
        }
        return Err(format!(
            "'{}' is a macOS .app bundle, but does not contain Electron Framework.framework.",
            expanded.display()
        ));
    }

    if expanded.is_file() {
        let name = expanded
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("electron-app")
            .to_string();
        let app_path = expanded
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| expanded.clone());
        return Ok(build_app_info(name, None, app_path, expanded));
    }

    let apps = discover_electron_apps();
    let needle = trimmed.to_ascii_lowercase();
    let needle_slug = slugify_app_name(trimmed);

    // 1. Exact match on name, slug, or bundle_id
    if let Some(found) = apps.iter().find(|a| {
        a.name.eq_ignore_ascii_case(trimmed)
            || a.slug == needle_slug
            || a.bundle_id
                .as_deref()
                .map(|b| b.eq_ignore_ascii_case(trimmed))
                .unwrap_or(false)
    }) {
        return Ok(found.clone());
    }

    // 2. Substring match on name or slug
    let matches: Vec<&ElectronAppInfo> = apps
        .iter()
        .filter(|a| {
            a.name.to_ascii_lowercase().contains(&needle) || a.slug.contains(&needle_slug)
        })
        .collect();

    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => {
            let available: Vec<String> = apps.iter().map(|a| a.name.clone()).collect();
            if available.is_empty() {
                Err(format!(
                    "Electron app '{}' not found. No Electron apps were discovered; pass the full .app or executable path.",
                    trimmed
                ))
            } else {
                Err(format!(
                    "Electron app '{}' not found. Discovered Electron apps: {}",
                    trimmed,
                    available.join(", ")
                ))
            }
        }
        _ => {
            let names: Vec<String> = matches.iter().map(|a| a.name.clone()).collect();
            Err(format!(
                "Ambiguous Electron app '{}'; matches: {}. Specify the full name or path.",
                trimmed,
                names.join(", ")
            ))
        }
    }
}

/// Filter out Chrome-only flags that break Electron BrowserWindow rendering or macOS safeStorage.
pub fn build_electron_launch_args(
    profile_dir: &Path,
    options: &ElectronLaunchOptions,
) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-port=0".to_string(),
        format!("--user-data-dir={}", profile_dir.display()),
    ];

    if let Some(ref proxy) = options.proxy {
        let trimmed = proxy.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            args.push(format!("--proxy-server={}", trimmed));
        }
    }
    if let Some(ref bypass) = options.proxy_bypass {
        let trimmed = bypass.trim();
        if !trimmed.is_empty() {
            args.push(format!("--proxy-bypass-list={}", trimmed));
        }
    }
    if options.ignore_https_errors {
        args.push("--ignore-certificate-errors".to_string());
    }

    for raw in &options.args {
        let arg = raw.trim();
        if arg.is_empty()
            || arg == "about:blank"
            || arg == "--headless"
            || arg.starts_with("--headless=")
            || arg == "--use-mock-keychain"
            || arg == "--password-store=basic"
            || arg.starts_with("--remote-debugging-port=")
            || arg.starts_with("--user-data-dir=")
        {
            continue;
        }
        args.push(arg.to_string());
    }

    args
}

pub fn extract_port_from_ws_url(ws_url: &str) -> Option<u16> {
    url::Url::parse(ws_url).ok()?.port()
}

pub fn load_electron_session_meta(slug: &str) -> Option<ElectronSessionMeta> {
    let path = electron_meta_path(slug);
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_electron_session_meta(meta: &ElectronSessionMeta) -> Result<(), String> {
    let path = electron_meta_path(&meta.slug);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create Electron session dir: {}", e))?;
    }
    let json = serde_json::to_string_pretty(meta)
        .map_err(|e| format!("Failed to serialize Electron session metadata: {}", e))?;
    std::fs::write(&path, json)
        .map_err(|e| format!("Failed to write {}: {}", path.display(), e))
}

/// Check if an already-running debuggable instance of this Electron app is reachable over CDP.
pub async fn probe_running_electron_cdp(app: &ElectronAppInfo) -> Option<String> {
    // 1. Check persisted session.json CDP port
    if let Some(meta) = load_electron_session_meta(&app.slug) {
        if let Some(port) = meta.cdp_port {
            if let Ok(ws_url) =
                discover_cdp_url_with_timeout("127.0.0.1", port, None, ELECTRON_PROBE_TIMEOUT).await
            {
                return Some(ws_url);
            }
        }
    }

    // 2. Fallback: check DevToolsActivePort inside the persistent profile dir
    let dap = app.profile_dir.join("DevToolsActivePort");
    if let Ok(content) = std::fs::read_to_string(&dap) {
        let mut lines = content.lines();
        if let (Some(port_str), Some(path)) = (lines.next(), lines.next()) {
            if let Ok(port) = port_str.trim().parse::<u16>() {
                if let Ok(ws_url) =
                    discover_cdp_url_with_timeout("127.0.0.1", port, None, ELECTRON_PROBE_TIMEOUT)
                        .await
                {
                    return Some(ws_url);
                }
                let _ = path;
            }
        }
    }

    None
}

/// Discover all Electron apps and enrich each entry with live running CDP status.
pub async fn discover_electron_apps_with_status() -> Vec<ElectronAppInfo> {
    let mut apps = discover_electron_apps();
    for app in &mut apps {
        app.running_cdp_url = probe_running_electron_cdp(app).await;
    }
    apps
}

/// Launch an Electron app with CDP enabled and a persistent per-app profile directory.
pub fn launch_electron(options: &ElectronLaunchOptions) -> Result<ElectronProcess, String> {
    let query = options
        .app
        .as_deref()
        .or(options.executable_path.as_deref())
        .ok_or_else(|| {
            "No Electron app specified. Pass --electron <app-name-or-path> or set AGENT_BROWSER_ELECTRON."
                .to_string()
        })?;

    let mut app_info = resolve_electron_app(query)?;

    // Allow custom --profile to override the default persistent Electron profile dir.
    if let Some(ref custom_profile) = options.profile {
        let trimmed = custom_profile.trim();
        if !trimmed.is_empty() {
            let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
                let home = std::env::var("HOME")
                    .or_else(|_| std::env::var("USERPROFILE"))
                    .unwrap_or_default();
                PathBuf::from(home).join(rest)
            } else {
                PathBuf::from(trimmed)
            };
            app_info.profile_dir = expanded;
        }
    }

    std::fs::create_dir_all(&app_info.profile_dir).map_err(|e| {
        format!(
            "Failed to create persistent Electron profile dir {}: {}",
            app_info.profile_dir.display(),
            e
        )
    })?;

    // Clear stale DevToolsActivePort before spawning.
    let _ = std::fs::remove_file(app_info.profile_dir.join("DevToolsActivePort"));

    let args = build_electron_launch_args(&app_info.profile_dir, options);

    let mut cmd = Command::new(&app_info.executable_path);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("XDG_CONFIG_HOME").is_none() {
            let xdg_dir = electron_app_dir(&app_info.slug).join("xdg-config");
            let _ = std::fs::create_dir_all(&xdg_dir);
            cmd.env("XDG_CONFIG_HOME", xdg_dir);
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "Failed to launch Electron app '{}' at {}: {}",
            app_info.name,
            app_info.executable_path.display(),
            e
        )
    })?;

    let stderr = child.stderr.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        format!("Failed to capture stderr for Electron app '{}'", app_info.name)
    })?;

    let log_buf: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let log_buf_reader = Arc::clone(&log_buf);
    let (tx, rx) = mpsc::channel::<String>();

    let drain_handle = std::thread::Builder::new()
        .name(format!("electron-{}-stderr", app_info.slug))
        .spawn(move || {
            let reader = BufReader::new(stderr);
            let mut sent = false;
            for line in reader.lines().map_while(Result::ok) {
                if !sent {
                    if let Some(pos) = line.find("DevTools listening on ") {
                        let url = line[pos + "DevTools listening on ".len()..].trim();
                        if url.starts_with("ws://") || url.starts_with("wss://") {
                            let _ = tx.send(url.to_string());
                            sent = true;
                        }
                    }
                }
                if let Ok(mut buf) = log_buf_reader.lock() {
                    if buf.len() >= MAX_LOG_LINES {
                        buf.pop_front();
                    }
                    buf.push_back(line);
                }
            }
        })
        .map_err(|e| format!("Failed to spawn Electron stderr reader: {}", e))?;

    let deadline = Instant::now() + ELECTRON_STARTUP_TIMEOUT;
    let mut ws_url: Option<String> = None;

    while Instant::now() < deadline {
        if let Ok(url) = rx.recv_timeout(Duration::from_millis(75)) {
            ws_url = Some(url);
            break;
        }

        // Fallback: DevToolsActivePort inside profile_dir
        let dap = app_info.profile_dir.join("DevToolsActivePort");
        if let Ok(content) = std::fs::read_to_string(&dap) {
            let mut lines = content.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                let port = port.trim();
                let path = path.trim();
                if !port.is_empty() && path.starts_with('/') {
                    ws_url = Some(format!("ws://127.0.0.1:{}{}", port, path));
                    break;
                }
            }
        }

        if let Ok(Some(status)) = child.try_wait() {
            let recent = log_buf
                .lock()
                .map(|b| b.iter().cloned().collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            return Err(format!(
                "Electron app '{}' exited early (status: {}) before exposing CDP.\n{}",
                app_info.name, status, recent
            ));
        }
    }

    let Some(ws_url) = ws_url else {
        let _ = child.kill();
        let _ = child.wait();
        let recent = log_buf
            .lock()
            .map(|b| b.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        return Err(format!(
            "Timed out waiting for Electron app '{}' to expose CDP (--remote-debugging-port).\n\
             Note: if the app is already running without remote debugging, quit it or use a separate profile.\n{}",
            app_info.name, recent
        ));
    };

    #[cfg(unix)]
    let pgid = Some(child.id() as i32);

    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let meta = ElectronSessionMeta {
        app_name: app_info.name.clone(),
        slug: app_info.slug.clone(),
        bundle_id: app_info.bundle_id.clone(),
        executable_path: app_info.executable_path.clone(),
        profile_dir: app_info.profile_dir.clone(),
        state_path: app_info.state_path.clone(),
        session_name: app_info.session_name.clone(),
        pid: child.id(),
        cdp_port: extract_port_from_ws_url(&ws_url),
        ws_url: ws_url.clone(),
        updated_at_epoch_s: now_s,
    };
    let _ = save_electron_session_meta(&meta);
    app_info.has_persisted_session = true;
    app_info.running_cdp_url = Some(ws_url.clone());

    Ok(ElectronProcess {
        child,
        ws_url,
        app_info,
        #[cfg(unix)]
        pgid,
        _log_drainers: vec![drain_handle],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slugify_app_name() {
        assert_eq!(slugify_app_name("Agent Grid"), "agent-grid");
        assert_eq!(slugify_app_name("Mullvad VPN"), "mullvad-vpn");
        assert_eq!(slugify_app_name("Cursor"), "cursor");
        assert_eq!(slugify_app_name("  Trezor   Suite! "), "trezor-suite");
    }

    #[test]
    fn test_extract_plist_string() {
        let xml = r#"<?xml version="1.0"?>
        <plist version="1.0"><dict>
            <key>CFBundleExecutable</key>
            <string>My Electron App</string>
            <key>CFBundleIdentifier</key>
            <string>com.example.myelectron</string>
        </dict></plist>"#;
        assert_eq!(
            extract_plist_string(xml, "CFBundleExecutable").as_deref(),
            Some("My Electron App")
        );
        assert_eq!(
            extract_plist_string(xml, "CFBundleIdentifier").as_deref(),
            Some("com.example.myelectron")
        );
        assert_eq!(extract_plist_string(xml, "MissingKey"), None);
    }

    #[test]
    fn test_build_electron_launch_args_strips_chrome_breaking_flags() {
        let profile = PathBuf::from("/tmp/electron-profile/sample");
        let opts = ElectronLaunchOptions {
            app: Some("Sample".to_string()),
            executable_path: None,
            profile: None,
            args: vec![
                "--headless=new".to_string(),
                "--headless".to_string(),
                "about:blank".to_string(),
                "--use-mock-keychain".to_string(),
                "--password-store=basic".to_string(),
                "--remote-debugging-port=9222".to_string(),
                "--user-data-dir=/bad".to_string(),
                "--disable-gpu-sandbox".to_string(),
            ],
            proxy: Some("http://127.0.0.1:8080/".to_string()),
            proxy_bypass: Some("localhost".to_string()),
            ignore_https_errors: true,
        };
        let args = build_electron_launch_args(&profile, &opts);
        assert!(args.contains(&"--remote-debugging-port=0".to_string()));
        assert!(args.contains(&"--user-data-dir=/tmp/electron-profile/sample".to_string()));
        assert!(args.contains(&"--proxy-server=http://127.0.0.1:8080".to_string()));
        assert!(args.contains(&"--proxy-bypass-list=localhost".to_string()));
        assert!(args.contains(&"--ignore-certificate-errors".to_string()));
        assert!(args.contains(&"--disable-gpu-sandbox".to_string()));
        assert!(!args.iter().any(|a| a.contains("--headless")));
        assert!(!args.iter().any(|a| a == "about:blank"));
        assert!(!args.iter().any(|a| a == "--use-mock-keychain"));
        assert!(!args.iter().any(|a| a == "--password-store=basic"));
    }

    #[test]
    fn test_electron_session_meta_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("ab-electron-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("AGENT_BROWSER_ELECTRON_DIR", &tmp);

        let slug = "sample-electron-app";
        let meta = ElectronSessionMeta {
            app_name: "Sample Electron App".to_string(),
            slug: slug.to_string(),
            bundle_id: Some("com.example.sample".to_string()),
            executable_path: PathBuf::from("/Applications/Sample.app/Contents/MacOS/Sample"),
            profile_dir: electron_profile_dir(slug),
            state_path: electron_state_path(slug),
            session_name: default_electron_session_name(slug),
            pid: 42424,
            cdp_port: Some(59123),
            ws_url: "ws://127.0.0.1:59123/devtools/browser/abc".to_string(),
            updated_at_epoch_s: 1700000000,
        };
        save_electron_session_meta(&meta).unwrap();
        let loaded = load_electron_session_meta(slug).expect("meta should load");
        assert_eq!(loaded.app_name, "Sample Electron App");
        assert_eq!(loaded.cdp_port, Some(59123));
        assert_eq!(loaded.session_name, "electron-sample-electron-app");

        std::env::remove_var("AGENT_BROWSER_ELECTRON_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_extract_port_from_ws_url() {
        assert_eq!(
            extract_port_from_ws_url("ws://127.0.0.1:64016/devtools/browser/xyz"),
            Some(64016)
        );
        assert_eq!(extract_port_from_ws_url("not-a-url"), None);
    }

    #[test]
    fn test_extract_captured_apis_and_learn_route_redacts_secrets() {
        let tmp = std::env::temp_dir().join(format!("ab-electron-api-{}", uuid::Uuid::new_v4()));
        let cap_dir = tmp.join("sample-app").join("captures");
        std::fs::create_dir_all(&cap_dir).unwrap();
        let log_path = cap_dir.join("electron-sample-app.jsonl");
        let sample_log = concat!(
            "{\"type\":\"exchange\",\"t\":1.0,\"entry\":{\"_resourceType\":\"Script\",\"request\":{\"method\":\"GET\",\"url\":\"https://cdn.example.com/app.js\",\"headers\":[]},\"response\":{\"status\":200,\"content\":{\"mimeType\":\"application/javascript\",\"text\":\"console.log(1)\"}}}}\n",
            "{\"type\":\"exchange\",\"t\":2.0,\"entry\":{\"_resourceType\":\"Fetch\",\"request\":{\"method\":\"GET\",\"url\":\"https://api.example.com/v1/notes?limit=20\",\"headers\":[{\"name\":\"authorization\",\"value\":\"Bearer secret-tok-123\"},{\"name\":\"accept\",\"value\":\"application/json\"}]},\"response\":{\"status\":200,\"content\":{\"mimeType\":\"application/json\",\"text\":\"{\\\"notes\\\":[{\\\"id\\\":1,\\\"title\\\":\\\"Standup\\\"}],\\\"total\\\":1}\"}}}}\n",
            "{\"type\":\"exchange\",\"t\":3.0,\"entry\":{\"_resourceType\":\"XHR\",\"request\":{\"method\":\"POST\",\"url\":\"https://api.example.com/v1/messages\",\"headers\":[{\"name\":\"content-type\",\"value\":\"application/json\"},{\"name\":\"x-api-key\",\"value\":\"top-secret-key\"}],\"postData\":{\"text\":\"{\\\"channel\\\":\\\"general\\\",\\\"text\\\":\\\"hello\\\"}\"}},\"response\":{\"status\":201,\"content\":{\"mimeType\":\"application/json\",\"text\":\"{\\\"id\\\":\\\"msg_1\\\",\\\"ok\\\":true}\"}}}}\n"
        );
        std::fs::write(&log_path, sample_log).unwrap();

        let apis = extract_captured_apis_from_files(&[log_path.clone()]);
        assert_eq!(apis.len(), 2, "static .js script must be filtered out");
        let notes = apis.iter().find(|a| a.path == "/v1/notes").expect("notes endpoint");
        assert_eq!(notes.method, "GET");
        assert_eq!(notes.host, "api.example.com");
        assert_eq!(notes.query_keys, vec!["limit".to_string()]);
        assert_eq!(notes.auth_headers, vec!["authorization".to_string()]);
        assert!(notes.json_keys.contains(&"notes".to_string()));

        // Summary must NEVER leak raw secret values
        let serialized_apis = serde_json::to_string(&apis).unwrap();
        assert!(!serialized_apis.contains("secret-tok-123"));
        assert!(!serialized_apis.contains("top-secret-key"));

        // Learn route by goal
        std::env::set_var("AGENT_BROWSER_ELECTRON_DIR", &tmp);
        let summary = learn_electron_api_from_files(
            "Sample App",
            "sample-app",
            &[log_path],
            Some("list notes"),
            None,
            None,
            None,
        )
        .expect("should learn notes route");
        assert_eq!(summary.method, "GET");
        assert_eq!(summary.path, "/v1/notes");
        assert_eq!(summary.auth_headers, vec!["authorization".to_string()]);
        let serialized_summary = serde_json::to_string(&summary).unwrap();
        assert!(!serialized_summary.contains("secret-tok-123"));

        let listed = list_learned_electron_routes("sample-app");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, summary.id);

        std::env::remove_var("AGENT_BROWSER_ELECTRON_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

// ---------------------------------------------------------------------------
// Electron API capture extraction, route learning, and browserless HTTP replay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedApiEndpoint {
    pub method: String,
    pub host: String,
    pub path: String,
    pub sample_url: String,
    pub status: i64,
    pub mime_type: String,
    pub resource_type: String,
    pub count: usize,
    pub query_keys: Vec<String>,
    pub auth_headers: Vec<String>,
    pub json_keys: Vec<String>,
    pub request_body_keys: Vec<String>,
}

#[derive(Debug, Clone)]
struct CapturedExchangeDetail {
    method: String,
    host: String,
    path: String,
    url_without_query: String,
    full_url: String,
    status: i64,
    mime_type: String,
    resource_type: String,
    query_params: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    post_body: Option<String>,
    response_body: Option<String>,
    json_keys: Vec<String>,
    request_body_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedElectronRoute {
    pub id: String,
    pub app_name: String,
    pub app_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub method: String,
    pub host: String,
    pub path: String,
    pub url_template: String,
    pub query_defaults: std::collections::BTreeMap<String, String>,
    /// Stored on disk (0600) for browserless replay; redacted in summaries.
    pub request_headers: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_template: Option<String>,
    pub expected_status: i64,
    pub json_keys: Vec<String>,
    pub learned_at_epoch_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedElectronRouteSummary {
    pub id: String,
    pub app_name: String,
    pub app_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub method: String,
    pub host: String,
    pub path: String,
    pub url_template: String,
    pub query_keys: Vec<String>,
    pub auth_headers: Vec<String>,
    pub expected_status: i64,
    pub json_keys: Vec<String>,
    pub route_file: PathBuf,
    pub learned_at_epoch_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElectronReplayResult {
    pub ok: bool,
    pub app_slug: String,
    pub route_id: String,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

fn is_auth_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "authorization"
        || lower == "cookie"
        || lower == "x-api-key"
        || lower == "x-auth-token"
        || lower == "x-csrf-token"
        || lower == "x-xsrf-token"
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("auth")
}

fn is_static_asset_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const STATIC_EXTS: &[&str] = &[
        ".js", ".mjs", ".cjs", ".css", ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp", ".ico",
        ".woff", ".woff2", ".ttf", ".otf", ".eot", ".map", ".wasm", ".mp3", ".mp4", ".webm",
    ];
    STATIC_EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn extract_json_top_keys(text: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    if let Some(obj) = val.as_object() {
        let mut keys: Vec<String> = obj.keys().take(24).cloned().collect();
        keys.sort();
        return keys;
    }
    if let Some(arr) = val.as_array() {
        if let Some(first_obj) = arr.first().and_then(|v| v.as_object()) {
            let mut keys: Vec<String> = first_obj.keys().take(24).cloned().collect();
            keys.sort();
            return keys;
        }
    }
    Vec::new()
}

fn parse_capture_exchanges(files: &[PathBuf]) -> Vec<CapturedExchangeDetail> {
    let mut out = Vec::new();
    for file in files {
        let Ok(content) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in content.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if v.get("type").and_then(|t| t.as_str()) != Some("exchange") {
                continue;
            }
            let Some(entry) = v.get("entry") else {
                continue;
            };
            let Some(req) = entry.get("request") else {
                continue;
            };
            let Some(resp) = entry.get("response") else {
                continue;
            };
            let method = req
                .get("method")
                .and_then(|m| m.as_str())
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let Some(full_url) = req.get("url").and_then(|u| u.as_str()) else {
                continue;
            };
            let Ok(parsed) = url::Url::parse(full_url) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                continue;
            }
            let Some(host) = parsed.host_str().map(str::to_string) else {
                continue;
            };
            let host_with_port = match parsed.port() {
                Some(p) => format!("{}:{}", host, p),
                None => host,
            };
            let path = parsed.path().to_string();
            let resource_type = entry
                .get("_resourceType")
                .and_then(|r| r.as_str())
                .unwrap_or("")
                .to_string();
            let mime_type = resp
                .get("content")
                .and_then(|c| c.get("mimeType"))
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string();
            let status = resp.get("status").and_then(|s| s.as_i64()).unwrap_or(0);

            if matches!(
                resource_type.as_str(),
                "Stylesheet" | "Image" | "Font" | "Media" | "Script" | "Manifest"
            ) || is_static_asset_path(&path)
            {
                continue;
            }
            let is_api_like = matches!(resource_type.as_str(), "Fetch" | "XHR")
                || mime_type.contains("json")
                || mime_type.contains("graphql")
                || matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
            if !is_api_like {
                continue;
            }

            let mut url_no_query = parsed.clone();
            url_no_query.set_query(None);
            url_no_query.set_fragment(None);

            let query_params: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();

            let headers: Vec<(String, String)> = req
                .get("headers")
                .and_then(|h| h.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let n = item.get("name")?.as_str()?;
                            let val = item.get("value")?.as_str()?;
                            Some((n.to_string(), val.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();

            let post_body = req
                .get("postData")
                .and_then(|p| p.get("text"))
                .and_then(|t| t.as_str())
                .map(str::to_string);
            let request_body_keys = post_body
                .as_deref()
                .map(extract_json_top_keys)
                .unwrap_or_default();

            let response_body = resp
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|t| t.as_str())
                .map(str::to_string);
            let json_keys = response_body
                .as_deref()
                .map(extract_json_top_keys)
                .unwrap_or_default();

            out.push(CapturedExchangeDetail {
                method,
                host: host_with_port,
                path,
                url_without_query: url_no_query.to_string(),
                full_url: full_url.to_string(),
                status,
                mime_type,
                resource_type,
                query_params,
                headers,
                post_body,
                response_body,
                json_keys,
                request_body_keys,
            });
        }
    }
    out
}

pub fn list_electron_capture_files(slug: &str) -> Vec<PathBuf> {
    let dir = electron_capture_dir(slug);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    files
}

pub fn extract_captured_apis_from_files(files: &[PathBuf]) -> Vec<CapturedApiEndpoint> {
    let exchanges = parse_capture_exchanges(files);
    let mut grouped: std::collections::BTreeMap<(String, String, String), CapturedApiEndpoint> =
        std::collections::BTreeMap::new();

    for ex in exchanges {
        let key = (ex.method.clone(), ex.host.clone(), ex.path.clone());
        let mut auth_headers: Vec<String> = ex
            .headers
            .iter()
            .filter(|(n, _)| is_auth_header_name(n))
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        auth_headers.sort();
        auth_headers.dedup();

        let mut query_keys: Vec<String> = ex.query_params.iter().map(|(k, _)| k.clone()).collect();
        query_keys.sort();
        query_keys.dedup();

        grouped
            .entry(key)
            .and_modify(|ep| {
                ep.count += 1;
                ep.status = ex.status;
                ep.sample_url = ex.full_url.clone();
                if !ex.json_keys.is_empty() {
                    ep.json_keys = ex.json_keys.clone();
                }
                for ah in &auth_headers {
                    if !ep.auth_headers.contains(ah) {
                        ep.auth_headers.push(ah.clone());
                    }
                }
                for qk in &query_keys {
                    if !ep.query_keys.contains(qk) {
                        ep.query_keys.push(qk.clone());
                    }
                }
            })
            .or_insert(CapturedApiEndpoint {
                method: ex.method,
                host: ex.host,
                path: ex.path,
                sample_url: ex.full_url,
                status: ex.status,
                mime_type: ex.mime_type,
                resource_type: ex.resource_type,
                count: 1,
                query_keys,
                auth_headers,
                json_keys: ex.json_keys,
                request_body_keys: ex.request_body_keys,
            });
    }

    let mut list: Vec<CapturedApiEndpoint> = grouped.into_values().collect();
    list.sort_by(|a, b| {
        b.json_keys
            .len()
            .cmp(&a.json_keys.len())
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.path.cmp(&b.path))
    });
    list
}

pub fn extract_captured_apis_for_app(query: &str) -> Result<(ElectronAppInfo, Vec<CapturedApiEndpoint>), String> {
    let app = resolve_electron_app(query).unwrap_or_else(|_| {
        let slug = slugify_app_name(query);
        build_app_info(
            query.to_string(),
            None,
            electron_app_dir(&slug),
            electron_app_dir(&slug),
        )
    });
    let files = list_electron_capture_files(&app.slug);
    let apis = extract_captured_apis_from_files(&files);
    Ok((app, apis))
}

fn summarize_learned_route(route: &LearnedElectronRoute, route_file: PathBuf) -> LearnedElectronRouteSummary {
    let mut auth_headers: Vec<String> = route
        .request_headers
        .keys()
        .filter(|k| is_auth_header_name(k))
        .map(|k| k.to_ascii_lowercase())
        .collect();
    auth_headers.sort();
    auth_headers.dedup();

    let query_keys: Vec<String> = route.query_defaults.keys().cloned().collect();
    LearnedElectronRouteSummary {
        id: route.id.clone(),
        app_name: route.app_name.clone(),
        app_slug: route.app_slug.clone(),
        goal: route.goal.clone(),
        method: route.method.clone(),
        host: route.host.clone(),
        path: route.path.clone(),
        url_template: route.url_template.clone(),
        query_keys,
        auth_headers,
        expected_status: route.expected_status,
        json_keys: route.json_keys.clone(),
        route_file,
        learned_at_epoch_s: route.learned_at_epoch_s,
    }
}

fn score_exchange_for_goal(ex: &CapturedExchangeDetail, goal_tokens: &[String]) -> i64 {
    let mut score: i64 = 0;
    if (200..300).contains(&ex.status) {
        score += 50;
    }
    if ex.mime_type.contains("json") || !ex.json_keys.is_empty() {
        score += 40;
    }
    score += (ex.json_keys.len().min(10) as i64) * 3;
    if !goal_tokens.is_empty() {
        let hay = format!(
            "{} {} {} {} {}",
            ex.method.to_ascii_lowercase(),
            ex.host.to_ascii_lowercase(),
            ex.path.to_ascii_lowercase(),
            ex.json_keys.join(" ").to_ascii_lowercase(),
            ex.request_body_keys.join(" ").to_ascii_lowercase(),
        );
        for tok in goal_tokens {
            if hay.contains(tok) {
                score += 60;
            }
        }
    }
    score
}

pub fn learn_electron_api_from_files(
    app_name: &str,
    slug: &str,
    files: &[PathBuf],
    goal: Option<&str>,
    host_filter: Option<&str>,
    method_filter: Option<&str>,
    path_filter: Option<&str>,
) -> Result<LearnedElectronRouteSummary, String> {
    let exchanges = parse_capture_exchanges(files);
    if exchanges.is_empty() {
        return Err(format!(
            "No captured HTTP/HTTPS API calls found for Electron app '{}'. Drive the app first with `agent-browser --electron \"{}\" ...` so its API calls are captured.",
            app_name, app_name
        ));
    }

    let candidates: Vec<&CapturedExchangeDetail> = exchanges
        .iter()
        .filter(|ex| {
            host_filter
                .map(|h| ex.host.to_ascii_lowercase().contains(&h.to_ascii_lowercase()))
                .unwrap_or(true)
        })
        .filter(|ex| {
            method_filter
                .map(|m| ex.method.eq_ignore_ascii_case(m))
                .unwrap_or(true)
        })
        .filter(|ex| {
            path_filter
                .map(|p| ex.path.to_ascii_lowercase().contains(&p.to_ascii_lowercase()))
                .unwrap_or(true)
        })
        .collect();

    if candidates.is_empty() {
        return Err(format!(
            "No captured API calls matched the filters for '{}'. Run `agent-browser electron apis \"{}\"` to inspect captured endpoints.",
            app_name, app_name
        ));
    }

    let goal_tokens: Vec<String> = goal
        .unwrap_or("")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s.len() >= 2)
        .collect();

    let best = candidates
        .into_iter()
        .max_by_key(|ex| score_exchange_for_goal(ex, &goal_tokens))
        .expect("candidates non-empty");

    let route_id = slugify_app_name(&format!("{}-{}", best.method, best.path));

    let mut query_defaults = std::collections::BTreeMap::new();
    for (k, v) in &best.query_params {
        query_defaults.insert(k.clone(), v.clone());
    }

    let mut request_headers = std::collections::BTreeMap::new();
    for (k, v) in &best.headers {
        let lower = k.to_ascii_lowercase();
        if lower.starts_with(':')
            || matches!(
                lower.as_str(),
                "host" | "content-length" | "connection" | "accept-encoding" | "transfer-encoding"
            )
        {
            continue;
        }
        request_headers.insert(k.clone(), v.clone());
    }

    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let route = LearnedElectronRoute {
        id: route_id.clone(),
        app_name: app_name.to_string(),
        app_slug: slug.to_string(),
        goal: goal.map(str::to_string),
        method: best.method.clone(),
        host: best.host.clone(),
        path: best.path.clone(),
        url_template: best.url_without_query.clone(),
        query_defaults,
        request_headers,
        body_template: best.post_body.clone(),
        expected_status: best.status,
        json_keys: best.json_keys.clone(),
        learned_at_epoch_s: now_s,
    };

    let routes_dir = electron_routes_dir(slug);
    std::fs::create_dir_all(&routes_dir)
        .map_err(|e| format!("Failed to create Electron routes dir: {}", e))?;
    let route_file = routes_dir.join(format!("{}.json", route.id));
    let json = serde_json::to_string_pretty(&route)
        .map_err(|e| format!("Failed to serialize learned Electron route: {}", e))?;
    std::fs::write(&route_file, json)
        .map_err(|e| format!("Failed to write {}: {}", route_file.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&route_file, std::fs::Permissions::from_mode(0o600));
    }

    Ok(summarize_learned_route(&route, route_file))
}

pub fn learn_electron_api(
    query: &str,
    goal: Option<&str>,
    host_filter: Option<&str>,
    method_filter: Option<&str>,
    path_filter: Option<&str>,
) -> Result<LearnedElectronRouteSummary, String> {
    let app = resolve_electron_app(query).unwrap_or_else(|_| {
        let slug = slugify_app_name(query);
        build_app_info(
            query.to_string(),
            None,
            electron_app_dir(&slug),
            electron_app_dir(&slug),
        )
    });
    let files = list_electron_capture_files(&app.slug);
    learn_electron_api_from_files(
        &app.name,
        &app.slug,
        &files,
        goal,
        host_filter,
        method_filter,
        path_filter,
    )
}

pub fn list_learned_electron_routes(app_query_or_slug: &str) -> Vec<LearnedElectronRouteSummary> {
    let slug = resolve_electron_app(app_query_or_slug)
        .map(|a| a.slug)
        .unwrap_or_else(|_| slugify_app_name(app_query_or_slug));
    let dir = electron_routes_dir(&slug);
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(route) = serde_json::from_str::<LearnedElectronRoute>(&raw) {
                out.push(summarize_learned_route(&route, path));
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub async fn replay_learned_electron_route(
    app_query_or_slug: &str,
    route_id: &str,
    param_overrides: &[(String, String)],
    body_override: Option<&str>,
) -> Result<ElectronReplayResult, String> {
    let slug = resolve_electron_app(app_query_or_slug)
        .map(|a| a.slug)
        .unwrap_or_else(|_| slugify_app_name(app_query_or_slug));
    let route_file = electron_routes_dir(&slug).join(format!("{}.json", route_id));
    let raw = std::fs::read_to_string(&route_file).map_err(|_| {
        format!(
            "Learned Electron route '{}' not found for '{}' (expected {}).",
            route_id,
            slug,
            route_file.display()
        )
    })?;
    let route: LearnedElectronRoute = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid learned Electron route {}: {}", route_file.display(), e))?;

    let mut parsed_url = url::Url::parse(&route.url_template)
        .map_err(|e| format!("Invalid route URL '{}': {}", route.url_template, e))?;

    let mut query_map = route.query_defaults.clone();
    let mut body_val: Option<serde_json::Value> = body_override
        .and_then(|b| serde_json::from_str(b).ok())
        .or_else(|| {
            route
                .body_template
                .as_deref()
                .and_then(|b| serde_json::from_str(b).ok())
        });

    for (k, v) in param_overrides {
        if let Some(obj) = body_val.as_mut().and_then(|bv| bv.as_object_mut()) {
            if obj.contains_key(k) {
                obj.insert(k.clone(), serde_json::Value::String(v.clone()));
                continue;
            }
        }
        query_map.insert(k.clone(), v.clone());
    }

    if !query_map.is_empty() {
        let mut pairs = parsed_url.query_pairs_mut();
        for (k, v) in &query_map {
            pairs.append_pair(k, v);
        }
    }

    let method = reqwest::Method::from_bytes(route.method.as_bytes())
        .map_err(|e| format!("Invalid HTTP method '{}': {}", route.method, e))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let mut req_builder = client.request(method, parsed_url.as_str());
    for (k, v) in &route.request_headers {
        req_builder = req_builder.header(k.as_str(), v.as_str());
    }
    if let Some(raw_body) = body_override {
        req_builder = req_builder.body(raw_body.to_string());
    } else if let Some(bv) = body_val {
        req_builder = req_builder.body(bv.to_string());
    } else if let Some(tpl) = route.body_template {
        req_builder = req_builder.body(tpl);
    }

    let t0 = Instant::now();
    let resp = req_builder
        .send()
        .await
        .map_err(|e| format!("Electron API replay failed for {}: {}", parsed_url, e))?;
    let status = resp.status().as_u16();
    let body_text = resp.text().await.unwrap_or_default();
    let elapsed_ms = t0.elapsed().as_millis() as u64;

    let parsed_json = serde_json::from_str::<serde_json::Value>(&body_text).ok();
    let ok = (200..400).contains(&status);

    Ok(ElectronReplayResult {
        ok,
        app_slug: slug,
        route_id: route.id,
        method: route.method,
        url: parsed_url.to_string(),
        status,
        elapsed_ms,
        json: parsed_json.clone(),
        text: if parsed_json.is_some() { None } else { Some(body_text) },
    })
}
