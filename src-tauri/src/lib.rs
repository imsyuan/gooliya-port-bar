pub mod ca;
pub mod proxy;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{menu::{Menu, MenuItem}, tray::TrayIconEvent, Manager, PhysicalPosition};
use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PortEntry {
    pub port: u16,
    pub port_type: String,
    pub project: String,
    pub cmd: String,
    pub pid: u32,
    pub uptime_seconds: u64,
    pub is_idle: bool,
    /// docker 項目所屬 runtime 的 socket 絕對路徑；非 docker 項目為 None。
    #[serde(default)]
    pub docker_host: Option<String>,
}

/// `get_ports` 的回傳：埠列表，加上 docker 偵測的警告（若有）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ScanResponse {
    pub ports: Vec<PortEntry>,
    pub docker_warning: Option<String>,
}

const DOCKER_UNREACHABLE_WARNING: &str =
    "Docker is installed but no running runtime could be reached.";
const DOCKER_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// A service is flagged as idle once it has been running longer than this
/// many seconds (4 hours). Hard-coded on purpose — see design.md decision
/// "殭屍門檻寫死為 4 小時，不做設定選項".
const IDLE_THRESHOLD_SECONDS: u64 = 4 * 60 * 60;

pub fn is_idle_from_uptime(uptime_seconds: u64) -> bool {
    uptime_seconds > IDLE_THRESHOLD_SECONDS
}

/// Parses a `ps -o etime=` value ("mm:ss", "hh:mm:ss", or "dd-hh:mm:ss")
/// into a total number of seconds. Returns `None` if the format is not
/// recognized, so callers can fall back to a safe default instead of
/// failing the whole scan.
fn parse_etime_seconds(etime: &str) -> Option<u64> {
    let etime = etime.trim();
    if etime.is_empty() {
        return None;
    }

    let (days, rest) = match etime.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, etime),
    };

    let parts: Vec<&str> = rest.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m, s] => (h.parse::<u64>().ok()?, m.parse::<u64>().ok()?, s.parse::<u64>().ok()?),
        [m, s] => (0, m.parse::<u64>().ok()?, s.parse::<u64>().ok()?),
        _ => return None,
    };

    Some(days * 86400 + hours * 3600 + minutes * 60 + seconds)
}

fn infer_cmd_label(full_cmd: &str) -> String {
    if full_cmd.contains("vite") {
        "vite dev".to_string()
    } else if full_cmd.contains("astro") {
        "astro dev".to_string()
    } else if full_cmd.contains("next") {
        "next dev".to_string()
    } else if full_cmd.contains("tsx") || full_cmd.contains("ts-node") {
        "tsx / ts-node server".to_string()
    } else if full_cmd.contains("hipki") {
        "hipkiLocalServer".to_string()
    } else {
        full_cmd
            .split_whitespace()
            .last()
            .unwrap_or("")
            .split('/')
            .last()
            .unwrap_or("")
            .to_string()
    }
}

fn infer_project_name(full_cmd: &str) -> String {
    let re = regex::Regex::new(r"/workspace/([^/]+)/").unwrap();
    re.captures(full_cmd)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

/// 找 docker CLI：GUI app 的 PATH 通常不含 /usr/local/bin、/opt/homebrew/bin，
/// 所以先試常見絕對路徑（Docker Desktop / Homebrew / OrbStack），最後才退回 PATH。
fn docker_bin() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        "/usr/local/bin/docker".to_string(),
        "/opt/homebrew/bin/docker".to_string(),
        format!("{home}/.orbstack/bin/docker"),
    ];
    candidates
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or_else(|| "docker".to_string())
}

/// Expands the host side of a docker `Ports` column into published host ports.
/// e.g. "0.0.0.0:3100->3100/tcp, [::]:3100->3100/tcp, 8000/tcp" -> [3100];
/// ranges like "0.0.0.0:8000-8002->8000-8002/tcp" -> [8000, 8001, 8002].
/// Entries without `->` (unpublished ports) are ignored.
fn parse_docker_host_ports(ports: &str) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::new();
    for item in ports.split(',') {
        let Some((host, _)) = item.trim().split_once("->") else {
            continue;
        };
        let host_port = host.rsplit(':').next().unwrap_or("");
        let (start, end) = match host_port.split_once('-') {
            Some((a, b)) => (a.parse::<u16>().ok(), b.parse::<u16>().ok()),
            None => (host_port.parse::<u16>().ok(), host_port.parse::<u16>().ok()),
        };
        if let (Some(s), Some(e)) = (start, end) {
            for p in s..=e {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// `docker ps` 的一列已發布埠：`(container_name, host_port, status)`。
/// `status` 是 docker 原始的 `Status` 字串（例如 "Up 3 hours"）。
type DockerRow = (String, u16, String);

/// 某個 runtime socket 上偵測到的容器埠。
#[derive(Debug, Clone, PartialEq)]
struct DockerPort {
    name: String,
    port: u16,
    status: String,
    /// 回報這筆資料的 socket（canonicalize 後的絕對路徑）。
    host: String,
}

/// 每個 socket 的探測結果；`None` 代表連不上、逾時或非零結束碼。
type SocketProbeResult = (PathBuf, Option<Vec<DockerRow>>);

/// 解析 `docker context ls --format json`（每行一個 JSON 物件）中
/// `unix://` 開頭的 DockerEndpoint；tcp、ssh、缺欄位或格式錯誤的行一律忽略。
fn parse_context_unix_sockets(output: &str) -> Vec<PathBuf> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .filter_map(|v| {
            v.get("DockerEndpoint")?
                .as_str()?
                .strip_prefix("unix://")
                .map(PathBuf::from)
        })
        .collect()
}

/// 已知 runtime 的固定 socket 路徑：OrbStack、Docker Desktop、
/// `/var/run/docker.sock`、Colima、Podman。
fn well_known_socket_paths(home: &str) -> Vec<PathBuf> {
    vec![
        PathBuf::from(format!("{home}/.orbstack/run/docker.sock")),
        PathBuf::from(format!("{home}/.docker/run/docker.sock")),
        PathBuf::from("/var/run/docker.sock"),
        PathBuf::from(format!("{home}/.colima/default/docker.sock")),
        PathBuf::from(format!(
            "{home}/.local/share/containers/podman/machine/podman.sock"
        )),
    ]
}

/// 只保留檔案存在的候選，並以 canonicalize 後的真實路徑去重（保留先出現者）。
/// 例如 `/var/run/docker.sock` 常是指向 OrbStack socket 的 symlink。
fn existing_unique_sockets(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// 執行 docker CLI 並限時；逾時、無法啟動或非零結束碼都回傳 None。
fn run_docker(args: Vec<String>) -> Option<String> {
    let bin = docker_bin();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(Command::new(bin).args(args).output());
    });
    let output = rx.recv_timeout(DOCKER_PROBE_TIMEOUT).ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 解析 `docker ps --format '{{.Names}}\t{{.Ports}}\t{{.Status}}'` 的輸出。
fn parse_docker_ps_rows(stdout: &str) -> Vec<DockerRow> {
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() != 3 {
            continue;
        }
        for port in parse_docker_host_ports(parts[1]) {
            rows.push((parts[0].to_string(), port, parts[2].to_string()));
        }
    }
    rows
}

/// 對單一 socket 執行 `docker -H unix://<socket> ps`。
fn probe_docker_socket(socket: &Path) -> Option<Vec<DockerRow>> {
    let stdout = run_docker(vec![
        "-H".to_string(),
        format!("unix://{}", socket.display()),
        "ps".to_string(),
        "--format".to_string(),
        "{{.Names}}\t{{.Ports}}\t{{.Status}}".to_string(),
    ])?;
    Some(parse_docker_ps_rows(&stdout))
}

/// 並行探測所有 socket，共用同一個 deadline，所以總耗時以 `timeout` 為上限
/// 而不是各 socket 逾時相加。單一 socket 失敗只讓該 socket 的結果為 None。
fn probe_sockets<F>(sockets: &[PathBuf], timeout: Duration, probe: F) -> Vec<SocketProbeResult>
where
    F: Fn(&Path) -> Option<Vec<DockerRow>> + Send + Sync + 'static,
{
    let probe = Arc::new(probe);
    let pending: Vec<_> = sockets
        .iter()
        .map(|socket| {
            let (tx, rx) = std::sync::mpsc::channel();
            let probe = Arc::clone(&probe);
            let path = socket.clone();
            std::thread::spawn(move || {
                let _ = tx.send(probe(&path));
            });
            (socket.clone(), rx)
        })
        .collect();
    let deadline = Instant::now() + timeout;
    pending
        .into_iter()
        .map(|(socket, rx)| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            (socket, rx.recv_timeout(remaining).ok().flatten())
        })
        .collect()
}

/// 合併多個 socket 的結果，以埠號去重（先出現者保留），並記錄所屬 socket。
fn merge_docker_results(results: Vec<SocketProbeResult>) -> Vec<DockerPort> {
    let mut seen: HashSet<u16> = HashSet::new();
    let mut merged = Vec::new();
    for (socket, rows) in results {
        for (name, port, status) in rows.unwrap_or_default() {
            if seen.insert(port) {
                merged.push(DockerPort {
                    name,
                    port,
                    status,
                    host: socket.display().to_string(),
                });
            }
        }
    }
    merged
}

/// 至少有一個 socket 檔案存在、且全部探測失敗時才回傳警告；
/// 沒有任何 socket（沒裝 docker runtime）或有任一個成功回應都不警告。
fn docker_warning_for(results: &[SocketProbeResult]) -> Option<String> {
    if !results.is_empty() && results.iter().all(|(_, rows)| rows.is_none()) {
        Some(DOCKER_UNREACHABLE_WARNING.to_string())
    } else {
        None
    }
}

/// 蒐集所有本機 docker socket：`docker context ls` 的 unix endpoint ∪ 固定路徑。
/// context 列表失敗時只用固定路徑。
fn candidate_docker_sockets() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut candidates = run_docker(vec![
        "context".to_string(),
        "ls".to_string(),
        "--format".to_string(),
        "json".to_string(),
    ])
    .map(|out| parse_context_unix_sockets(&out))
    .unwrap_or_default();
    candidates.extend(well_known_socket_paths(&home));
    existing_unique_sockets(candidates)
}

/// 回傳所有可連線 runtime 上每個容器的已發布埠，以及連不上時的警告。
/// 不依賴 docker CLI 的 current context，也不依賴 `lsof` 的行程名。
fn list_docker_ports() -> (Vec<DockerPort>, Option<String>) {
    let sockets = candidate_docker_sockets();
    let results = probe_sockets(&sockets, DOCKER_PROBE_TIMEOUT, probe_docker_socket);
    let warning = docker_warning_for(&results);
    (merge_docker_results(results), warning)
}

/// Parses a docker `Status` string (e.g. "Up 3 hours", "Up 2 days",
/// "Up About a minute") into a number of seconds. Returns `0` for anything
/// unrecognized (including a stopped container's "Exited ..." status),
/// which also yields `is_idle = false` — a safe default.
fn parse_docker_uptime_seconds(status: &str) -> u64 {
    let status = status.trim();
    let Some(rest) = status.strip_prefix("Up") else {
        return 0;
    };
    let rest = rest.split('(').next().unwrap_or(rest).trim();

    if rest.eq_ignore_ascii_case("About a minute") {
        return 60;
    }
    if rest.eq_ignore_ascii_case("Less than a second") {
        return 0;
    }

    let parts: Vec<&str> = rest.split_whitespace().collect();
    let [amount, unit, ..] = parts.as_slice() else {
        return 0;
    };
    let Ok(amount) = amount.parse::<u64>() else {
        return 0;
    };
    let unit = unit.to_lowercase();

    let multiplier = if unit.starts_with("second") {
        1
    } else if unit.starts_with("minute") {
        60
    } else if unit.starts_with("hour") {
        3600
    } else if unit.starts_with("day") {
        86400
    } else if unit.starts_with("week") {
        604800
    } else if unit.starts_with("month") {
        2_592_000
    } else if unit.starts_with("year") {
        31_536_000
    } else {
        return 0;
    };

    amount * multiplier
}

/// Scans currently listening ports. Exposed as `pub` (not just via the
/// `#[tauri::command]` wrapper below) so the standalone `port-bar-mcp`
/// binary can reuse this exact scanning + idle-detection logic through the
/// crate's `rlib` output, instead of duplicating it. `kill_port_impl` below
/// is deliberately NOT `pub` — the MCP binary is a separate compilation
/// unit consuming only this crate's public API, so it structurally cannot
/// call a private kill function, regardless of what its own code does.
/// Checks whether `path` can be spawned at all (distinct from spawning
/// successfully and getting a non-zero exit code). Used by
/// `scan_ports_checked` to tell "the required tool is missing" apart from
/// "the tool ran and there's simply nothing to report".
fn check_command_available(path: &str) -> Result<(), String> {
    match Command::new(path).arg("-v").output() {
        Ok(_) => Ok(()),
        Err(_) => Err(format!("Required system tool not found: {path}")),
    }
}

/// Same scan as `scan_ports`, but for callers (like `port-bar-mcp`) that
/// need to distinguish "no ports found" from "lsof isn't available on this
/// machine" instead of getting an empty list either way.
pub fn scan_ports_checked() -> Result<Vec<PortEntry>, String> {
    check_command_available("/usr/sbin/lsof")?;
    Ok(scan_ports())
}

pub fn scan_ports() -> Vec<PortEntry> {
    scan_ports_with_status().ports
}

/// 與 `scan_ports` 相同的掃描，另外帶回 docker 偵測的警告（供 GUI 顯示）。
pub fn scan_ports_with_status() -> ScanResponse {
    let output = match Command::new("/usr/sbin/lsof")
        .args(["-i", "-P", "-n"])
        .output()
    {
        Ok(o) => o,
        Err(_) => {
            return ScanResponse { ports: vec![], docker_warning: None };
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut results: Vec<PortEntry> = Vec::new();
    let mut seen_ports: HashSet<u16> = HashSet::new();

    for line in stdout.lines() {
        if !line.contains("LISTEN") {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        let process_name = cols[0];
        let pid_str = cols[1];
        let addr = cols[8];

        let port = match addr.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
            Some(p) => p,
            None => continue,
        };

        if seen_ports.contains(&port) {
            continue;
        }

        let pid: u32 = pid_str.parse().unwrap_or(0);

        let is_node = process_name == "node" || process_name == "node.js";

        // Docker 容器改由下方 `docker ps` 統一處理，不再依賴 lsof 的行程名
        // （Docker Desktop 是 com.docker.*，OrbStack 是 OrbStack，各 runtime 不同）。
        if is_node {
            let ps_output = Command::new("ps")
                .args(["-p", pid_str, "-o", "etime=,command="])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let mut ps_parts = ps_output.splitn(2, char::is_whitespace);
            let etime_str = ps_parts.next().unwrap_or("");
            let full_cmd = ps_parts.next().unwrap_or("").trim_start().to_string();

            let uptime_seconds = parse_etime_seconds(etime_str).unwrap_or(0);
            let is_idle = is_idle_from_uptime(uptime_seconds);

            let project = if full_cmd.contains("hipki") {
                "hipki".to_string()
            } else {
                infer_project_name(&full_cmd)
            };

            let cmd = infer_cmd_label(&full_cmd);

            seen_ports.insert(port);
            results.push(PortEntry {
                port,
                port_type: "npm".to_string(),
                project,
                cmd,
                pid,
                uptime_seconds,
                is_idle,
                docker_host: None,
            });
        }
    }

    let (docker_ports, docker_warning) = list_docker_ports();
    for container in docker_ports {
        if !seen_ports.insert(container.port) {
            continue;
        }
        let uptime_seconds = parse_docker_uptime_seconds(&container.status);
        results.push(PortEntry {
            port: container.port,
            port_type: "docker".to_string(),
            project: container.name,
            cmd: "docker container".to_string(),
            pid: 0,
            uptime_seconds,
            is_idle: is_idle_from_uptime(uptime_seconds),
            docker_host: Some(container.host),
        });
    }

    results.sort_by_key(|e| e.port);
    ScanResponse { ports: results, docker_warning }
}

#[tauri::command]
async fn get_ports() -> Result<ScanResponse, String> {
    Ok(scan_ports_with_status())
}

fn find_pid_for_port(port: u16) -> Option<u32> {
    let output = Command::new("/usr/sbin/lsof")
        .args(["-i", &format!(":{port}"), "-P", "-n", "-t"])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().next()?.trim().parse::<u32>().ok()
}

/// 組出 `docker stop` 的參數；有 `docker_host` 時以 `-H unix://<socket>`
/// 對容器所屬的 runtime 下指令，沒有時沿用 CLI 預設行為。
fn docker_stop_args(project: &str, docker_host: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(host) = docker_host {
        args.push("-H".to_string());
        args.push(format!("unix://{host}"));
    }
    args.push("stop".to_string());
    args.push(project.to_string());
    args
}

fn kill_port_impl(
    port: u16,
    port_type: &str,
    project: &str,
    docker_host: Option<&str>,
) -> Result<(), String> {
    match port_type {
        "npm" => {
            let pid = find_pid_for_port(port)
                .ok_or_else(|| format!("Nothing is listening on port {port} anymore — it may have already stopped"))?;
            let status = Command::new("kill")
                .arg(pid.to_string())
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("Failed to kill process {pid}"))
            }
        }
        "docker" => {
            if project.is_empty() {
                return Err("Container name not found; can't stop the service".to_string());
            }
            let output = Command::new(docker_bin())
                .args(docker_stop_args(project, docker_host))
                .output()
                .map_err(|e| e.to_string())?;
            if output.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                Err(if stderr.is_empty() {
                    format!("Failed to stop container {project}")
                } else {
                    stderr
                })
            }
        }
        other => Err(format!("Unsupported service type: {other}")),
    }
}

#[tauri::command]
async fn kill_port(
    port: u16,
    port_type: String,
    project: String,
    docker_host: Option<String>,
) -> Result<(), String> {
    kill_port_impl(port, &port_type, &project, docker_host.as_deref())
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}


#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct PortPref {
    pub custom_name: Option<String>,
    pub pinned: bool,
}

#[tauri::command]
fn get_prefs(app: tauri::AppHandle) -> HashMap<String, PortPref> {
    let path = match app.path().app_config_dir() {
        Ok(dir) => dir.join("prefs.json"),
        Err(_) => return HashMap::new(),
    };
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

#[tauri::command]
fn save_prefs(app: tauri::AppHandle, prefs: HashMap<String, PortPref>) -> Result<(), String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("prefs.json");
    let json = serde_json::to_string_pretty(&prefs).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn proxy_sync(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<proxy::ProxyManager>>,
    routes: Vec<proxy::Route>,
) -> Result<proxy::ProxyStatus, String> {
    proxy::replace_routes(&state.routes(), &routes);
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(state.ensure_started(&dir).await)
}

#[tauri::command]
async fn proxy_status(
    state: tauri::State<'_, Arc<proxy::ProxyManager>>,
) -> Result<proxy::ProxyStatus, String> {
    Ok(state.status().await)
}

#[tauri::command]
async fn proxy_trust_ca(
    state: tauri::State<'_, Arc<proxy::ProxyManager>>,
) -> Result<proxy::ProxyStatus, String> {
    state.trust_ca().await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                window.show().ok();
                window.set_focus().ok();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let proxy_manager = Arc::new(proxy::ProxyManager::new());
            app.manage(proxy_manager.clone());
            if let Ok(dir) = app.path().app_data_dir() {
                tauri::async_runtime::spawn(async move {
                    proxy_manager.ensure_started(&dir).await;
                });
            }

            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            let window = app.get_webview_window("main").unwrap();
            window.set_skip_taskbar(true).ok();
            apply_vibrancy(&window, NSVisualEffectMaterial::HudWindow, None, Some(14.0)).ok();

            let quit_item = MenuItem::with_id(app, "quit", "Quit Port Bar", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&quit_item])?;

            let tray = app.tray_by_id("main").unwrap();
            tray.set_menu(Some(menu))?;
            tray.set_show_menu_on_left_click(false)?;

            app.on_menu_event(|app, event| {
                if event.id() == "quit" {
                    app.exit(0);
                }
            });

            tray.on_tray_icon_event(|tray_handle, event| {
                if let TrayIconEvent::Click {
                    button: tauri::tray::MouseButton::Left,
                    button_state: tauri::tray::MouseButtonState::Up,
                    rect,
                    ..
                } = event
                {
                    let app = tray_handle.app_handle();
                    let window = app.get_webview_window("main").unwrap();

                    if window.is_visible().unwrap_or(false) {
                        window.hide().unwrap();
                    } else {
                        let scale = window.scale_factor().unwrap_or(2.0);
                        let win_width_physical = 360.0 * scale;

                        // rect.position / rect.size are enums (Physical or Logical), normalize to physical
                        let (rect_x, rect_y) = match rect.position {
                            tauri::Position::Physical(p) => (p.x as f64, p.y as f64),
                            tauri::Position::Logical(l) => (l.x * scale, l.y * scale),
                        };
                        let (rect_w, rect_h) = match rect.size {
                            tauri::Size::Physical(s) => (s.width as f64, s.height as f64),
                            tauri::Size::Logical(s) => (s.width * scale, s.height * scale),
                        };

                        // Center under tray icon, place just below menu bar bottom
                        let x = (rect_x + rect_w / 2.0 - win_width_physical / 2.0) as i32;
                        let y = (rect_y + rect_h + 5.0) as i32;

                        let pos = PhysicalPosition::new(x, y);
                        window.set_position(pos).unwrap();
                        window.show().unwrap();
                        window.set_focus().unwrap();
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Focused(false) = event {
                if window.label() == "main" {
                    window.hide().ok();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_ports, get_prefs, save_prefs, quit_app, kill_port,
            proxy_sync, proxy_status, proxy_trust_ca
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_infer_cmd_label() {
        assert_eq!(infer_cmd_label("/path/to/vite/node_modules/.bin/vite"), "vite dev");
        assert_eq!(infer_cmd_label("node astro dev"), "astro dev");
        assert_eq!(infer_cmd_label("node next"), "next dev");
        assert_eq!(infer_cmd_label("npx tsx server.ts"), "tsx / ts-node server");
    }

    #[test]
    fn test_infer_project_name() {
        assert_eq!(
            infer_project_name("/Users/user/workspace/my-app/node_modules/.bin/vite"),
            "my-app"
        );
        assert_eq!(infer_project_name("/usr/local/bin/node server.js"), "");
    }

    #[test]
    fn test_dedup_and_sort() {
        let mut entries = vec![
            PortEntry { port: 5173, port_type: "npm".into(), project: "a".into(), cmd: "vite dev".into(), pid: 1, uptime_seconds: 0, is_idle: false, docker_host: None },
            PortEntry { port: 3000, port_type: "npm".into(), project: "b".into(), cmd: "next dev".into(), pid: 2, uptime_seconds: 0, is_idle: false, docker_host: None },
            PortEntry { port: 5173, port_type: "npm".into(), project: "dup".into(), cmd: "vite dev".into(), pid: 3, uptime_seconds: 0, is_idle: false, docker_host: None },
        ];

        let mut seen: HashSet<u16> = HashSet::new();
        entries.retain(|e| seen.insert(e.port));
        entries.sort_by_key(|e| e.port);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].port, 3000);
        assert_eq!(entries[1].port, 5173);
        assert_eq!(entries[1].project, "a");
    }

    #[test]
    fn test_find_pid_for_port_resolves_current_holder() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let found = find_pid_for_port(port);
        assert_eq!(found, Some(std::process::id()));
        drop(listener);
    }

    fn free_port() -> u16 {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    }

    #[test]
    fn test_find_pid_for_port_none_when_nothing_listening() {
        assert_eq!(find_pid_for_port(free_port()), None);
    }

    #[test]
    fn test_kill_port_impl_npm_missing_target_returns_error() {
        let result = kill_port_impl(free_port(), "npm", "", None);
        assert!(result.is_err());
    }

    #[test]
    fn test_kill_port_impl_docker_missing_project_returns_error() {
        let result = kill_port_impl(3000, "docker", "", None);
        assert!(result.is_err());
    }

    #[test]
    fn test_kill_port_impl_docker_nonexistent_container_returns_error() {
        // Uses a name that cannot collide with a real container, so this never
        // touches an actual running container even if docker is installed.
        let result = kill_port_impl(3000, "docker", "kill-port-service-test-nonexistent-container-xyz", None);
        assert!(result.is_err());
    }

    #[test]
    fn test_kill_port_impl_unsupported_type_returns_error() {
        let result = kill_port_impl(3000, "unknown", "", None);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_etime_seconds_mm_ss() {
        assert_eq!(parse_etime_seconds("05:30"), Some(330));
    }

    #[test]
    fn test_parse_etime_seconds_hh_mm_ss() {
        assert_eq!(parse_etime_seconds("01:15:30"), Some(4530));
    }

    #[test]
    fn test_parse_etime_seconds_dd_hh_mm_ss() {
        assert_eq!(parse_etime_seconds("2-03:15:30"), Some(184530));
    }

    #[test]
    fn test_parse_etime_seconds_unparseable_returns_none() {
        assert_eq!(parse_etime_seconds(""), None);
        assert_eq!(parse_etime_seconds("not-a-time"), None);
    }

    #[test]
    fn test_parse_docker_host_ports() {
        assert_eq!(
            parse_docker_host_ports("0.0.0.0:3100->3100/tcp, [::]:3100->3100/tcp"),
            vec![3100]
        );
        assert_eq!(parse_docker_host_ports("127.0.0.1:3101->3000/tcp"), vec![3101]);
        // 未發佈的 port（沒有 ->）要略過
        assert_eq!(parse_docker_host_ports("5432/tcp"), Vec::<u16>::new());
        assert_eq!(
            parse_docker_host_ports("0.0.0.0:5174->5174/tcp, 8000/tcp, 0.0.0.0:8888->80/tcp"),
            vec![5174, 8888]
        );
        assert_eq!(
            parse_docker_host_ports("0.0.0.0:8000-8002->8000-8002/tcp"),
            vec![8000, 8001, 8002]
        );
        assert_eq!(parse_docker_host_ports(""), Vec::<u16>::new());
    }

    #[test]
    fn test_parse_docker_uptime_seconds_hours_and_days() {
        assert_eq!(parse_docker_uptime_seconds("Up 3 hours"), 3 * 3600);
        assert_eq!(parse_docker_uptime_seconds("Up 2 days"), 2 * 86400);
    }

    #[test]
    fn test_parse_docker_uptime_seconds_unparseable_returns_zero() {
        assert_eq!(parse_docker_uptime_seconds(""), 0);
        assert_eq!(parse_docker_uptime_seconds("Exited (0) 5 minutes ago"), 0);
    }

    #[test]
    fn test_is_idle_from_uptime_boundary() {
        assert!(!is_idle_from_uptime(14399));
        assert!(!is_idle_from_uptime(14400));
        assert!(is_idle_from_uptime(14401));
    }

    #[test]
    fn test_check_command_available_missing_binary_returns_err() {
        let result = check_command_available("/definitely/not/a/real/path/xyz-test-binary");
        assert!(result.is_err());
    }

    #[test]
    fn test_check_command_available_existing_binary_returns_ok() {
        // /usr/sbin/lsof is a hard runtime dependency of scan_ports() itself,
        // so it must exist wherever these tests run.
        let result = check_command_available("/usr/sbin/lsof");
        assert!(result.is_ok());
    }

    #[test]
    fn test_scan_ports_checked_returns_ok_when_lsof_present() {
        assert!(scan_ports_checked().is_ok());
    }

    #[test]
    fn test_parse_context_unix_sockets_filters_endpoints() {
        let out = [
            r#"{"Name":"orbstack","DockerEndpoint":"unix:///Users/u/.orbstack/run/docker.sock"}"#,
            r#"{"Name":"remote","DockerEndpoint":"tcp://10.0.0.5:2376"}"#,
            r#"{"Name":"ssh","DockerEndpoint":"ssh://user@host"}"#,
            r#"{"Name":"nofield"}"#,
            "not json at all",
            r#"{"Name":"desktop-linux","DockerEndpoint":"unix:///Users/u/.docker/run/docker.sock"}"#,
        ]
        .join("\n");
        assert_eq!(
            parse_context_unix_sockets(&out),
            vec![
                PathBuf::from("/Users/u/.orbstack/run/docker.sock"),
                PathBuf::from("/Users/u/.docker/run/docker.sock"),
            ]
        );
        assert_eq!(parse_context_unix_sockets(""), Vec::<PathBuf>::new());
    }

    #[test]
    fn test_existing_unique_sockets_dedups_symlinks_and_drops_missing() {
        let dir = std::env::temp_dir().join(format!("pb-sock-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("orb.sock");
        fs::write(&real, "").unwrap();
        let link = dir.join("var-run.sock");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let other = dir.join("desktop.sock");
        fs::write(&other, "").unwrap();
        let missing = dir.join("colima.sock");

        let got = existing_unique_sockets(vec![real.clone(), link, other.clone(), missing]);
        let expected = vec![
            fs::canonicalize(&real).unwrap(),
            fs::canonicalize(&other).unwrap(),
        ];
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(got, expected);
    }

    fn rows(items: &[(&str, u16)]) -> Vec<DockerRow> {
        items
            .iter()
            .map(|(n, p)| (n.to_string(), *p, "Up 1 hour".to_string()))
            .collect()
    }

    #[test]
    fn test_probe_sockets_isolates_failures_and_bounds_total_time() {
        let sockets = vec![
            PathBuf::from("/ok.sock"),
            PathBuf::from("/slow.sock"),
            PathBuf::from("/fail.sock"),
        ];
        let started = Instant::now();
        let results = probe_sockets(&sockets, Duration::from_millis(300), |p| {
            match p.to_str().unwrap() {
                "/ok.sock" => Some(rows(&[("a", 3101)])),
                "/slow.sock" => {
                    std::thread::sleep(Duration::from_secs(5));
                    Some(rows(&[("slow", 1)]))
                }
                _ => None,
            }
        });
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].1, Some(rows(&[("a", 3101)])));
        assert_eq!(results[1].1, None);
        assert_eq!(results[2].1, None);
    }

    #[test]
    fn test_merge_docker_results_dedups_by_port_and_records_host() {
        let results = vec![
            (PathBuf::from("/orb.sock"), Some(rows(&[("erp", 3101), ("odoo", 8069)]))),
            (PathBuf::from("/desktop.sock"), Some(rows(&[("dup", 3101), ("web", 8080)]))),
            (PathBuf::from("/dead.sock"), None),
        ];
        let merged = merge_docker_results(results);
        let view: Vec<(&str, u16, &str)> = merged
            .iter()
            .map(|d| (d.name.as_str(), d.port, d.host.as_str()))
            .collect();
        assert_eq!(
            view,
            vec![
                ("erp", 3101, "/orb.sock"),
                ("odoo", 8069, "/orb.sock"),
                ("web", 8080, "/desktop.sock"),
            ]
        );
    }

    #[test]
    fn test_docker_warning_for_conditions() {
        let dead = (PathBuf::from("/dead.sock"), None);
        let empty_ok = (PathBuf::from("/orb.sock"), Some(vec![]));
        // 只有死 socket → 警告
        assert_eq!(
            docker_warning_for(&[dead.clone()]),
            Some(DOCKER_UNREACHABLE_WARNING.to_string())
        );
        // 沒有任何 socket → 不警告
        assert_eq!(docker_warning_for(&[]), None);
        // 有一個成功（即使零容器）→ 不警告
        assert_eq!(docker_warning_for(&[dead, empty_ok]), None);
    }

    #[test]
    fn test_docker_stop_args_with_and_without_host() {
        assert_eq!(
            docker_stop_args("erp", Some("/Users/u/.orbstack/run/docker.sock")),
            vec!["-H", "unix:///Users/u/.orbstack/run/docker.sock", "stop", "erp"]
        );
        assert_eq!(docker_stop_args("erp", None), vec!["stop", "erp"]);
    }

    #[test]
    fn test_well_known_socket_paths_cover_runtimes() {
        let paths = well_known_socket_paths("/Users/u");
        for expected in [
            "/Users/u/.orbstack/run/docker.sock",
            "/Users/u/.docker/run/docker.sock",
            "/var/run/docker.sock",
            "/Users/u/.colima/default/docker.sock",
            "/Users/u/.local/share/containers/podman/machine/podman.sock",
        ] {
            assert!(paths.contains(&PathBuf::from(expected)), "missing {expected}");
        }
    }
}
