use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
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

/// Discovery port for local sync.
const DISCOVERY_PORT: u16 = 40411;
/// HTTP sync port for mobile/desktop data exchange.
const HTTP_PORT: u16 = 40410;
const DISCOVER_MSG: &str = "OMNI_SYNC_DISCOVER";
const HERE_MSG: &str = "OMNI_SYNC_HERE";

/// Local-network sync discovery state (UDP only).
struct LocalSyncHost {
    udp: Mutex<Option<UdpSocket>>,
    tcp_listener: Mutex<Option<TcpListener>>,
    peers: Mutex<HashMap<String, chrono::DateTime<chrono::Local>>>,
    is_hosting: Mutex<bool>,
    my_ip: Mutex<Option<String>>,
    data_lock: Mutex<()>,
}

struct LocalSyncState(Arc<LocalSyncHost>);

impl LocalSyncHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            udp: Mutex::new(None),
            tcp_listener: Mutex::new(None),
            peers: Mutex::new(HashMap::new()),
            is_hosting: Mutex::new(false),
            my_ip: Mutex::new(None),
            data_lock: Mutex::new(()),
        })
    }
}

#[tauri::command]
fn local_sync_start_host(state: State<'_, LocalSyncState>) -> Result<bool, String> {
    let mut hosting = state.0.is_hosting.lock().map_err(|e| e.to_string())?;
    if *hosting {
        return Ok(true);
    }
    *hosting = true;

    let my_ip = local_ip().unwrap_or_else(|_| "0.0.0.0".to_string());

    // Store my_ip for frontend display
    *state.0.my_ip.lock().map_err(|e| e.to_string())? = Some(my_ip.clone());

    // UDP discovery socket
    let udp_addr = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), DISCOVERY_PORT);
    let udp = UdpSocket::bind(udp_addr).map_err(|e| format!("UDP bind failed: {}", e))?;
    udp.set_broadcast(true).map_err(|e| e.to_string())?;
    *state.0.udp.lock().map_err(|e| e.to_string())? = Some(udp);

    let state_clone = state.0.clone();
    let my_ip_clone = my_ip.clone();

    // UDP discovery listen thread
    thread::spawn(move || {
        let sock = state_clone.udp.lock().unwrap();
        let socket = sock.as_ref().unwrap();
        let mut buf = [0u8; 1024];
        while *state_clone.is_hosting.lock().unwrap() {
            match socket.recv_from(&mut buf) {
                Ok((size, addr)) => {
                    let msg = String::from_utf8_lossy(&buf[..size]).trim().to_string();
                    if msg == DISCOVER_MSG {
                        let response = format!("{}:{}", HERE_MSG, my_ip_clone);
                        let _ = socket.send_to(response.as_bytes(), addr);
                    } else if msg.starts_with(HERE_MSG) {
                        let parts: Vec<&str> = msg.splitn(2, ':').collect();
                        if parts.len() >= 2 {
                            let peer_ip = parts[1].to_string();
                            if peer_ip != my_ip_clone {
                                state_clone.peers.lock().unwrap().insert(
                                    peer_ip.clone(),
                                    chrono::Local::now(),
                                );
                            }
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    // Periodic discovery broadcast
    let state_bcast = state.0.clone();
    let my_ip_bcast = my_ip.clone();
    thread::spawn(move || {
        while *state_bcast.is_hosting.lock().unwrap() {
            if let Some(socket) = state_bcast.udp.lock().unwrap().as_ref() {
                let _ = socket.send_to(
                    DISCOVER_MSG.as_bytes(),
                    "255.255.255.255:40411".parse::<SocketAddr>().unwrap(),
                );
            }
            thread::sleep(std::time::Duration::from_secs(5));
        }
        drop(my_ip_bcast);
    });

    // HTTP sync server on port 40410
    let http_addr = format!("0.0.0.0:{}", HTTP_PORT);
    match TcpListener::bind(&http_addr) {
        Ok(listener) => {
            let _ = listener.set_nonblocking(true);
            *state.0.tcp_listener.lock().map_err(|e| e.to_string())? = Some(listener);
            let state_http = state.0.clone();
            thread::spawn(move || {
                http_server_loop(state_http, HTTP_PORT);
            });
        }
        Err(e) => {
            eprintln!("HTTP server bind failed on {}: {}", http_addr, e);
        }
    }

    Ok(true)
}

#[tauri::command]
fn local_sync_stop_host(state: State<'_, LocalSyncState>) -> Result<(), String> {
    *state.0.is_hosting.lock().map_err(|e| e.to_string())? = false;
    *state.0.udp.lock().map_err(|e| e.to_string())? = None;
    *state.0.my_ip.lock().map_err(|e| e.to_string())? = None;
    if let Some(listener) = state.0.tcp_listener.lock().map_err(|e| e.to_string())?.take() {
        drop(listener);
    }
    Ok(())
}

#[tauri::command]
fn local_sync_get_peers(state: State<'_, LocalSyncState>) -> Result<Vec<String>, String> {
    let peers = state.0.peers.lock().map_err(|e| e.to_string())?;
    Ok(peers.keys().cloned().collect())
}

#[tauri::command]
fn local_sync_get_my_ip(state: State<'_, LocalSyncState>) -> Result<Option<String>, String> {
    let my_ip = state.0.my_ip.lock().map_err(|e| e.to_string())?;
    Ok(my_ip.clone())
}

fn local_ip() -> Result<String, std::io::Error> {
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect("8.8.8.8:80")?;
    let local = sock.local_addr()?;
    Ok(local.ip().to_string())
}

/// Internal: load omni_data.json as a serde_json::Value (no Tauri wrapper).
fn load_data_internal() -> serde_json::Value {
    let file_path = get_data_dir().join("omni_data.json");
    if file_path.exists() {
        fs::read_to_string(&file_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(serde_json::Value::Object(Default::default()))
    } else {
        serde_json::Value::Object(Default::default())
    }
}

/// Internal: save merged data back to omni_data.json.
fn save_data_internal(data: &serde_json::Value) -> Result<(), String> {
    let data_dir = get_data_dir();
    let file_path = data_dir.join("omni_data.json");
    let json_str = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    fs::write(&file_path, json_str).map_err(|e| e.to_string())?;
    Ok(())
}

/// HTTP server loop for local sync. Handles GET /peers and POST /sync.
/// Runs on a background thread; exits when is_hosting becomes false.
fn http_server_loop(state: Arc<LocalSyncHost>, port: u16) {
    let listener = match TcpListener::bind(format!("0.0.0.0:{}", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("HTTP server bind failed on port {}: {}", port, e);
            return;
        }
    };
    let _ = listener.set_nonblocking(true);

    while *state.is_hosting.lock().unwrap() {
        match listener.accept() {
            Ok((mut stream, _addr)) => {
                let state_clone = state.clone();
                thread::spawn(move || {
                    let mut buffer = [0u8; 16384];
                    let size = match stream.read(&mut buffer) {
                        Ok(s) if s > 0 => s,
                        _ => return,
                    };
                    let request = String::from_utf8_lossy(&buffer[..size]);

                    // Parse first line: METHOD PATH HTTP/1.1
                    let method_path = request.lines().next().unwrap_or("");
                    let parts: Vec<&str> = method_path.split_whitespace().collect();
                    let method = parts.get(0).copied().unwrap_or("");
                    let path = parts.get(1).copied().unwrap_or("/");

                    // Find body after \r\n\r\n
                    let body_start = request.find("\r\n\r\n").map(|i| i + 4).unwrap_or(0);
                    let body = &request[body_start..];

                    let (status, content_type, body_str) = match (method, path) {
                        ("GET", "/peers") => {
                            let peers = state_clone.peers.lock().unwrap();
                            let peer_list: Vec<String> = peers.keys().cloned().collect();
                            let body = serde_json::to_string(&serde_json::json!({"peers": peer_list})).unwrap();
                            ("200 OK", "application/json", body)
                        }
                        ("POST", "/sync") => {
                            // Parse mobile's bundle, extract payload, merge with local data
                            match serde_json::from_str::<serde_json::Value>(body) {
                                Ok(bundle) => {
                                    let mobile_payload = bundle
                                        .get("payload")
                                        .and_then(|v| v.as_object())
                                        .cloned()
                                        .unwrap_or_default();

                                    let _lock = state_clone.data_lock.lock().unwrap();
                                    let mut local_map = load_data_internal();

                                    // Merge mobile payload into local (mobile wins for conflicts)
                                    if let serde_json::Value::Object(ref mut map) = local_map {
                                        for (k, v) in mobile_payload {
                                            // Mobile values are JSON-encoded strings; parse them
                                            let parsed = if let Some(s) = v.as_str() {
                                                serde_json::from_str(s)
                                                    .ok()
                                                    .unwrap_or(serde_json::Value::String(s.to_string()))
                                            } else {
                                                v.clone()
                                            };
                                            map.insert(k, parsed);
                                        }
                                    }

                                    let _ = save_data_internal(&local_map);

                                    let body = serde_json::to_string(&serde_json::json!({
                                        "format": "omni-vault",
                                        "version": 1,
                                        "merged": true,
                                        "payload": local_map,
                                        "merged_at": chrono::Local::now().to_rfc3339(),
                                    })).unwrap();
                                    ("200 OK", "application/json", body)
                                }
                                Err(_) => ("400 Bad Request", "text/plain", "Invalid JSON".to_string()),
                            }
                        }
                        _ => ("404 Not Found", "text/plain", "Not Found".to_string()),
                    };

                    let response = format!(
                        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status,
                        content_type,
                        body_str.len(),
                        body_str
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => {
                thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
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
            local_sync_get_my_ip
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
