#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use supernova_capture::{CaptureController, CapturePolicy, CaptureStatus, PrivacyPolicy};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone, PartialEq, Eq, Serialize)]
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
}

impl ShellState {
    fn publish(&self, app: &AppHandle, view: CaptureView) -> Result<(), String> {
        let mut status = self
            .status
            .lock()
            .map_err(|_| "capture status lock poisoned")?;
        if *status == view {
            return Ok(());
        }
        *status = view.clone();
        drop(status);
        app.emit("capture-status", view)
            .map_err(|error| error.to_string())
    }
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
    let view = update_capture(&state, CaptureController::pause)?;
    state.publish(&app, view.clone())?;
    Ok(view)
}

#[tauri::command]
fn resume_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<CaptureView, String> {
    let view = update_capture(&state, CaptureController::resume)?;
    state.publish(&app, view.clone())?;
    Ok(view)
}

#[tauri::command]
fn clear_capture(app: AppHandle, state: State<'_, ShellState>) -> Result<CaptureView, String> {
    let view = update_capture(&state, CaptureController::clear)?;
    state.publish(&app, view.clone())?;
    Ok(view)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let controller =
                CaptureController::new(CapturePolicy::default(), PrivacyPolicy::default())?;
            let initial = CaptureView::from(controller.status());
            let state = ShellState {
                controller: Arc::new(Mutex::new(controller)),
                status: Arc::new(Mutex::new(initial)),
            };
            app.manage(state.clone());

            let app_handle = app.handle().clone();
            thread::spawn(move || {
                let started = Instant::now();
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
            clear_capture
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
}
