use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder,
};
use tauri::async_runtime::JoinHandle;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tokio::sync::broadcast;

mod http_server;
mod now_playing;
mod settings;

use http_server::{
    HttpServerManager, HttpServerStatus, HttpSharedState, NowPlayingPayload, OverlayEvent,
};
use settings::Settings;

const POLL_INTERVAL_MS: u64 = 1500;
pub(crate) const AUTO_HIDE_MS: u64 = 4000;

pub struct AppState {
    pub settings: Arc<Mutex<Settings>>,
    pub last_key: Mutex<String>,
    pub last_playing: Mutex<Option<bool>>,
    pub last_artwork: Mutex<Option<String>>,
    pub last_payload: Arc<Mutex<Option<NowPlayingPayload>>>,
    pub card_visible: Arc<Mutex<bool>>,
    pub hide_task: Mutex<Option<JoinHandle<()>>>,
    pub event_tx: broadcast::Sender<OverlayEvent>,
    pub http_server: tokio::sync::Mutex<HttpServerManager>,
}

impl AppState {
    fn new() -> Arc<Self> {
        let (event_tx, _) = broadcast::channel(64);
        Arc::new(Self {
            settings: Arc::new(Mutex::new(Settings::default())),
            last_key: Mutex::new(String::new()),
            last_playing: Mutex::new(None),
            last_artwork: Mutex::new(None),
            last_payload: Arc::new(Mutex::new(None)),
            card_visible: Arc::new(Mutex::new(false)),
            hide_task: Mutex::new(None),
            event_tx,
            http_server: tokio::sync::Mutex::new(HttpServerManager::new()),
        })
    }

    fn http_shared(&self) -> Arc<HttpSharedState> {
        Arc::new(HttpSharedState {
            settings: Arc::clone(&self.settings),
            last_payload: Arc::clone(&self.last_payload),
            card_visible: Arc::clone(&self.card_visible),
            event_tx: self.event_tx.clone(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayStateSnapshot {
    pub settings: Settings,
    pub payload: Option<NowPlayingPayload>,
    pub card_visible: bool,
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn get_overlay_state(state: tauri::State<'_, Arc<AppState>>) -> OverlayStateSnapshot {
    OverlayStateSnapshot {
        settings: state.settings.lock().unwrap().clone(),
        payload: state.last_payload.lock().unwrap().clone(),
        card_visible: *state.card_visible.lock().unwrap(),
    }
}

#[tauri::command]
async fn get_http_server_status(state: tauri::State<'_, Arc<AppState>>) -> Result<HttpServerStatus, String> {
    let port = state.settings.lock().unwrap().http_server_port;
    let mgr = state.http_server.lock().await;
    Ok(mgr.status(port))
}

#[tauri::command]
async fn save_settings(
    mut new_settings: Settings,
    state: tauri::State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<HttpServerStatus, String> {
    new_settings.normalize();

    let (desktop_just_enabled, was_idle) = {
        let mut s = state.settings.lock().unwrap();
        let prev_desktop = s.desktop_overlay;
        let prev_idle = !s.desktop_overlay && !s.http_server_enabled;
        *s = new_settings.clone();
        let _ = s.save(&app);
        (!prev_desktop && new_settings.desktop_overlay, prev_idle)
    };

    if was_idle && (new_settings.desktop_overlay || new_settings.http_server_enabled) {
        *state.last_key.lock().unwrap() = String::new();
        *state.last_playing.lock().unwrap() = None;
    }

    apply_overlay_settings(&app, &new_settings, &state, desktop_just_enabled);

    let shared = state.http_shared();
    let status = {
        let mut mgr = state.http_server.lock().await;
        mgr.reconcile(
            new_settings.http_server_enabled,
            new_settings.http_server_port,
            shared,
        )
        .await
    };

    Ok(status)
}

#[tauri::command]
fn complete_first_run(
    state: tauri::State<'_, Arc<AppState>>,
    app: AppHandle,
) {
    {
        let mut s = state.settings.lock().unwrap();
        s.first_run = false;
        let _ = s.save(&app);
    }
    if let Some(w) = app.get_webview_window("welcome") {
        let _ = w.close();
    }
}

fn apply_overlay_settings(
    app: &AppHandle,
    settings: &Settings,
    state: &Arc<AppState>,
    desktop_just_enabled: bool,
) {
    let _ = state
        .event_tx
        .send(OverlayEvent::SettingsUpdated(settings.clone()));

    let current_payload = state.last_payload.lock().unwrap().clone();

    if settings.always_on_top {
        let mut h = state.hide_task.lock().unwrap();
        if let Some(handle) = h.take() {
            handle.abort();
        }
        if current_payload.is_some() {
            *state.card_visible.lock().unwrap() = true;
            let _ = state.event_tx.send(OverlayEvent::ShowCard);
        }
    } else if *state.card_visible.lock().unwrap() {
        schedule_hide(app.clone(), Arc::clone(state));
    }

    if let Some(win) = app.get_webview_window("overlay") {
        if settings.desktop_overlay {
            position_overlay(&win, settings);
            let _ = win.set_always_on_top(true);
            let _ = win.show();
            enable_click_through(win.clone());
            let _ = win.emit("settings-updated", settings.clone());

            if desktop_just_enabled || settings.always_on_top {
                if let Some(payload) = current_payload {
                    let _ = win.emit("now-playing", payload);
                    let _ = win.emit("show-card", ());
                    if !settings.always_on_top {
                        schedule_hide(app.clone(), Arc::clone(state));
                    }
                }
            }
        } else {
            let _ = win.emit("hide-card", ());
            let _ = win.hide();
        }
    }
}

fn enable_click_through(win: tauri::WebviewWindow) {
    #[cfg(target_os = "linux")]
    {
        // tao 0.35.x panics if CursorIgnoreEvents(true) runs before the GTK window
        // is realized (e.g. while hidden or right at startup). Defer slightly so
        // the event loop processes show() first.
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if win.is_visible().unwrap_or(false) {
                let _ = win.set_ignore_cursor_events(true);
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = win.set_ignore_cursor_events(true);
    }
}

fn position_overlay(win: &tauri::WebviewWindow, settings: &Settings) {
    const W: f64 = 356.0;
    const H: f64 = 112.0;
    let monitor = match win.primary_monitor().ok().flatten() {
        Some(m) => m,
        None => return,
    };
    let scale = monitor.scale_factor();
    let screen_w = monitor.size().width as f64 / scale;
    let screen_h = monitor.size().height as f64 / scale;
    let (lx, ly) = match settings.position.as_str() {
        "top-left"     => (0.0_f64, 0.0_f64),
        "bottom-left"  => (0.0, screen_h - H),
        "bottom-right" => (screen_w - W, screen_h - H),
        _              => (screen_w - W, 0.0), // top-right default
    };
    let _ = win.set_position(tauri::LogicalPosition::new(lx, ly));
    let _ = win.set_size(tauri::LogicalSize::new(W, H));
}

fn schedule_hide(app: AppHandle, state: Arc<AppState>) {
    {
        let mut h = state.hide_task.lock().unwrap();
        if let Some(handle) = h.take() {
            handle.abort();
        }
    }
    let state_clone = Arc::clone(&state);
    let handle = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(AUTO_HIDE_MS)).await;
        let (always_on_top, desktop_overlay) = {
            let s = state_clone.settings.lock().unwrap();
            (s.always_on_top, s.desktop_overlay)
        };
        if !always_on_top {
            *state_clone.card_visible.lock().unwrap() = false;
            let _ = state_clone.event_tx.send(OverlayEvent::HideCard);
            if desktop_overlay {
                if let Some(win) = app.get_webview_window("overlay") {
                    let _ = win.emit("hide-card", ());
                }
            }
        }
    });
    *state.hide_task.lock().unwrap() = Some(handle);
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

async fn fetch_artwork(artist: &str, title: &str) -> Option<String> {
    let query = format!("{} {}", artist, title);
    let encoded = urlencoding::encode(&query);
    let url = format!(
        "https://itunes.apple.com/search?term={}&entity=song&limit=1",
        encoded
    );
    let resp = http_client().get(&url).send().await.ok()?;
    let json: serde_json::Value = resp.json().await.ok()?;
    let results = json["results"].as_array()?;
    if results.is_empty() {
        return None;
    }
    let artwork = results[0]["artworkUrl100"].as_str()?;
    Some(artwork.replace("100x100bb", "600x600bb"))
}

pub fn run() {
    let state = AppState::new();
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(Arc::clone(&state))
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let loaded_settings = {
                let mut s = state.settings.lock().unwrap();
                *s = Settings::load(&app_handle);
                s.clone()
            };
            if loaded_settings.first_run {
                let _ = WebviewWindowBuilder::new(
                    &app_handle,
                    "welcome",
                    WebviewUrl::App("welcome.html".into()),
                )
                .title("Welcome to Spotverlay")
                .inner_size(500.0, 460.0)
                .resizable(false)
                .maximizable(false)
                .always_on_top(true)
                .build();
            }
            if let Some(overlay) = app_handle.get_webview_window("overlay") {
                position_overlay(&overlay, &loaded_settings);
                let _ = overlay.set_always_on_top(true);
                #[cfg(not(target_os = "linux"))]
                let _ = overlay.set_visible_on_all_workspaces(true);
                if loaded_settings.desktop_overlay {
                    let _ = overlay.show();
                    enable_click_through(overlay.clone());
                } else {
                    let _ = overlay.hide();
                }
            }
            if loaded_settings.http_server_enabled {
                let http_state = Arc::clone(&state);
                let port = loaded_settings.http_server_port;
                tauri::async_runtime::spawn(async move {
                    let shared = http_state.http_shared();
                    let mut mgr = http_state.http_server.lock().await;
                    let _ = mgr.reconcile(true, port, shared).await;
                });
            }

            let settings_item = MenuItemBuilder::with_id("settings", "Settings").build(app)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit Spotverlay").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&settings_item, &sep, &quit_item])
                .build()?;
            let tray_icon = tauri::include_image!("icons/tray.png");
            let _tray = TrayIconBuilder::new()
                .icon(tray_icon)
                .icon_as_template(true)  // macOS: renders correctly in light/dark mode
                .tooltip("Spotverlay")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "settings" => open_settings_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        open_settings_window(app);
                    }
                })
                .build(app)?;

            let poll_app = app_handle.clone();
            let poll_state = Arc::clone(&state);
            tauri::async_runtime::spawn(async move {
                loop {
                    poll_now_playing(&poll_app, &poll_state).await;
                    tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            get_overlay_state,
            save_settings,
            get_http_server_status,
            complete_first_run,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Spotverlay");
}

fn open_settings_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(
        app,
        "settings",
        WebviewUrl::App("settings.html".into()),
    )
    .title("Spotverlay – Settings")
    .inner_size(460.0, 640.0)
    .resizable(false)
    .maximizable(false)
    .build();
}

async fn poll_now_playing(app: &AppHandle, state: &Arc<AppState>) {
    let (desktop_overlay, http_server_enabled, always_on_top) = {
        let s = state.settings.lock().unwrap();
        (s.desktop_overlay, s.http_server_enabled, s.always_on_top)
    };
    if !desktop_overlay && !http_server_enabled {
        return;
    }

    let info = match now_playing::get_now_playing().await {
        Some(i) => i,
        None => {
            let had_payload = state.last_payload.lock().unwrap().take().is_some();
            if had_payload {
                *state.last_key.lock().unwrap() = String::new();
                *state.last_playing.lock().unwrap() = None;
                *state.last_artwork.lock().unwrap() = None;
                let was_visible = {
                    let mut v = state.card_visible.lock().unwrap();
                    let prev = *v;
                    *v = false;
                    prev
                };
                if let Some(handle) = state.hide_task.lock().unwrap().take() {
                    handle.abort();
                }
                if was_visible {
                    let _ = state.event_tx.send(OverlayEvent::HideCard);
                    if desktop_overlay {
                        if let Some(overlay) = app.get_webview_window("overlay") {
                            let _ = overlay.emit("hide-card", ());
                        }
                    }
                }
            }
            return;
        }
    };
    let key = format!(
        "{}|{}",
        info.artist.as_deref().unwrap_or(""),
        info.title.as_deref().unwrap_or("")
    );
    let is_playing_changed = {
        let lp = state.last_playing.lock().unwrap();
        *lp != Some(info.playing)
    };
    let key_changed = {
        let lk = state.last_key.lock().unwrap();
        *lk != key
    };
    let changed = key_changed || is_playing_changed;
    *state.last_playing.lock().unwrap() = Some(info.playing);
    *state.last_key.lock().unwrap() = key;

    let artwork_url = if changed && info.title.is_some() {
        let url = match fetch_artwork(
            info.artist.as_deref().unwrap_or(""),
            info.title.as_deref().unwrap_or(""),
        )
        .await
        {
            Some(found) => Some(found),
            None => info.art_url.clone(),
        };
        *state.last_artwork.lock().unwrap() = url.clone();
        url
    } else {
        state.last_artwork.lock().unwrap().clone()
    };

    let payload = NowPlayingPayload {
        title: info.title,
        artist: info.artist,
        album: info.album,
        playing: info.playing,
        thumbnail_url: artwork_url,
    };
    *state.last_payload.lock().unwrap() = Some(payload.clone());

    if changed {
        let _ = state.event_tx.send(OverlayEvent::NowPlaying(payload.clone()));
    }

    if desktop_overlay {
        if let Some(overlay) = app.get_webview_window("overlay") {
            let _ = overlay.emit("now-playing", &payload);
            if changed || always_on_top {
                let _ = overlay.emit("show-card", ());
            }
        }
    }

    if changed || always_on_top {
        let was_visible = {
            let mut v = state.card_visible.lock().unwrap();
            let prev = *v;
            *v = true;
            prev
        };
        if changed || !was_visible {
            let _ = state.event_tx.send(OverlayEvent::ShowCard);
        }
        if !always_on_top {
            schedule_hide(app.clone(), Arc::clone(state));
        }
    }
}
