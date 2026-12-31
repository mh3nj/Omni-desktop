use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{TrayIconBuilder, TrayIconEvent, MouseButton},
    AppHandle, Emitter, Manager, State, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};


#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppConfig {
    pub close_to_tray: bool,
    pub startup_mode: String,
    pub active_theme: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            startup_mode: "Disabled".into(),
            active_theme: "firouzeh-dark".into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BackupInfo {
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

struct ConfigState(Mutex<AppConfig>);

/// Shared Omni core database (SQLite, WAL). Notes, tasks, links, templates,
/// log entries, AI consent and sync cursors live here.
struct CoreState(Mutex<omni_core::Db>);

#[tauri::command]
fn omni_core_call(
    state: State<'_, CoreState>,
    method: String,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut db = state.0.lock().map_err(|e| e.to_string())?;
    let payload = args.unwrap_or_else(|| serde_json::json!({}));
    omni_core::api::dispatch(&mut db, &method, &payload)
}

fn get_data_dir() -> PathBuf {
    let mut dir = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push("omni-desktop");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn config_path() -> PathBuf {
    get_data_dir().join("omni_config.json")
}

fn load_config_from_disk() -> AppConfig {
    let path = config_path();
    if path.exists() {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
    }
    AppConfig::default()
}

fn atomic_write(path: &PathBuf, content: &str) -> Result<(), String> {
    let tmp_path = path.with_extension("tmp");
    fs::write(&tmp_path, content).map_err(|e| format!("Failed writing temp file: {}", e))?;
    fs::rename(&tmp_path, path).map_err(|e| format!("Failed atomic rename: {}", e))?;
    Ok(())
}

fn is_safe_backup_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name.starts_with("omni_backup_")
        && name.ends_with(".json")
}

fn apply_autostart_mode(app: &AppHandle, mode: &str) {
    let autostart_manager = app.autolaunch();
    match mode {
        "Disabled" => {
            let _ = autostart_manager.disable();
        }
        "RunAtStartup" | "RunAtStartupInTray" => {
            let _ = autostart_manager.enable();
        }
        _ => {
            let _ = autostart_manager.disable();
        }
    }
}

#[tauri::command]
fn get_app_config(state: State<'_, ConfigState>) -> AppConfig {
    state.0.lock().map(|c| c.clone()).unwrap_or_default()
}

#[tauri::command]
fn save_app_config(
    app: AppHandle,
    state: State<'_, ConfigState>,
    config: AppConfig,
) -> Result<(), String> {
    let serialized = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    atomic_write(&config_path(), &serialized)?;
    apply_autostart_mode(&app, &config.startup_mode);
    if let Ok(mut guard) = state.0.lock() {
        *guard = config;
    }
    Ok(())
}

#[tauri::command]
fn save_health_data(data: String) -> Result<String, String> {
    let data_dir = get_data_dir();
    let file_path = data_dir.join("omni_data.json");

    // Auto-create daily rolling snapshot backup (retain last 14 snapshots)
    let date_str = chrono::Local::now().format("%Y-%m-%d").to_string();
    let backup_dir = data_dir.join("backups");
    let _ = fs::create_dir_all(&backup_dir);
    let backup_file = backup_dir.join(format!("omni_backup_{}.json", date_str));

    if !backup_file.exists() {
        let _ = atomic_write(&backup_file, &data);
        prune_old_backups(&backup_dir, 14);
    }

    atomic_write(&file_path, &data)?;
    Ok("Encrypted vault saved atomically with daily snapshot".into())
}

fn prune_old_backups(backup_dir: &PathBuf, keep: usize) {
    if let Ok(entries) = fs::read_dir(backup_dir) {
        let mut files: Vec<(String, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if is_safe_backup_filename(&name) {
                    Some((name, e.path()))
                } else {
                    None
                }
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in files.into_iter().skip(keep) {
            let _ = fs::remove_file(path);
        }
    }
}

#[tauri::command]
fn load_health_data() -> Result<String, String> {
    let file_path = get_data_dir().join("omni_data.json");
    if file_path.exists() {
        fs::read_to_string(&file_path).map_err(|e| e.to_string())
    } else {
        Ok("{}".into())
    }
}

#[tauri::command]
fn list_backups() -> Result<Vec<BackupInfo>, String> {
    let backup_dir = get_data_dir().join("backups");
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let entries = fs::read_dir(&backup_dir).map_err(|e| e.to_string())?;
    for entry in entries.filter_map(|e| e.ok()) {
        let file_name = entry.file_name().to_string_lossy().to_string();
        if !is_safe_backup_filename(&file_name) {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let modified_at = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: chrono::DateTime<chrono::Local> = t.into();
                dt.to_rfc3339()
            })
            .unwrap_or_default();
        items.push(BackupInfo {
            file_name,
            size_bytes: meta.len(),
            modified_at,
        });
    }
    items.sort_by(|a, b| b.file_name.cmp(&a.file_name));
    Ok(items)
}

#[tauri::command]
fn restore_backup(file_name: String) -> Result<String, String> {
    if !is_safe_backup_filename(&file_name) {
        return Err("Invalid backup filename.".into());
    }
    let data_dir = get_data_dir();
    let backup_path = data_dir.join("backups").join(&file_name);
    if !backup_path.exists() {
        return Err("Snapshot file not found.".into());
    }
    let content = fs::read_to_string(&backup_path).map_err(|e| e.to_string())?;

    // Save current vault as pre-restore safety backup
    let main_path = data_dir.join("omni_data.json");
    if main_path.exists() {
        if let Ok(existing) = fs::read_to_string(&main_path) {
            let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S").to_string();
            let safety_path = data_dir
                .join("backups")
                .join(format!("omni_backup_prerestore_{}.json", stamp));
            let _ = atomic_write(&safety_path, &existing);
        }
    }

    atomic_write(&main_path, &content)?;
    Ok(content)
}

#[tauri::command]
fn set_startup_preference(
    app: AppHandle,
    state: State<'_, ConfigState>,
    mode: String,
) -> Result<(), String> {
    apply_autostart_mode(&app, &mode);
    if let Ok(mut guard) = state.0.lock() {
        guard.startup_mode = mode.clone();
        let serialized = serde_json::to_string_pretty(&*guard).map_err(|e| e.to_string())?;
        atomic_write(&config_path(), &serialized)?;
    }
    Ok(())
}

#[tauri::command]
fn get_storage_stats() -> Result<serde_json::Value, String> {
    let data_dir = get_data_dir();
    let file_path = data_dir.join("omni_data.json");
    let backup_dir = data_dir.join("backups");

    let size_bytes = if file_path.exists() {
        fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };

    let backup_count = if backup_dir.exists() {
        fs::read_dir(&backup_dir)
            .map(|entries| entries.filter_map(|e| e.ok()).count())
            .unwrap_or(0)
    } else {
        0
    };

    Ok(serde_json::json!({
        "path": data_dir.to_string_lossy(),
        "fileSize": size_bytes,
        "backupCount": backup_count,
        "status": "Encrypted Local Vault (Atomic Write)"
    }))
}

#[tauri::command]
fn set_tray_icon_rgba(
    app: AppHandle,
    rgba: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<(), String> {
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err("Invalid tray icon dimensions.".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Tray icon dimension overflow.".to_string())?;
    if rgba.len() != expected {
        return Err("Invalid RGBA buffer length.".into());
    }
    if let Some(tray) = app.tray_by_id("main-tray") {
        let img = Image::new_owned(rgba, width, height);
        tray.set_icon(Some(img)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// HTTP sync port for mobile, desktop and web data exchange.
const HTTP_PORT: u16 = 40410;

/// Local-network sync state. The HTTP server runs on a background thread.
/// Desktop data lives in WebView localStorage, so POST /sync goes to the
/// React app by event and comes back through local_sync_respond.
struct LocalSyncHost {
    is_hosting: Mutex<bool>,
    my_ip: Mutex<Option<String>>,
    responses: Mutex<HashMap<String, std::sync::mpsc::Sender<Result<String, String>>>>,
    next_id: std::sync::atomic::AtomicU64,
    app: Mutex<Option<AppHandle>>,
    server_thread: Mutex<Option<thread::JoinHandle<()>>>,
}

struct LocalSyncState(Arc<LocalSyncHost>);

impl LocalSyncHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            is_hosting: Mutex::new(false),
            my_ip: Mutex::new(None),
            responses: Mutex::new(HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
            app: Mutex::new(None),
            server_thread: Mutex::new(None),
        })
    }
}

#[tauri::command]
fn local_sync_start_host(app: AppHandle, state: State<'_, LocalSyncState>) -> Result<bool, String> {
    {
        let hosting = state.0.is_hosting.lock().map_err(|e| e.to_string())?;
        if *hosting {
            return Ok(true);
        }
    }

    let listener = TcpListener::bind(("0.0.0.0", HTTP_PORT))
        .map_err(|e| format!("Port {} is busy or blocked: {}", HTTP_PORT, e))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;

    let my_ip = local_ip().unwrap_or_else(|_| "127.0.0.1".to_string());
    *state.0.my_ip.lock().map_err(|e| e.to_string())? = Some(my_ip);
    *state.0.app.lock().map_err(|e| e.to_string())? = Some(app);
    *state.0.is_hosting.lock().map_err(|e| e.to_string())? = true;

    let state_clone = state.0.clone();
    let handle = thread::spawn(move || http_server_loop(state_clone, listener));
    *state.0.server_thread.lock().map_err(|e| e.to_string())? = Some(handle);
    Ok(true)
}

#[tauri::command]
fn local_sync_stop_host(state: State<'_, LocalSyncState>) -> Result<(), String> {
    *state.0.is_hosting.lock().map_err(|e| e.to_string())? = false;
    let handle = state.0.server_thread.lock().map_err(|e| e.to_string())?.take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
    *state.0.my_ip.lock().map_err(|e| e.to_string())? = None;
    *state.0.app.lock().map_err(|e| e.to_string())? = None;
    state.0.responses.lock().map_err(|e| e.to_string())?.clear();
    Ok(())
}

#[tauri::command]
fn local_sync_get_peers() -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[tauri::command]
fn local_sync_get_my_ip(state: State<'_, LocalSyncState>) -> Result<Option<String>, String> {
    let my_ip = state.0.my_ip.lock().map_err(|e| e.to_string())?;
    Ok(my_ip.clone())
}

#[tauri::command]
fn local_sync_respond(
    state: State<'_, LocalSyncState>,
    request_id: String,
    payload: String,
    error: Option<String>,
) -> Result<(), String> {
    let sender = state
        .0
        .responses
        .lock()
        .map_err(|e| e.to_string())?
        .remove(&request_id);
    if let Some(tx) = sender {
        let result = match error {
            Some(code) if !code.trim().is_empty() => Err(code.trim().to_string()),
            _ => Ok(payload),
        };
        let _ = tx.send(result);
    }
    Ok(())
}

fn local_ip() -> Result<String, std::io::Error> {
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect("8.8.8.8:80")?;
    let local = sock.local_addr()?;
    Ok(local.ip().to_string())
}

const CORS_HEADERS: &str = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Omni-Token, Mcp-Session-Id, MCP-Protocol-Version\r\nAccess-Control-Allow-Private-Network: true\r\n";

fn write_http_response(stream: &mut std::net::TcpStream, status: &str, content_type: &str, body: &str) {
    let headers = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
        status,
        content_type,
        body.as_bytes().len(),
        CORS_HEADERS
    );
    let _ = stream.write_all(headers.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn http_server_loop(state: Arc<LocalSyncHost>, listener: TcpListener) {
    while *state.is_hosting.lock().unwrap() {
        match listener.accept() {
            Ok((stream, _addr)) => {
                let state_clone = state.clone();
                thread::spawn(move || handle_http_connection(state_clone, stream));
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => {
                thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn handle_http_connection(state: Arc<LocalSyncHost>, mut stream: std::net::TcpStream) {
    // Accepted sockets inherit the non-blocking flag from the listener on Windows.
    // Force blocking mode so split header/body writes (Dart HttpClient) are read fully.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(15)));

    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
        if buffer.len() > 64 * 1024 {
            write_http_response(&mut stream, "431 Request Header Fields Too Large", "application/json", "{\"error\":\"invalid_bundle\"}");
            return;
        }
        if let Some(pos) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
    }

    let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    let method = parts.get(0).copied().unwrap_or("");
    let path = parts.get(1).copied().unwrap_or("/");

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    if content_length > 50 * 1024 * 1024 {
        write_http_response(&mut stream, "413 Payload Too Large", "application/json", "{\"error\":\"invalid_bundle\"}");
        return;
    }

    let body_start = header_end + 4;
    let total_needed = body_start.saturating_add(content_length);
    while buffer.len() < total_needed {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted || e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }
    let body_end = buffer.len().min(total_needed);
    let body_bytes: &[u8] = if buffer.len() >= body_start { &buffer[body_start..body_end] } else { &[] };

    if method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", "text/plain", "");
        return;
    }
    if method == "GET" && path == "/ping" {
        let body = serde_json::json!({
            "name": "omni-sync",
            "version": 1,
            "app": "desktop",
            "deviceLabel": "Omni Desktop",
            "port": HTTP_PORT,
        }).to_string();
        write_http_response(&mut stream, "200 OK", "application/json", &body);
        return;
    }
    if method == "GET" && path == "/peers" {
        write_http_response(&mut stream, "200 OK", "application/json", "{\"peers\":[]}");
        return;
    }
    if method == "POST" && path == "/sync" {
        let body_text = String::from_utf8_lossy(body_bytes).to_string();
        let bundle: serde_json::Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(_) => {
                write_http_response(&mut stream, "400 Bad Request", "application/json", "{\"error\":\"invalid_bundle\"}");
                return;
            }
        };
        if bundle.get("encrypted").and_then(|v| v.as_bool()).unwrap_or(false) {
            write_http_response(&mut stream, "400 Bad Request", "application/json", "{\"error\":\"encrypted_not_supported\"}");
            return;
        }

        let id = state.next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_string();
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        {
            let mut responses = state.responses.lock().unwrap();
            responses.insert(id.clone(), tx);
        }
        let app = state.app.lock().unwrap().clone();
        let emitted = match app {
            Some(app_handle) => app_handle.emit(
                "omni-local-sync-request",
                serde_json::json!({ "id": id, "bundle": bundle }),
            ).is_ok(),
            None => false,
        };
        if !emitted {
            state.responses.lock().unwrap().remove(&id);
            write_http_response(&mut stream, "503 Service Unavailable", "application/json", "{\"error\":\"bridge_not_ready\"}");
            return;
        }

        let answer = rx.recv_timeout(std::time::Duration::from_secs(25));
        state.responses.lock().unwrap().remove(&id);
        match answer {
            Ok(Ok(payload_text)) => {
                let payload_map: serde_json::Value = match serde_json::from_str::<serde_json::Value>(&payload_text) {
                    Ok(v) if v.is_object() => v,
                    _ => {
                        write_http_response(&mut stream, "500 Internal Server Error", "application/json", "{\"error\":\"merge_failed\"}");
                        return;
                    }
                };
                let canonical = serde_json::to_string(&payload_map).unwrap_or_else(|_| "{}".to_string());
                let response = serde_json::json!({
                    "format": "omni-vault",
                    "version": 1,
                    "deviceId": "omni_desktop_host",
                    "deviceLabel": "Omni Desktop Host",
                    "exportedAt": chrono::Local::now().to_rfc3339(),
                    "encrypted": false,
                    "checksum": "lan",
                    "payload": canonical,
                });
                write_http_response(&mut stream, "200 OK", "application/json", &response.to_string());
            }
            Ok(Err(error_code)) => {
                let response = serde_json::json!({ "error": error_code }).to_string();
                write_http_response(&mut stream, "500 Internal Server Error", "application/json", &response);
            }
            Err(_) => {
                write_http_response(&mut stream, "504 Gateway Timeout", "application/json", "{\"error\":\"host_timeout\"}");
            }
        }
        return;
    }
    write_http_response(&mut stream, "404 Not Found", "application/json", "{\"error\":\"host_error\"}");
}


// ── Local MCP server (JSON-RPC 2.0 over HTTP) ────────────────────────────────
// Desktop data lives in the WebView, so POST /mcp is forwarded to the React app
// by event and returns through mcp_respond. Binds to 127.0.0.1 only.

const MCP_PORT: u16 = 8765;

struct McpServer {
    running: Mutex<bool>,
    port: Mutex<u16>,
    token: Mutex<String>,
    responses: Mutex<HashMap<String, std::sync::mpsc::Sender<Result<String, String>>>>,
    next_id: std::sync::atomic::AtomicU64,
    app: Mutex<Option<AppHandle>>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

struct McpState(Arc<McpServer>);

impl McpServer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            running: Mutex::new(false),
            port: Mutex::new(MCP_PORT),
            token: Mutex::new(String::new()),
            responses: Mutex::new(HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
            app: Mutex::new(None),
            thread: Mutex::new(None),
        })
    }
}

fn start_mcp_internal(state: &Arc<McpServer>, app: AppHandle, port: u16, token: String) -> Result<bool, String> {
    if port < 1024 {
        return Err("MCP port must be between 1024 and 65535".into());
    }
    {
        let running = state.running.lock().map_err(|e| e.to_string())?;
        if *running {
            return Ok(true);
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("Port {} is busy or blocked: {}", port, e))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    *state.port.lock().map_err(|e| e.to_string())? = port;
    *state.token.lock().map_err(|e| e.to_string())? = token.trim().to_string();
    *state.app.lock().map_err(|e| e.to_string())? = Some(app);
    *state.running.lock().map_err(|e| e.to_string())? = true;
    let state_clone = state.clone();
    let handle = thread::spawn(move || mcp_server_loop(state_clone, listener));
    *state.thread.lock().map_err(|e| e.to_string())? = Some(handle);
    Ok(true)
}

#[tauri::command]
fn mcp_start(app: AppHandle, state: State<'_, McpState>, port: Option<u16>, token: Option<String>) -> Result<bool, String> {
    start_mcp_internal(&state.0, app, port.unwrap_or(MCP_PORT), token.unwrap_or_default())
}

#[tauri::command]
fn mcp_stop(state: State<'_, McpState>) -> Result<(), String> {
    *state.0.running.lock().map_err(|e| e.to_string())? = false;
    let handle = state.0.thread.lock().map_err(|e| e.to_string())?.take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
    *state.0.app.lock().map_err(|e| e.to_string())? = None;
    state.0.responses.lock().map_err(|e| e.to_string())?.clear();
    Ok(())
}

#[tauri::command]
fn mcp_status(state: State<'_, McpState>) -> Result<serde_json::Value, String> {
    let running = *state.0.running.lock().map_err(|e| e.to_string())?;
    let port = *state.0.port.lock().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "running": running,
        "port": port,
        "url": format!("http://127.0.0.1:{}/mcp", port),
    }))
}

#[tauri::command]
fn mcp_respond(state: State<'_, McpState>, request_id: String, payload: String) -> Result<(), String> {
    let sender = state.0.responses.lock().map_err(|e| e.to_string())?.remove(&request_id);
    if let Some(tx) = sender {
        let _ = tx.send(Ok(payload));
    }
    Ok(())
}

fn mcp_server_loop(state: Arc<McpServer>, listener: TcpListener) {
    while *state.running.lock().unwrap() {
        match listener.accept() {
            Ok((stream, _addr)) => {
                let state_clone = state.clone();
                thread::spawn(move || handle_mcp_connection(state_clone, stream));
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => {
                thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

fn header_value(header_text: &str, name: &str) -> Option<String> {
    for line in header_text.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn handle_mcp_connection(state: Arc<McpServer>, mut stream: std::net::TcpStream) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(35)));
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
        if buffer.len() > 64 * 1024 {
            write_http_response(&mut stream, "431 Request Header Fields Too Large", "application/json", "{\"error\":\"headers_too_large\"}");
            return;
        }
        if let Some(pos) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
    }
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    let method = parts.get(0).copied().unwrap_or("");
    let path = parts.get(1).copied().unwrap_or("/");

    let content_length = header_value(&header_text, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > 2 * 1024 * 1024 {
        write_http_response(&mut stream, "413 Payload Too Large", "application/json", "{\"error\":\"request_too_large\"}");
        return;
    }
    let body_start = header_end + 4;
    let total_needed = body_start.saturating_add(content_length);
    while buffer.len() < total_needed {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted || e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }
    let body_end = buffer.len().min(total_needed);
    let body_bytes: &[u8] = if buffer.len() >= body_start { &buffer[body_start..body_end] } else { &[] };

    if method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", "text/plain", "");
        return;
    }
    if method == "GET" && (path == "/health" || path == "/") {
        let port = *state.port.lock().unwrap();
        let body = serde_json::json!({
            "status": "ok",
            "name": "omni",
            "version": "3.1.0",
            "mcp": format!("http://127.0.0.1:{}/mcp", port),
        }).to_string();
        write_http_response(&mut stream, "200 OK", "application/json", &body);
        return;
    }
    if method == "POST" && (path == "/mcp" || path == "/") {
        let token = state.token.lock().map(|t| t.clone()).unwrap_or_default();
        if !token.is_empty() {
            let header_token = header_value(&header_text, "x-omni-token").unwrap_or_default();
            let auth = header_value(&header_text, "authorization").unwrap_or_default();
            if header_token != token && auth != format!("Bearer {}", token) {
                write_http_response(&mut stream, "401 Unauthorized", "application/json", "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32001,\"message\":\"Unauthorized: send X-Omni-Token or Authorization: Bearer <token>\"}}");
                return;
            }
        }
        let body_text = String::from_utf8_lossy(body_bytes).to_string();
        if serde_json::from_str::<serde_json::Value>(&body_text).is_err() {
            write_http_response(&mut stream, "400 Bad Request", "application/json", "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}");
            return;
        }
        let id = state.next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_string();
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        state.responses.lock().unwrap().insert(id.clone(), tx);
        let app = state.app.lock().unwrap().clone();
        let emitted = match app {
            Some(app_handle) => app_handle
                .emit("omni-mcp-request", serde_json::json!({ "id": id, "body": body_text }))
                .is_ok(),
            None => false,
        };
        if !emitted {
            state.responses.lock().unwrap().remove(&id);
            write_http_response(&mut stream, "503 Service Unavailable", "application/json", "{\"error\":\"bridge_not_ready\"}");
            return;
        }
        let answer = rx.recv_timeout(std::time::Duration::from_secs(30));
        state.responses.lock().unwrap().remove(&id);
        match answer {
            Ok(Ok(payload_text)) => {
                if payload_text.trim().is_empty() {
                    write_http_response(&mut stream, "202 Accepted", "application/json", "");
                } else {
                    write_http_response(&mut stream, "200 OK", "application/json", &payload_text);
                }
            }
            Ok(Err(error_code)) => {
                let body = serde_json::json!({ "error": error_code }).to_string();
                write_http_response(&mut stream, "500 Internal Server Error", "application/json", &body);
            }
            Err(_) => {
                write_http_response(&mut stream, "504 Gateway Timeout", "application/json", "{\"error\":\"mcp_timeout\"}");
            }
        }
        return;
    }
    if method == "GET" && path == "/mcp" {
        write_http_response(&mut stream, "405 Method Not Allowed", "application/json", "{\"error\":\"use_post_mcp\"}");
        return;
    }
    write_http_response(&mut stream, "404 Not Found", "application/json", "{\"error\":\"not_found\"}");
}

pub fn run() {
    let initial_config = load_config_from_disk();

    tauri::Builder::default()
        .manage(ConfigState(Mutex::new(initial_config.clone())))
        .manage(LocalSyncState(LocalSyncHost::new()))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(move |app| {
            // Initialize the shared omni_core SQLite database (versioned migrations).
            let core_path = get_data_dir().join("omni_core.db");
            let core_db = omni_core::Db::open_with_node(&core_path, "desktop")
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
            app.manage(CoreState(Mutex::new(core_db)));
            // The local MCP server is opt-in. It starts from the desktop settings panel.
            app.manage(McpState(McpServer::new()));
            // Register OS-level global shortcut: Ctrl+Shift+O / Cmd+Shift+O
            let shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyO);
            let app_handle = app.handle().clone();
            let _ = app.global_shortcut().on_shortcut(shortcut, move |_app, _sc, event| {
                if event.state() == ShortcutState::Pressed {
                    if let Some(win) = app_handle.get_webview_window("main") {
                        let _ = win.show();
                        let _ = win.set_focus();
                    }
                    let _ = app_handle.emit("quick-log-toggle", ());
                }
            });
            // Register OS-level global shortcut: Ctrl+Shift+K / Cmd+Shift+K for the command palette.
            let palette_shortcut =
                Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyK);
            let palette_handle = app.handle().clone();
            let _ = app
                .global_shortcut()
                .on_shortcut(palette_shortcut, move |_app, _sc, event| {
                    if event.state() == ShortcutState::Pressed {
                        if let Some(win) = palette_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                        let _ = palette_handle.emit("command-palette-toggle", ());
                    }
                });

            // Build Tray Menu
            let quick_i = MenuItem::with_id(app, "quick", "Quick Log (Ctrl+Shift+O)", true, None::<&str>)?;
            let show_i = MenuItem::with_id(app, "show", "Open Omni", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit Omni", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &quick_i, &quit_i])?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .menu(&menu)
                .tooltip("Omni Health Suite");
            if let Some(default_icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(default_icon.clone());
            }
            let _tray = tray_builder
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "quit" => app.exit(0),
                    "quick" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                        let _ = app.emit("quick-log-toggle", ());
                    }
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    match event {
                        TrayIconEvent::Click { button: MouseButton::Left, .. } => {
                            // Left-click on tray icon shows the window
                            let app = tray.app_handle();
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                        TrayIconEvent::Click { button: MouseButton::Right, .. } => {
                            // Right-click shows the tray context menu; do not open window here
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            // Distinguish RunAtStartup vs RunAtStartupInTray cleanly
            let args: Vec<String> = std::env::args().collect();
            let launched_via_autostart =
                args.iter().any(|arg| arg == "--autostart" || arg == "--minimized");
            let current_cfg = load_config_from_disk();
            if launched_via_autostart && current_cfg.startup_mode == "RunAtStartupInTray"
            {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.hide();
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.app_handle().state::<ConfigState>();
                let close_to_tray = state
                    .0
                    .lock()
                    .map(|c| c.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_config,
            save_app_config,
            save_health_data,
            load_health_data,
            list_backups,
            restore_backup,
            set_startup_preference,
            get_storage_stats,
            set_tray_icon_rgba,
            local_sync_start_host,
            local_sync_stop_host,
            local_sync_get_peers,
            local_sync_get_my_ip,
            local_sync_respond,
            mcp_start,
            mcp_stop,
            mcp_status,
            mcp_respond,
            omni_core_call,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
