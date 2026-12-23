#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use supernova_capture::{CaptureController, CapturePolicy, CaptureStatus, PrivacyPolicy};
use supernova_inference::ObservedStructureEngine;
use supernova_observation::{ObservedFreeze, freeze_and_build};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{App, AppHandle, Emitter, Manager, State, WindowEvent, Wry};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_autostart::ManagerExt as AutostartExt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureView {
    state: String,
    buffered_frames: usize,
    buffered_bytes: usize,
    oldest_frame_ms: Option<u64>,
    newest_frame_ms: Option<u64>,
}

impl From<CaptureStatus> for CaptureView {
    fn from(status: CaptureStatus) -> Self {
        Self {
            state: status.state().code().to_owned(),
            buffered_frames: status.buffered_frames(),
            buffered_bytes: status.buffered_bytes(),
            oldest_frame_ms: status.oldest_frame_ms(),
            newest_frame_ms: status.newest_frame_ms(),
        }
    }
}

#[derive(Clone)]
struct ShellState {
    controller: Arc<Mutex<CaptureController>>,
    status: Arc<Mutex<CaptureView>>,
    tray_sync: Arc<Mutex<TraySyncState>>,
    frozen: Arc<Mutex<Option<ObservedFreeze>>>,
    started: Instant,
}

#[derive(Default)]
struct TraySyncState {
    synced_state: Option<String>,
    last_error: Option<String>,
}

impl ShellState {
    fn publish(&self, app: &AppHandle, view: CaptureView) -> Result<(), String> {
        let mut status = self
            .status
            .lock()
            .map_err(|_| "capture status lock poisoned")?;
        let changed = *status != view;
        if changed {
            *status = view.clone();
        }
        drop(status);
        self.sync_tray(app, &view.state);
        if !changed {
            return Ok(());
        }
        app.emit("capture-status", view)
            .map_err(|error| error.to_string())
    }

    fn sync_tray(&self, app: &AppHandle, state: &str) {
        let Some(tray) = app.try_state::<TrayHandles>() else {
            return;
        };
        let Ok(mut sync) = self.tray_sync.lock() else {
            return;
        };
        sync_tray_state(&mut sync, state, |state| tray.update(state));
    }
}

fn sync_tray_state(
    sync: &mut TraySyncState,
    state: &str,
    mut update: impl FnMut(&str) -> Result<(), String>,
) {
    if sync.synced_state.as_deref() == Some(state) {
        return;
    }
    match update(state) {
        Ok(()) => {
            sync.synced_state = Some(state.to_owned());
            sync.last_error = None;
        }
        Err(error) => {
            if sync.last_error.as_deref() != Some(error.as_str()) {
                eprintln!("tray update failed; will retry: {error}");
                sync.last_error = Some(error);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum CaptureAction {
    Pause,
    Resume,
    Clear,
}

fn apply_action(
    app: &AppHandle,
    state: &ShellState,
    action: CaptureAction,
) -> Result<CaptureView, String> {
    if matches!(action, CaptureAction::Clear) {
        state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?
            .take();
    }
    let view = match action {
        CaptureAction::Pause => update_capture(state, CaptureController::pause)?,
        CaptureAction::Resume => update_capture(state, CaptureController::resume)?,
        CaptureAction::Clear => update_capture(state, CaptureController::clear)?,
    };
    state.publish(app, view.clone())?;
    Ok(view)
}

#[derive(Clone)]
struct TrayHandles {
    icon: TrayIcon<Wry>,
    pause: MenuItem<Wry>,
    resume: MenuItem<Wry>,
}

impl TrayHandles {
    fn new(app: &App) -> tauri::Result<Self> {
        let pause = MenuItem::with_id(app, "tray-pause", "Pause Capture", true, None::<&str>)?;
        let resume = MenuItem::with_id(app, "tray-resume", "Resume Capture", false, None::<&str>)?;
        let clear = MenuItem::with_id(app, "tray-clear", "Clear Buffer", true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let show = MenuItem::with_id(app, "tray-show", "Show Supernova", true, None::<&str>)?;
        let quit = MenuItem::with_id(app, "tray-quit", "Quit Supernova", true, None::<&str>)?;
        let menu = Menu::with_items(app, &[&pause, &resume, &clear, &separator, &show, &quit])?;
        let icon = TrayIconBuilder::with_id("capture-status-tray")
            .menu(&menu)
            .icon(tray_icon("watching"))
            .tooltip(tray_tooltip("watching"))
            .on_menu_event(|app, event| match event.id().as_ref() {
                "tray-pause" | "tray-resume" | "tray-clear" => {
                    let action = match event.id().as_ref() {
                        "tray-pause" => CaptureAction::Pause,
                        "tray-resume" => CaptureAction::Resume,
                        _ => CaptureAction::Clear,
                    };
                    let state = app.state::<ShellState>();
                    let _ = apply_action(app, &state, action);
                }
                "tray-show" => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
                "tray-quit" => app.exit(0),
                _ => {}
            })
            .build(app)?;
        Ok(Self {
            icon,
            pause,
            resume,
        })
    }

    fn update(&self, state: &str) -> Result<(), String> {
        let paused = state == "paused";
        let idle = matches!(state, "watching" | "ready");
        self.pause
            .set_enabled(!paused)
            .map_err(|error| error.to_string())?;
        self.resume
            .set_enabled(!idle)
            .map_err(|error| error.to_string())?;
        self.icon
            .set_icon(Some(tray_icon(state)))
            .map_err(|error| error.to_string())?;
        self.icon
            .set_tooltip(Some(tray_tooltip(state)))
            .map_err(|error| error.to_string())
    }
}

fn tray_color(state: &str) -> [u8; 4] {
    match state {
        "ready" => [69, 212, 131, 255],
        "watching" => [127, 140, 165, 255],
        "paused" => [255, 200, 87, 255],
        _ => [255, 107, 107, 255],
    }
}

fn tray_icon(state: &str) -> Image<'static> {
    let color = tray_color(state);
    let mut rgba = vec![0u8; 16 * 16 * 4];
    for y in 0..16i32 {
        for x in 0..16i32 {
            let dx = x * 2 - 15;
            let dy = y * 2 - 15;
            if dx * dx + dy * dy <= 12 * 12 {
                let offset = ((y * 16 + x) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
    Image::new_owned(rgba, 16, 16)
}

fn tray_tooltip(state: &str) -> String {
    format!("Supernova Capture: {}", state.replace('_', " "))
}

fn update_capture(
    state: &ShellState,
    change: impl FnOnce(&mut CaptureController),
) -> Result<CaptureView, String> {
    let mut controller = state
        .controller
        .lock()
        .map_err(|_| "capture controller lock poisoned")?;
    change(&mut controller);
    Ok(CaptureView::from(controller.status()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct FreezeView {
    evidence_id: String,
    frames: usize,
    nodes: usize,
    unknowns: usize,
    assets: usize,
}

fn freeze_current(state: &ShellState) -> Result<(CaptureView, FreezeView), String> {
    let mut controller = state
        .controller
        .lock()
        .map_err(|_| "capture controller lock poisoned")?;
    if controller.status().buffered_frames() == 0 {
        return Err("capture buffer is empty".into());
    }
    let frozen_at_ms = state.started.elapsed().as_millis() as u64;
    #[cfg(target_os = "macos")]
    let frozen = freeze_and_build(
        &mut controller,
        &supernova_inference::MacOsAccessibilitySource,
        &ObservedStructureEngine,
        frozen_at_ms,
    )
    .map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    let frozen = freeze_and_build(
        &mut controller,
        &supernova_inference::WindowsAccessibilitySource,
        &ObservedStructureEngine,
        frozen_at_ms,
    )
    .map_err(|error| error.to_string())?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let frozen = {
        let _ = frozen_at_ms;
        return Err("accessibility observation is not implemented for this platform".into());
    };
    let view = FreezeView {
        evidence_id: frozen.capture.evidence.evidence_id().to_string(),
        frames: frozen.capture.frames.len(),
        nodes: frozen.artifacts.structure.nodes.len(),
        unknowns: frozen.artifacts.structure.unknowns.len(),
        assets: frozen.artifacts.assets.len(),
    };
    *state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())? = Some(frozen);
    Ok((CaptureView::from(controller.status()), view))
}

#[tauri::command]
fn get_capture_status(state: State<'_, ShellState>) -> Result<CaptureView, String> {
    state
        .status
        .lock()
        .map(|view| view.clone())
        .map_err(|_| "capture status lock poisoned".into())
}

#[tauri::command]
fn pause_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<CaptureView, String> {
    apply_action(&app, &state, CaptureAction::Pause)
}

#[tauri::command]
fn resume_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<CaptureView, String> {
    apply_action(&app, &state, CaptureAction::Resume)
}

#[tauri::command]
fn clear_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<CaptureView, String> {
    apply_action(&app, &state, CaptureAction::Clear)
}

#[tauri::command]
fn freeze_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<FreezeView, String> {
    let (capture, frozen) = freeze_current(&state)?;
    state.publish(&app, capture)?;
    Ok(frozen)
}

#[tauri::command]
fn get_autostart_enabled(app: AppHandle) -> Result<bool, String> {
    app.autolaunch()
        .is_enabled()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_autostart_enabled(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(|error| error.to_string())?;
    } else {
        manager.disable().map_err(|error| error.to_string())?;
    }
    let actual = manager.is_enabled().map_err(|error| error.to_string())?;
    if actual != enabled {
        return Err("autostart state did not match the requested setting".into());
    }
    Ok(actual)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let controller =
                CaptureController::new(CapturePolicy::default(), PrivacyPolicy::default())?;
            let initial = CaptureView::from(controller.status());
            let state = ShellState {
                controller: Arc::new(Mutex::new(controller)),
                status: Arc::new(Mutex::new(initial)),
                tray_sync: Arc::new(Mutex::new(TraySyncState::default())),
                frozen: Arc::new(Mutex::new(None)),
                started: Instant::now(),
            };
            app.manage(state.clone());
            let tray = TrayHandles::new(app)?;
            app.manage(tray);

            let app_handle = app.handle().clone();
            let started = state.started;
            thread::spawn(move || {
                loop {
                    let view = {
                        let Ok(mut controller) = state.controller.lock() else {
                            return;
                        };
                        let _ = controller.poll(started.elapsed().as_millis() as u64);
                        CaptureView::from(controller.status())
                    };
                    if state.publish(&app_handle, view).is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(125));
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_capture_status,
            pause_capture,
            resume_capture,
            clear_capture,
            freeze_capture,
            get_autostart_enabled,
            set_autostart_enabled
        ])
        .run(tauri::generate_context!())
        .expect("error while running Supernova shell");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ShellState {
        let controller =
            CaptureController::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        ShellState {
            status: Arc::new(Mutex::new(CaptureView::from(controller.status()))),
            controller: Arc::new(Mutex::new(controller)),
            tray_sync: Arc::new(Mutex::new(TraySyncState::default())),
            frozen: Arc::new(Mutex::new(None)),
            started: Instant::now(),
        }
    }

    #[test]
    fn commands_transition_the_live_controller() {
        let state = state();
        assert_eq!(state.status.lock().unwrap().state, "watching");

        let paused = update_capture(&state, CaptureController::pause).unwrap();
        assert_eq!(paused.state, "paused");
        assert_eq!(paused.buffered_frames, 0);

        let resumed = update_capture(&state, CaptureController::resume).unwrap();
        assert_eq!(resumed.state, "watching");

        let cleared = update_capture(&state, CaptureController::clear).unwrap();
        assert_eq!(cleared.state, "watching");
        assert_eq!(cleared.buffered_bytes, 0);
    }

    #[test]
    fn tray_icon_and_tooltip_follow_capture_state() {
        assert_eq!(tray_color("ready"), [69, 212, 131, 255]);
        assert_eq!(tray_color("watching"), [127, 140, 165, 255]);
        assert_eq!(tray_color("paused"), [255, 200, 87, 255]);
        assert_eq!(tray_color("secure_input"), [255, 107, 107, 255]);
        assert_eq!(
            tray_tooltip("secure_input"),
            "Supernova Capture: secure input"
        );
        assert_eq!(tray_icon("ready").rgba().len(), 16 * 16 * 4);
    }

    #[test]
    fn freeze_with_empty_buffer_returns_an_explicit_error() {
        let state = state();
        assert!(freeze_current(&state).unwrap_err().contains("empty"));
        assert_eq!(state.status.lock().unwrap().buffered_frames, 0);
        assert!(state.frozen.lock().unwrap().is_none());
    }

    #[test]
    fn tray_update_failure_is_recorded_retried_and_cleared_after_success() {
        let mut sync = TraySyncState::default();
        let mut attempts = Vec::new();
        sync_tray_state(&mut sync, "ready", |state| {
            attempts.push(state.to_owned());
            Err("tray busy".into())
        });
        assert_eq!(attempts, ["ready"]);
        assert_eq!(sync.synced_state, None);
        assert_eq!(sync.last_error.as_deref(), Some("tray busy"));

        sync_tray_state(&mut sync, "ready", |state| {
            attempts.push(state.to_owned());
            Ok(())
        });
        assert_eq!(attempts, ["ready", "ready"]);
        assert_eq!(sync.synced_state.as_deref(), Some("ready"));
        assert_eq!(sync.last_error, None);

        sync_tray_state(&mut sync, "ready", |_| {
            panic!("synced state must not refresh")
        });
    }
}
