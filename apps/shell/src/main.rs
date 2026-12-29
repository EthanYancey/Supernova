#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as Base64Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ed25519_dalek::pkcs8::{DecodePublicKey, EncodePublicKey};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use supernova_archive::{ArchivedEvidence, RegenerationRequest};
use supernova_candidate_engine::{
    CandidateLayer, CandidateNode, CandidateProvenance, CandidateReview,
};
use supernova_capture::{
    CaptureController, CapturePolicy, CaptureStatus, CapturedFrame, FrozenCapture, PrivacyPolicy,
};
use supernova_context_bridge::{
    BundleAsset as ContextBundleAsset, CONTEXT_ROOT_NAME, ContextBridge, TASKS_DIRECTORY,
};
use supernova_corrections::{
    CorrectionLayer, CorrectionOperation, CorrectionRecord, CorrectionSource, PatchId,
    inherit_corrections,
};
use supernova_evidence::EvidenceId;
use supernova_export_bundle::{
    ExportRequest, import_bundle, publish as publish_export_bundle, verify_bundle,
};
use supernova_inference::{AccessibilitySnapshot, ObservedStructureEngine, StructureArtifacts};
use supernova_mask_refinement::{MaskRect, RefinedMask};
use supernova_model::{
    Provenance, StructureTree, TargetView, normalized_bbox_from_fixed, normalized_bbox_to_fixed,
};
use supernova_model_ops::{DeterministicModelOps, ReleaseStatus};
use supernova_model_router::{AccountId, ConsentRegistry};
use supernova_observation::{ObservedFreeze, freeze_and_build};
use supernova_project_store::{
    LoadedProject, ProjectAsset, ProjectDocument, ProjectId, ProjectStore,
};
use supernova_structure::{NormalizedRect, ObservedStructure, UnknownReason, Visibility};
use supernova_task_contract::{
    CompletionCriterion, ContractStatus, CoordinateSpace, ForbiddenConstraint, FrameCitation,
    Operation, OperationKind, Scope, Size, TargetCitation, TaskContract, TaskEvidence, TaskId,
    TextValue,
};
use supernova_versioning::{
    GenerationMetadata, UserFeedback, VersionComparison, VersionId, VersionStatus,
};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{App, AppHandle, Emitter, Manager, State, WindowEvent, Wry};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_clipboard_manager::ClipboardExt as ClipboardManagerExt;
use tauri_plugin_dialog::{DialogExt, FilePath};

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
    refined_masks: Arc<Mutex<BTreeMap<String, RefinedMask>>>,
    corrections: Arc<Mutex<Vec<CorrectionRecord>>>,
    redo_corrections: Arc<Mutex<Vec<CorrectionRecord>>>,
    edit_target: Arc<Mutex<Option<ProjectEditTarget>>>,
    vision_worker: Arc<Mutex<Option<VisionWorker>>>,
    model_ops: LocalModelOpsState,
    started: Instant,
}

const LOCAL_MODEL_PREFERENCE_SCHEMA: &str = "supernova.model-preferences/v1";
const MAX_LOCAL_MODEL_PREFERENCE_BYTES: u64 = 64 * 1024;

#[derive(Clone)]
struct LocalModelOpsState {
    ops: Arc<Mutex<DeterministicModelOps>>,
    account: AccountId,
    preference_path: Option<PathBuf>,
    preference_error: Arc<Mutex<Option<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalModelPreferences {
    schema_version: String,
    auto_update: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelOpsStatusView {
    active_model: Option<String>,
    canary_model: Option<String>,
    candidate_models: Vec<String>,
    release_count: usize,
    auto_update: bool,
    cloud_inference_authorized: bool,
    training_authorized: bool,
    preference_error: Option<String>,
}

fn local_model_account() -> AccountId {
    AccountId::new("local-desktop").expect("static local model account id is valid")
}

impl LocalModelOpsState {
    fn load(preference_path: Option<PathBuf>, at_ms: i64) -> Self {
        let mut ops = DeterministicModelOps::deterministic(ConsentRegistry::default());
        let account = local_model_account();
        let mut preference_error = None;
        let loaded = match preference_path.as_deref() {
            None => None,
            Some(path) => match load_local_model_auto_update(path) {
                Ok(value) => value,
                Err(error) => {
                    preference_error = Some(error);
                    Some(false)
                }
            },
        };
        if let Some(auto_update) = loaded {
            ops.set_auto_update(&account, auto_update, at_ms);
        }
        Self {
            ops: Arc::new(Mutex::new(ops)),
            account,
            preference_path,
            preference_error: Arc::new(Mutex::new(preference_error)),
        }
    }
}

fn load_local_model_auto_update(path: &Path) -> Result<Option<bool>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_LOCAL_MODEL_PREFERENCE_BYTES {
        return Err("model preference exceeds 64 KiB limit".into());
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_LOCAL_MODEL_PREFERENCE_BYTES {
        return Err("model preference exceeds 64 KiB limit".into());
    }
    let preferences: LocalModelPreferences = serde_json::from_slice(&bytes)
        .map_err(|error| format!("model preference JSON is invalid: {error}"))?;
    if preferences.schema_version != LOCAL_MODEL_PREFERENCE_SCHEMA {
        return Err("model preference schema is invalid".into());
    }
    Ok(Some(preferences.auto_update))
}

fn write_local_model_auto_update(path: &Path, enabled: bool, at_ms: i64) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "model preference path has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temporary = parent.join(format!(
        "model-preferences.json.tmp-{}-{at_ms}",
        std::process::id()
    ));
    let preferences = LocalModelPreferences {
        schema_version: LOCAL_MODEL_PREFERENCE_SCHEMA.into(),
        auto_update: enabled,
    };
    let mut bytes = serde_json::to_vec_pretty(&preferences).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::rename(&temporary, path) {
        #[cfg(windows)]
        {
            if path.exists() {
                std::fs::remove_file(path).map_err(|remove| remove.to_string())?;
                std::fs::rename(&temporary, path).map_err(|_| error.to_string())?;
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

fn model_ops_status_snapshot(state: &LocalModelOpsState) -> Result<ModelOpsStatusView, String> {
    let ops = state
        .ops
        .lock()
        .map_err(|_| "model ops lock poisoned".to_string())?;
    let status = ops.model_status(&state.account);
    let consent = ops.consent().get(&state.account);
    let preference_error = state
        .preference_error
        .lock()
        .map_err(|_| "model preference lock poisoned".to_string())?
        .clone();
    Ok(ModelOpsStatusView {
        active_model: status.active.map(|version| version.as_str().to_owned()),
        canary_model: status.canary.map(|version| version.as_str().to_owned()),
        candidate_models: status
            .releases
            .iter()
            .filter(|release| release.status == ReleaseStatus::Candidate)
            .map(|release| release.model_version.as_str().to_owned())
            .collect(),
        release_count: status.releases.len(),
        auto_update: status.auto_update,
        cloud_inference_authorized: consent.is_some_and(|value| value.cloud_inference_enabled()),
        training_authorized: consent.is_some_and(|value| value.training_granted()),
        preference_error,
    })
}

fn set_model_auto_update_snapshot(
    state: &LocalModelOpsState,
    enabled: bool,
    at_ms: i64,
) -> Result<ModelOpsStatusView, String> {
    let mut ops = state
        .ops
        .lock()
        .map_err(|_| "model ops lock poisoned".to_string())?;
    if let Some(path) = &state.preference_path
        && let Err(error) = write_local_model_auto_update(path, enabled, at_ms)
    {
        if let Ok(mut current) = state.preference_error.lock() {
            *current = Some(error.clone());
        }
        return Err(error);
    }
    ops.set_auto_update(&state.account, enabled, at_ms);
    drop(ops);
    *state
        .preference_error
        .lock()
        .map_err(|_| "model preference lock poisoned".to_string())? = None;
    model_ops_status_snapshot(state)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectEditTarget {
    project_dir: PathBuf,
    evidence_id: EvidenceId,
    version_id: VersionId,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureAction {
    Pause,
    Resume,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayMenuCommand {
    Action(CaptureAction),
    Show,
    Quit,
    Ignore,
}

fn tray_menu_command(id: &str) -> TrayMenuCommand {
    match id {
        "tray-pause" => TrayMenuCommand::Action(CaptureAction::Pause),
        "tray-resume" => TrayMenuCommand::Action(CaptureAction::Resume),
        "tray-clear" => TrayMenuCommand::Action(CaptureAction::Clear),
        "tray-show" => TrayMenuCommand::Show,
        "tray-quit" => TrayMenuCommand::Quit,
        _ => TrayMenuCommand::Ignore,
    }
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
        state
            .refined_masks
            .lock()
            .map_err(|_| "refined mask lock poisoned".to_string())?
            .clear();
        state
            .corrections
            .lock()
            .map_err(|_| "correction lock poisoned".to_string())?
            .clear();
        state
            .redo_corrections
            .lock()
            .map_err(|_| "redo lock poisoned".to_string())?
            .clear();
        state
            .edit_target
            .lock()
            .map_err(|_| "edit target lock poisoned".to_string())?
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
            .on_menu_event(|app, event| match tray_menu_command(event.id().as_ref()) {
                TrayMenuCommand::Action(action) => {
                    let state = app.state::<ShellState>();
                    let _ = apply_action(app, &state, action);
                }
                TrayMenuCommand::Show => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
                TrayMenuCommand::Quit => app.exit(0),
                TrayMenuCommand::Ignore => {}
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
    state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?
        .clear();
    state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?
        .clear();
    state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?
        .clear();
    state
        .edit_target
        .lock()
        .map_err(|_| "edit target lock poisoned".to_string())?
        .take();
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveProjectView {
    revision: u64,
    path: String,
    evidence_id: String,
    assets: usize,
    corrections: usize,
    refined_masks: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectGenerationView {
    model_version: String,
    pipeline_version: String,
    generated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectVersionView {
    version_id: String,
    parent_version_id: Option<String>,
    depth: u8,
    status: &'static str,
    is_current: bool,
    created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectEvidenceView {
    evidence_id: String,
    primary_frame_id: String,
    frames: usize,
    versions: usize,
    latest_version_at_ms: i64,
    is_latest: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectContractView {
    task_id: String,
    status: &'static str,
    goal: Option<String>,
    target_ids: Vec<String>,
    operation: Option<String>,
    approved_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateNodeView {
    target_id: String,
    parent_id: Option<String>,
    role: String,
    label: Option<String>,
    bbox: [f64; 4],
    provenance: &'static str,
    confidence: f64,
    evidence_refs: Vec<String>,
    review: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateLayerView {
    layer_id: String,
    evidence_id: String,
    base_version_id: String,
    nodes: Vec<CandidateNodeView>,
}

#[derive(Debug, Deserialize)]
struct CandidateProposalFile {
    model_version: String,
    proposals: Vec<CandidateProposal>,
}

#[derive(Debug, Deserialize)]
struct CandidateProposal {
    target_id: String,
    parent_id: Option<String>,
    role: String,
    label: Option<String>,
    bbox: [f64; 4],
    provenance: String,
    confidence: f64,
    evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectReplayView {
    revision: u64,
    available_revisions: Vec<u64>,
    project_id: String,
    evidence_id: String,
    primary_frame_id: String,
    frames: usize,
    versions: usize,
    available_evidences: Vec<ProjectEvidenceView>,
    current_version_id: String,
    selected_version_id: String,
    available_versions: Vec<ProjectVersionView>,
    generation: ProjectGenerationView,
    corrections: usize,
    refined_masks: usize,
    assets: usize,
    contracts: Vec<ProjectContractView>,
    candidates: Vec<CandidateLayerView>,
    structure: ObservedStructureView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectContractPreviewView {
    task_id: String,
    status: &'static str,
    issues: Vec<String>,
    goal: Option<String>,
    target_ids: Vec<String>,
    operation: Option<String>,
    evidence_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectExportView {
    revision: u64,
    task_id: String,
    evidence_id: String,
    output_dir: String,
    manifest_path: String,
    clipboard_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectContextPublishView {
    task_id: String,
    evidence_id: String,
    context_root: String,
    bundle_dir: String,
    task_json_path: String,
    task_markdown_path: String,
    manifest_path: String,
    index_path: String,
    clipboard_reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextSearchEntryView {
    task_id: String,
    title: String,
    status: String,
    bundle_path: String,
    updated_at_ms: i64,
    bundle_exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextSearchView {
    context_root: String,
    index_path: String,
    query: String,
    total_indexed: usize,
    entries: Vec<ContextSearchEntryView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextBundleVerificationView {
    task_id: String,
    bundle_dir: String,
    manifest_path: String,
    files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextVerificationFailure {
    task_id: String,
    error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextIndexVerificationView {
    context_root: String,
    index_path: String,
    indexed: usize,
    verified: usize,
    failures: Vec<ContextVerificationFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectExportVerificationView {
    manifest_path: String,
    task_id: String,
    evidence_id: String,
    generated_at_ms: i64,
    files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectHistoryVerificationView {
    revisions: Vec<u64>,
    latest_revision: u64,
}

struct ContractDraftParams<'a> {
    task_id: &'a str,
    evidence_id: &'a str,
    version_id: &'a str,
    goal: &'a str,
    target_ids: &'a [String],
    operation_kind: &'a str,
    forbidden: &'a str,
    completion_kind: &'a str,
    completion_expected: &'a str,
}

fn namespaced_asset_ref(evidence_id: &str, path: &str) -> String {
    match path.strip_prefix("assets/") {
        Some(suffix) => format!("assets/evidence/{evidence_id}/{suffix}"),
        None => path.to_owned(),
    }
}

fn namespace_structure_refs(structure: &mut ObservedStructure, evidence_id: &str) {
    for node in structure.nodes.values_mut() {
        node.mask_ref = namespaced_asset_ref(evidence_id, &node.mask_ref);
        node.crop_ref = namespaced_asset_ref(evidence_id, &node.crop_ref);
    }
    for unknown in structure.unknowns.values_mut() {
        unknown.mask_ref = namespaced_asset_ref(evidence_id, &unknown.mask_ref);
    }
}

fn refined_mask_prefix(structure: &ObservedStructure, evidence_id: &str) -> String {
    let namespace = format!("assets/evidence/{evidence_id}/");
    let namespaced =
        structure.nodes.values().any(|node| {
            node.mask_ref.starts_with(&namespace) || node.crop_ref.starts_with(&namespace)
        }) || structure
            .unknowns
            .values()
            .any(|unknown| unknown.mask_ref.starts_with(&namespace));
    if namespaced {
        format!("{namespace}masks/refined/")
    } else {
        "assets/masks/refined/".into()
    }
}

fn is_mask_asset_ref(path: &str) -> bool {
    path.starts_with("assets/masks/")
        || path
            .strip_prefix("assets/evidence/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, suffix)| suffix.starts_with("masks/"))
}

fn derived_mask_ref(
    source_ref: &str,
    namespace_assets: bool,
    evidence_id: &str,
) -> Result<String, String> {
    if let Some(suffix) = source_ref.strip_prefix("assets/masks/") {
        let base = format!("assets/masks/refined/{suffix}");
        return Ok(if namespace_assets {
            namespaced_asset_ref(evidence_id, &base)
        } else {
            base
        });
    }
    if let Some(rest) = source_ref.strip_prefix("assets/evidence/") {
        let (owner, suffix) = rest
            .split_once('/')
            .ok_or_else(|| "invalid namespaced mask asset reference".to_string())?;
        let suffix = suffix
            .strip_prefix("masks/")
            .ok_or_else(|| "only mask assets can be refined".to_string())?;
        return Ok(format!("assets/evidence/{owner}/masks/refined/{suffix}"));
    }
    Err("only derived mask assets can be refined".into())
}

fn latest_archived_evidence(project: &LoadedProject) -> Result<&ArchivedEvidence, String> {
    project
        .document
        .archive()
        .evidence_ids()
        .filter_map(|evidence_id| project.document.archive().get(evidence_id))
        .max_by_key(|record| {
            record
                .versions()
                .versions()
                .map(|version| version.created_at_ms)
                .max()
                .unwrap_or(i64::MIN)
        })
        .ok_or_else(|| "opened project contains no evidence snapshot".to_string())
}

fn selected_archived_evidence<'a>(
    project: &'a LoadedProject,
    requested_evidence_id: Option<&str>,
) -> Result<&'a ArchivedEvidence, String> {
    let Some(requested_evidence_id) = requested_evidence_id
        .map(str::trim)
        .filter(|evidence_id| !evidence_id.is_empty())
    else {
        return latest_archived_evidence(project);
    };
    project
        .document
        .archive()
        .evidence_ids()
        .filter_map(|evidence_id| project.document.archive().get(evidence_id))
        .find(|record| record.snapshot().evidence_id().as_str() == requested_evidence_id)
        .ok_or_else(|| format!("opened project evidence is unknown: {requested_evidence_id}"))
}

fn save_project_snapshot(
    state: &ShellState,
    project_dir: &Path,
    now_ms: i64,
) -> Result<SaveProjectView, String> {
    let (capture, mut structure, frozen_assets) = {
        let frozen = state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?;
        let frozen = frozen
            .as_ref()
            .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?;
        (
            frozen.capture.clone(),
            frozen.artifacts.structure.clone(),
            frozen.artifacts.assets.clone(),
        )
    };
    let corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?
        .clone();
    let refined_masks = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?
        .clone();
    let edit_target = state
        .edit_target
        .lock()
        .map_err(|_| "edit target lock poisoned".to_string())?
        .clone();

    let evidence = capture.evidence.clone();
    let evidence_id = evidence.evidence_id().clone();
    let existing_revisions = ProjectStore::list_revisions(project_dir)
        .map_err(|error| format!("project open failed: {error}"))?;
    let (mut document, mut asset_map) = if existing_revisions.is_empty() {
        (
            ProjectDocument::new(
                ProjectId::new("supernova").map_err(|error| error.to_string())?,
                now_ms,
            ),
            BTreeMap::new(),
        )
    } else {
        let loaded = load_project_for_edit(project_dir)?;
        (loaded.document, loaded.assets)
    };
    let evidence_exists = document.archive().get(&evidence_id).is_some();
    let version_id = if evidence_exists {
        edit_target
            .as_ref()
            .filter(|target| target.evidence_id == evidence_id)
            .map(|target| target.version_id.clone())
            .unwrap_or(VersionId::new("v1").map_err(|error| error.to_string())?)
    } else {
        VersionId::new("v1").map_err(|error| error.to_string())?
    };
    let stored_uses_namespace = if evidence_exists {
        let archived = document
            .archive()
            .get(&evidence_id)
            .ok_or_else(|| "existing evidence is missing from project archive".to_string())?;
        let version = archived
            .versions()
            .get(&version_id)
            .ok_or_else(|| format!("existing evidence has no editable version: {version_id}"))?;
        if version.tree_payload == structure {
            false
        } else {
            let mut candidate = structure.clone();
            namespace_structure_refs(&mut candidate, evidence_id.as_str());
            if version.tree_payload == candidate {
                true
            } else {
                return Err(
                    "existing evidence structure differs from the frozen shell snapshot".into(),
                );
            }
        }
    } else {
        false
    };
    let namespace_assets =
        (!existing_revisions.is_empty() && !evidence_exists) || stored_uses_namespace;
    if namespace_assets {
        namespace_structure_refs(&mut structure, evidence_id.as_str());
    }

    let mut new_assets = Vec::new();
    for evidence_frame in evidence.frames() {
        let captured_at_ms = u64::try_from(evidence_frame.captured_at_ms).ok();
        let frame = capture.frames.iter().find(|frame| {
            Some(frame.captured_at_ms()) == captured_at_ms
                && frame.width() == evidence_frame.width
                && frame.height() == evidence_frame.height
        });
        let frame = frame.ok_or_else(|| {
            format!(
                "frozen capture frame is missing for evidence frame {}",
                evidence_frame.frame_id
            )
        })?;
        new_assets.push(ProjectAsset {
            path: evidence_frame.asset_ref.clone(),
            bytes: frame.rgba().to_vec(),
        });
    }
    for (path, bytes) in &frozen_assets {
        let path = if namespace_assets {
            namespaced_asset_ref(evidence_id.as_str(), path)
        } else {
            path.clone()
        };
        new_assets.push(ProjectAsset {
            path,
            bytes: bytes.clone(),
        });
    }
    let mut derived_mask_refs = Vec::with_capacity(refined_masks.len());
    for (source_ref, mask) in &refined_masks {
        if mask.source_ref() != source_ref {
            return Err(format!("refined mask source does not match {source_ref}"));
        }
        if !frozen_assets.contains_key(source_ref) {
            return Err(format!(
                "refined mask source is not in frozen evidence: {source_ref}"
            ));
        }
        let derived_ref = derived_mask_ref(source_ref, namespace_assets, evidence_id.as_str())?;
        derived_mask_refs.push(derived_ref.clone());
        new_assets.push(ProjectAsset {
            path: derived_ref,
            bytes: mask
                .to_grayscale_png()
                .map_err(|error| format!("derived mask PNG failed: {error}"))?,
        });
    }
    if !corrections.is_empty() {
        effective_tree(&structure, &corrections)?;
    }
    for asset in new_assets {
        asset_map.insert(asset.path, asset.bytes);
    }
    let assets = asset_map
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();

    let correction_count: usize = corrections.len();
    if evidence_exists {
        let archived = document
            .archive()
            .get(&evidence_id)
            .cloned()
            .ok_or_else(|| "existing evidence is missing from project archive".to_string())?;
        let version = archived
            .versions()
            .get(&version_id)
            .ok_or_else(|| format!("existing evidence has no editable version: {version_id}"))?;
        if version.tree_payload != structure {
            return Err(
                "existing evidence structure differs from the frozen shell snapshot".into(),
            );
        }
        let persisted: Vec<CorrectionRecord> = archived
            .corrections(&version_id)
            .iter()
            .flat_map(|layer| layer.operations.iter().cloned())
            .collect();
        if corrections.len() < persisted.len() || corrections[..persisted.len()] != persisted[..] {
            return Err(
                "cannot remove or rewrite persisted corrections; save a new freeze instead".into(),
            );
        }
        document
            .archive_mut()
            .insert_snapshot(evidence)
            .map_err(|error| error.to_string())?;
        if corrections.len() > persisted.len() {
            let existing_layers = archived.corrections(&version_id).len();
            let patch_id = if existing_layers == 0 {
                "shell-corrections".to_string()
            } else {
                format!("shell-corrections-{}", existing_layers + 1)
            };
            let layer = CorrectionLayer::new(
                PatchId::new(patch_id).map_err(|error| error.to_string())?,
                version_id.clone(),
                corrections[persisted.len()..].to_vec(),
                CorrectionSource::User,
                now_ms,
                Some("Saved from Supernova desktop shell".into()),
            )
            .map_err(|error| error.to_string())?;
            document
                .archive_mut()
                .add_correction_layer(&evidence_id, layer)
                .map_err(|error| error.to_string())?;
        }
    } else {
        document
            .archive_mut()
            .insert_snapshot(evidence)
            .map_err(|error| error.to_string())?;
        document
            .archive_mut()
            .create_root(
                &evidence_id,
                version_id.clone(),
                now_ms,
                GenerationMetadata {
                    model_version: "observed-structure".into(),
                    pipeline_version: structure.engine_version.clone(),
                    generated_at_ms: now_ms,
                },
                structure,
            )
            .map_err(|error| error.to_string())?;
        if correction_count > 0 {
            let layer = CorrectionLayer::new(
                PatchId::new("shell-corrections").map_err(|error| error.to_string())?,
                version_id.clone(),
                corrections,
                CorrectionSource::User,
                now_ms,
                Some("Saved from Supernova desktop shell".into()),
            )
            .map_err(|error| error.to_string())?;
            document
                .archive_mut()
                .add_correction_layer(&evidence_id, layer)
                .map_err(|error| error.to_string())?;
        }
    }

    let receipt = ProjectStore::save(project_dir, &mut document, assets, now_ms)
        .map_err(|error| format!("project save failed: {error}"))?;
    let loaded = ProjectStore::load(project_dir)
        .map_err(|error| format!("project reload failed: {error}"))?;
    let archived = loaded
        .document
        .archive()
        .get(&evidence_id)
        .ok_or_else(|| "saved evidence is missing after reload".to_string())?;
    let persisted_corrections: usize = archived
        .corrections(&version_id)
        .iter()
        .map(|layer| layer.operations.len())
        .sum();
    let persisted_new_refined = derived_mask_refs
        .iter()
        .filter(|path| loaded.assets.contains_key(*path))
        .count();
    if persisted_corrections != correction_count || persisted_new_refined != refined_masks.len() {
        return Err("saved project reload counts do not match the shell state".into());
    }
    let persisted_structure = &archived
        .versions()
        .get(&version_id)
        .ok_or_else(|| "saved evidence is missing its editable version".to_string())?
        .tree_payload;
    let refined_prefix = refined_mask_prefix(persisted_structure, evidence_id.as_str());
    let total_refined = loaded
        .assets
        .keys()
        .filter(|path| path.starts_with(&refined_prefix))
        .count();
    Ok(SaveProjectView {
        revision: loaded.revision,
        path: receipt.revision_path.to_string_lossy().into_owned(),
        evidence_id: evidence_id.to_string(),
        assets: loaded.assets.len(),
        corrections: persisted_corrections,
        refined_masks: total_refined,
    })
}

fn version_status_name(status: VersionStatus) -> &'static str {
    match status {
        VersionStatus::Draft => "draft",
        VersionStatus::Accepted => "accepted",
        VersionStatus::Rejected => "rejected",
    }
}

fn contract_status_name(status: ContractStatus) -> &'static str {
    match status {
        ContractStatus::Draft => "draft",
        ContractStatus::RequiresClarification => "requires_clarification",
        ContractStatus::Approved => "approved",
    }
}

fn operation_kind_name(kind: &OperationKind) -> String {
    match kind {
        OperationKind::Inspect => "inspect".into(),
        OperationKind::Locate => "locate".into(),
        OperationKind::Activate => "activate".into(),
        OperationKind::Toggle => "toggle".into(),
        OperationKind::SetValue => "set_value".into(),
        OperationKind::Select => "select".into(),
        OperationKind::Scroll => "scroll".into(),
        OperationKind::Drag => "drag".into(),
        OperationKind::Annotate => "annotate".into(),
        OperationKind::Extension { namespace, name } => format!("{namespace}:{name}"),
    }
}

fn project_contract_view(contract: &TaskContract) -> ProjectContractView {
    ProjectContractView {
        task_id: contract.contract_id().to_string(),
        status: contract_status_name(contract.status()),
        goal: contract.goal().map(|goal| goal.text.clone()),
        target_ids: contract
            .targets()
            .iter()
            .map(|target| target.target_id.clone())
            .collect(),
        operation: contract
            .operation()
            .map(|operation| operation_kind_name(&operation.kind)),
        approved_by: contract
            .approval()
            .map(|approval| approval.approved_by.clone()),
    }
}

fn candidate_provenance_name(provenance: CandidateProvenance) -> &'static str {
    match provenance {
        CandidateProvenance::Generated => "generated",
        CandidateProvenance::Inferred => "inferred",
    }
}

fn candidate_review_name(review: CandidateReview) -> &'static str {
    match review {
        CandidateReview::Pending => "pending",
        CandidateReview::Accepted => "accepted",
        CandidateReview::Rejected => "rejected",
    }
}

fn candidate_layer_view(layer_id: &str, layer: &CandidateLayer) -> CandidateLayerView {
    CandidateLayerView {
        layer_id: layer_id.to_owned(),
        evidence_id: layer.evidence_id().to_string(),
        base_version_id: layer.base_version_id().to_string(),
        nodes: layer
            .nodes()
            .values()
            .map(|node| CandidateNodeView {
                target_id: node.target_id.clone(),
                parent_id: node.parent_id.clone(),
                role: node.role.clone(),
                label: node.label.clone(),
                bbox: [
                    node.bbox.x_min,
                    node.bbox.y_min,
                    node.bbox.x_max,
                    node.bbox.y_max,
                ],
                provenance: candidate_provenance_name(node.provenance),
                confidence: node.confidence,
                evidence_refs: node.evidence_refs.clone(),
                review: candidate_review_name(node.review),
            })
            .collect(),
    }
}

fn reserved_user_ids(archived: &ArchivedEvidence, version_id: &VersionId) -> BTreeSet<String> {
    let mut reserved = BTreeSet::new();
    for layer in archived.corrections(version_id) {
        for record in &layer.operations {
            match &record.operation {
                CorrectionOperation::Merge { resulting_id, .. } => {
                    reserved.insert(resulting_id.clone());
                }
                CorrectionOperation::Split { resulting_ids, .. } => {
                    reserved.extend(resulting_ids.iter().cloned());
                }
                _ => {}
            }
        }
    }
    reserved
}

fn generate_project_candidates_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_version_id: Option<&str>,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let mut project = load_project_for_edit(project_dir)?;
    let (evidence_id, version_id, base, reserved) = {
        let archived = selected_archived_evidence(&project, requested_evidence_id)?;
        let evidence_id = archived.snapshot().evidence_id().clone();
        let version_id = match requested_version_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(version_id) => VersionId::new(version_id).map_err(|error| error.to_string())?,
            None => archived
                .versions()
                .current_version_id()
                .cloned()
                .ok_or_else(|| "opened project evidence has no current version".to_string())?,
        };
        let base = archived
            .versions()
            .get(&version_id)
            .cloned()
            .ok_or_else(|| format!("project replay failed: unknown version: {version_id}"))?;
        let reserved = reserved_user_ids(archived, &version_id);
        (evidence_id, version_id, base, reserved)
    };
    let mut nodes = Vec::new();
    for node in base.tree_payload.nodes.values() {
        nodes.push(CandidateNode {
            target_id: format!("candidate:{}", node.target_id),
            parent_id: Some(node.target_id.clone()),
            role: "inferred_detail".into(),
            label: Some(format!(
                "Inspect {}",
                node.label.as_deref().unwrap_or(node.role.as_str())
            )),
            bbox: NormalizedRect::new(
                node.bbox.x_min,
                node.bbox.y_min,
                node.bbox.x_max,
                node.bbox.y_max,
            )
            .map_err(|error| error.to_string())?,
            provenance: CandidateProvenance::Inferred,
            confidence: 0.35,
            evidence_refs: vec![node.target_id.clone()],
            review: CandidateReview::Pending,
        });
    }
    for unknown in base.tree_payload.unknowns.values() {
        nodes.push(CandidateNode {
            target_id: format!("candidate:unknown:{}", unknown.unknown_id),
            parent_id: None,
            role: "unknown_region_suggestion".into(),
            label: Some("Inspect unknown region".into()),
            bbox: NormalizedRect::new(
                unknown.bbox.x_min,
                unknown.bbox.y_min,
                unknown.bbox.x_max,
                unknown.bbox.y_max,
            )
            .map_err(|error| error.to_string())?,
            provenance: CandidateProvenance::Inferred,
            confidence: 0.25,
            evidence_refs: vec![unknown.unknown_id.clone()],
            review: CandidateReview::Pending,
        });
    }
    let layer = CandidateLayer::new(&base, nodes, &reserved)
        .map_err(|error| format!("candidate generation failed: {error}"))?;
    let layer_id = format!("candidates-r{}", project.revision + 1);
    project
        .document
        .add_candidate_layer(layer_id, layer)
        .map_err(|error| format!("candidate layer save failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("candidate layer persistence failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(version_id.as_str()),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VisionOcrObservation {
    text: String,
    confidence: f64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn vision_ocr_helper_path() -> Result<PathBuf, String> {
    if let Some(override_path) = std::env::var_os("SUPERNOVA_VISION_OCR_HELPER")
        && !override_path.is_empty()
    {
        return Ok(PathBuf::from(override_path));
    }
    let executable = std::env::current_exe()
        .map_err(|error| format!("current executable path unavailable: {error}"))?;
    let parent = executable
        .parent()
        .ok_or_else(|| "current executable has no parent directory".to_string())?;
    #[cfg(target_os = "windows")]
    {
        Ok(parent.join("supernova-vision-ocr.exe"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(parent.join("supernova-vision-ocr"))
    }
}

fn read_helper_pipe(
    mut pipe: impl Read + Send + 'static,
) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn run_vision_ocr_helper(
    helper_path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<VisionOcrObservation>, String> {
    if !helper_path.is_file() {
        return Err(format!(
            "local Vision OCR helper is unavailable: {}",
            helper_path.display()
        ));
    }
    let mut child = Command::new(helper_path)
        .args([
            "--rgba",
            "-",
            "--width",
            &width.to_string(),
            "--height",
            &height.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("local Vision OCR helper failed to start: {error}"))?;
    child
        .stdin
        .take()
        .ok_or_else(|| "local Vision OCR helper stdin unavailable".to_string())?
        .write_all(rgba)
        .map_err(|error| format!("local Vision OCR helper input failed: {error}"))?;
    let stdout = read_helper_pipe(
        child
            .stdout
            .take()
            .ok_or_else(|| "local Vision OCR helper stdout unavailable".to_string())?,
    );
    let stderr = read_helper_pipe(
        child
            .stderr
            .take()
            .ok_or_else(|| "local Vision OCR helper stderr unavailable".to_string())?,
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("local Vision OCR helper wait failed: {error}"))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("local Vision OCR helper timed out after 60 seconds".into());
        }
        thread::sleep(Duration::from_millis(25));
    };
    let stdout = stdout
        .join()
        .map_err(|_| "local Vision OCR stdout reader failed".to_string())?
        .map_err(|error| format!("local Vision OCR stdout read failed: {error}"))?;
    let stderr = stderr
        .join()
        .map_err(|_| "local Vision OCR stderr reader failed".to_string())?
        .map_err(|error| format!("local Vision OCR stderr read failed: {error}"))?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr);
        return Err(format!(
            "local Vision OCR helper failed ({}): {}",
            status,
            detail.trim()
        ));
    }
    if stdout.len() > 1024 * 1024 {
        return Err("local Vision OCR output exceeds 1 MiB limit".into());
    }
    serde_json::from_slice(&stdout)
        .map_err(|error| format!("local Vision OCR output JSON is invalid: {error}"))
}

struct VisionWorker {
    helper_path: PathBuf,
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

enum VisionWorkerReply {
    Observations(Vec<VisionOcrObservation>),
    Failure(String),
}

impl VisionWorker {
    fn spawn(helper_path: &Path) -> Result<Self, String> {
        if !helper_path.is_file() {
            return Err(format!(
                "local Vision OCR helper is unavailable: {}",
                helper_path.display()
            ));
        }
        let mut child = Command::new(helper_path)
            .arg("--worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| format!("local Vision OCR worker failed to start: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "local Vision OCR worker stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "local Vision OCR worker stdout unavailable".to_string())?;
        Ok(Self {
            helper_path: helper_path.to_owned(),
            child,
            stdin,
            stdout,
        })
    }

    fn request(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<VisionWorkerReply, String> {
        self.stdin
            .write_all(&width.to_be_bytes())
            .and_then(|()| self.stdin.write_all(&height.to_be_bytes()))
            .and_then(|()| self.stdin.write_all(rgba))
            .and_then(|()| self.stdin.flush())
            .map_err(|error| format!("local Vision OCR worker input failed: {error}"))?;
        let mut length_bytes = [0u8; 4];
        self.stdout
            .read_exact(&mut length_bytes)
            .map_err(|error| format!("local Vision OCR worker response failed: {error}"))?;
        let length = u32::from_be_bytes(length_bytes) as usize;
        if length > 1024 * 1024 {
            return Err("local Vision OCR output exceeds 1 MiB limit".into());
        }
        let mut response = vec![0u8; length];
        self.stdout
            .read_exact(&mut response)
            .map_err(|error| format!("local Vision OCR worker payload failed: {error}"))?;
        let value: serde_json::Value = serde_json::from_slice(&response)
            .map_err(|error| format!("local Vision OCR output JSON is invalid: {error}"))?;
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
            return Ok(VisionWorkerReply::Failure(error.to_owned()));
        }
        serde_json::from_value(value)
            .map(VisionWorkerReply::Observations)
            .map_err(|error| format!("local Vision OCR output JSON is invalid: {error}"))
    }
}

impl Drop for VisionWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_vision_worker_request(
    worker_slot: &Mutex<Option<VisionWorker>>,
    helper_path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<VisionOcrObservation>, String> {
    let mut slot = worker_slot
        .lock()
        .map_err(|_| "local Vision OCR worker lock poisoned".to_string())?;
    for attempt in 1..=2 {
        let needs_spawn = slot
            .as_ref()
            .is_none_or(|worker| worker.helper_path != helper_path);
        if needs_spawn {
            *slot = Some(VisionWorker::spawn(helper_path)?);
        }
        let result = slot
            .as_mut()
            .ok_or_else(|| "local Vision OCR worker is unavailable".to_string())?
            .request(width, height, rgba);
        match result {
            Ok(VisionWorkerReply::Observations(observations)) => return Ok(observations),
            Ok(VisionWorkerReply::Failure(error)) => {
                return Err(format!("local Vision OCR failed: {error}"));
            }
            Err(error) if attempt == 1 => {
                *slot = None;
                let _ = error;
            }
            Err(error) => return Err(error),
        }
    }
    Err("local Vision OCR worker retry exhausted".into())
}

fn vision_observations_to_candidates(
    observations: Vec<VisionOcrObservation>,
    primary_frame_id: &str,
) -> Result<Vec<CandidateNode>, String> {
    if observations.is_empty() {
        return Err("local Vision OCR found no text candidates".into());
    }
    if observations.len() > 128 {
        return Err("local Vision OCR returned more than 128 candidates".into());
    }
    observations
        .into_iter()
        .enumerate()
        .map(|(index, observation)| {
            let text = observation.text.trim();
            if text.is_empty() || text.chars().count() > 512 {
                return Err("local Vision OCR returned invalid text".into());
            }
            let values = [
                observation.confidence,
                observation.x,
                observation.y,
                observation.width,
                observation.height,
            ];
            if values.iter().any(|value| !value.is_finite())
                || !(0.0..=1.0).contains(&observation.confidence)
                || observation.x < 0.0
                || observation.y < 0.0
                || observation.width <= 0.0
                || observation.height <= 0.0
                || observation.x + observation.width > 1.000_001
                || observation.y + observation.height > 1.000_001
            {
                return Err(
                    "local Vision OCR returned invalid candidate geometry or confidence".into(),
                );
            }
            Ok(CandidateNode {
                target_id: format!("model:vision-ocr:{}", index + 1),
                parent_id: None,
                role: "ocr_text".into(),
                label: Some(text.to_owned()),
                bbox: NormalizedRect::new(
                    observation.x,
                    observation.y,
                    (observation.x + observation.width).min(1.0),
                    (observation.y + observation.height).min(1.0),
                )
                .map_err(|error| error.to_string())?,
                provenance: CandidateProvenance::Inferred,
                confidence: observation.confidence,
                evidence_refs: vec![primary_frame_id.to_owned()],
                review: CandidateReview::Pending,
            })
        })
        .collect()
}

fn generate_model_candidates_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_version_id: Option<&str>,
    helper_path: &Path,
    worker_slot: Option<&Mutex<Option<VisionWorker>>>,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let mut project = load_project_for_edit(project_dir)?;
    let (evidence_id, version_id, base, reserved, frame_id, width, height, rgba) = {
        let archived = selected_archived_evidence(&project, requested_evidence_id)?;
        let evidence_id = archived.snapshot().evidence_id().clone();
        let version_id = match requested_version_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(version_id) => VersionId::new(version_id).map_err(|error| error.to_string())?,
            None => archived
                .versions()
                .current_version_id()
                .cloned()
                .ok_or_else(|| "opened project evidence has no current version".to_string())?,
        };
        let base = archived
            .versions()
            .get(&version_id)
            .cloned()
            .ok_or_else(|| format!("project replay failed: unknown version: {version_id}"))?;
        let reserved = reserved_user_ids(archived, &version_id);
        let frame = archived
            .snapshot()
            .frames()
            .iter()
            .find(|frame| frame.frame_id == *archived.snapshot().primary_frame_id())
            .ok_or_else(|| "primary frozen frame is unavailable".to_string())?;
        let rgba = project
            .assets
            .get(&frame.asset_ref)
            .cloned()
            .ok_or_else(|| format!("primary frozen frame asset is missing: {}", frame.asset_ref))?;
        (
            evidence_id,
            version_id,
            base,
            reserved,
            frame.frame_id.as_str().to_owned(),
            frame.width,
            frame.height,
            rgba,
        )
    };
    let observations = match worker_slot {
        Some(slot) => run_vision_worker_request(slot, helper_path, width, height, &rgba)?,
        None => run_vision_ocr_helper(helper_path, width, height, &rgba)?,
    };
    let nodes = vision_observations_to_candidates(observations, &frame_id)?;
    let layer = CandidateLayer::new(&base, nodes, &reserved)
        .map_err(|error| format!("vision model candidates rejected: {error}"))?;
    let layer_id = format!("model-vision-ocr-r{}", project.revision + 1);
    project
        .document
        .add_candidate_layer(layer_id, layer)
        .map_err(|error| format!("vision candidate layer save failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("vision candidate save failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(version_id.as_str()),
    )
}

fn import_project_candidate_proposals_snapshot(
    project_dir: &Path,
    proposals_path: &Path,
    requested_evidence_id: Option<&str>,
    requested_version_id: Option<&str>,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    const MAX_PROPOSALS_BYTES: u64 = 1024 * 1024;
    let metadata = std::fs::metadata(proposals_path)
        .map_err(|error| format!("candidate proposal file is unavailable: {error}"))?;
    if metadata.len() > MAX_PROPOSALS_BYTES {
        return Err("candidate proposal file exceeds 1 MiB limit".into());
    }
    let bytes = std::fs::read(proposals_path)
        .map_err(|error| format!("candidate proposal file read failed: {error}"))?;
    if bytes.len() as u64 > MAX_PROPOSALS_BYTES {
        return Err("candidate proposal file exceeds 1 MiB limit".into());
    }
    let proposal_file: CandidateProposalFile = serde_json::from_slice(&bytes)
        .map_err(|error| format!("candidate proposal JSON is invalid: {error}"))?;
    if proposal_file.model_version.trim().is_empty() {
        return Err("candidate proposal model_version must not be empty".into());
    }
    if proposal_file.proposals.is_empty() {
        return Err("candidate proposal list must not be empty".into());
    }
    let mut project = load_project_for_edit(project_dir)?;
    let (evidence_id, version_id, base, reserved, valid_evidence_refs) = {
        let archived = selected_archived_evidence(&project, requested_evidence_id)?;
        let evidence_id = archived.snapshot().evidence_id().clone();
        let version_id = match requested_version_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(version_id) => VersionId::new(version_id).map_err(|error| error.to_string())?,
            None => archived
                .versions()
                .current_version_id()
                .cloned()
                .ok_or_else(|| "opened project evidence has no current version".to_string())?,
        };
        let base = archived
            .versions()
            .get(&version_id)
            .cloned()
            .ok_or_else(|| format!("project replay failed: unknown version: {version_id}"))?;
        let reserved = reserved_user_ids(archived, &version_id);
        let mut valid_evidence_refs: BTreeSet<String> = base
            .tree_payload
            .nodes
            .keys()
            .chain(base.tree_payload.unknowns.keys())
            .cloned()
            .collect();
        valid_evidence_refs.extend(
            archived
                .snapshot()
                .frames()
                .iter()
                .map(|frame| frame.frame_id.as_str().to_owned()),
        );
        (evidence_id, version_id, base, reserved, valid_evidence_refs)
    };
    let mut nodes = Vec::with_capacity(proposal_file.proposals.len());
    for proposal in proposal_file.proposals {
        let provenance = match proposal.provenance.trim() {
            "generated" => CandidateProvenance::Generated,
            "inferred" => CandidateProvenance::Inferred,
            other => {
                return Err(format!(
                    "unsupported candidate provenance for {}: {other}",
                    proposal.target_id
                ));
            }
        };
        if let Some(reference) = proposal
            .evidence_refs
            .iter()
            .find(|reference| !valid_evidence_refs.contains(reference.as_str()))
        {
            return Err(format!(
                "candidate evidence_ref is not bound to selected evidence/version: {reference}"
            ));
        }
        nodes.push(CandidateNode {
            target_id: proposal.target_id,
            parent_id: proposal.parent_id,
            role: proposal.role,
            label: proposal.label,
            bbox: NormalizedRect::new(
                proposal.bbox[0],
                proposal.bbox[1],
                proposal.bbox[2],
                proposal.bbox[3],
            )
            .map_err(|error| error.to_string())?,
            provenance,
            confidence: proposal.confidence,
            evidence_refs: proposal.evidence_refs,
            review: CandidateReview::Pending,
        });
    }
    let layer = CandidateLayer::new(&base, nodes, &reserved)
        .map_err(|error| format!("candidate proposal rejected: {error}"))?;
    let model_component: String = proposal_file
        .model_version
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let layer_id = format!(
        "model-{}-r{}",
        if model_component.is_empty() {
            "candidate"
        } else {
            &model_component
        },
        project.revision + 1
    );
    project
        .document
        .add_candidate_layer(layer_id, layer)
        .map_err(|error| format!("candidate proposal persistence failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("candidate proposal save failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(version_id.as_str()),
    )
}

fn review_project_candidate_snapshot(
    project_dir: &Path,
    layer_id: &str,
    target_id: &str,
    decision: &str,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let decision = match decision.trim() {
        "accepted" => CandidateReview::Accepted,
        "rejected" => CandidateReview::Rejected,
        other => return Err(format!("unsupported candidate review decision: {other}")),
    };
    let mut project = load_project_for_edit(project_dir)?;
    let (evidence_id, version_id) = project
        .document
        .candidate_layers()
        .get(layer_id)
        .map(|layer| (layer.evidence_id().clone(), layer.base_version_id().clone()))
        .ok_or_else(|| format!("candidate layer is unknown: {layer_id}"))?;
    project
        .document
        .review_candidate(layer_id, target_id, decision)
        .map_err(|error| format!("candidate review failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("candidate review persistence failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(version_id.as_str()),
    )
}

fn replay_project_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_version: Option<&str>,
) -> Result<ProjectReplayView, String> {
    let loaded =
        ProjectStore::load(project_dir).map_err(|error| format!("project open failed: {error}"))?;
    let available_revisions = ProjectStore::list_revisions(project_dir)
        .map_err(|error| format!("project revision list failed: {error}"))?;
    let latest = latest_archived_evidence(&loaded)?;
    let latest_evidence_id = latest.snapshot().evidence_id().clone();
    let archived = selected_archived_evidence(&loaded, requested_evidence_id)?;
    let current_version_id = archived
        .versions()
        .current_version_id()
        .cloned()
        .ok_or_else(|| "opened project evidence has no current version".to_string())?;
    let selected = match requested_version {
        Some(version_id) => {
            let version_id = VersionId::new(version_id)
                .map_err(|error| format!("project replay failed: {error}"))?;
            archived
                .versions()
                .get(&version_id)
                .ok_or_else(|| format!("project replay failed: unknown version: {version_id}"))?
        }
        None => archived
            .versions()
            .get(&current_version_id)
            .ok_or_else(|| "opened project current version is missing".to_string())?,
    };
    let corrections: Vec<CorrectionRecord> = archived
        .corrections(&selected.version_id)
        .iter()
        .flat_map(|layer| layer.operations.iter().cloned())
        .collect();
    let effective = effective_tree(&selected.tree_payload, &corrections)
        .map_err(|error| format!("project replay failed: {error}"))?;
    let refined_prefix = refined_mask_prefix(
        &selected.tree_payload,
        archived.snapshot().evidence_id().as_str(),
    );
    let refined_mask_count = loaded
        .assets
        .keys()
        .filter(|path| path.starts_with(&refined_prefix))
        .count();
    let available_versions = archived
        .versions()
        .versions()
        .map(|version| ProjectVersionView {
            version_id: version.version_id.to_string(),
            parent_version_id: version.parent_version_id.as_ref().map(ToString::to_string),
            depth: version.depth,
            status: version_status_name(version.status),
            is_current: version.version_id == current_version_id,
            created_at_ms: version.created_at_ms,
        })
        .collect::<Vec<_>>();
    let mut available_evidences = loaded
        .document
        .archive()
        .evidence_ids()
        .filter_map(|evidence_id| loaded.document.archive().get(evidence_id))
        .map(|record| ProjectEvidenceView {
            evidence_id: record.snapshot().evidence_id().to_string(),
            primary_frame_id: record.snapshot().primary_frame_id().to_string(),
            frames: record.snapshot().frames().len(),
            versions: record.versions().len(),
            latest_version_at_ms: record
                .versions()
                .versions()
                .map(|version| version.created_at_ms)
                .max()
                .unwrap_or(i64::MIN),
            is_latest: record.snapshot().evidence_id() == &latest_evidence_id,
        })
        .collect::<Vec<_>>();
    available_evidences.sort_by(|left, right| {
        right
            .latest_version_at_ms
            .cmp(&left.latest_version_at_ms)
            .then_with(|| left.evidence_id.cmp(&right.evidence_id))
    });
    Ok(ProjectReplayView {
        revision: loaded.revision,
        available_revisions,
        project_id: loaded.document.project_id().as_str().to_owned(),
        evidence_id: archived.snapshot().evidence_id().to_string(),
        primary_frame_id: archived.snapshot().primary_frame_id().to_string(),
        frames: archived.snapshot().frames().len(),
        versions: archived.versions().len(),
        available_evidences,
        current_version_id: current_version_id.to_string(),
        selected_version_id: selected.version_id.to_string(),
        available_versions,
        generation: ProjectGenerationView {
            model_version: selected.generation.model_version.clone(),
            pipeline_version: selected.generation.pipeline_version.clone(),
            generated_at_ms: selected.generation.generated_at_ms,
        },
        corrections: corrections.len(),
        refined_masks: refined_mask_count,
        assets: loaded.assets.len(),
        contracts: loaded
            .document
            .contracts()
            .values()
            .map(project_contract_view)
            .collect(),
        candidates: loaded
            .document
            .candidate_layers()
            .iter()
            .filter(|(_, layer)| layer.evidence_id() == archived.snapshot().evidence_id())
            .map(|(layer_id, layer)| candidate_layer_view(layer_id, layer))
            .collect(),
        structure: structure_view(&selected.tree_payload, &effective),
    })
}

fn open_project_snapshot(project_dir: &Path) -> Result<ProjectReplayView, String> {
    replay_project_snapshot(project_dir, None, None)
}

fn compare_project_versions_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    left_version_id: &str,
    right_version_id: &str,
) -> Result<VersionComparison, String> {
    let loaded =
        ProjectStore::load(project_dir).map_err(|error| format!("project open failed: {error}"))?;
    let archived = selected_archived_evidence(&loaded, requested_evidence_id)?;
    let left = VersionId::new(left_version_id)
        .map_err(|error| format!("version comparison failed: {error}"))?;
    let right = VersionId::new(right_version_id)
        .map_err(|error| format!("version comparison failed: {error}"))?;
    archived
        .versions()
        .compare(&left, &right)
        .map_err(|error| format!("version comparison failed: {error}"))
}

fn set_current_project_version_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    version_id: &str,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let mut project = load_project_for_edit(project_dir)?;
    let evidence_id = selected_archived_evidence(&project, requested_evidence_id)?
        .snapshot()
        .evidence_id()
        .clone();
    let version_id = VersionId::new(version_id.trim()).map_err(|error| error.to_string())?;
    project
        .document
        .archive_mut()
        .switch_version(&evidence_id, &version_id)
        .map_err(|error| format!("version switch failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("version switch save failed: {error}"))?;
    replay_project_snapshot(project_dir, Some(evidence_id.as_str()), None)
}

fn restore_project_revision_snapshot(
    project_dir: &Path,
    revision: u64,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let revisions = ProjectStore::list_revisions(project_dir)
        .map_err(|error| format!("project revision list failed: {error}"))?;
    let latest = revisions
        .last()
        .copied()
        .ok_or_else(|| "project has no revisions".to_string())?;
    if revision == latest {
        return Err(format!("revision {revision} is already current"));
    }
    let mut loaded = ProjectStore::load_revision(project_dir, revision)
        .map_err(|error| format!("project revision load failed: {error}"))?;
    let assets = loaded
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut loaded.document, assets, now_ms)
        .map_err(|error| format!("project revision restore failed: {error}"))?;
    open_project_snapshot(project_dir)
}

fn parse_version_status(value: &str) -> Result<VersionStatus, String> {
    match value.trim() {
        "draft" => Ok(VersionStatus::Draft),
        "accepted" => Ok(VersionStatus::Accepted),
        "rejected" => Ok(VersionStatus::Rejected),
        other => Err(format!("unsupported version status: {other}")),
    }
}

fn set_project_version_status_snapshot(
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    version_id: &str,
    status: &str,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let mut project = load_project_for_edit(project_dir)?;
    let evidence_id = selected_archived_evidence(&project, requested_evidence_id)?
        .snapshot()
        .evidence_id()
        .clone();
    let version_id = VersionId::new(version_id.trim()).map_err(|error| error.to_string())?;
    let status = parse_version_status(status)?;
    project
        .document
        .archive_mut()
        .set_version_status(&evidence_id, &version_id, status)
        .map_err(|error| format!("version status update failed: {error}"))?;
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("version status save failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(version_id.as_str()),
    )
}

fn load_project_for_edit(project_dir: &Path) -> Result<LoadedProject, String> {
    ProjectStore::load(project_dir).map_err(|error| format!("project open failed: {error}"))
}

fn load_project_into_editor_snapshot(
    state: &ShellState,
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_version_id: Option<&str>,
) -> Result<ObservedStructureView, String> {
    let project = load_project_for_edit(project_dir)?;
    let archived = selected_archived_evidence(&project, requested_evidence_id)?;
    let evidence_id = archived.snapshot().evidence_id().clone();
    let version_id = match requested_version_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(version_id) => VersionId::new(version_id).map_err(|error| error.to_string())?,
        None => archived
            .versions()
            .current_version_id()
            .cloned()
            .ok_or_else(|| "opened project evidence has no current version".to_string())?,
    };
    let version = archived
        .versions()
        .get(&version_id)
        .ok_or_else(|| format!("project replay failed: unknown version: {version_id}"))?;
    let snapshot = archived.snapshot().clone();
    let mut frames = Vec::with_capacity(snapshot.frames().len());
    for frame in snapshot.frames() {
        let captured_at_ms = u64::try_from(frame.captured_at_ms)
            .map_err(|_| "evidence frame timestamp is out of range".to_string())?;
        let bytes = project
            .assets
            .get(&frame.asset_ref)
            .ok_or_else(|| format!("project frame asset is missing: {}", frame.asset_ref))?;
        let captured = CapturedFrame::from_rgba(
            captured_at_ms,
            frame.width,
            frame.height,
            bytes.clone(),
            None,
        )
        .map_err(|error| error.to_string())?;
        if captured.content_hash() != frame.frame_hash {
            return Err(format!(
                "project frame hash does not match pixels: {}",
                frame.frame_id
            ));
        }
        frames.push(captured);
    }
    let mut artifact_assets = BTreeMap::new();
    for asset_ref in version.tree_payload.referenced_asset_refs() {
        let bytes = project
            .assets
            .get(asset_ref)
            .ok_or_else(|| format!("project structure asset is missing: {asset_ref}"))?;
        artifact_assets.insert(asset_ref.to_owned(), bytes.clone());
    }
    let corrections: Vec<CorrectionRecord> = archived
        .corrections(&version_id)
        .iter()
        .flat_map(|layer| layer.operations.iter().cloned())
        .collect();
    let structure = version.tree_payload.clone();
    let effective = effective_tree(&structure, &corrections)?;
    let frozen = ObservedFreeze {
        capture: FrozenCapture {
            evidence: snapshot.clone(),
            frames,
        },
        accessibility: AccessibilitySnapshot {
            evidence_id: evidence_id.clone(),
            frame_id: snapshot.primary_frame_id().clone(),
            captured_at_ms: snapshot.created_at_ms(),
            provider_version: "project-replay".into(),
            nodes: Vec::new(),
            inaccessible_regions: Vec::new(),
        },
        artifacts: StructureArtifacts {
            structure: structure.clone(),
            assets: artifact_assets,
        },
    };
    *state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())? = Some(frozen);
    *state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())? = corrections;
    state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?
        .clear();
    state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?
        .clear();
    *state
        .edit_target
        .lock()
        .map_err(|_| "edit target lock poisoned".to_string())? = Some(ProjectEditTarget {
        project_dir: project_dir.to_path_buf(),
        evidence_id,
        version_id,
    });
    Ok(structure_view(&structure, &effective))
}

fn create_project_child_version_snapshot(
    state: &ShellState,
    project_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_version_id: Option<&str>,
    feedback_summary: &str,
    feedback_details: &str,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let feedback_summary = feedback_summary.trim();
    if feedback_summary.is_empty() {
        return Err("feedback summary must not be empty".into());
    }
    let mut project = load_project_for_edit(project_dir)?;
    let archived = selected_archived_evidence(&project, requested_evidence_id)?;
    let evidence_id = archived.snapshot().evidence_id().clone();
    let parent_version_id = match requested_version_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(version_id) => VersionId::new(version_id).map_err(|error| error.to_string())?,
        None => archived
            .versions()
            .current_version_id()
            .cloned()
            .ok_or_else(|| "opened project evidence has no current version".to_string())?,
    };
    let edit_target = state
        .edit_target
        .lock()
        .map_err(|_| "edit target lock poisoned".to_string())?
        .clone()
        .ok_or_else(|| {
            "load the selected evidence and version into the editor first".to_string()
        })?;
    if edit_target.evidence_id != evidence_id || edit_target.version_id != parent_version_id {
        return Err(
            "editor target does not match the selected evidence and version; load it into the editor again"
                .into(),
        );
    }
    let corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?
        .clone();
    let parent = archived
        .versions()
        .get(&parent_version_id)
        .cloned()
        .ok_or_else(|| format!("project replay failed: unknown version: {parent_version_id}"))?;
    effective_tree(&parent.tree_payload, &corrections)?;
    let child_payload = parent.tree_payload.clone();
    let mut ordinal = archived.versions().len() + 1;
    let new_version_id = loop {
        let candidate = VersionId::new(format!("v{ordinal}")).map_err(|error| error.to_string())?;
        if archived.versions().get(&candidate).is_none() {
            break candidate;
        }
        ordinal += 1;
    };
    let details = (!feedback_details.trim().is_empty()).then(|| feedback_details.trim().to_owned());
    project
        .document
        .archive_mut()
        .regenerate(RegenerationRequest {
            evidence_id: evidence_id.clone(),
            parent_version_id,
            new_version_id: new_version_id.clone(),
            created_at_ms: now_ms,
            feedback: UserFeedback::new(feedback_summary, details)
                .map_err(|error| error.to_string())?,
            generation: GenerationMetadata {
                model_version: "local-correction-branch".into(),
                pipeline_version: parent.generation.pipeline_version.clone(),
                generated_at_ms: now_ms,
            },
            tree_payload: child_payload,
        })
        .map_err(|error| format!("child version creation failed: {error}"))?;
    if !corrections.is_empty() {
        let layer = CorrectionLayer::new(
            PatchId::new(format!("{new_version_id}-corrections"))
                .map_err(|error| error.to_string())?,
            new_version_id.clone(),
            corrections,
            CorrectionSource::User,
            now_ms,
            Some("Carried from editor when creating child version".into()),
        )
        .map_err(|error| error.to_string())?;
        project
            .document
            .archive_mut()
            .add_correction_layer(&evidence_id, layer)
            .map_err(|error| error.to_string())?;
    }
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("child version save failed: {error}"))?;

    state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())?
        .take();
    state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?
        .clear();
    state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?
        .clear();
    state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?
        .clear();
    state
        .edit_target
        .lock()
        .map_err(|_| "edit target lock poisoned".to_string())?
        .take();
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        Some(new_version_id.as_str()),
    )
}

fn task_evidence_from_project(
    project: &LoadedProject,
    snapshot: &supernova_evidence::EvidenceSnapshot,
) -> Result<TaskEvidence, String> {
    let primary = snapshot
        .frames()
        .iter()
        .find(|frame| &frame.frame_id == snapshot.primary_frame_id())
        .ok_or_else(|| "project evidence primary frame is missing".to_string())?;
    let primary_bytes = project.assets.get(&primary.asset_ref).ok_or_else(|| {
        format!(
            "project primary frame asset is missing: {}",
            primary.asset_ref
        )
    })?;
    Ok(TaskEvidence {
        evidence_id: snapshot.evidence_id().clone(),
        evidence_hash: snapshot.content_hash().to_owned(),
        primary_frame_id: snapshot.primary_frame_id().clone(),
        primary_size: Size::new(primary.width, primary.height)
            .map_err(|error| error.to_string())?,
        primary_asset_ref: primary.asset_ref.clone(),
        primary_asset_sha256: format!("{:x}", Sha256::digest(primary_bytes)),
        coordinate_space: CoordinateSpace::NormalizedTopLeft,
        frames: snapshot
            .frames()
            .iter()
            .map(|frame| FrameCitation {
                frame_id: frame.frame_id.clone(),
                frame_hash: frame.frame_hash.clone(),
                captured_at_ms: frame.captured_at_ms,
            })
            .collect(),
    })
}

fn build_project_contract(
    project: &LoadedProject,
    params: &ContractDraftParams<'_>,
    now_ms: i64,
) -> Result<TaskContract, String> {
    let archived = selected_archived_evidence(
        project,
        (!params.evidence_id.trim().is_empty()).then_some(params.evidence_id),
    )?;
    let version_id = if params.version_id.trim().is_empty() {
        archived
            .versions()
            .current_version_id()
            .cloned()
            .ok_or_else(|| "opened project evidence has no current version".to_string())?
    } else {
        VersionId::new(params.version_id.trim()).map_err(|error| error.to_string())?
    };
    let version = archived
        .versions()
        .get(&version_id)
        .ok_or_else(|| format!("contract version is unknown: {version_id}"))?;
    let snapshot = archived.snapshot();

    let mut unique_target_ids = Vec::new();
    for target_id in params.target_ids {
        let target_id = target_id.trim();
        if !target_id.is_empty() && !unique_target_ids.iter().any(|id| id == target_id) {
            unique_target_ids.push(target_id.to_owned());
        }
    }
    let mut targets = Vec::with_capacity(unique_target_ids.len());
    for target_id in &unique_target_ids {
        let node = version.tree_payload.nodes.get(target_id).ok_or_else(|| {
            format!("contract target has no observed geometry in version {version_id}: {target_id}")
        })?;
        targets.push(TargetCitation {
            target_id: target_id.clone(),
            frame_id: node.frame_id.clone(),
            bbox: supernova_task_contract::NormalizedRect::new(
                node.bbox.x_min,
                node.bbox.y_min,
                node.bbox.x_max,
                node.bbox.y_max,
            )
            .map_err(|error| error.to_string())?,
            mask_ref: node.mask_ref.clone(),
            crop_ref: node.crop_ref.clone(),
            evidence_hash: snapshot.content_hash().to_owned(),
            provenance: node.provenance,
            confidence: Some(node.confidence),
        });
    }

    let task_id = TaskId::new(params.task_id.trim()).map_err(|error| error.to_string())?;
    let mut contract = TaskContract::draft(task_id, now_ms);
    let goal = (!params.goal.trim().is_empty())
        .then(|| TextValue::new(params.goal.trim(), Provenance::UserProvided))
        .transpose()
        .map_err(|error| error.to_string())?;
    contract
        .set_goal(goal, now_ms)
        .map_err(|error| error.to_string())?;
    contract
        .replace_targets(targets, now_ms)
        .map_err(|error| error.to_string())?;

    let operation_kind = match params.operation_kind.trim() {
        "" => None,
        "inspect" => Some(OperationKind::Inspect),
        "locate" => Some(OperationKind::Locate),
        "activate" => Some(OperationKind::Activate),
        "toggle" => Some(OperationKind::Toggle),
        "set_value" => Some(OperationKind::SetValue),
        "select" => Some(OperationKind::Select),
        "scroll" => Some(OperationKind::Scroll),
        "drag" => Some(OperationKind::Drag),
        "annotate" => Some(OperationKind::Annotate),
        value => return Err(format!("unsupported contract operation kind: {value}")),
    };
    let operation = operation_kind
        .filter(|_| !unique_target_ids.is_empty())
        .map(|kind| Operation {
            kind,
            target_ids: unique_target_ids.clone(),
            description: None,
        });
    contract
        .set_operation(operation, now_ms)
        .map_err(|error| error.to_string())?;
    let scope = (!unique_target_ids.is_empty()).then(|| Scope {
        include_target_ids: unique_target_ids.clone(),
        exclude_target_ids: Vec::new(),
        description: None,
    });
    contract
        .set_scope(scope, now_ms)
        .map_err(|error| error.to_string())?;

    let forbidden = (!params.forbidden.trim().is_empty())
        .then(|| {
            TextValue::new(params.forbidden.trim(), Provenance::UserProvided).map(|description| {
                vec![ForbiddenConstraint {
                    constraint_id: "forbidden-1".into(),
                    description,
                    target_ids: Vec::new(),
                }]
            })
        })
        .transpose()
        .map_err(|error| error.to_string())?;
    contract
        .set_forbidden(forbidden, now_ms)
        .map_err(|error| error.to_string())?;

    let completion = match params.completion_kind.trim() {
        "" => Vec::new(),
        "manual_confirmation" if !params.completion_expected.trim().is_empty() => {
            vec![CompletionCriterion::ManualConfirmation {
                description: params.completion_expected.trim().to_owned(),
                provenance: Provenance::UserProvided,
            }]
        }
        "object_exists" => unique_target_ids
            .first()
            .map(|target_id| {
                vec![CompletionCriterion::ObjectExists {
                    target_id: target_id.clone(),
                    provenance: Provenance::UserProvided,
                }]
            })
            .unwrap_or_default(),
        "state_equals" if !params.completion_expected.trim().is_empty() => unique_target_ids
            .first()
            .map(|target_id| {
                vec![CompletionCriterion::StateEquals {
                    target_id: target_id.clone(),
                    expected: params.completion_expected.trim().to_owned(),
                    provenance: Provenance::UserProvided,
                }]
            })
            .unwrap_or_default(),
        "manual_confirmation" | "state_equals" => Vec::new(),
        value => return Err(format!("unsupported completion kind: {value}")),
    };
    contract
        .set_completion_criteria(completion, now_ms)
        .map_err(|error| error.to_string())?;
    contract
        .set_evidence(Some(task_evidence_from_project(project, snapshot)?), now_ms)
        .map_err(|error| error.to_string())?;
    contract.review(now_ms);
    contract.validate().map_err(|error| error.to_string())?;
    Ok(contract)
}

fn preview_project_contract_snapshot(
    project_dir: &Path,
    params: &ContractDraftParams<'_>,
    now_ms: i64,
) -> Result<ProjectContractPreviewView, String> {
    let project = load_project_for_edit(project_dir)?;
    let contract = build_project_contract(&project, params, now_ms)?;
    Ok(ProjectContractPreviewView {
        task_id: contract.contract_id().to_string(),
        status: contract_status_name(contract.status()),
        issues: contract
            .issues_for_approval()
            .iter()
            .map(|issue| format!("{issue:?}"))
            .collect(),
        goal: contract.goal().map(|goal| goal.text.clone()),
        target_ids: contract
            .targets()
            .iter()
            .map(|target| target.target_id.clone())
            .collect(),
        operation: contract
            .operation()
            .map(|operation| operation_kind_name(&operation.kind)),
        evidence_id: contract
            .evidence()
            .map(|evidence| evidence.evidence_id.to_string()),
    })
}

fn approve_project_contract_snapshot(
    project_dir: &Path,
    params: &ContractDraftParams<'_>,
    approved_by: &str,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let project = load_project_for_edit(project_dir)?;
    let mut contract = build_project_contract(&project, params, now_ms)?;
    contract
        .approve(approved_by, now_ms)
        .map_err(|error| error.to_string())?;
    save_built_contract(project_dir, project, params, contract, now_ms)
}

fn save_project_contract_draft_snapshot(
    project_dir: &Path,
    params: &ContractDraftParams<'_>,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let project = load_project_for_edit(project_dir)?;
    let contract = build_project_contract(&project, params, now_ms)?;
    save_built_contract(project_dir, project, params, contract, now_ms)
}

fn save_built_contract(
    project_dir: &Path,
    mut project: LoadedProject,
    params: &ContractDraftParams<'_>,
    contract: TaskContract,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    let evidence_id = contract
        .evidence()
        .ok_or_else(|| "contract has no evidence reference".to_string())?
        .evidence_id
        .clone();
    let task_id = contract.contract_id().clone();
    if project.document.contracts().contains_key(&task_id) {
        project
            .document
            .replace_draft_contract(contract)
            .map_err(|error| error.to_string())?;
    } else {
        project
            .document
            .add_contract(contract)
            .map_err(|error| error.to_string())?;
    }
    let assets = project
        .assets
        .into_iter()
        .map(|(path, bytes)| ProjectAsset { path, bytes })
        .collect();
    ProjectStore::save(project_dir, &mut project.document, assets, now_ms)
        .map_err(|error| format!("contract save failed: {error}"))?;
    replay_project_snapshot(
        project_dir,
        Some(evidence_id.as_str()),
        (!params.version_id.trim().is_empty()).then_some(params.version_id.trim()),
    )
}

fn export_project_bundle_snapshot(
    project_dir: &Path,
    output_dir: &Path,
    requested_evidence_id: Option<&str>,
    requested_task_id: Option<&str>,
    annotated_asset_ref: Option<&str>,
    generated_at_ms: i64,
) -> Result<ProjectExportView, String> {
    let project = load_project_for_edit(project_dir)?;
    let archived = selected_archived_evidence(&project, requested_evidence_id)?;
    let evidence_id = archived.snapshot().evidence_id().clone();
    let task_id = match requested_task_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(task_id) => TaskId::new(task_id).map_err(|error| error.to_string())?,
        None => {
            let mut approved = project.document.contracts().values().filter(|contract| {
                contract.status() == ContractStatus::Approved
                    && contract
                        .evidence()
                        .is_some_and(|evidence| evidence.evidence_id == evidence_id)
            });
            let contract = approved
                .next()
                .ok_or_else(|| format!("evidence has no approved task contract: {evidence_id}"))?;
            if approved.next().is_some() {
                return Err(format!(
                    "evidence has multiple approved task contracts; select one explicitly: {evidence_id}"
                ));
            }
            contract.contract_id().clone()
        }
    };
    let contract = project
        .document
        .contracts()
        .get(&task_id)
        .ok_or_else(|| format!("task is unknown: {task_id}"))?;
    if contract.status() != ContractStatus::Approved {
        return Err(format!("task is not approved: {task_id}"));
    }
    if contract
        .evidence()
        .is_none_or(|evidence| evidence.evidence_id != evidence_id)
    {
        return Err(format!(
            "task contract does not belong to evidence: {task_id}"
        ));
    }
    let annotated_asset_ref = annotated_asset_ref
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            contract
                .targets()
                .first()
                .map(|target| target.crop_ref.clone())
        })
        .ok_or_else(|| {
            "approved contract has no target crop to use as annotated image".to_string()
        })?;
    let receipt = publish_export_bundle(
        &project,
        &ExportRequest {
            evidence_id: evidence_id.clone(),
            task_id: Some(task_id.clone()),
            annotated_asset_ref,
        },
        output_dir,
        generated_at_ms,
    )
    .map_err(|error| format!("project export failed: {error}"))?;
    Ok(ProjectExportView {
        revision: project.revision,
        task_id: task_id.to_string(),
        evidence_id: evidence_id.to_string(),
        output_dir: receipt.output_dir.to_string_lossy().into_owned(),
        manifest_path: receipt.manifest_path.to_string_lossy().into_owned(),
        clipboard_text: receipt.clipboard_text,
    })
}

fn publish_project_context_snapshot(
    project_dir: &Path,
    context_root: &Path,
    requested_evidence_id: Option<&str>,
    requested_task_id: &str,
    annotated_asset_ref: Option<&str>,
) -> Result<ProjectContextPublishView, String> {
    let project = load_project_for_edit(project_dir)?;
    let archived = selected_archived_evidence(&project, requested_evidence_id)?;
    let evidence_id = archived.snapshot().evidence_id().clone();
    let task_id = TaskId::new(requested_task_id.trim()).map_err(|error| error.to_string())?;
    let contract = project
        .document
        .contracts()
        .get(&task_id)
        .ok_or_else(|| format!("task is unknown: {task_id}"))?;
    if contract.status() != ContractStatus::Approved {
        return Err(format!("task is not approved: {task_id}"));
    }
    if contract
        .evidence()
        .is_none_or(|evidence| evidence.evidence_id != evidence_id)
    {
        return Err(format!(
            "task contract does not belong to evidence: {task_id}"
        ));
    }
    let annotated_asset_ref = annotated_asset_ref
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            contract
                .targets()
                .first()
                .map(|target| target.crop_ref.clone())
        })
        .ok_or_else(|| {
            "approved contract has no target crop to use as annotated image".to_string()
        })?;
    let annotated_bytes = project
        .assets
        .get(&annotated_asset_ref)
        .ok_or_else(|| format!("annotated context source is missing: {annotated_asset_ref}"))?;
    if !annotated_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Err(format!(
            "annotated context source must be a PNG asset: {annotated_asset_ref}"
        ));
    }
    let mut assets = BTreeMap::new();
    assets.insert("annotated.png".to_string(), annotated_bytes.clone());
    assets.insert("evidence.png".to_string(), annotated_bytes.clone());
    let mut referenced = BTreeSet::new();
    for target in contract.targets() {
        referenced.insert(target.crop_ref.clone());
        referenced.insert(target.mask_ref.clone());
    }
    if let Some(evidence) = contract.evidence() {
        referenced.insert(evidence.primary_asset_ref.clone());
    }
    for path in referenced {
        let bytes = project
            .assets
            .get(&path)
            .ok_or_else(|| format!("approved task referenced asset is missing: {path}"))?;
        assets.insert(path, bytes.clone());
    }
    let assets: Vec<ContextBundleAsset> = assets
        .into_iter()
        .map(|(path, bytes)| ContextBundleAsset { path, bytes })
        .collect();
    let published = ContextBridge::publish(context_root, contract, assets)
        .map_err(|error| format!("context publish failed: {error}"))?;
    let index_path = context_root
        .join(CONTEXT_ROOT_NAME)
        .join(TASKS_DIRECTORY)
        .join("index.json");
    Ok(ProjectContextPublishView {
        task_id: published.task_id.to_string(),
        evidence_id: evidence_id.to_string(),
        context_root: context_root.to_string_lossy().into_owned(),
        bundle_dir: published.bundle_dir.to_string_lossy().into_owned(),
        task_json_path: published.task_json_path.to_string_lossy().into_owned(),
        task_markdown_path: published.task_markdown_path.to_string_lossy().into_owned(),
        manifest_path: published.manifest_path.to_string_lossy().into_owned(),
        index_path: index_path.to_string_lossy().into_owned(),
        clipboard_reference: published.clipboard_reference,
    })
}

fn search_context_directory_snapshot(
    context_root: &Path,
    query: &str,
) -> Result<ContextSearchView, String> {
    const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
    let index_path = context_root
        .join(CONTEXT_ROOT_NAME)
        .join(TASKS_DIRECTORY)
        .join("index.json");
    let metadata = std::fs::metadata(&index_path)
        .map_err(|error| format!("context index is unavailable: {error}"))?;
    if metadata.len() > MAX_INDEX_BYTES {
        return Err("context index exceeds 4 MiB limit".into());
    }
    let bytes = std::fs::read(&index_path)
        .map_err(|error| format!("context index read failed: {error}"))?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err("context index exceeds 4 MiB limit".into());
    }
    let index: supernova_context_bridge::TaskIndex = serde_json::from_slice(&bytes)
        .map_err(|error| format!("context index is invalid: {error}"))?;
    let needle = query.trim().to_lowercase();
    let entries = index
        .tasks
        .iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.task_id.as_str().to_lowercase().contains(&needle)
                || entry.title.to_lowercase().contains(&needle)
        })
        .take(200)
        .map(|entry| ContextSearchEntryView {
            task_id: entry.task_id.to_string(),
            title: entry.title.clone(),
            status: contract_status_name(entry.status).to_owned(),
            bundle_path: entry.bundle_path.clone(),
            updated_at_ms: entry.updated_at_ms,
            bundle_exists: context_root.join(&entry.bundle_path).is_dir(),
        })
        .collect();
    Ok(ContextSearchView {
        context_root: context_root.to_string_lossy().into_owned(),
        index_path: index_path.to_string_lossy().into_owned(),
        query: query.trim().to_owned(),
        total_indexed: index.tasks.len(),
        entries,
    })
}

fn verify_context_task_snapshot(
    context_root: &Path,
    requested_task_id: &str,
) -> Result<ContextBundleVerificationView, String> {
    const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
    let task_id = TaskId::new(requested_task_id.trim()).map_err(|error| error.to_string())?;
    let bundle_dir = context_root
        .join(CONTEXT_ROOT_NAME)
        .join(TASKS_DIRECTORY)
        .join(task_id.as_str());
    let manifest_path = bundle_dir.join("manifest.json");
    let metadata = std::fs::metadata(&manifest_path)
        .map_err(|error| format!("context bundle manifest is unavailable: {error}"))?;
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err("context bundle manifest exceeds 4 MiB limit".into());
    }
    let manifest: supernova_context_bridge::BundleManifest = serde_json::from_slice(
        &std::fs::read(&manifest_path)
            .map_err(|error| format!("context bundle manifest read failed: {error}"))?,
    )
    .map_err(|error| format!("context bundle manifest is invalid: {error}"))?;
    if manifest.task_id != task_id {
        return Err(format!(
            "context bundle task mismatch: expected {task_id}, got {}",
            manifest.task_id
        ));
    }
    let listed: BTreeSet<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    for required in ["task.json", "task.md", "annotated.png", "evidence.png"] {
        if !listed.contains(required) {
            return Err(format!("context bundle manifest is missing {required}"));
        }
    }
    for file in &manifest.files {
        let path = bundle_dir.join(&file.path);
        let mut input = File::open(&path)
            .map_err(|error| format!("context bundle asset is missing: {} ({error})", file.path))?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let read = input.read(&mut buffer).map_err(|error| {
                format!("context bundle asset read failed: {} ({error})", file.path)
            })?;
            if read == 0 {
                break;
            }
            size = size
                .checked_add(read as u64)
                .ok_or_else(|| "context bundle asset size overflow".to_string())?;
            digest.update(&buffer[..read]);
        }
        if size != file.bytes {
            return Err(format!(
                "context bundle asset size mismatch: {} expected {}, got {size}",
                file.path, file.bytes
            ));
        }
        let actual = hex::encode(digest.finalize());
        if actual != file.sha256 {
            return Err(format!(
                "context bundle asset hash mismatch: {} expected {}, got {actual}",
                file.path, file.sha256
            ));
        }
    }
    Ok(ContextBundleVerificationView {
        task_id: task_id.to_string(),
        bundle_dir: bundle_dir.to_string_lossy().into_owned(),
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        files: manifest.files.len(),
    })
}

fn verify_context_index_snapshot(
    context_root: &Path,
) -> Result<ContextIndexVerificationView, String> {
    const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
    let index_path = context_root
        .join(CONTEXT_ROOT_NAME)
        .join(TASKS_DIRECTORY)
        .join("index.json");
    let metadata = std::fs::metadata(&index_path)
        .map_err(|error| format!("context index is unavailable: {error}"))?;
    if metadata.len() > MAX_INDEX_BYTES {
        return Err("context index exceeds 4 MiB limit".into());
    }
    let bytes = std::fs::read(&index_path)
        .map_err(|error| format!("context index read failed: {error}"))?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err("context index exceeds 4 MiB limit".into());
    }
    let index: supernova_context_bridge::TaskIndex = serde_json::from_slice(&bytes)
        .map_err(|error| format!("context index is invalid: {error}"))?;
    let mut verified = 0usize;
    let mut failures = Vec::new();
    for entry in &index.tasks {
        match verify_context_task_snapshot(context_root, entry.task_id.as_str()) {
            Ok(_) => verified += 1,
            Err(error) => failures.push(ContextVerificationFailure {
                task_id: entry.task_id.to_string(),
                error,
            }),
        }
    }
    Ok(ContextIndexVerificationView {
        context_root: context_root.to_string_lossy().into_owned(),
        index_path: index_path.to_string_lossy().into_owned(),
        indexed: index.tasks.len(),
        verified,
        failures,
    })
}

fn project_dir_from_input(project_dir: &str) -> Result<&Path, String> {
    let project_dir = project_dir.trim();
    if project_dir.is_empty() {
        return Err("project directory must not be empty".into());
    }
    Ok(Path::new(project_dir))
}

fn output_dir_from_input(output_dir: &str) -> Result<&Path, String> {
    let output_dir = output_dir.trim();
    if output_dir.is_empty() {
        return Err("export output directory must not be empty".into());
    }
    Ok(Path::new(output_dir))
}

fn current_unix_ms() -> Result<i64, String> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    i64::try_from(now_ms).map_err(|_| "system time is out of range".to_string())
}

fn save_project_input(
    state: &ShellState,
    project_dir: &str,
    now_ms: i64,
) -> Result<SaveProjectView, String> {
    save_project_snapshot(state, project_dir_from_input(project_dir)?, now_ms)
}

fn open_project_input(project_dir: &str) -> Result<ProjectReplayView, String> {
    open_project_snapshot(project_dir_from_input(project_dir)?)
}

fn replay_project_input(
    project_dir: &str,
    evidence_id: &str,
    version_id: &str,
) -> Result<ProjectReplayView, String> {
    replay_project_snapshot(
        project_dir_from_input(project_dir)?,
        Some(evidence_id.trim()),
        (!version_id.trim().is_empty()).then_some(version_id.trim()),
    )
}

#[tauri::command]
fn save_project(
    state: State<'_, ShellState>,
    project_dir: String,
) -> Result<SaveProjectView, String> {
    save_project_input(&state, &project_dir, current_unix_ms()?)
}

#[tauri::command]
fn open_project(project_dir: String) -> Result<ProjectReplayView, String> {
    open_project_input(&project_dir)
}

#[tauri::command]
fn load_project_into_editor(
    state: State<'_, ShellState>,
    project_dir: String,
    evidence_id: String,
    version_id: String,
) -> Result<ObservedStructureView, String> {
    load_project_into_editor_snapshot(
        &state,
        project_dir_from_input(&project_dir)?,
        (!evidence_id.trim().is_empty()).then_some(evidence_id.as_str()),
        (!version_id.trim().is_empty()).then_some(version_id.as_str()),
    )
}

#[tauri::command]
fn create_project_child_version(
    state: State<'_, ShellState>,
    project_dir: String,
    evidence_id: String,
    version_id: String,
    feedback_summary: String,
    feedback_details: String,
) -> Result<ProjectReplayView, String> {
    create_project_child_version_snapshot(
        &state,
        project_dir_from_input(&project_dir)?,
        (!evidence_id.trim().is_empty()).then_some(evidence_id.as_str()),
        (!version_id.trim().is_empty()).then_some(version_id.as_str()),
        &feedback_summary,
        &feedback_details,
        current_unix_ms()?,
    )
}

#[tauri::command]
fn replay_project_version(
    project_dir: String,
    evidence_id: String,
    version_id: String,
) -> Result<ProjectReplayView, String> {
    replay_project_input(&project_dir, &evidence_id, &version_id)
}

#[tauri::command]
fn compare_project_versions(
    project_dir: String,
    evidence_id: String,
    left_version_id: String,
    right_version_id: String,
) -> Result<VersionComparison, String> {
    compare_project_versions_snapshot(
        project_dir_from_input(&project_dir)?,
        Some(evidence_id.as_str()),
        left_version_id.trim(),
        right_version_id.trim(),
    )
}

#[tauri::command]
fn set_current_project_version(
    project_dir: String,
    evidence_id: String,
    version_id: String,
) -> Result<ProjectReplayView, String> {
    set_current_project_version_snapshot(
        project_dir_from_input(&project_dir)?,
        Some(evidence_id.as_str()),
        &version_id,
        current_unix_ms()?,
    )
}

#[tauri::command]
fn restore_project_revision(
    project_dir: String,
    revision: u64,
) -> Result<ProjectReplayView, String> {
    restore_project_revision_snapshot(
        project_dir_from_input(&project_dir)?,
        revision,
        current_unix_ms()?,
    )
}

#[tauri::command]
fn set_project_version_status(
    project_dir: String,
    evidence_id: String,
    version_id: String,
    status: String,
) -> Result<ProjectReplayView, String> {
    set_project_version_status_snapshot(
        project_dir_from_input(&project_dir)?,
        Some(evidence_id.as_str()),
        &version_id,
        &status,
        current_unix_ms()?,
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn preview_project_contract(
    project_dir: String,
    task_id: String,
    evidence_id: String,
    version_id: String,
    goal: String,
    target_ids: Vec<String>,
    operation_kind: String,
    forbidden: String,
    completion_kind: String,
    completion_expected: String,
) -> Result<ProjectContractPreviewView, String> {
    preview_project_contract_snapshot(
        project_dir_from_input(&project_dir)?,
        &ContractDraftParams {
            task_id: &task_id,
            evidence_id: &evidence_id,
            version_id: &version_id,
            goal: &goal,
            target_ids: &target_ids,
            operation_kind: &operation_kind,
            forbidden: &forbidden,
            completion_kind: &completion_kind,
            completion_expected: &completion_expected,
        },
        current_unix_ms()?,
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn save_project_contract_draft(
    project_dir: String,
    task_id: String,
    evidence_id: String,
    version_id: String,
    goal: String,
    target_ids: Vec<String>,
    operation_kind: String,
    forbidden: String,
    completion_kind: String,
    completion_expected: String,
) -> Result<ProjectReplayView, String> {
    save_project_contract_draft_snapshot(
        project_dir_from_input(&project_dir)?,
        &ContractDraftParams {
            task_id: &task_id,
            evidence_id: &evidence_id,
            version_id: &version_id,
            goal: &goal,
            target_ids: &target_ids,
            operation_kind: &operation_kind,
            forbidden: &forbidden,
            completion_kind: &completion_kind,
            completion_expected: &completion_expected,
        },
        current_unix_ms()?,
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn approve_project_contract(
    project_dir: String,
    task_id: String,
    evidence_id: String,
    version_id: String,
    goal: String,
    target_ids: Vec<String>,
    operation_kind: String,
    forbidden: String,
    completion_kind: String,
    completion_expected: String,
    approved_by: String,
) -> Result<ProjectReplayView, String> {
    approve_project_contract_snapshot(
        project_dir_from_input(&project_dir)?,
        &ContractDraftParams {
            task_id: &task_id,
            evidence_id: &evidence_id,
            version_id: &version_id,
            goal: &goal,
            target_ids: &target_ids,
            operation_kind: &operation_kind,
            forbidden: &forbidden,
            completion_kind: &completion_kind,
            completion_expected: &completion_expected,
        },
        if approved_by.trim().is_empty() {
            "local_user"
        } else {
            approved_by.trim()
        },
        current_unix_ms()?,
    )
}

#[tauri::command]
fn export_project_bundle(
    project_dir: String,
    output_dir: String,
    evidence_id: String,
    task_id: String,
    annotated_asset_ref: String,
) -> Result<ProjectExportView, String> {
    export_project_bundle_snapshot(
        project_dir_from_input(&project_dir)?,
        output_dir_from_input(&output_dir)?,
        Some(evidence_id.as_str()),
        Some(task_id.as_str()),
        Some(annotated_asset_ref.as_str()),
        current_unix_ms()?,
    )
}

#[tauri::command]
fn publish_project_context(
    project_dir: String,
    context_root: String,
    evidence_id: String,
    task_id: String,
    annotated_asset_ref: String,
) -> Result<ProjectContextPublishView, String> {
    let context_root = context_root.trim();
    if context_root.is_empty() {
        return Err("context directory must not be empty".into());
    }
    publish_project_context_snapshot(
        project_dir_from_input(&project_dir)?,
        Path::new(context_root),
        Some(evidence_id.as_str()),
        &task_id,
        (!annotated_asset_ref.trim().is_empty()).then_some(annotated_asset_ref.as_str()),
    )
}

#[tauri::command]
fn search_context_directory(
    context_root: String,
    query: String,
) -> Result<ContextSearchView, String> {
    let context_root = context_root.trim();
    if context_root.is_empty() {
        return Err("context directory must not be empty".into());
    }
    search_context_directory_snapshot(Path::new(context_root), &query)
}

#[tauri::command]
fn verify_context_task(
    context_root: String,
    task_id: String,
) -> Result<ContextBundleVerificationView, String> {
    let context_root = context_root.trim();
    if context_root.is_empty() {
        return Err("context directory must not be empty".into());
    }
    verify_context_task_snapshot(Path::new(context_root), &task_id)
}

#[tauri::command]
fn verify_context_index(context_root: String) -> Result<ContextIndexVerificationView, String> {
    let context_root = context_root.trim();
    if context_root.is_empty() {
        return Err("context directory must not be empty".into());
    }
    verify_context_index_snapshot(Path::new(context_root))
}

#[tauri::command]
fn verify_project_export(output_dir: String) -> Result<ProjectExportVerificationView, String> {
    verify_project_export_snapshot(output_dir_from_input(&output_dir)?)
}

#[tauri::command]
fn verify_project_history(project_dir: String) -> Result<ProjectHistoryVerificationView, String> {
    verify_project_history_snapshot(project_dir_from_input(&project_dir)?)
}

#[tauri::command]
fn import_project_bundle(
    bundle_dir: String,
    project_dir: String,
) -> Result<ProjectReplayView, String> {
    import_project_bundle_snapshot(
        project_dir_from_input(&bundle_dir)?,
        project_dir_from_input(&project_dir)?,
        current_unix_ms()?,
    )
}

#[tauri::command]
fn generate_project_candidates(
    project_dir: String,
    evidence_id: String,
    version_id: String,
) -> Result<ProjectReplayView, String> {
    generate_project_candidates_snapshot(
        project_dir_from_input(&project_dir)?,
        (!evidence_id.trim().is_empty()).then_some(evidence_id.as_str()),
        (!version_id.trim().is_empty()).then_some(version_id.as_str()),
        current_unix_ms()?,
    )
}

#[tauri::command]
fn generate_model_candidates(
    state: State<'_, ShellState>,
    project_dir: String,
    evidence_id: String,
    version_id: String,
) -> Result<ProjectReplayView, String> {
    let helper_path = vision_ocr_helper_path()?;
    generate_model_candidates_snapshot(
        project_dir_from_input(&project_dir)?,
        (!evidence_id.trim().is_empty()).then_some(evidence_id.as_str()),
        (!version_id.trim().is_empty()).then_some(version_id.as_str()),
        &helper_path,
        Some(&state.vision_worker),
        current_unix_ms()?,
    )
}

#[tauri::command]
fn import_candidate_proposals(
    project_dir: String,
    proposals_path: String,
    evidence_id: String,
    version_id: String,
) -> Result<ProjectReplayView, String> {
    let proposals_path = proposals_path.trim();
    if proposals_path.is_empty() {
        return Err("candidate proposal file path must not be empty".into());
    }
    import_project_candidate_proposals_snapshot(
        project_dir_from_input(&project_dir)?,
        Path::new(proposals_path),
        (!evidence_id.trim().is_empty()).then_some(evidence_id.as_str()),
        (!version_id.trim().is_empty()).then_some(version_id.as_str()),
        current_unix_ms()?,
    )
}

#[tauri::command]
fn review_project_candidate(
    project_dir: String,
    layer_id: String,
    target_id: String,
    decision: String,
) -> Result<ProjectReplayView, String> {
    review_project_candidate_snapshot(
        project_dir_from_input(&project_dir)?,
        &layer_id,
        &target_id,
        &decision,
        current_unix_ms()?,
    )
}

fn verify_project_export_snapshot(
    output_dir: &Path,
) -> Result<ProjectExportVerificationView, String> {
    let manifest = verify_bundle(output_dir)
        .map_err(|error| format!("project export verification failed: {error}"))?;
    let task_id = manifest
        .task_id
        .ok_or_else(|| "verified bundle has no resolved task id".to_string())?;
    Ok(ProjectExportVerificationView {
        manifest_path: output_dir
            .join("manifest.json")
            .to_string_lossy()
            .into_owned(),
        task_id: task_id.to_string(),
        evidence_id: manifest.evidence_id.to_string(),
        generated_at_ms: manifest.generated_at_ms,
        files: manifest.files.len(),
    })
}

fn verify_project_history_snapshot(
    project_dir: &Path,
) -> Result<ProjectHistoryVerificationView, String> {
    let revisions = ProjectStore::verify_all_revisions(project_dir)
        .map_err(|error| format!("project history verification failed: {error}"))?;
    let latest_revision = revisions
        .last()
        .copied()
        .ok_or_else(|| "project has no revisions".to_string())?;
    Ok(ProjectHistoryVerificationView {
        revisions,
        latest_revision,
    })
}

fn import_project_bundle_snapshot(
    bundle_dir: &Path,
    project_dir: &Path,
    now_ms: i64,
) -> Result<ProjectReplayView, String> {
    import_bundle(bundle_dir, project_dir, now_ms)
        .map_err(|error| format!("project bundle import failed: {error}"))?;
    open_project_snapshot(project_dir)
}

fn clipboard_text_payload(text: &str) -> Result<&str, String> {
    if text.trim().is_empty() {
        return Err("clipboard text must not be empty".into());
    }
    Ok(text)
}

#[tauri::command]
fn copy_export_markdown(app: AppHandle, text: String) -> Result<String, String> {
    let text = clipboard_text_payload(&text)?;
    app.clipboard()
        .write_text(text.to_owned())
        .map_err(|error| format!("clipboard write failed: {error}"))?;
    Ok(format!(
        "Copied {} character(s) to the system clipboard.",
        text.chars().count()
    ))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ObservedStructureView {
    evidence_id: String,
    primary_frame_id: String,
    engine_version: String,
    nodes: Vec<ObservedNodeView>,
    derived_nodes: Vec<DerivedTargetView>,
    unknowns: Vec<UnknownRegionView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DerivedTargetView {
    target_id: String,
    parent_id: Option<String>,
    role: Option<String>,
    label: Option<String>,
    state: Option<String>,
    z_index: Option<i64>,
    notes: Vec<String>,
    excluded: bool,
    provenance: &'static str,
    bbox: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ObservedNodeView {
    target_id: String,
    parent_id: Option<String>,
    role: String,
    label: Option<String>,
    state: Option<String>,
    bbox: [f64; 4],
    z_index: Option<i64>,
    notes: Vec<String>,
    excluded: bool,
    visibility: &'static str,
    visible_ratio: f64,
    occluded_by: Vec<String>,
    provenance: &'static str,
    confidence: f64,
    crop_ref: String,
    mask_ref: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UnknownRegionView {
    unknown_id: String,
    bbox: [f64; 4],
    reason: &'static str,
    related_target_ids: Vec<String>,
    provenance: &'static str,
    mask_ref: String,
}

impl From<&ObservedStructure> for ObservedStructureView {
    fn from(structure: &ObservedStructure) -> Self {
        Self {
            evidence_id: structure.evidence_id.to_string(),
            primary_frame_id: structure.primary_frame_id.to_string(),
            engine_version: structure.engine_version.clone(),
            nodes: structure
                .nodes
                .values()
                .map(|node| ObservedNodeView {
                    target_id: node.target_id.clone(),
                    parent_id: node.parent_id.clone(),
                    role: node.role.clone(),
                    label: node.label.clone(),
                    state: node.state.clone(),
                    bbox: [
                        node.bbox.x_min,
                        node.bbox.y_min,
                        node.bbox.x_max,
                        node.bbox.y_max,
                    ],
                    z_index: (node.z_index >= 0).then_some(node.z_index),
                    notes: Vec::new(),
                    excluded: matches!(
                        node.visibility,
                        Visibility::FullyOccluded | Visibility::Unknown
                    ),
                    visibility: visibility_name(node.visibility),
                    visible_ratio: node.visible_ratio,
                    occluded_by: node.occluded_by.clone(),
                    provenance: provenance_name(node.provenance),
                    confidence: node.confidence,
                    crop_ref: node.crop_ref.clone(),
                    mask_ref: node.mask_ref.clone(),
                })
                .collect(),
            derived_nodes: Vec::new(),
            unknowns: structure
                .unknowns
                .values()
                .map(|unknown| UnknownRegionView {
                    unknown_id: unknown.unknown_id.clone(),
                    bbox: [
                        unknown.bbox.x_min,
                        unknown.bbox.y_min,
                        unknown.bbox.x_max,
                        unknown.bbox.y_max,
                    ],
                    reason: unknown_reason_name(unknown.reason),
                    related_target_ids: unknown.related_target_ids.clone(),
                    provenance: provenance_name(unknown.provenance),
                    mask_ref: unknown.mask_ref.clone(),
                })
                .collect(),
        }
    }
}

fn visibility_name(value: Visibility) -> &'static str {
    match value {
        Visibility::Visible => "visible",
        Visibility::PartiallyOccluded => "partially_occluded",
        Visibility::FullyOccluded => "fully_occluded",
        Visibility::Unknown => "unknown",
    }
}

fn provenance_name(value: Provenance) -> &'static str {
    match value {
        Provenance::Observed => "observed",
        Provenance::UserProvided => "user_provided",
        Provenance::Inferred => "inferred",
        Provenance::Generated => "generated",
        Provenance::Unknown => "unknown",
    }
}

fn unknown_reason_name(value: UnknownReason) -> &'static str {
    match value {
        UnknownReason::Inaccessible => "inaccessible",
        UnknownReason::Occluded => "occluded",
        UnknownReason::NoSemanticSignal => "no_semantic_signal",
        UnknownReason::EngineLimited => "engine_limited",
    }
}

#[tauri::command]
fn get_latest_structure(state: State<'_, ShellState>) -> Result<ObservedStructureView, String> {
    let frozen = state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())?;
    let Some(frozen) = frozen.as_ref() else {
        return Err("no frozen evidence; click Freeze first".into());
    };
    let structure = &frozen.artifacts.structure;
    let corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?;
    let effective = effective_tree(structure, &corrections)?;
    Ok(structure_view(structure, &effective))
}

fn effective_tree(
    structure: &ObservedStructure,
    records: &[CorrectionRecord],
) -> Result<StructureTree, String> {
    let base = structure
        .to_structure_tree()
        .map_err(|error| error.to_string())?;
    if records.is_empty() {
        return Ok(base);
    }
    let version = VersionId::new("shell-live").map_err(|error| error.to_string())?;
    let patch = PatchId::new("shell-live").map_err(|error| error.to_string())?;
    let layer = CorrectionLayer::new(
        patch,
        version.clone(),
        records.to_vec(),
        CorrectionSource::User,
        0,
        None,
    )
    .map_err(|error| error.to_string())?;
    let result = inherit_corrections(
        &layer,
        version,
        PatchId::new("shell-effective").map_err(|error| error.to_string())?,
        0,
        &base,
    )
    .map_err(|error| error.to_string())?;
    if let Some(conflict) = result.conflicts.first() {
        return Err(format!("correction conflict: {:?}", conflict.reason));
    }
    Ok(result.effective_tree)
}

fn structure_view(
    structure: &ObservedStructure,
    effective: &StructureTree,
) -> ObservedStructureView {
    let mut view = ObservedStructureView::from(structure);
    view.nodes
        .retain(|node| effective.targets.contains_key(&node.target_id));
    for node in &mut view.nodes {
        if let Some(target) = effective.targets.get(&node.target_id) {
            if let Some(bbox) = target.bbox.and_then(normalized_bbox_from_fixed) {
                node.bbox = bbox;
            }
            node.label.clone_from(&target.label);
            if let Some(role) = &target.role {
                node.role.clone_from(role);
            }
            node.state.clone_from(&target.state);
            node.parent_id.clone_from(&target.parent_id);
            node.z_index = target.z_index;
            node.notes.clone_from(&target.notes);
            node.excluded = target.excluded;
            node.provenance = provenance_name(target.provenance);
        }
    }
    view.derived_nodes = effective
        .targets
        .values()
        .filter(|target| !structure.nodes.contains_key(&target.target_id))
        .map(|target| DerivedTargetView {
            target_id: target.target_id.clone(),
            parent_id: target.parent_id.clone(),
            role: target.role.clone(),
            label: target.label.clone(),
            state: target.state.clone(),
            z_index: target.z_index,
            notes: target.notes.clone(),
            excluded: target.excluded,
            provenance: provenance_name(target.provenance),
            bbox: target.bbox.and_then(normalized_bbox_from_fixed),
        })
        .collect();
    view
}

fn apply_node_correction(
    state: &ShellState,
    target_id: &str,
    operation_prefix: &str,
    build: impl FnOnce(&TargetView) -> CorrectionOperation,
) -> Result<ObservedStructureView, String> {
    let structure = {
        let frozen = state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?;
        frozen
            .as_ref()
            .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?
            .artifacts
            .structure
            .clone()
    };
    let mut corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?;
    let current = effective_tree(&structure, &corrections)?;
    let target = current
        .targets
        .get(target_id)
        .ok_or_else(|| "target is not in the latest frozen structure".to_string())?;
    let mut candidate = corrections.clone();
    candidate.push(CorrectionRecord {
        operation_id: format!("{}-{}", operation_prefix, candidate.len() + 1),
        operation: build(target),
    });
    let effective = effective_tree(&structure, &candidate)?;
    *corrections = candidate;
    state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?
        .clear();
    Ok(structure_view(&structure, &effective))
}

fn apply_direct_correction(
    state: &ShellState,
    operation_prefix: &str,
    operation: CorrectionOperation,
) -> Result<ObservedStructureView, String> {
    let structure = {
        let frozen = state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?;
        frozen
            .as_ref()
            .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?
            .artifacts
            .structure
            .clone()
    };
    let mut corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?;
    let mut candidate = corrections.clone();
    candidate.push(CorrectionRecord {
        operation_id: format!("{}-{}", operation_prefix, candidate.len() + 1),
        operation,
    });
    let effective = effective_tree(&structure, &candidate)?;
    *corrections = candidate;
    state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?
        .clear();
    Ok(structure_view(&structure, &effective))
}

#[tauri::command]
fn merge_structure_nodes(
    state: State<'_, ShellState>,
    target_ids: Vec<String>,
    resulting_id: String,
    resulting_label: Option<String>,
) -> Result<ObservedStructureView, String> {
    apply_direct_correction(
        &state,
        "merge",
        CorrectionOperation::Merge {
            target_ids,
            resulting_id,
            resulting_label,
        },
    )
}

#[tauri::command]
fn split_structure_node(
    state: State<'_, ShellState>,
    target_id: String,
    resulting_ids: Vec<String>,
) -> Result<ObservedStructureView, String> {
    apply_direct_correction(
        &state,
        "split",
        CorrectionOperation::Split {
            target_id,
            resulting_ids,
        },
    )
}

#[tauri::command]
fn rename_structure_node(
    state: State<'_, ShellState>,
    target_id: String,
    after_label: String,
) -> Result<ObservedStructureView, String> {
    if after_label.trim().is_empty() {
        return Err("renamed label must not be empty".into());
    }
    apply_node_correction(&state, &target_id, "rename", |target| {
        CorrectionOperation::Rename {
            target_id: target_id.clone(),
            before_label: target.label.clone(),
            after_label,
        }
    })
}

#[tauri::command]
fn set_structure_role(
    state: State<'_, ShellState>,
    target_id: String,
    after_role: String,
) -> Result<ObservedStructureView, String> {
    if after_role.trim().is_empty() {
        return Err("role must not be empty".into());
    }
    apply_node_correction(&state, &target_id, "role", |target| {
        CorrectionOperation::SetRole {
            target_id: target_id.clone(),
            before_role: target.role.clone(),
            after_role,
        }
    })
}

#[tauri::command]
fn set_structure_state(
    state: State<'_, ShellState>,
    target_id: String,
    after_state: Option<String>,
) -> Result<ObservedStructureView, String> {
    apply_node_correction(&state, &target_id, "state", |target| {
        CorrectionOperation::SetState {
            target_id: target_id.clone(),
            before_state: target.state.clone(),
            after_state,
        }
    })
}

#[tauri::command]
fn reparent_structure_node(
    state: State<'_, ShellState>,
    target_id: String,
    after_parent_id: Option<String>,
) -> Result<ObservedStructureView, String> {
    apply_node_correction(&state, &target_id, "parent", |target| {
        CorrectionOperation::Reparent {
            target_id: target_id.clone(),
            before_parent_id: target.parent_id.clone(),
            after_parent_id,
        }
    })
}

#[tauri::command]
fn reorder_structure_z(
    state: State<'_, ShellState>,
    target_id: String,
    after_z_index: i64,
) -> Result<ObservedStructureView, String> {
    apply_node_correction(&state, &target_id, "z-order", |target| {
        CorrectionOperation::ReorderZ {
            target_id: target_id.clone(),
            before_z_index: target.z_index,
            after_z_index,
        }
    })
}

#[tauri::command]
fn set_structure_node_geometry(
    state: State<'_, ShellState>,
    target_id: String,
    x_min: f64,
    y_min: f64,
    x_max: f64,
    y_max: f64,
) -> Result<ObservedStructureView, String> {
    let after_bbox = normalized_bbox_to_fixed([x_min, y_min, x_max, y_max]).ok_or_else(|| {
        "geometry bounds must satisfy 0 <= x_min < x_max <= 1 and 0 <= y_min < y_max <= 1"
            .to_string()
    })?;
    apply_node_correction(&state, &target_id, "geometry", |target| {
        CorrectionOperation::SetGeometry {
            target_id: target_id.clone(),
            before_bbox: target.bbox,
            after_bbox,
        }
    })
}

#[tauri::command]
fn add_structure_note(
    state: State<'_, ShellState>,
    target_id: String,
    note: String,
) -> Result<ObservedStructureView, String> {
    if note.trim().is_empty() {
        return Err("note must not be empty".into());
    }
    apply_node_correction(&state, &target_id, "note", |_| {
        CorrectionOperation::AddNote {
            target_id: target_id.clone(),
            note,
        }
    })
}

#[tauri::command]
fn set_structure_excluded(
    state: State<'_, ShellState>,
    target_id: String,
    excluded: bool,
) -> Result<ObservedStructureView, String> {
    apply_node_correction(&state, &target_id, "exclude", |_| {
        CorrectionOperation::Exclude {
            target_id: target_id.clone(),
            excluded,
        }
    })
}

fn undo_last_correction_view(
    structure: &ObservedStructure,
    corrections: &mut Vec<CorrectionRecord>,
    redo: &mut Vec<CorrectionRecord>,
) -> Result<ObservedStructureView, String> {
    let Some(record) = corrections.pop() else {
        return Err("there is no correction to undo".into());
    };
    redo.push(record);
    let effective = effective_tree(structure, corrections)?;
    Ok(structure_view(structure, &effective))
}

fn redo_last_correction_view(
    structure: &ObservedStructure,
    corrections: &mut Vec<CorrectionRecord>,
    redo: &mut Vec<CorrectionRecord>,
) -> Result<ObservedStructureView, String> {
    let Some(record) = redo.pop() else {
        return Err("there is no correction to redo".into());
    };
    let mut candidate = corrections.clone();
    candidate.push(record);
    let effective = effective_tree(structure, &candidate)?;
    *corrections = candidate;
    Ok(structure_view(structure, &effective))
}

#[tauri::command]
fn undo_last_correction(state: State<'_, ShellState>) -> Result<ObservedStructureView, String> {
    let structure = {
        let frozen = state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?;
        frozen
            .as_ref()
            .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?
            .artifacts
            .structure
            .clone()
    };
    let mut corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?;
    let mut redo = state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?;
    undo_last_correction_view(&structure, &mut corrections, &mut redo)
}

#[tauri::command]
fn redo_last_correction(state: State<'_, ShellState>) -> Result<ObservedStructureView, String> {
    let structure = {
        let frozen = state
            .frozen
            .lock()
            .map_err(|_| "frozen evidence lock poisoned".to_string())?;
        frozen
            .as_ref()
            .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?
            .artifacts
            .structure
            .clone()
    };
    let mut corrections = state
        .corrections
        .lock()
        .map_err(|_| "correction lock poisoned".to_string())?;
    let mut redo = state
        .redo_corrections
        .lock()
        .map_err(|_| "redo lock poisoned".to_string())?;
    redo_last_correction_view(&structure, &mut corrections, &mut redo)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct MaskRefinementView {
    source_ref: String,
    width: u32,
    height: u32,
    changed_pixels: usize,
    provenance: &'static str,
}

impl From<&RefinedMask> for MaskRefinementView {
    fn from(mask: &RefinedMask) -> Self {
        let (width, height) = mask.dimensions();
        Self {
            source_ref: mask.source_ref().to_owned(),
            width,
            height,
            changed_pixels: mask.changed_pixels(),
            provenance: "user_provided",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PrimaryFramePreviewView {
    evidence_id: String,
    frame_id: String,
    width: u32,
    height: u32,
    png_base64: String,
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "primary frame dimensions overflow".to_string())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("primary frame RGBA payload does not match dimensions".into());
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("primary frame PNG header failed: {error}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| format!("primary frame PNG encoding failed: {error}"))?;
    }
    Ok(output)
}

fn primary_frame_preview_snapshot(state: &ShellState) -> Result<PrimaryFramePreviewView, String> {
    let frozen = state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())?;
    let frozen = frozen
        .as_ref()
        .ok_or_else(|| "no frozen evidence; click Freeze first".to_string())?;
    let evidence = &frozen.capture.evidence;
    let primary = evidence
        .frames()
        .iter()
        .find(|frame| &frame.frame_id == evidence.primary_frame_id())
        .ok_or_else(|| "frozen primary frame metadata is missing".to_string())?;
    let captured = frozen
        .capture
        .frames
        .iter()
        .find(|frame| {
            frame.captured_at_ms() == primary.captured_at_ms as u64
                && frame.content_hash() == primary.frame_hash
        })
        .ok_or_else(|| "primary frozen frame pixels are unavailable".to_string())?;
    if captured.width() != primary.width || captured.height() != primary.height {
        return Err("primary frozen frame dimensions do not match evidence".into());
    }
    let png = encode_rgba_png(primary.width, primary.height, captured.rgba())?;
    Ok(PrimaryFramePreviewView {
        evidence_id: evidence.evidence_id().to_string(),
        frame_id: primary.frame_id.to_string(),
        width: primary.width,
        height: primary.height,
        png_base64: BASE64_STANDARD.encode(png),
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MaskPreviewView {
    source_ref: String,
    width: u32,
    height: u32,
    changed_pixels: usize,
    png_base64: String,
}

fn original_mask(state: &ShellState, mask_ref: &str) -> Result<RefinedMask, String> {
    if !is_mask_asset_ref(mask_ref) {
        return Err("only derived mask assets can be refined".into());
    }
    let frozen = state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())?;
    let Some(frozen) = frozen.as_ref() else {
        return Err("no frozen evidence; click Freeze first".into());
    };
    let bytes = frozen
        .artifacts
        .assets
        .get(mask_ref)
        .ok_or_else(|| "mask asset is not in the latest frozen evidence".to_string())?;
    RefinedMask::from_grayscale_png(mask_ref, bytes).map_err(|error| error.to_string())
}

fn current_mask(state: &ShellState, mask_ref: &str) -> Result<RefinedMask, String> {
    if let Some(mask) = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?
        .get(mask_ref)
        .cloned()
    {
        return Ok(mask);
    }
    original_mask(state, mask_ref)
}

fn paint_refined_mask(
    mask: &mut RefinedMask,
    x: u32,
    y: u32,
    radius: u32,
    alpha: u8,
) -> Result<(), String> {
    let (width, height) = mask.dimensions();
    if x >= width || y >= height {
        return Err("mask coordinates or rectangle are outside the mask".into());
    }
    if radius == 0 {
        return mask
            .set_alpha(x, y, alpha)
            .map_err(|error| error.to_string());
    }
    let x0 = x.saturating_sub(radius);
    let y0 = y.saturating_sub(radius);
    let x1 = x.saturating_add(radius).min(width - 1);
    let y1 = y.saturating_add(radius).min(height - 1);
    mask.fill_rect(
        MaskRect {
            x: x0,
            y: y0,
            width: x1 - x0 + 1,
            height: y1 - y0 + 1,
        },
        alpha,
    )
    .map_err(|error| error.to_string())
}

fn mask_preview_view(mask: &RefinedMask) -> Result<MaskPreviewView, String> {
    let (width, height) = mask.dimensions();
    Ok(MaskPreviewView {
        source_ref: mask.source_ref().to_owned(),
        width,
        height,
        changed_pixels: mask.changed_pixels(),
        png_base64: BASE64_STANDARD
            .encode(mask.to_grayscale_png().map_err(|error| error.to_string())?),
    })
}

#[tauri::command]
fn get_mask_preview(
    state: State<'_, ShellState>,
    mask_ref: String,
) -> Result<MaskPreviewView, String> {
    let mask = current_mask(&state, &mask_ref)?;
    mask_preview_view(&mask)
}

#[tauri::command]
fn get_primary_frame_preview(
    state: State<'_, ShellState>,
) -> Result<PrimaryFramePreviewView, String> {
    primary_frame_preview_snapshot(&state)
}

#[tauri::command]
fn paint_mask_alpha(
    state: State<'_, ShellState>,
    mask_ref: String,
    x: u32,
    y: u32,
    radius: u32,
    alpha: u8,
) -> Result<MaskRefinementView, String> {
    {
        let mut refined = state
            .refined_masks
            .lock()
            .map_err(|_| "refined mask lock poisoned".to_string())?;
        if let Some(mask) = refined.get_mut(&mask_ref) {
            paint_refined_mask(mask, x, y, radius, alpha)?;
            return Ok((&*mask).into());
        }
    }
    let mut mask = original_mask(&state, &mask_ref)?;
    paint_refined_mask(&mut mask, x, y, radius, alpha)?;
    let view = (&mask).into();
    let mut refined = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?;
    refined.insert(mask_ref, mask);
    Ok(view)
}

#[tauri::command]
fn list_refinable_masks(state: State<'_, ShellState>) -> Result<Vec<MaskRefinementView>, String> {
    let frozen = state
        .frozen
        .lock()
        .map_err(|_| "frozen evidence lock poisoned".to_string())?;
    let Some(frozen) = frozen.as_ref() else {
        return Ok(Vec::new());
    };
    let refined = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?;
    let mut views = Vec::new();
    for (mask_ref, bytes) in &frozen.artifacts.assets {
        if !is_mask_asset_ref(mask_ref) {
            continue;
        }
        if let Some(mask) = refined.get(mask_ref) {
            views.push(mask.into());
        } else if let Ok(mask) = RefinedMask::from_grayscale_png(mask_ref, bytes) {
            views.push((&mask).into());
        }
    }
    Ok(views)
}

#[tauri::command]
fn refine_mask_alpha(
    state: State<'_, ShellState>,
    mask_ref: String,
    x: u32,
    y: u32,
    alpha: u8,
) -> Result<MaskRefinementView, String> {
    {
        let mut refined = state
            .refined_masks
            .lock()
            .map_err(|_| "refined mask lock poisoned".to_string())?;
        if let Some(mask) = refined.get_mut(&mask_ref) {
            mask.set_alpha(x, y, alpha)
                .map_err(|error| error.to_string())?;
            return Ok((&*mask).into());
        }
    }
    let mut mask = original_mask(&state, &mask_ref)?;
    mask.set_alpha(x, y, alpha)
        .map_err(|error| error.to_string())?;
    let view = (&mask).into();
    let mut refined = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?;
    refined.insert(mask_ref, mask);
    Ok(view)
}

#[tauri::command]
fn reset_mask_refinement(
    state: State<'_, ShellState>,
    mask_ref: String,
) -> Result<MaskRefinementView, String> {
    let original = original_mask(&state, &mask_ref)?;
    let mut refined = state
        .refined_masks
        .lock()
        .map_err(|_| "refined mask lock poisoned".to_string())?;
    refined.remove(&mask_ref);
    Ok((&original).into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NativePathPickerKind {
    Directory,
    JsonFile,
    PublicKeyFile,
    ArtifactFile,
}

fn dialog_title(title: &str) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("path picker title must not be empty".into());
    }
    if title.chars().count() > 80 {
        return Err("path picker title exceeds 80 characters".into());
    }
    Ok(title.to_owned())
}

fn selected_path_string(path: FilePath) -> Result<String, String> {
    let path = path
        .simplified()
        .into_path()
        .map_err(|error| format!("selected path is invalid: {error}"))?;
    path.into_os_string()
        .into_string()
        .map_err(|_| "selected path is not valid UTF-8".into())
}

#[tauri::command]
async fn pick_native_path(
    app: AppHandle,
    kind: NativePathPickerKind,
    title: String,
) -> Result<Option<String>, String> {
    let title = dialog_title(&title)?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let dialog = app.dialog().file().set_title(title);
    match kind {
        NativePathPickerKind::Directory => dialog.pick_folder(move |path| {
            let _ = sender.send(path);
        }),
        NativePathPickerKind::JsonFile => {
            dialog.add_filter("JSON", &["json"]).pick_file(move |path| {
                let _ = sender.send(path);
            })
        }
        NativePathPickerKind::PublicKeyFile => dialog
            .add_filter("Public key", &["pem", "pub", "key"])
            .pick_file(move |path| {
                let _ = sender.send(path);
            }),
        NativePathPickerKind::ArtifactFile => dialog.pick_file(move |path| {
            let _ = sender.send(path);
        }),
    }
    let selected = tauri::async_runtime::spawn_blocking(move || receiver.recv())
        .await
        .map_err(|error| format!("path picker task failed: {error}"))?
        .map_err(|_| "path picker closed without a result".to_string())?;
    selected.map(selected_path_string).transpose()
}

const RELEASE_MANIFEST_SCHEMA: &str = "supernova.release-manifest/v1";
const RELEASE_PRODUCT: &str = "Supernova";
const RELEASE_CHANNELS: [&str; 3] = ["internal", "beta", "stable"];
const RELEASE_TARGETS: [&str; 3] = ["macos-arm64", "windows-x86_64", "windows-arm64"];
const MAX_RELEASE_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_RELEASE_PUBLIC_KEY_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseManifestArtifact {
    file_name: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseManifestSignature {
    algorithm: String,
    key_id: String,
    value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseManifest {
    schema_version: String,
    product: String,
    channel: String,
    target: String,
    version: String,
    published_at_ms: i64,
    artifact: ReleaseManifestArtifact,
    signature: ReleaseManifestSignature,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnsignedReleaseArtifact<'a> {
    file_name: &'a str,
    size: u64,
    sha256: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnsignedReleasePayload<'a> {
    schema_version: &'a str,
    product: &'a str,
    channel: &'a str,
    target: &'a str,
    version: &'a str,
    published_at_ms: i64,
    artifact: UnsignedReleaseArtifact<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseVerificationView {
    version: String,
    current_version: String,
    channel: String,
    target: String,
    available: bool,
    artifact_sha256: String,
    artifact_size: u64,
    key_id: String,
}

fn current_release_target() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos-arm64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-arm64"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "unsupported"
    }
}

fn is_lower_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_release_manifest(manifest: &ReleaseManifest) -> Result<(), String> {
    if manifest.schema_version != RELEASE_MANIFEST_SCHEMA {
        return Err("unsupported release manifest schema".into());
    }
    if manifest.product != RELEASE_PRODUCT {
        return Err("release manifest product must be Supernova".into());
    }
    if !RELEASE_CHANNELS.contains(&manifest.channel.as_str()) {
        return Err(format!("unsupported release channel: {}", manifest.channel));
    }
    if !RELEASE_TARGETS.contains(&manifest.target.as_str()) {
        return Err(format!("unsupported release target: {}", manifest.target));
    }
    semver::Version::parse(&manifest.version)
        .map_err(|_| format!("invalid semantic version: {}", manifest.version))?;
    if manifest.published_at_ms <= 0 {
        return Err("release publishedAtMs must be positive".into());
    }
    let file_name = &manifest.artifact.file_name;
    if file_name.is_empty()
        || file_name.chars().count() > 255
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name == "."
        || file_name == ".."
    {
        return Err("release artifact fileName must be a plain basename".into());
    }
    if manifest.artifact.size == 0 || manifest.artifact.size > 9_007_199_254_740_991 {
        return Err("release artifact size must be a positive safe integer".into());
    }
    if !is_lower_hex_sha256(&manifest.artifact.sha256) {
        return Err("release artifact sha256 must be 64 lowercase hex characters".into());
    }
    if manifest
        .notes
        .as_deref()
        .is_some_and(|notes| notes.chars().count() > 10_000)
    {
        return Err("release notes exceed 10000 characters".into());
    }
    if manifest.signature.algorithm != "ed25519" {
        return Err("release signature algorithm must be Ed25519".into());
    }
    if !manifest.signature.key_id.starts_with("sha256:")
        || !is_lower_hex_sha256(&manifest.signature.key_id[7..])
    {
        return Err("invalid release signing keyId".into());
    }
    if manifest.signature.value.is_empty() || manifest.signature.value.len() > 256 {
        return Err("invalid release signature value".into());
    }
    Ok(())
}

fn unsigned_release_payload(manifest: &ReleaseManifest) -> UnsignedReleasePayload<'_> {
    UnsignedReleasePayload {
        schema_version: &manifest.schema_version,
        product: &manifest.product,
        channel: &manifest.channel,
        target: &manifest.target,
        version: &manifest.version,
        published_at_ms: manifest.published_at_ms,
        artifact: UnsignedReleaseArtifact {
            file_name: &manifest.artifact.file_name,
            size: manifest.artifact.size,
            sha256: &manifest.artifact.sha256,
        },
        notes: manifest.notes.as_deref(),
    }
}

fn release_key_id(public_key: &VerifyingKey) -> Result<String, String> {
    let der = public_key
        .to_public_key_der()
        .map_err(|error| format!("release public key encoding failed: {error}"))?;
    Ok(format!(
        "sha256:{}",
        hex::encode(Sha256::digest(der.as_bytes()))
    ))
}

fn release_artifact_digest(path: &Path) -> Result<(u64, String), String> {
    let mut file =
        File::open(path).map_err(|error| format!("release artifact is unavailable: {error}"))?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("release artifact read failed: {error}"))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| "release artifact size overflow".to_string())?;
        digest.update(&buffer[..read]);
    }
    Ok((size, hex::encode(digest.finalize())))
}

fn read_bounded_file(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("{label} is unavailable: {error}"))?;
    if metadata.len() > limit {
        return Err(format!("{label} exceeds {limit} byte limit"));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{label} read failed: {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{label} exceeds {limit} byte limit"));
    }
    Ok(bytes)
}

fn verify_release_update_manifest_snapshot(
    manifest_path: &Path,
    public_key_path: &Path,
    artifact_path: &Path,
) -> Result<(ReleaseManifest, ReleaseVerificationView), String> {
    let manifest_bytes = read_bounded_file(
        manifest_path,
        MAX_RELEASE_MANIFEST_BYTES,
        "release manifest",
    )?;
    let manifest: ReleaseManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| format!("release manifest JSON is invalid: {error}"))?;
    validate_release_manifest(&manifest)?;
    if manifest.target != current_release_target() {
        return Err(format!(
            "release target mismatch: manifest {}, current {}",
            manifest.target,
            current_release_target()
        ));
    }
    let public_key_bytes = read_bounded_file(
        public_key_path,
        MAX_RELEASE_PUBLIC_KEY_BYTES,
        "release public key",
    )?;
    let public_key_pem = std::str::from_utf8(&public_key_bytes)
        .map_err(|_| "release public key must be UTF-8 PEM".to_string())?;
    let verifying_key = VerifyingKey::from_public_key_pem(public_key_pem.trim())
        .map_err(|_| "release public key is not valid Ed25519 SPKI PEM".to_string())?;
    let expected_key_id = release_key_id(&verifying_key)?;
    if manifest.signature.key_id != expected_key_id {
        return Err("release signing keyId does not match public key".into());
    }
    let signature_bytes = BASE64_STANDARD
        .decode(&manifest.signature.value)
        .map_err(|_| "release signature is not valid base64".to_string())?;
    let signature = Signature::from_slice(&signature_bytes)
        .map_err(|_| "release signature must contain 64 Ed25519 bytes".to_string())?;
    let canonical = serde_json::to_vec(&unsigned_release_payload(&manifest))
        .map_err(|error| format!("release payload serialization failed: {error}"))?;
    verifying_key
        .verify_strict(&canonical, &signature)
        .map_err(|_| "release manifest signature is invalid".to_string())?;

    let (artifact_size, artifact_sha256) = release_artifact_digest(artifact_path)?;
    if artifact_size != manifest.artifact.size {
        return Err(format!(
            "artifact size mismatch: expected {}, got {artifact_size}",
            manifest.artifact.size
        ));
    }
    if artifact_sha256 != manifest.artifact.sha256 {
        return Err(format!(
            "artifact sha256 mismatch: expected {}, got {artifact_sha256}",
            manifest.artifact.sha256
        ));
    }
    let current_version = env!("CARGO_PKG_VERSION").to_owned();
    let current = semver::Version::parse(&current_version)
        .map_err(|error| format!("current application version is invalid: {error}"))?;
    let candidate = semver::Version::parse(&manifest.version)
        .map_err(|error| format!("release version is invalid: {error}"))?;
    let view = ReleaseVerificationView {
        version: manifest.version.clone(),
        current_version,
        channel: manifest.channel.clone(),
        target: manifest.target.clone(),
        available: candidate > current,
        artifact_sha256,
        artifact_size,
        key_id: expected_key_id,
    };
    Ok((manifest, view))
}

fn verify_release_update_snapshot(
    manifest_path: &Path,
    public_key_path: &Path,
    artifact_path: &Path,
) -> Result<ReleaseVerificationView, String> {
    verify_release_update_manifest_snapshot(manifest_path, public_key_path, artifact_path)
        .map(|(_, view)| view)
}

const LOCAL_RELEASE_STATE_SCHEMA: &str = "supernova.release-state/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalReleaseRecord {
    version: String,
    channel: String,
    target: String,
    sha256: String,
    size: u64,
    file_name: String,
    artifact_path: String,
    published_at_ms: i64,
    key_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalReleaseHistoryEntry {
    action: String,
    at_ms: i64,
    from_version: Option<String>,
    to_version: String,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalReleaseState {
    schema_version: String,
    channel: String,
    target: String,
    active: LocalReleaseRecord,
    previous: Option<LocalReleaseRecord>,
    history: Vec<LocalReleaseHistoryEntry>,
}

fn validate_local_release_record(record: &LocalReleaseRecord) -> Result<(), String> {
    semver::Version::parse(&record.version)
        .map_err(|_| "local release state version is invalid".to_string())?;
    if !RELEASE_CHANNELS.contains(&record.channel.as_str())
        || !RELEASE_TARGETS.contains(&record.target.as_str())
    {
        return Err("local release state channel or target is invalid".into());
    }
    if !is_lower_hex_sha256(&record.sha256) || record.size == 0 {
        return Err("local release state artifact metadata is invalid".into());
    }
    if record.file_name.is_empty()
        || record.file_name.contains('/')
        || record.file_name.contains('\\')
    {
        return Err("local release state fileName is invalid".into());
    }
    let expected_path = format!("releases/{}/{}", record.sha256, record.file_name);
    if record.artifact_path != expected_path {
        return Err("local release state artifactPath is invalid".into());
    }
    if record.published_at_ms <= 0
        || !record.key_id.starts_with("sha256:")
        || !is_lower_hex_sha256(&record.key_id[7..])
    {
        return Err("local release state key or timestamp is invalid".into());
    }
    Ok(())
}

fn validate_local_release_state(state: &LocalReleaseState) -> Result<(), String> {
    if state.schema_version != LOCAL_RELEASE_STATE_SCHEMA {
        return Err("unsupported local release state schema".into());
    }
    validate_local_release_record(&state.active)?;
    if state.active.channel != state.channel || state.active.target != state.target {
        return Err("active release does not match state channel or target".into());
    }
    if let Some(previous) = &state.previous {
        validate_local_release_record(previous)?;
        if previous.channel != state.channel || previous.target != state.target {
            return Err("previous release does not match state channel or target".into());
        }
    }
    for entry in &state.history {
        if !matches!(entry.action.as_str(), "stage" | "rollback")
            || entry.at_ms <= 0
            || !is_lower_hex_sha256(&entry.sha256)
            || semver::Version::parse(&entry.to_version).is_err()
            || entry
                .from_version
                .as_deref()
                .is_some_and(|version| semver::Version::parse(version).is_err())
        {
            return Err("local release history is invalid".into());
        }
    }
    Ok(())
}

fn local_release_state_path(state_dir: &Path) -> PathBuf {
    state_dir.join("state.json")
}

fn load_local_release_state(state_dir: &Path) -> Result<Option<LocalReleaseState>, String> {
    let path = local_release_state_path(state_dir);
    if !path.exists() {
        return Ok(None);
    }
    let metadata = std::fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > 4 * 1024 * 1024 {
        return Err("local release state exceeds 4 MiB limit".into());
    }
    let state: LocalReleaseState =
        serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?)
            .map_err(|error| format!("local release state JSON is invalid: {error}"))?;
    validate_local_release_state(&state)?;
    Ok(Some(state))
}

fn write_local_release_state(
    state_dir: &Path,
    state: &LocalReleaseState,
    at_ms: i64,
) -> Result<(), String> {
    validate_local_release_state(state)?;
    std::fs::create_dir_all(state_dir).map_err(|error| error.to_string())?;
    let target = local_release_state_path(state_dir);
    let temporary = state_dir.join(format!("state.json.tmp-{}-{at_ms}", std::process::id()));
    std::fs::write(
        &temporary,
        serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::rename(&temporary, &target) {
        #[cfg(windows)]
        {
            if target.exists() {
                std::fs::remove_file(&target).map_err(|remove| remove.to_string())?;
                std::fs::rename(&temporary, &target).map_err(|_| error.to_string())?;
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

fn verify_stored_release_artifact(
    state_dir: &Path,
    record: &LocalReleaseRecord,
) -> Result<PathBuf, String> {
    let path = state_dir.join(
        record
            .artifact_path
            .replace('/', std::path::MAIN_SEPARATOR_STR),
    );
    if !path.is_file() {
        return Err(format!(
            "stored release artifact is missing: {}",
            record.version
        ));
    }
    let (size, sha256) = release_artifact_digest(&path)?;
    if size != record.size || sha256 != record.sha256 {
        return Err(format!(
            "stored release artifact is corrupt: {}",
            record.version
        ));
    }
    Ok(path)
}

fn stage_verified_release_snapshot(
    manifest_path: &Path,
    public_key_path: &Path,
    artifact_path: &Path,
    state_dir: &Path,
    at_ms: i64,
) -> Result<LocalReleaseState, String> {
    if at_ms <= 0 {
        return Err("release stage timestamp must be positive".into());
    }
    let (manifest, verification) =
        verify_release_update_manifest_snapshot(manifest_path, public_key_path, artifact_path)?;
    let existing = load_local_release_state(state_dir)?;
    if let Some(state) = &existing {
        verify_stored_release_artifact(state_dir, &state.active)?;
        if state.channel != manifest.channel || state.target != manifest.target {
            return Err("release channel or target does not match the staged state".into());
        }
        let current =
            semver::Version::parse(&state.active.version).map_err(|error| error.to_string())?;
        let candidate =
            semver::Version::parse(&manifest.version).map_err(|error| error.to_string())?;
        if candidate <= current {
            return Err(format!(
                "release version must increase: active {}, candidate {}",
                state.active.version, manifest.version
            ));
        }
    }
    let artifact_dir = state_dir.join("releases").join(&manifest.artifact.sha256);
    std::fs::create_dir_all(&artifact_dir).map_err(|error| error.to_string())?;
    let stored_path = artifact_dir.join(&manifest.artifact.file_name);
    if stored_path.exists() {
        let (size, sha256) = release_artifact_digest(&stored_path)?;
        if size != manifest.artifact.size || sha256 != manifest.artifact.sha256 {
            return Err("existing staged artifact does not match signed digest".into());
        }
    } else {
        let temporary = artifact_dir.join(format!(
            ".{}.tmp-{}-{at_ms}",
            manifest.artifact.file_name,
            std::process::id()
        ));
        std::fs::copy(artifact_path, &temporary)
            .map_err(|error| format!("artifact staging copy failed: {error}"))?;
        let (size, sha256) = release_artifact_digest(&temporary)?;
        if size != manifest.artifact.size || sha256 != manifest.artifact.sha256 {
            let _ = std::fs::remove_file(&temporary);
            return Err("copied artifact failed post-copy verification".into());
        }
        std::fs::rename(&temporary, &stored_path)
            .map_err(|error| format!("artifact staging rename failed: {error}"))?;
    }
    let active = LocalReleaseRecord {
        version: manifest.version.clone(),
        channel: manifest.channel.clone(),
        target: manifest.target.clone(),
        sha256: manifest.artifact.sha256.clone(),
        size: manifest.artifact.size,
        file_name: manifest.artifact.file_name.clone(),
        artifact_path: format!(
            "releases/{}/{}",
            manifest.artifact.sha256, manifest.artifact.file_name
        ),
        published_at_ms: manifest.published_at_ms,
        key_id: verification.key_id,
    };
    let history_entry = LocalReleaseHistoryEntry {
        action: "stage".into(),
        at_ms,
        from_version: existing.as_ref().map(|state| state.active.version.clone()),
        to_version: manifest.version.clone(),
        sha256: manifest.artifact.sha256,
    };
    let next = LocalReleaseState {
        schema_version: LOCAL_RELEASE_STATE_SCHEMA.into(),
        channel: manifest.channel,
        target: manifest.target,
        active,
        previous: existing.as_ref().map(|state| state.active.clone()),
        history: existing
            .map(|mut state| {
                state.history.push(history_entry.clone());
                state.history
            })
            .unwrap_or_else(|| vec![history_entry]),
    };
    write_local_release_state(state_dir, &next, at_ms)?;
    Ok(next)
}

fn rollback_staged_release_snapshot(
    state_dir: &Path,
    at_ms: i64,
) -> Result<LocalReleaseState, String> {
    if at_ms <= 0 {
        return Err("rollback timestamp must be positive".into());
    }
    let mut state = load_local_release_state(state_dir)?
        .ok_or_else(|| "no active release is staged".to_string())?;
    let previous = state
        .previous
        .clone()
        .ok_or_else(|| "no previous release is available for rollback".to_string())?;
    verify_stored_release_artifact(state_dir, &previous)?;
    let old_active = state.active.clone();
    state.history.push(LocalReleaseHistoryEntry {
        action: "rollback".into(),
        at_ms,
        from_version: Some(old_active.version.clone()),
        to_version: previous.version.clone(),
        sha256: previous.sha256.clone(),
    });
    state.active = previous;
    state.previous = Some(old_active);
    write_local_release_state(state_dir, &state, at_ms)?;
    Ok(state)
}

fn get_staged_release_status_snapshot(state_dir: &Path) -> Result<LocalReleaseState, String> {
    let state = load_local_release_state(state_dir)?
        .ok_or_else(|| "no release state is staged".to_string())?;
    verify_stored_release_artifact(state_dir, &state.active)?;
    Ok(state)
}

#[tauri::command]
fn verify_release_update(
    manifest_path: String,
    public_key_path: String,
    artifact_path: String,
) -> Result<ReleaseVerificationView, String> {
    let manifest_path = manifest_path.trim();
    let public_key_path = public_key_path.trim();
    let artifact_path = artifact_path.trim();
    if manifest_path.is_empty() || public_key_path.is_empty() || artifact_path.is_empty() {
        return Err("release manifest, public key, and artifact paths are required".into());
    }
    verify_release_update_snapshot(
        Path::new(manifest_path),
        Path::new(public_key_path),
        Path::new(artifact_path),
    )
}

#[tauri::command]
fn stage_verified_release(
    manifest_path: String,
    public_key_path: String,
    artifact_path: String,
    state_dir: String,
) -> Result<LocalReleaseState, String> {
    let manifest_path = manifest_path.trim();
    let public_key_path = public_key_path.trim();
    let artifact_path = artifact_path.trim();
    let state_dir = state_dir.trim();
    if manifest_path.is_empty()
        || public_key_path.is_empty()
        || artifact_path.is_empty()
        || state_dir.is_empty()
    {
        return Err(
            "release manifest, public key, artifact, and state directory paths are required".into(),
        );
    }
    stage_verified_release_snapshot(
        Path::new(manifest_path),
        Path::new(public_key_path),
        Path::new(artifact_path),
        Path::new(state_dir),
        current_unix_ms()?,
    )
}

#[tauri::command]
fn rollback_staged_release(state_dir: String) -> Result<LocalReleaseState, String> {
    let state_dir = state_dir.trim();
    if state_dir.is_empty() {
        return Err("release state directory must not be empty".into());
    }
    rollback_staged_release_snapshot(Path::new(state_dir), current_unix_ms()?)
}

#[tauri::command]
fn get_staged_release_status(state_dir: String) -> Result<LocalReleaseState, String> {
    let state_dir = state_dir.trim();
    if state_dir.is_empty() {
        return Err("release state directory must not be empty".into());
    }
    get_staged_release_status_snapshot(Path::new(state_dir))
}

fn localized_window_title(language: &str) -> Result<&'static str, String> {
    match language {
        "zh-CN" => Ok("Supernova 捕获"),
        "en" => Ok("Supernova Capture"),
        _ => Err(format!("unsupported UI language: {language}")),
    }
}

#[tauri::command]
fn set_ui_language(app: AppHandle, language: String) -> Result<(), String> {
    let title = localized_window_title(&language)?;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window is unavailable".to_string())?;
    window.set_title(title).map_err(|error| error.to_string())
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

#[tauri::command]
fn get_model_ops_status(state: State<'_, ShellState>) -> Result<ModelOpsStatusView, String> {
    model_ops_status_snapshot(&state.model_ops)
}

#[tauri::command]
fn set_model_auto_update(
    enabled: bool,
    state: State<'_, ShellState>,
) -> Result<ModelOpsStatusView, String> {
    let at_ms = current_unix_ms()?;
    set_model_auto_update_snapshot(&state.model_ops, enabled, at_ms)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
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
            let preference_path = app
                .path()
                .app_config_dir()
                .map_err(|error| std::io::Error::other(error.to_string()))?
                .join("model-preferences.json");
            let model_ops = LocalModelOpsState::load(
                Some(preference_path),
                current_unix_ms().map_err(std::io::Error::other)?,
            );
            let state = ShellState {
                controller: Arc::new(Mutex::new(controller)),
                status: Arc::new(Mutex::new(initial)),
                tray_sync: Arc::new(Mutex::new(TraySyncState::default())),
                frozen: Arc::new(Mutex::new(None)),
                refined_masks: Arc::new(Mutex::new(BTreeMap::new())),
                corrections: Arc::new(Mutex::new(Vec::new())),
                redo_corrections: Arc::new(Mutex::new(Vec::new())),
                edit_target: Arc::new(Mutex::new(None)),
                vision_worker: Arc::new(Mutex::new(None)),
                model_ops,
                started: Instant::now(),
            };
            app.manage(state.clone());
            let tray = TrayHandles::new(app)?;
            app.manage(tray);

            let capture_polling_enabled = std::env::var("SUPERNOVA_SHELL_DISABLE_CAPTURE")
                .map(|value| value != "1")
                .unwrap_or(true);
            if capture_polling_enabled {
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
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_capture_status,
            pause_capture,
            resume_capture,
            clear_capture,
            freeze_capture,
            get_latest_structure,
            rename_structure_node,
            set_structure_role,
            set_structure_state,
            reparent_structure_node,
            reorder_structure_z,
            set_structure_node_geometry,
            add_structure_note,
            set_structure_excluded,
            undo_last_correction,
            redo_last_correction,
            merge_structure_nodes,
            split_structure_node,
            list_refinable_masks,
            get_mask_preview,
            get_primary_frame_preview,
            paint_mask_alpha,
            refine_mask_alpha,
            reset_mask_refinement,
            save_project,
            open_project,
            load_project_into_editor,
            create_project_child_version,
            replay_project_version,
            compare_project_versions,
            set_current_project_version,
            restore_project_revision,
            set_project_version_status,
            preview_project_contract,
            save_project_contract_draft,
            approve_project_contract,
            export_project_bundle,
            publish_project_context,
            search_context_directory,
            verify_context_task,
            verify_context_index,
            verify_project_export,
            verify_project_history,
            import_project_bundle,
            generate_project_candidates,
            generate_model_candidates,
            import_candidate_proposals,
            review_project_candidate,
            copy_export_markdown,
            pick_native_path,
            verify_release_update,
            stage_verified_release,
            rollback_staged_release,
            get_staged_release_status,
            set_ui_language,
            get_autostart_enabled,
            set_autostart_enabled,
            get_model_ops_status,
            set_model_auto_update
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
            refined_masks: Arc::new(Mutex::new(BTreeMap::new())),
            corrections: Arc::new(Mutex::new(Vec::new())),
            redo_corrections: Arc::new(Mutex::new(Vec::new())),
            edit_target: Arc::new(Mutex::new(None)),
            vision_worker: Arc::new(Mutex::new(None)),
            model_ops: LocalModelOpsState::load(None, 0),
            started: Instant::now(),
        }
    }

    fn copy_fixture_directory(source: &Path, target: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let destination = target.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_fixture_directory(&entry.path(), &destination)?;
            } else {
                std::fs::copy(entry.path(), destination)?;
            }
        }
        Ok(())
    }

    fn frozen_state() -> ShellState {
        frozen_state_with_frame(10, 200)
    }

    fn frozen_state_with_frame(captured_at_ms: u64, pixel: u8) -> ShellState {
        use supernova_capture::{CapturedFrame, FrozenCapture};
        use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId, WindowRef};
        use supernova_inference::{
            AccessibilityNode, AccessibilityTarget, CapturedAccessibilitySnapshot, PixelRect,
        };

        let frozen_at_ms = captured_at_ms + 10;
        let frame =
            CapturedFrame::from_rgba(captured_at_ms, 4, 3, vec![pixel; 4 * 3 * 4], None).unwrap();
        let frame_id = FrameId::new(format!(
            "{}-{}",
            frame.captured_at_ms(),
            frame.content_hash()
        ))
        .unwrap();
        let evidence = EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id: frame_id.clone(),
                captured_at_ms: captured_at_ms as i64,
                width: 4,
                height: 3,
                scale: 1.0,
                display_id: "window-1".into(),
                source_window: Some(WindowRef {
                    application_id: "Example".into(),
                    window_id: "window-1".into(),
                    title: None,
                }),
                frame_hash: frame.content_hash().into(),
                asset_ref: format!("frames/{frame_id}.rgba"),
            }],
            frozen_at_ms as i64,
            "privacy/v1",
        )
        .unwrap();
        let capture = FrozenCapture {
            evidence,
            frames: vec![frame],
        };
        let accessibility = CapturedAccessibilitySnapshot {
            target: AccessibilityTarget {
                window_id: "window-1".into(),
                width: 4,
                height: 3,
            },
            captured_at_ms: frozen_at_ms as i64,
            provider_version: "fixture/v1".into(),
            nodes: vec![AccessibilityNode {
                stable_id: "save".into(),
                parent_id: None,
                role: "button".into(),
                label: Some("Save".into()),
                state: Some("enabled".into()),
                pixel_bbox: PixelRect {
                    x: 1.0,
                    y: 1.0,
                    width: 2.0,
                    height: 1.0,
                },
                z_index: 1,
                visible: true,
            }],
            inaccessible_regions: Vec::new(),
        };
        let frozen = supernova_observation::build_frozen_observation(
            capture,
            accessibility,
            &ObservedStructureEngine,
        )
        .unwrap();
        let state = state();
        *state.frozen.lock().unwrap() = Some(frozen);
        state
    }

    fn wrong_hash_state() -> ShellState {
        use supernova_capture::{CapturedFrame, FrozenCapture};
        use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
        use supernova_inference::{AccessibilitySnapshot, StructureArtifacts};
        use supernova_structure::{NormalizedRect, ObservedNode};

        let frame = CapturedFrame::from_rgba(10, 2, 2, vec![255u8; 2 * 2 * 4], None).unwrap();
        let frame_id = FrameId::new("frame-wrong-hash").unwrap();
        let evidence = EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id: frame_id.clone(),
                captured_at_ms: 10,
                width: 2,
                height: 2,
                scale: 1.0,
                display_id: "screen".into(),
                source_window: None,
                frame_hash: "0".repeat(64),
                asset_ref: "frames/wrong.rgba".into(),
            }],
            20,
            "privacy/v1",
        )
        .unwrap();
        let evidence_id = evidence.evidence_id().clone();
        let mut structure =
            ObservedStructure::new(evidence_id.clone(), frame_id.clone(), "fixture");
        structure
            .insert_node(ObservedNode {
                target_id: "node".into(),
                frame_id: frame_id.clone(),
                parent_id: None,
                z_index: 0,
                role: "button".into(),
                label: Some("Save".into()),
                state: None,
                bbox: NormalizedRect::full(),
                mask_ref: "assets/masks/wrong.png".into(),
                crop_ref: "assets/crops/wrong.png".into(),
                visibility: Visibility::Visible,
                visible_ratio: 1.0,
                occluded_by: Vec::new(),
                provenance: Provenance::Observed,
                confidence: 1.0,
            })
            .unwrap();
        let frozen = ObservedFreeze {
            capture: FrozenCapture {
                evidence,
                frames: vec![frame],
            },
            accessibility: AccessibilitySnapshot {
                evidence_id: evidence_id.clone(),
                frame_id: frame_id.clone(),
                captured_at_ms: 20,
                provider_version: "fixture/v1".into(),
                nodes: Vec::new(),
                inaccessible_regions: Vec::new(),
            },
            artifacts: StructureArtifacts {
                structure,
                assets: BTreeMap::new(),
            },
        };
        let state = state();
        *state.frozen.lock().unwrap() = Some(frozen);
        state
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
    fn clipboard_payload_rejects_empty_text_and_preserves_markdown() {
        assert_eq!(
            clipboard_text_payload(" \n\t "),
            Err("clipboard text must not be empty".into())
        );
        let markdown = "# Task\n\n- Activate **Save**\n";
        assert_eq!(clipboard_text_payload(markdown), Ok(markdown));
    }

    #[test]
    fn primary_frame_preview_round_trips_frozen_rgba_png() {
        let state = frozen_state();
        let preview = primary_frame_preview_snapshot(&state).unwrap();
        let (expected_evidence, expected_frame, expected_rgba) = {
            let frozen = state.frozen.lock().unwrap();
            let frozen = frozen.as_ref().unwrap();
            (
                frozen.capture.evidence.evidence_id().to_string(),
                frozen.capture.evidence.primary_frame_id().to_string(),
                frozen.capture.frames[0].rgba().to_vec(),
            )
        };
        assert_eq!(preview.evidence_id, expected_evidence);
        assert_eq!(preview.frame_id, expected_frame);
        assert_eq!((preview.width, preview.height), (4, 3));
        let png = BASE64_STANDARD.decode(&preview.png_base64).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().unwrap();
        assert_eq!(
            reader.output_color_type(),
            (png::ColorType::Rgba, png::BitDepth::Eight)
        );
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut decoded).unwrap();
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 3);
        assert_eq!(&decoded[..frame.buffer_size()], expected_rgba.as_slice());
    }

    #[test]
    fn primary_frame_preview_rejects_missing_or_mismatched_pixels() {
        let empty = state();
        assert!(
            primary_frame_preview_snapshot(&empty)
                .unwrap_err()
                .contains("no frozen evidence")
        );

        let state = frozen_state();
        let (captured_at_ms, width, height) = {
            let frozen = state.frozen.lock().unwrap();
            let frame = &frozen.as_ref().unwrap().capture.frames[0];
            (frame.captured_at_ms(), frame.width(), frame.height())
        };
        let replacement = CapturedFrame::from_rgba(
            captured_at_ms,
            width,
            height,
            vec![7; (width * height * 4) as usize],
            None,
        )
        .unwrap();
        state
            .frozen
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .capture
            .frames[0] = replacement;
        assert!(
            primary_frame_preview_snapshot(&state)
                .unwrap_err()
                .contains("primary frozen frame pixels are unavailable")
        );
    }

    #[test]
    fn mask_preview_and_brush_paint_only_derived_alpha() {
        let state = frozen_state();
        let mask_ref = {
            let frozen = state.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .artifacts
                .assets
                .keys()
                .find(|path| path.starts_with("assets/masks/"))
                .unwrap()
                .clone()
        };
        let original = current_mask(&state, &mask_ref).unwrap();
        let original_preview = mask_preview_view(&original).unwrap();
        assert_eq!(
            BASE64_STANDARD
                .decode(&original_preview.png_base64)
                .unwrap(),
            original.to_grayscale_png().unwrap()
        );
        let (width, height) = original.dimensions();
        assert_eq!(
            (original_preview.width, original_preview.height),
            (width, height)
        );
        assert_eq!(original_preview.changed_pixels, 0);

        let mut painted = original.clone();
        let target = if painted.alpha()[0] == 255 { 0 } else { 255 };
        paint_refined_mask(&mut painted, 0, 0, 1, target).unwrap();
        assert_eq!(painted.base_alpha(), original.alpha());
        for y in 0..height.min(2) {
            for x in 0..width.min(2) {
                assert_eq!(painted.alpha()[(y * width + x) as usize], target);
            }
        }
        assert!(painted.changed_pixels() > 0);
        assert!(paint_refined_mask(&mut painted, width, 0, 0, 0).is_err());

        let painted_preview = mask_preview_view(&painted).unwrap();
        assert_eq!(painted_preview.changed_pixels, painted.changed_pixels());
        assert!(
            BASE64_STANDARD
                .decode(&painted_preview.png_base64)
                .unwrap()
                .starts_with(&[0x89, b'P', b'N', b'G'])
        );
        state
            .refined_masks
            .lock()
            .unwrap()
            .insert(mask_ref.clone(), painted.clone());
        assert_eq!(current_mask(&state, &mask_ref).unwrap(), painted);
    }

    #[test]
    fn save_project_round_trips_evidence_corrections_and_refined_masks() {
        let state = frozen_state();
        let (original_evidence, original_structure, frozen_assets, original_frame) = {
            let frozen = state.frozen.lock().unwrap();
            let frozen = frozen.as_ref().unwrap();
            (
                frozen.capture.evidence.clone(),
                frozen.artifacts.structure.clone(),
                frozen.artifacts.assets.clone(),
                frozen.capture.frames[0].clone(),
            )
        };
        let mask_ref = frozen_assets
            .keys()
            .find(|path| path.starts_with("assets/masks/"))
            .unwrap()
            .clone();
        let mut refined =
            RefinedMask::from_grayscale_png(&mask_ref, &frozen_assets[&mask_ref]).unwrap();
        let original_alpha = refined.alpha()[0];
        refined
            .set_alpha(0, 0, if original_alpha == 255 { 0 } else { 255 })
            .unwrap();
        let expected_mask_png = refined.to_grayscale_png().unwrap();
        state
            .refined_masks
            .lock()
            .unwrap()
            .insert(mask_ref.clone(), refined);

        let view = apply_node_correction(&state, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        assert_eq!(view.nodes[0].label.as_deref(), Some("Persist"));
        let expected_corrections = state.corrections.lock().unwrap().clone();

        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("supernova-project");
        let saved = save_project_snapshot(&state, &project_dir, 1_700_000_000_000).unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(
            saved.evidence_id,
            original_evidence.evidence_id().to_string()
        );
        assert_eq!(saved.corrections, 1);
        assert_eq!(saved.refined_masks, 1);
        assert_eq!(saved.assets, frozen_assets.len() + 2);
        assert!(Path::new(&saved.path).exists());

        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(loaded.revision, 1);
        let replay = loaded
            .document
            .replay_evidence(original_evidence.evidence_id())
            .unwrap();
        let archived = &replay.evidence;
        assert_eq!(archived.snapshot(), &original_evidence);
        let version_id = VersionId::new("v1").unwrap();
        assert_eq!(archived.versions().current_version_id(), Some(&version_id));
        let version = archived.versions().current().unwrap();
        assert_eq!(version.tree_payload, original_structure);
        assert_eq!(version.generation.model_version, "observed-structure");
        assert_eq!(
            version.generation.pipeline_version,
            original_structure.engine_version
        );
        assert_eq!(archived.corrections(&version_id).len(), 1);
        assert_eq!(
            archived.corrections(&version_id)[0].operations,
            expected_corrections
        );

        let evidence_frame = &original_evidence.frames()[0];
        let raw_asset = loaded.assets.get(&evidence_frame.asset_ref).unwrap();
        assert_eq!(raw_asset.as_slice(), original_frame.rgba());
        let mut capture_hasher = Sha256::new();
        capture_hasher.update(original_frame.width().to_le_bytes());
        capture_hasher.update(original_frame.height().to_le_bytes());
        capture_hasher.update(raw_asset);
        let capture_hash = format!("{:x}", capture_hasher.finalize());
        let bare_hash = format!("{:x}", Sha256::digest(raw_asset));
        assert_eq!(evidence_frame.frame_hash, original_frame.content_hash());
        assert_eq!(evidence_frame.frame_hash, capture_hash);
        assert_ne!(evidence_frame.frame_hash, bare_hash);
        for (path, bytes) in &frozen_assets {
            assert_eq!(loaded.assets.get(path), Some(bytes));
        }
        let derived_ref = format!(
            "assets/masks/refined/{}",
            mask_ref.strip_prefix("assets/masks/").unwrap()
        );
        assert!(loaded.document.asset_manifest().contains_key(&derived_ref));
        assert_eq!(loaded.assets.get(&derived_ref), Some(&expected_mask_png));

        let replay = open_project_snapshot(&project_dir).unwrap();
        assert_eq!(replay.revision, 1);
        assert_eq!(replay.project_id, "supernova");
        assert_eq!(
            replay.evidence_id,
            archived.snapshot().evidence_id().to_string()
        );
        assert_eq!(
            replay.primary_frame_id,
            original_structure.primary_frame_id.to_string()
        );
        assert_eq!(replay.frames, 1);
        assert_eq!(replay.versions, 1);
        assert_eq!(replay.current_version_id, "v1");
        assert_eq!(replay.selected_version_id, "v1");
        assert_eq!(replay.available_versions.len(), 1);
        assert_eq!(replay.available_versions[0].version_id, "v1");
        assert!(replay.available_versions[0].is_current);
        assert_eq!(replay.available_versions[0].status, "draft");
        assert_eq!(replay.generation.model_version, "observed-structure");
        assert_eq!(
            replay.generation.pipeline_version,
            original_structure.engine_version
        );
        assert_eq!(replay.corrections, 1);
        assert_eq!(replay.refined_masks, 1);
        assert_eq!(replay.assets, saved.assets);
        let replayed_node = replay
            .structure
            .nodes
            .iter()
            .find(|node| node.target_id == "ax:save")
            .unwrap();
        assert_eq!(replayed_node.label.as_deref(), Some("Persist"));
        assert_eq!(replayed_node.provenance, "user_provided");
        if let Ok(output) = std::env::var("SUPERNOVA_TEST_PROJECT_EXPORT") {
            let output = Path::new(&output);
            assert!(
                !output.exists(),
                "fixture export path must not already exist"
            );
            copy_fixture_directory(&project_dir, output).unwrap();
        }
    }

    #[test]
    fn open_project_rejects_empty_missing_and_corrupted_projects() {
        let error = open_project_input(" \t ").unwrap_err();
        assert!(error.contains("must not be empty"), "{error}");
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing-project");
        let error = open_project_input(missing.to_str().unwrap()).unwrap_err();
        assert!(error.contains("project open failed"), "{error}");

        let state = frozen_state();
        let project_dir = temp.path().join("saved-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_000_000).unwrap();
        let revision_path = std::fs::read_dir(project_dir.join("revisions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut bytes = std::fs::read(&revision_path).unwrap();
        bytes.push(b' ');
        std::fs::write(&revision_path, bytes).unwrap();
        let error = open_project_snapshot(&project_dir).unwrap_err();
        assert!(error.contains("project open failed"), "{error}");
        assert!(error.contains("revision hash"), "{error}");
    }

    #[test]
    fn replay_selects_versions_and_compares_without_mutating_project() {
        use supernova_archive::RegenerationRequest;
        use supernova_versioning::UserFeedback;

        let state = frozen_state();
        apply_node_correction(&state, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("versioned-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_000_000).unwrap();

        let loaded = ProjectStore::load(&project_dir).unwrap();
        let evidence_id = loaded
            .document
            .archive()
            .evidence_ids()
            .next()
            .unwrap()
            .clone();
        let root_version_id = VersionId::new("v1").unwrap();
        let (mut regenerated, pipeline_version) = {
            let record = loaded.document.archive().get(&evidence_id).unwrap();
            let root = record.versions().get(&root_version_id).unwrap();
            (
                root.tree_payload.clone(),
                root.generation.pipeline_version.clone(),
            )
        };
        regenerated.nodes.get_mut("ax:save").unwrap().label = Some("Regenerated".into());
        let mut document = loaded.document;
        document
            .archive_mut()
            .regenerate(RegenerationRequest {
                evidence_id: evidence_id.clone(),
                parent_version_id: root_version_id,
                new_version_id: VersionId::new("v2").unwrap(),
                created_at_ms: 1_700_000_000_500,
                feedback: UserFeedback::new("Clarify submit label", None).unwrap(),
                generation: GenerationMetadata {
                    model_version: "regenerated".into(),
                    pipeline_version,
                    generated_at_ms: 1_700_000_000_500,
                },
                tree_payload: regenerated,
            })
            .unwrap();
        let assets = loaded
            .assets
            .into_iter()
            .map(|(path, bytes)| ProjectAsset { path, bytes })
            .collect();
        let receipt =
            ProjectStore::save(&project_dir, &mut document, assets, 1_700_000_000_900).unwrap();
        assert_eq!(receipt.revision, 2);

        let latest = open_project_snapshot(&project_dir).unwrap();
        assert_eq!(latest.revision, 2);
        assert_eq!(latest.current_version_id, "v2");
        assert_eq!(latest.selected_version_id, "v2");
        assert_eq!(latest.available_versions.len(), 2);
        assert!(
            latest
                .available_versions
                .iter()
                .find(|version| version.version_id == "v2")
                .unwrap()
                .is_current
        );
        let v1_view = latest
            .available_versions
            .iter()
            .find(|version| version.version_id == "v1")
            .unwrap();
        assert!(!v1_view.is_current);
        let v2_view = latest
            .available_versions
            .iter()
            .find(|version| version.version_id == "v2")
            .unwrap();
        assert_eq!(v2_view.parent_version_id.as_deref(), Some("v1"));
        assert_eq!(v2_view.depth, 2);
        assert_eq!(latest.generation.model_version, "regenerated");
        let latest_node = latest
            .structure
            .nodes
            .iter()
            .find(|node| node.target_id == "ax:save")
            .unwrap();
        assert_eq!(latest_node.label.as_deref(), Some("Regenerated"));

        let root = replay_project_input(project_dir.to_str().unwrap(), "", "v1").unwrap();
        assert_eq!(root.current_version_id, "v2");
        assert_eq!(root.selected_version_id, "v1");
        assert_eq!(root.generation.model_version, "observed-structure");
        assert_eq!(root.corrections, 1);
        let root_node = root
            .structure
            .nodes
            .iter()
            .find(|node| node.target_id == "ax:save")
            .unwrap();
        assert_eq!(root_node.label.as_deref(), Some("Persist"));
        assert_eq!(root_node.provenance, "user_provided");

        let error = replay_project_input(project_dir.to_str().unwrap(), "", "v9").unwrap_err();
        assert!(error.contains("unknown version"), "{error}");
        let comparison = compare_project_versions_snapshot(&project_dir, None, "v1", "v2").unwrap();
        assert!(comparison.same_evidence);
        assert!(!comparison.same_payload);
        assert!(comparison.left_is_ancestor_of_right);
        assert!(!comparison.right_is_ancestor_of_left);
        assert_eq!(comparison.changed_targets, ["ax:save"]);
        assert!(comparison.added_targets.is_empty());
        assert!(comparison.removed_targets.is_empty());
        let error = compare_project_versions_snapshot(&project_dir, None, "v1", "v9").unwrap_err();
        assert!(error.contains("unknown version"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let switched = set_current_project_version_snapshot(
            &project_dir,
            Some(evidence_id.as_str()),
            "v1",
            1_700_000_001_000,
        )
        .unwrap();
        assert_eq!(switched.revision, 3);
        assert_eq!(switched.current_version_id, "v1");
        assert_eq!(switched.selected_version_id, "v1");
        assert!(
            switched
                .available_versions
                .iter()
                .find(|version| version.version_id == "v1")
                .unwrap()
                .is_current
        );
        assert!(
            !switched
                .available_versions
                .iter()
                .find(|version| version.version_id == "v2")
                .unwrap()
                .is_current
        );
        assert_eq!(switched.corrections, 1);
        let persisted = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(
            persisted
                .document
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .current_version_id()
                .unwrap()
                .as_str(),
            "v1"
        );
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
        let error = set_current_project_version_snapshot(
            &project_dir,
            Some(evidence_id.as_str()),
            "v9",
            1_700_000_001_100,
        )
        .unwrap_err();
        assert!(error.contains("version switch failed"), "{error}");
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );

        let accepted = set_project_version_status_snapshot(
            &project_dir,
            Some(evidence_id.as_str()),
            "v2",
            "accepted",
            1_700_000_001_200,
        )
        .unwrap();
        assert_eq!(accepted.revision, 4);
        assert_eq!(accepted.current_version_id, "v1");
        assert_eq!(accepted.selected_version_id, "v2");
        assert_eq!(
            accepted
                .available_versions
                .iter()
                .find(|version| version.version_id == "v2")
                .unwrap()
                .status,
            "accepted"
        );
        let persisted = ProjectStore::load(&project_dir).unwrap();
        let v2_id = VersionId::new("v2").unwrap();
        assert_eq!(
            persisted
                .document
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .get(&v2_id)
                .unwrap()
                .status,
            VersionStatus::Accepted
        );
        let comparison = compare_project_versions_snapshot(&project_dir, None, "v1", "v2").unwrap();
        assert_eq!(comparison.left_status, VersionStatus::Draft);
        assert_eq!(comparison.right_status, VersionStatus::Accepted);
        let error = set_project_version_status_snapshot(
            &project_dir,
            Some(evidence_id.as_str()),
            "v2",
            "unknown",
            1_700_000_001_300,
        )
        .unwrap_err();
        assert!(error.contains("unsupported version status"), "{error}");
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn project_contract_preview_approval_and_export_round_trip() {
        use supernova_export_bundle::{StructureBundleManifest, validate_manifest};

        let state = frozen_state();
        let mask_ref = {
            let frozen = state.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .artifacts
                .assets
                .keys()
                .find(|path| path.starts_with("assets/masks/"))
                .unwrap()
                .clone()
        };
        let base_mask = {
            let frozen = state.frozen.lock().unwrap();
            frozen.as_ref().unwrap().artifacts.assets[&mask_ref].clone()
        };
        let mut refined = RefinedMask::from_grayscale_png(&mask_ref, &base_mask).unwrap();
        let alpha = refined.alpha()[0];
        refined
            .set_alpha(0, 0, if alpha == 255 { 0 } else { 255 })
            .unwrap();
        let expected_refined_png = refined.to_grayscale_png().unwrap();
        state
            .refined_masks
            .lock()
            .unwrap()
            .insert(mask_ref.clone(), refined);

        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("contract-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_000_000).unwrap();

        let empty_targets: Vec<String> = Vec::new();
        let incomplete = ContractDraftParams {
            task_id: "task_save",
            evidence_id: "",
            version_id: "v1",
            goal: "",
            target_ids: &empty_targets,
            operation_kind: "",
            forbidden: "",
            completion_kind: "",
            completion_expected: "",
        };
        let preview = preview_project_contract_snapshot(&project_dir, &incomplete, 1).unwrap();
        assert_eq!(preview.status, "requires_clarification");
        assert!(preview.issues.iter().any(|issue| issue == "MissingGoal"));
        assert!(preview.issues.iter().any(|issue| issue == "MissingTargets"));
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1]);
        let draft = save_project_contract_draft_snapshot(&project_dir, &incomplete, 2).unwrap();
        assert_eq!(draft.revision, 2);
        assert_eq!(draft.contracts.len(), 1);
        assert_eq!(draft.contracts[0].task_id, "task_save");
        assert_eq!(draft.contracts[0].status, "requires_clarification");
        assert_eq!(
            ProjectStore::load(&project_dir)
                .unwrap()
                .document
                .contracts()[&TaskId::new("task_save").unwrap()]
                .status(),
            ContractStatus::RequiresClarification
        );
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let targets = vec!["ax:save".to_string()];
        let complete = ContractDraftParams {
            task_id: "task_save",
            evidence_id: "",
            version_id: "v1",
            goal: "Activate Save",
            target_ids: &targets,
            operation_kind: "activate",
            forbidden: "Do not submit payment",
            completion_kind: "state_equals",
            completion_expected: "enabled",
        };
        let preview = preview_project_contract_snapshot(&project_dir, &complete, 3).unwrap();
        assert_eq!(preview.status, "draft");
        assert!(preview.issues.is_empty());
        assert_eq!(preview.goal.as_deref(), Some("Activate Save"));
        assert_eq!(preview.target_ids, ["ax:save"]);
        assert_eq!(preview.operation.as_deref(), Some("activate"));
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let replay =
            approve_project_contract_snapshot(&project_dir, &complete, "local_user", 4).unwrap();
        assert_eq!(replay.revision, 3);
        assert_eq!(replay.contracts.len(), 1);
        assert_eq!(replay.contracts[0].task_id, "task_save");
        assert_eq!(replay.contracts[0].status, "approved");
        assert_eq!(
            replay.contracts[0].approved_by.as_deref(),
            Some("local_user")
        );
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
        let error = approve_project_contract_snapshot(&project_dir, &complete, "local_user", 5)
            .unwrap_err();
        assert!(error.contains("approved contract is immutable"), "{error}");
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );

        let output_dir = temp.path().join("portable-bundle");
        let exported =
            export_project_bundle_snapshot(&project_dir, &output_dir, None, None, None, 6).unwrap();
        assert_eq!(exported.revision, 3);
        assert_eq!(exported.task_id, "task_save");
        assert!(exported.clipboard_text.contains("Activate Save"));
        for required in [
            "manifest.json",
            "structure.json",
            "task.json",
            "task.md",
            "annotated.png",
        ] {
            assert!(output_dir.join(required).exists(), "missing {required}");
        }

        let saved = ProjectStore::load(&project_dir).unwrap();
        let archived = saved
            .document
            .archive()
            .get(saved.document.archive().evidence_ids().next().unwrap())
            .unwrap();
        let primary = archived
            .snapshot()
            .frames()
            .iter()
            .find(|frame| &frame.frame_id == archived.snapshot().primary_frame_id())
            .unwrap();
        let raw_frame = &saved.assets[&primary.asset_ref];
        assert_eq!(
            std::fs::read(output_dir.join(&primary.asset_ref)).unwrap(),
            *raw_frame
        );
        let derived_ref = format!(
            "assets/masks/refined/{}",
            mask_ref.strip_prefix("assets/masks/").unwrap()
        );
        assert_eq!(
            std::fs::read(output_dir.join(&derived_ref)).unwrap(),
            expected_refined_png
        );
        let task_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output_dir.join("task.json")).unwrap()).unwrap();
        let bare_hash = format!("{:x}", Sha256::digest(raw_frame));
        assert_eq!(
            task_json["evidence"]["primary_asset_ref"],
            primary.asset_ref
        );
        assert_eq!(task_json["evidence"]["primary_asset_sha256"], bare_hash);
        assert_eq!(
            task_json["evidence"]["frames"][0]["frame_hash"],
            primary.frame_hash
        );
        assert_ne!(primary.frame_hash, bare_hash);
        let manifest: StructureBundleManifest =
            serde_json::from_slice(&std::fs::read(&exported.manifest_path).unwrap()).unwrap();
        validate_manifest(&manifest).unwrap();
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.path == primary.asset_ref)
        );
        assert!(manifest.files.iter().any(|file| file.path == derived_ref));

        let verified = verify_project_export_snapshot(&output_dir).unwrap();
        assert_eq!(verified.task_id, "task_save");
        assert_eq!(
            verified.evidence_id,
            archived.snapshot().evidence_id().to_string()
        );
        assert_eq!(verified.files, manifest.files.len());
        assert!(Path::new(&verified.manifest_path).exists());
        let annotated_path = output_dir.join("annotated.png");
        let original_annotated = std::fs::read(&annotated_path).unwrap();
        let mut tampered = original_annotated.clone();
        tampered[0] ^= 0xff;
        std::fs::write(&annotated_path, tampered).unwrap();
        let error = verify_project_export_snapshot(&output_dir).unwrap_err();
        assert!(error.contains("hash does not match manifest"), "{error}");
        std::fs::write(&annotated_path, original_annotated).unwrap();

        let annotated_mask_ref = archived
            .versions()
            .get(&VersionId::new("v1").unwrap())
            .unwrap()
            .tree_payload
            .nodes["ax:save"]
            .mask_ref
            .clone();
        let explicit_output = temp.path().join("portable-bundle-explicit-annotated");
        export_project_bundle_snapshot(
            &project_dir,
            &explicit_output,
            None,
            None,
            Some(annotated_mask_ref.as_str()),
            8,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(explicit_output.join("annotated.png")).unwrap(),
            saved.assets[&annotated_mask_ref]
        );

        let context_root = temp.path().join("context-root");
        let published = publish_project_context_snapshot(
            &project_dir,
            &context_root,
            None,
            "task_save",
            Some(&annotated_mask_ref),
        )
        .unwrap();
        assert_eq!(published.task_id, "task_save");
        assert_eq!(
            published.evidence_id,
            archived.snapshot().evidence_id().to_string()
        );
        assert!(Path::new(&published.bundle_dir).exists());
        assert!(Path::new(&published.task_json_path).exists());
        assert!(Path::new(&published.task_markdown_path).exists());
        assert!(Path::new(&published.manifest_path).exists());
        assert!(Path::new(&published.index_path).exists());
        assert!(published.clipboard_reference.contains("task_save"));
        assert_eq!(
            std::fs::read(Path::new(&published.bundle_dir).join("annotated.png")).unwrap(),
            saved.assets[&annotated_mask_ref]
        );
        assert_eq!(
            std::fs::read(Path::new(&published.bundle_dir).join("evidence.png")).unwrap(),
            saved.assets[&annotated_mask_ref]
        );
        let context_index: supernova_context_bridge::TaskIndex =
            serde_json::from_slice(&std::fs::read(&published.index_path).unwrap()).unwrap();
        assert_eq!(context_index.tasks.len(), 1);
        assert_eq!(context_index.tasks[0].task_id.as_str(), "task_save");
        let index_before = std::fs::read(&published.index_path).unwrap();
        let error =
            publish_project_context_snapshot(&project_dir, &context_root, None, "task_save", None)
                .unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read(&published.index_path).unwrap(), index_before);
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
        let missing_context = temp.path().join("missing-context");
        let error = publish_project_context_snapshot(
            &project_dir,
            &missing_context,
            None,
            "task_missing",
            None,
        )
        .unwrap_err();
        assert!(error.contains("task is unknown"), "{error}");
        assert!(!missing_context.exists());
        let search = search_context_directory_snapshot(&context_root, "activate").unwrap();
        assert_eq!(search.total_indexed, 1);
        assert_eq!(search.entries.len(), 1);
        assert_eq!(search.entries[0].task_id, "task_save");
        assert_eq!(search.entries[0].title, "Activate Save");
        assert_eq!(search.entries[0].status, "approved");
        assert!(search.entries[0].bundle_exists);
        assert_eq!(
            search_context_directory_snapshot(&context_root, "TASK_SAVE")
                .unwrap()
                .entries
                .len(),
            1
        );
        assert!(
            search_context_directory_snapshot(&context_root, "missing")
                .unwrap()
                .entries
                .is_empty()
        );
        assert!(
            search_context_directory_snapshot(&missing_context, "")
                .unwrap_err()
                .contains("index is unavailable")
        );
        let verified = verify_context_task_snapshot(&context_root, "task_save").unwrap();
        assert_eq!(verified.task_id, "task_save");
        assert!(verified.files >= 6);
        assert!(Path::new(&verified.manifest_path).exists());
        let markdown_path = Path::new(&published.task_markdown_path);
        let original_markdown = std::fs::read(markdown_path).unwrap();
        let mut tampered_markdown = original_markdown.clone();
        tampered_markdown.push(b'x');
        std::fs::write(markdown_path, tampered_markdown).unwrap();
        let error = verify_context_task_snapshot(&context_root, "task_save").unwrap_err();
        assert!(
            error.contains("context bundle asset size mismatch"),
            "{error}"
        );
        std::fs::write(markdown_path, &original_markdown).unwrap();
        assert_eq!(
            verify_context_task_snapshot(&context_root, "task_save")
                .unwrap()
                .files,
            verified.files
        );
        assert!(
            verify_context_task_snapshot(&context_root, "task_missing")
                .unwrap_err()
                .contains("manifest is unavailable")
        );
        let index_verified = verify_context_index_snapshot(&context_root).unwrap();
        assert_eq!(index_verified.indexed, 1);
        assert_eq!(index_verified.verified, 1);
        assert!(index_verified.failures.is_empty());
        let mut corrupt_markdown = original_markdown.clone();
        corrupt_markdown.push(b'!');
        std::fs::write(markdown_path, corrupt_markdown).unwrap();
        let failed_index = verify_context_index_snapshot(&context_root).unwrap();
        assert_eq!(failed_index.indexed, 1);
        assert_eq!(failed_index.verified, 0);
        assert_eq!(failed_index.failures.len(), 1);
        assert_eq!(failed_index.failures[0].task_id, "task_save");
        assert!(failed_index.failures[0].error.contains("size mismatch"));
        std::fs::write(markdown_path, original_markdown).unwrap();
        assert_eq!(
            verify_context_index_snapshot(&context_root)
                .unwrap()
                .verified,
            1
        );

        let imported_dir = temp.path().join("imported-project");
        let imported =
            import_project_bundle_snapshot(&output_dir, &imported_dir, 1_700_000_000_100).unwrap();
        assert_eq!(imported.revision, 1);
        assert_eq!(
            imported.evidence_id,
            archived.snapshot().evidence_id().to_string()
        );
        assert_eq!(imported.contracts.len(), 1);
        assert_eq!(imported.contracts[0].task_id, "task_save");
        assert_eq!(imported.contracts[0].status, "approved");
        assert_eq!(imported.corrections, 0);
        assert_eq!(imported.refined_masks, 1);
        assert_eq!(imported.available_revisions, [1]);
        assert_eq!(
            verify_project_history_snapshot(&imported_dir)
                .unwrap()
                .revisions,
            [1]
        );

        let error = export_project_bundle_snapshot(&project_dir, &output_dir, None, None, None, 7)
            .unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        let missing_output = temp.path().join("missing-task-bundle");
        let error = export_project_bundle_snapshot(
            &project_dir,
            &missing_output,
            None,
            Some("task_missing"),
            None,
            9,
        )
        .unwrap_err();
        assert!(error.contains("task is unknown"), "{error}");
        assert!(!missing_output.exists());
    }

    #[test]
    fn repeated_saves_append_revisions_and_failed_save_keeps_latest() {
        let state = frozen_state();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("supernova-project");
        assert_eq!(
            save_project_snapshot(&state, &project_dir, 1_700_000_000_000)
                .unwrap()
                .revision,
            1
        );
        assert_eq!(
            save_project_snapshot(&state, &project_dir, 1_700_000_000_001)
                .unwrap()
                .revision,
            2
        );
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);
        assert_eq!(ProjectStore::load(&project_dir).unwrap().revision, 2);

        let lock_path = temp.path().join(".supernova-project.project.lock");
        std::fs::write(&lock_path, b"locked").unwrap();
        let error = save_project_snapshot(&state, &project_dir, 1_700_000_000_002).unwrap_err();
        assert!(error.contains("locked"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);
        assert_eq!(ProjectStore::load(&project_dir).unwrap().revision, 2);
        std::fs::remove_file(lock_path).unwrap();
    }

    #[test]
    fn restores_historical_revision_as_new_revision_without_rewriting_history() {
        let state = frozen_state();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("restore-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_003_000).unwrap();
        apply_node_correction(&state, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        save_project_snapshot(&state, &project_dir, 1_700_000_003_100).unwrap();
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);
        assert_eq!(
            verify_project_history_snapshot(&project_dir)
                .unwrap()
                .revisions,
            [1, 2]
        );

        let restored =
            restore_project_revision_snapshot(&project_dir, 1, 1_700_000_003_200).unwrap();
        assert_eq!(restored.revision, 3);
        assert_eq!(restored.available_revisions, [1, 2, 3]);
        assert_eq!(
            verify_project_history_snapshot(&project_dir)
                .unwrap()
                .revisions,
            [1, 2, 3]
        );
        assert_eq!(restored.corrections, 0);
        assert_eq!(restored.structure.nodes[0].label.as_deref(), Some("Save"));
        assert_eq!(restored.structure.nodes[0].provenance, "observed");

        let historical = ProjectStore::load_revision(&project_dir, 2).unwrap();
        let evidence_id = historical.document.archive().evidence_ids().next().unwrap();
        assert_eq!(
            historical
                .document
                .archive()
                .get(evidence_id)
                .unwrap()
                .corrections(&VersionId::new("v1").unwrap())
                .len(),
            1
        );
        let error =
            restore_project_revision_snapshot(&project_dir, 3, 1_700_000_003_300).unwrap_err();
        assert!(error.contains("already current"), "{error}");
        let error =
            restore_project_revision_snapshot(&project_dir, 9, 1_700_000_003_400).unwrap_err();
        assert!(error.contains("revision is unknown"), "{error}");
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
    }

    #[test]
    fn generates_reviews_and_persists_inferred_candidate_layers() {
        let state = frozen_state();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("candidate-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_005_000).unwrap();

        let generated =
            generate_project_candidates_snapshot(&project_dir, None, None, 1_700_000_005_100)
                .unwrap();
        assert_eq!(generated.revision, 2);
        assert_eq!(generated.selected_version_id, "v1");
        assert_eq!(generated.candidates.len(), 1);
        let layer = &generated.candidates[0];
        assert_eq!(layer.layer_id, "candidates-r2");
        assert_eq!(layer.evidence_id, generated.evidence_id);
        assert_eq!(layer.base_version_id, "v1");
        assert!(layer.nodes.len() >= generated.structure.nodes.len());
        let candidate = layer
            .nodes
            .iter()
            .find(|node| node.target_id == "candidate:ax:save")
            .unwrap();
        assert_eq!(candidate.provenance, "inferred");
        assert_eq!(candidate.review, "pending");
        assert_eq!(candidate.confidence, 0.35);
        assert_eq!(candidate.evidence_refs, ["ax:save"]);
        assert_eq!(generated.corrections, 0);
        assert!(!generated.structure.nodes.is_empty());

        let accepted = review_project_candidate_snapshot(
            &project_dir,
            &layer.layer_id,
            &candidate.target_id,
            "accepted",
            1_700_000_005_200,
        )
        .unwrap();
        assert_eq!(accepted.revision, 3);
        let accepted_candidate = accepted.candidates[0]
            .nodes
            .iter()
            .find(|node| node.target_id == "candidate:ax:save")
            .unwrap();
        assert_eq!(accepted_candidate.review, "accepted");
        assert_eq!(accepted_candidate.provenance, "inferred");
        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(
            loaded.document.candidate_layers()["candidates-r2"]
                .get("candidate:ax:save")
                .unwrap()
                .review,
            CandidateReview::Accepted
        );
        assert_eq!(loaded.document.archive().evidence_ids().count(), 1);
        let error = review_project_candidate_snapshot(
            &project_dir,
            "candidates-r2",
            "candidate:ax:save",
            "rejected",
            1_700_000_005_300,
        )
        .unwrap_err();
        assert!(error.contains("already reviewed"), "{error}");
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
        let error = review_project_candidate_snapshot(
            &project_dir,
            "candidates-r2",
            "candidate:ax:save",
            "maybe",
            1_700_000_005_400,
        )
        .unwrap_err();
        assert!(
            error.contains("unsupported candidate review decision"),
            "{error}"
        );
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
    }

    #[cfg(unix)]
    #[test]
    fn vision_worker_reuses_same_process_for_multiple_frames() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("fake-vision-worker.py");
        std::fs::write(
            &helper,
            r#"#!/usr/bin/env python3
import json, os, struct, sys
assert sys.argv[1:] == ["--worker"]
for _ in range(2):
    header = sys.stdin.buffer.read(8)
    width, height = struct.unpack(">II", header)
    remaining = width * height * 4
    while remaining:
        chunk = sys.stdin.buffer.read(remaining)
        if not chunk:
            raise SystemExit(2)
        remaining -= len(chunk)
    payload = json.dumps([{
        "text": f"pid:{os.getpid()} frame:{width}x{height}",
        "confidence": 0.5, "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0,
    }]).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(payload)))
    sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()
"#,
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let slot = Mutex::new(None);
        let first = run_vision_worker_request(&slot, &helper, 2, 1, &[10u8; 8]).unwrap();
        let second = run_vision_worker_request(&slot, &helper, 1, 1, &[20u8; 4]).unwrap();
        let first_pid = first[0].text.split_whitespace().next().unwrap();
        let second_pid = second[0].text.split_whitespace().next().unwrap();
        assert_eq!(first_pid, second_pid);
        assert!(first[0].text.ends_with("frame:2x1"));
        assert!(second[0].text.ends_with("frame:1x1"));
        assert!(slot.lock().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn model_candidates_from_vision_helper_stay_pending_inferred() {
        use std::os::unix::fs::PermissionsExt;

        let state = frozen_state();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("vision-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_007_000).unwrap();
        let helper = temp.path().join("fake-vision-ocr");
        std::fs::write(
            &helper,
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '[{\"text\":\"Save Project\",\"confidence\":0.91,\"x\":0.1,\"y\":0.2,\"width\":0.3,\"height\":0.1}]'\n",
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let generated = generate_model_candidates_snapshot(
            &project_dir,
            None,
            None,
            &helper,
            None,
            1_700_000_007_100,
        )
        .unwrap();
        assert_eq!(generated.revision, 2);
        assert_eq!(generated.candidates.len(), 1);
        assert_eq!(generated.candidates[0].layer_id, "model-vision-ocr-r2");
        let candidate = &generated.candidates[0].nodes[0];
        assert_eq!(candidate.target_id, "model:vision-ocr:1");
        assert_eq!(candidate.role, "ocr_text");
        assert_eq!(candidate.label.as_deref(), Some("Save Project"));
        assert_eq!(candidate.provenance, "inferred");
        assert_eq!(candidate.review, "pending");
        assert_eq!(candidate.bbox[..3], [0.1, 0.2, 0.4]);
        assert!((candidate.bbox[3] - 0.3).abs() < 1e-12);
        assert_eq!(candidate.evidence_refs.len(), 1);
        assert_eq!(generated.structure.nodes.len(), 1);
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let run_failure = |body: &str| {
            std::fs::write(&helper, format!("#!/bin/sh\ncat >/dev/null\n{body}\n")).unwrap();
            generate_model_candidates_snapshot(
                &project_dir,
                None,
                None,
                &helper,
                None,
                1_700_000_007_200,
            )
            .unwrap_err()
        };
        assert!(run_failure("printf '[]'").contains("found no text candidates"));
        assert!(run_failure("printf 'not-json'").contains("output JSON is invalid"));
        assert!(run_failure("exit 7").contains("failed (exit status: 7)"));
        let too_many = serde_json::to_string(&vec![
            serde_json::json!({
                "text": "x", "confidence": 0.5,
                "x": 0.1, "y": 0.1, "width": 0.2, "height": 0.2
            });
            129
        ])
        .unwrap();
        assert!(run_failure(&format!("printf '%s' '{too_many}'")).contains("more than 128"));
        assert!(
            run_failure(
                "printf '%s' '[{\"text\":\"bad\",\"confidence\":0.5,\"x\":0.9,\"y\":0.1,\"width\":0.2,\"height\":0.2}]'"
            )
            .contains("invalid candidate geometry")
        );
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);
    }

    #[test]
    fn imports_external_candidate_proposals_and_rejects_collisions() {
        let state = frozen_state();
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("proposal-project");
        save_project_snapshot(&state, &project_dir, 1_700_000_006_000).unwrap();
        let proposals_path = temp.path().join("proposals.json");
        std::fs::write(
            &proposals_path,
            serde_json::to_vec(&serde_json::json!({
                "model_version": "external/model-v1",
                "proposals": [{
                    "target_id": "model:candidate:save",
                    "parent_id": "ax:save",
                    "role": "generated_action",
                    "label": "Model proposed action",
                    "bbox": [0.2, 0.2, 0.4, 0.4],
                    "provenance": "generated",
                    "confidence": 0.7,
                    "evidence_refs": ["ax:save"],
                    "review": "accepted"
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let imported = import_project_candidate_proposals_snapshot(
            &project_dir,
            &proposals_path,
            None,
            None,
            1_700_000_006_100,
        )
        .unwrap();
        assert_eq!(imported.revision, 2);
        assert_eq!(imported.candidates.len(), 1);
        assert_eq!(
            imported.candidates[0].layer_id,
            "model-external_model-v1-r2"
        );
        let candidate = &imported.candidates[0].nodes[0];
        assert_eq!(candidate.target_id, "model:candidate:save");
        assert_eq!(candidate.provenance, "generated");
        assert_eq!(candidate.review, "pending");
        assert_eq!(candidate.confidence, 0.7);
        assert_eq!(candidate.bbox, [0.2, 0.2, 0.4, 0.4]);
        assert_eq!(imported.structure.nodes.len(), 1);

        let collision_path = temp.path().join("collision.json");
        std::fs::write(
            &collision_path,
            serde_json::to_vec(&serde_json::json!({
                "model_version": "external/model-v1",
                "proposals": [{
                    "target_id": "ax:save",
                    "parent_id": null,
                    "role": "button",
                    "label": "Overwrite attempt",
                    "bbox": [0.0, 0.0, 1.0, 1.0],
                    "provenance": "generated",
                    "confidence": 0.9,
                    "evidence_refs": ["ax:save"]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let error = import_project_candidate_proposals_snapshot(
            &project_dir,
            &collision_path,
            None,
            None,
            1_700_000_006_200,
        )
        .unwrap_err();
        assert!(error.contains("cannot overwrite base node"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let duplicate_path = temp.path().join("duplicate.json");
        std::fs::write(
            &duplicate_path,
            serde_json::to_vec(&serde_json::json!({
                "model_version": "external/model-v1",
                "proposals": [
                    {
                        "target_id": "model:candidate:save",
                        "parent_id": "ax:save",
                        "role": "generated_action",
                        "label": "First proposal",
                        "bbox": [0.2, 0.2, 0.4, 0.4],
                        "provenance": "generated",
                        "confidence": 0.7,
                        "evidence_refs": ["ax:save"]
                    },
                    {
                        "target_id": "model:candidate:save",
                        "parent_id": null,
                        "role": "generated_action",
                        "label": "Duplicate overwrite attempt",
                        "bbox": [0.0, 0.0, 1.0, 1.0],
                        "provenance": "inferred",
                        "confidence": 0.9,
                        "evidence_refs": ["ax:save"]
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let error = import_project_candidate_proposals_snapshot(
            &project_dir,
            &duplicate_path,
            None,
            None,
            1_700_000_006_300,
        )
        .unwrap_err();
        assert!(error.contains("candidate node id is duplicated"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let oversized_path = temp.path().join("oversized.json");
        let mut oversized = vec![b' '; 1024 * 1024 + 1];
        oversized[0] = b'{';
        oversized[1] = b'}';
        std::fs::write(&oversized_path, oversized).unwrap();
        let error = import_project_candidate_proposals_snapshot(
            &project_dir,
            &oversized_path,
            None,
            None,
            1_700_000_006_400,
        )
        .unwrap_err();
        assert!(error.contains("exceeds 1 MiB limit"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let unbound_reference_path = temp.path().join("unbound-reference.json");
        std::fs::write(
            &unbound_reference_path,
            serde_json::to_vec(&serde_json::json!({
                "model_version": "external/model-v1",
                "proposals": [{
                    "target_id": "model:candidate:unbound",
                    "parent_id": null,
                    "role": "generated_action",
                    "label": "Unbound reference attempt",
                    "bbox": [0.2, 0.2, 0.4, 0.4],
                    "provenance": "inferred",
                    "confidence": 0.5,
                    "evidence_refs": ["missing:evidence"]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let error = import_project_candidate_proposals_snapshot(
            &project_dir,
            &unbound_reference_path,
            None,
            None,
            1_700_000_006_500,
        )
        .unwrap_err();
        assert!(error.contains("evidence_ref is not bound"), "{error}");
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);
    }

    #[test]
    fn saving_new_evidence_appends_to_existing_project_with_namespaced_assets() {
        let first = frozen_state();
        let first_evidence_id = {
            let frozen = first.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .capture
                .evidence
                .evidence_id()
                .clone()
        };
        let second = frozen_state_with_frame(30, 50);
        let second_evidence_id = {
            let frozen = second.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .capture
                .evidence
                .evidence_id()
                .clone()
        };
        assert_ne!(first_evidence_id, second_evidence_id);

        let second_mask_ref = {
            let frozen = second.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .artifacts
                .assets
                .keys()
                .find(|path| path.starts_with("assets/masks/"))
                .unwrap()
                .clone()
        };
        let second_mask_bytes = {
            let frozen = second.frozen.lock().unwrap();
            frozen.as_ref().unwrap().artifacts.assets[&second_mask_ref].clone()
        };
        let mut refined =
            RefinedMask::from_grayscale_png(&second_mask_ref, &second_mask_bytes).unwrap();
        let alpha = refined.alpha()[0];
        refined
            .set_alpha(0, 0, if alpha == 255 { 0 } else { 255 })
            .unwrap();
        second
            .refined_masks
            .lock()
            .unwrap()
            .insert(second_mask_ref.clone(), refined);

        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("multi-evidence-project");
        save_project_snapshot(&first, &project_dir, 1_700_000_000_000).unwrap();
        save_project_snapshot(&second, &project_dir, 1_700_000_000_100).unwrap();
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), [1, 2]);

        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(loaded.document.archive().evidence_ids().count(), 2);
        let first_record = loaded.document.archive().get(&first_evidence_id).unwrap();
        let second_record = loaded.document.archive().get(&second_evidence_id).unwrap();
        let version_id = VersionId::new("v1").unwrap();
        let first_node = &first_record
            .versions()
            .get(&version_id)
            .unwrap()
            .tree_payload
            .nodes["ax:save"];
        let second_node = &second_record
            .versions()
            .get(&version_id)
            .unwrap()
            .tree_payload
            .nodes["ax:save"];
        assert!(first_node.crop_ref.starts_with("assets/crops/"));
        assert!(
            second_node
                .crop_ref
                .starts_with(&format!("assets/evidence/{second_evidence_id}/crops/"))
        );
        assert!(loaded.assets.contains_key(&first_node.crop_ref));
        assert!(loaded.assets.contains_key(&second_node.crop_ref));
        let namespaced_refined = namespaced_asset_ref(
            second_evidence_id.as_str(),
            &format!(
                "assets/masks/refined/{}",
                second_mask_ref.strip_prefix("assets/masks/").unwrap()
            ),
        );
        assert!(loaded.assets.contains_key(&namespaced_refined));

        let replay = open_project_snapshot(&project_dir).unwrap();
        assert_eq!(replay.evidence_id, second_evidence_id.to_string());
        assert_eq!(replay.refined_masks, 1);
        assert_eq!(replay.available_evidences.len(), 2);
        assert!(
            replay
                .available_evidences
                .iter()
                .find(|evidence| evidence.evidence_id == second_evidence_id.to_string())
                .unwrap()
                .is_latest
        );
        let first_replay =
            replay_project_snapshot(&project_dir, Some(first_evidence_id.as_str()), None).unwrap();
        assert_eq!(first_replay.evidence_id, first_evidence_id.to_string());
        assert_eq!(first_replay.refined_masks, 0);
        let error = replay_project_snapshot(&project_dir, Some("ev_missing"), None).unwrap_err();
        assert!(error.contains("evidence is unknown"), "{error}");
        let first_targets = vec!["ax:save".to_string()];
        let first_contract = ContractDraftParams {
            task_id: "task_first",
            evidence_id: first_evidence_id.as_str(),
            version_id: "v1",
            goal: "Inspect first evidence",
            target_ids: &first_targets,
            operation_kind: "inspect",
            forbidden: "Do not modify",
            completion_kind: "manual_confirmation",
            completion_expected: "Reviewed",
        };
        let preview =
            preview_project_contract_snapshot(&project_dir, &first_contract, 150).unwrap();
        assert_eq!(preview.status, "draft");
        assert_eq!(
            preview.evidence_id.as_deref(),
            Some(first_evidence_id.as_str())
        );
        let export_error = export_project_bundle_snapshot(
            &project_dir,
            &temp.path().join("first-evidence-export"),
            Some(first_evidence_id.as_str()),
            None,
            None,
            151,
        )
        .unwrap_err();
        assert!(export_error.contains(&format!("no approved task contract: {first_evidence_id}")));

        apply_node_correction(&second, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        save_project_snapshot(&second, &project_dir, 1_700_000_000_200).unwrap();
        let loaded = ProjectStore::load(&project_dir).unwrap();
        let second_record = loaded.document.archive().get(&second_evidence_id).unwrap();
        assert_eq!(second_record.corrections(&version_id).len(), 1);
        assert_eq!(
            second_record.corrections(&version_id)[0].operations.len(),
            1
        );
        assert!(
            loaded
                .document
                .archive()
                .get(&first_evidence_id)
                .unwrap()
                .corrections(&version_id)
                .is_empty()
        );

        apply_node_correction(&second, "ax:save", "note", |_| {
            CorrectionOperation::AddNote {
                target_id: "ax:save".into(),
                note: "Keep second note".into(),
            }
        })
        .unwrap();
        save_project_snapshot(&second, &project_dir, 1_700_000_000_300).unwrap();
        let loaded = ProjectStore::load(&project_dir).unwrap();
        let second_record = loaded.document.archive().get(&second_evidence_id).unwrap();
        assert_eq!(second_record.corrections(&version_id).len(), 2);
        assert_eq!(
            second_record
                .corrections(&version_id)
                .iter()
                .map(|layer| layer.operations.len())
                .sum::<usize>(),
            2
        );

        let original_structure = {
            let frozen = second.frozen.lock().unwrap();
            frozen.as_ref().unwrap().artifacts.structure.clone()
        };
        let mut corrections = second.corrections.lock().unwrap();
        let mut redo = second.redo_corrections.lock().unwrap();
        undo_last_correction_view(&original_structure, &mut corrections, &mut redo).unwrap();
        drop(redo);
        drop(corrections);
        let error = save_project_snapshot(&second, &project_dir, 1_700_000_000_400).unwrap_err();
        assert!(
            error.contains("cannot remove or rewrite persisted corrections"),
            "{error}"
        );
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3, 4]
        );
        assert_eq!(ProjectStore::load(&project_dir).unwrap().revision, 4);
    }

    #[test]
    fn loading_project_into_editor_edits_the_selected_version_in_place() {
        let first = frozen_state();
        let second = frozen_state_with_frame(50, 75);
        let second_evidence_id = {
            let frozen = second.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .capture
                .evidence
                .evidence_id()
                .clone()
        };
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("editable-project");
        save_project_snapshot(&first, &project_dir, 1_700_000_002_000).unwrap();
        save_project_snapshot(&second, &project_dir, 1_700_000_002_100).unwrap();

        let editor = state();
        let view = load_project_into_editor_snapshot(
            &editor,
            &project_dir,
            Some(second_evidence_id.as_str()),
            Some("v1"),
        )
        .unwrap();
        assert_eq!(view.evidence_id, second_evidence_id.to_string());
        assert!(
            view.nodes[0]
                .mask_ref
                .starts_with(&format!("assets/evidence/{second_evidence_id}/masks/"))
        );
        assert!(
            editor
                .frozen
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .capture
                .evidence
                .evidence_id()
                == &second_evidence_id
        );
        assert!(editor.corrections.lock().unwrap().is_empty());

        let namespaced_mask = view.nodes[0].mask_ref.clone();
        let mut refined = original_mask(&editor, &namespaced_mask).unwrap();
        let alpha = refined.alpha()[0];
        refined
            .set_alpha(0, 0, if alpha == 255 { 0 } else { 255 })
            .unwrap();
        editor
            .refined_masks
            .lock()
            .unwrap()
            .insert(namespaced_mask.clone(), refined);
        apply_node_correction(&editor, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        save_project_snapshot(&editor, &project_dir, 1_700_000_002_200).unwrap();

        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
        let version_id = VersionId::new("v1").unwrap();
        let archived = loaded.document.archive().get(&second_evidence_id).unwrap();
        assert_eq!(archived.corrections(&version_id).len(), 1);
        assert_eq!(archived.corrections(&version_id)[0].operations.len(), 1);
        let expected_refined =
            derived_mask_ref(&namespaced_mask, true, second_evidence_id.as_str()).unwrap();
        assert!(loaded.assets.contains_key(&expected_refined));
        let replay = open_project_snapshot(&project_dir).unwrap();
        assert_eq!(replay.evidence_id, second_evidence_id.to_string());
        assert_eq!(replay.corrections, 1);
        assert_eq!(replay.refined_masks, 1);
        assert_eq!(replay.structure.nodes[0].label.as_deref(), Some("Persist"));

        let editor = state();
        let view = load_project_into_editor_snapshot(
            &editor,
            &project_dir,
            Some(second_evidence_id.as_str()),
            Some("v1"),
        )
        .unwrap();
        assert_eq!(view.nodes[0].label.as_deref(), Some("Persist"));
        assert_eq!(editor.corrections.lock().unwrap().len(), 1);
        apply_node_correction(&editor, "ax:save", "note", |_| {
            CorrectionOperation::AddNote {
                target_id: "ax:save".into(),
                note: "Persisted after reload".into(),
            }
        })
        .unwrap();
        let saved = save_project_snapshot(&editor, &project_dir, 1_700_000_002_300).unwrap();
        assert_eq!(saved.refined_masks, 1);
        let loaded = ProjectStore::load(&project_dir).unwrap();
        let archived = loaded.document.archive().get(&second_evidence_id).unwrap();
        assert_eq!(archived.corrections(&version_id).len(), 2);
        assert_eq!(
            archived
                .corrections(&version_id)
                .iter()
                .map(|layer| layer.operations.len())
                .sum::<usize>(),
            2
        );
    }

    #[test]
    fn creates_child_version_from_editor_corrections_and_feedback() {
        let initial = frozen_state();
        let evidence_id = {
            let frozen = initial.frozen.lock().unwrap();
            frozen
                .as_ref()
                .unwrap()
                .capture
                .evidence
                .evidence_id()
                .clone()
        };
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("child-version-project");
        save_project_snapshot(&initial, &project_dir, 1_700_000_004_000).unwrap();

        let editor = state();
        load_project_into_editor_snapshot(
            &editor,
            &project_dir,
            Some(evidence_id.as_str()),
            Some("v1"),
        )
        .unwrap();
        apply_node_correction(&editor, "ax:save", "rename", |target| {
            CorrectionOperation::Rename {
                target_id: "ax:save".into(),
                before_label: target.label.clone(),
                after_label: "Persist".into(),
            }
        })
        .unwrap();
        apply_node_correction(&editor, "ax:save", "role", |target| {
            CorrectionOperation::SetRole {
                target_id: "ax:save".into(),
                before_role: target.role.clone(),
                after_role: "primary_action".into(),
            }
        })
        .unwrap();
        let child = create_project_child_version_snapshot(
            &editor,
            &project_dir,
            Some(evidence_id.as_str()),
            Some("v1"),
            "Saved too neutrally",
            "Clarify the primary action",
            1_700_000_004_100,
        )
        .unwrap();
        assert_eq!(child.revision, 2);
        assert_eq!(child.selected_version_id, "v2");
        assert_eq!(child.current_version_id, "v2");
        assert_eq!(child.versions, 2);
        assert_eq!(child.corrections, 2);
        assert_eq!(child.structure.nodes[0].label.as_deref(), Some("Persist"));
        assert_eq!(child.structure.nodes[0].role, "primary_action");
        assert_eq!(child.structure.nodes[0].provenance, "user_provided");
        assert!(editor.frozen.lock().unwrap().is_none());
        assert!(editor.edit_target.lock().unwrap().is_none());

        let loaded = ProjectStore::load(&project_dir).unwrap();
        let archived = loaded.document.archive().get(&evidence_id).unwrap();
        let parent = archived
            .versions()
            .get(&VersionId::new("v1").unwrap())
            .unwrap();
        let child = archived
            .versions()
            .get(&VersionId::new("v2").unwrap())
            .unwrap();
        assert_eq!(
            parent.tree_payload.nodes["ax:save"].label.as_deref(),
            Some("Save")
        );
        assert_eq!(parent.tree_payload.nodes["ax:save"].role, "button");
        assert_eq!(child.parent_version_id.as_ref().unwrap().as_str(), "v1");
        assert_eq!(
            child.tree_payload.nodes["ax:save"].label.as_deref(),
            Some("Save")
        );
        assert_eq!(child.tree_payload.nodes["ax:save"].role, "button");
        assert_eq!(
            child.tree_payload.nodes["ax:save"].provenance,
            Provenance::Observed
        );
        let child_versions = archived.corrections(&VersionId::new("v2").unwrap());
        assert_eq!(child_versions.len(), 1);
        assert_eq!(child_versions[0].operations.len(), 2);
        assert_eq!(child.generation.model_version, "local-correction-branch");
        assert_eq!(
            child.feedback.as_ref().unwrap().summary,
            "Saved too neutrally"
        );
        assert_eq!(
            child.feedback.as_ref().unwrap().details.as_deref(),
            Some("Clarify the primary action")
        );

        let unsupported = state();
        load_project_into_editor_snapshot(
            &unsupported,
            &project_dir,
            Some(evidence_id.as_str()),
            Some("v1"),
        )
        .unwrap();
        apply_node_correction(&unsupported, "ax:save", "note", |_| {
            CorrectionOperation::AddNote {
                target_id: "ax:save".into(),
                note: "correction-only note".into(),
            }
        })
        .unwrap();
        let child = create_project_child_version_snapshot(
            &unsupported,
            &project_dir,
            Some(evidence_id.as_str()),
            Some("v1"),
            "Need a child",
            "",
            1_700_000_004_200,
        )
        .unwrap();
        assert_eq!(child.revision, 3);
        assert_eq!(child.selected_version_id, "v3");
        assert_eq!(child.corrections, 1);
        assert_eq!(child.structure.nodes[0].notes, ["correction-only note"]);
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            [1, 2, 3]
        );
    }

    #[test]
    fn save_project_rejects_missing_state_missing_assets_and_wrong_hash() {
        let temp = tempfile::tempdir().unwrap();
        let empty_state = state();
        let error = save_project_input(&empty_state, " \t ", 1).unwrap_err();
        assert!(error.contains("must not be empty"), "{error}");
        let project_dir = temp.path().join("no-freeze");
        let error = save_project_input(&empty_state, project_dir.to_str().unwrap(), 1).unwrap_err();
        assert!(error.contains("no frozen evidence"), "{error}");
        assert!(!project_dir.exists());

        let broken_state = frozen_state();
        let missing_mask = {
            let mut frozen = broken_state.frozen.lock().unwrap();
            let frozen = frozen.as_mut().unwrap();
            let mask_ref = frozen
                .artifacts
                .assets
                .keys()
                .find(|path| path.starts_with("assets/masks/"))
                .unwrap()
                .clone();
            frozen.artifacts.assets.remove(&mask_ref);
            mask_ref
        };
        let project_dir = temp.path().join("missing-asset");
        let error = save_project_snapshot(&broken_state, &project_dir, 1).unwrap_err();
        assert!(error.contains("asset is missing"), "{error}");
        assert!(error.contains(&missing_mask), "{error}");
        assert!(!project_dir.exists());

        let wrong_hash_state = wrong_hash_state();
        let project_dir = temp.path().join("wrong-hash");
        let error = save_project_snapshot(&wrong_hash_state, &project_dir, 1).unwrap_err();
        assert!(error.contains("frame hash does not match"), "{error}");
        assert!(!project_dir.exists());
    }

    #[test]
    fn structure_view_preserves_identity_provenance_visibility_and_regions() {
        use std::collections::BTreeMap;

        use supernova_evidence::FrameId;
        use supernova_structure::{NormalizedRect, ObservedNode, UnknownRegion};

        let frame_id = FrameId::new("frame-1").unwrap();
        let node = ObservedNode {
            target_id: "ax:save".into(),
            frame_id: frame_id.clone(),
            parent_id: Some("window:1".into()),
            z_index: 3,
            role: "button".into(),
            label: Some("Save".into()),
            state: Some("enabled".into()),
            bbox: NormalizedRect::new(0.1, 0.2, 0.4, 0.5).unwrap(),
            mask_ref: "assets/masks/save.png".into(),
            crop_ref: "assets/crops/save.png".into(),
            visibility: Visibility::PartiallyOccluded,
            visible_ratio: 0.75,
            occluded_by: vec!["tooltip".into()],
            provenance: Provenance::Generated,
            confidence: 0.8,
        };
        let unknown = UnknownRegion {
            unknown_id: "unknown:1".into(),
            frame_id: frame_id.clone(),
            bbox: NormalizedRect::new(0.5, 0.5, 0.9, 0.9).unwrap(),
            mask_ref: "assets/masks/unknown.png".into(),
            reason: UnknownReason::Occluded,
            related_target_ids: vec!["ax:save".into()],
            provenance: Provenance::Unknown,
        };
        let structure = ObservedStructure {
            schema_version: supernova_structure::STRUCTURE_ENGINE_VERSION.into(),
            evidence_id: serde_json::from_value(serde_json::json!("ev-1")).unwrap(),
            primary_frame_id: frame_id.clone(),
            engine_version: "test-engine".into(),
            nodes: BTreeMap::from([(node.target_id.clone(), node)]),
            unknowns: BTreeMap::from([(unknown.unknown_id.clone(), unknown)]),
            analyzed_frame_ids: vec![frame_id],
            temporal: Default::default(),
        };

        let view = ObservedStructureView::from(&structure);
        assert_eq!(view.evidence_id, "ev-1");
        assert_eq!(view.nodes.len(), 1);
        assert_eq!(view.nodes[0].provenance, "generated");
        assert_eq!(view.nodes[0].visibility, "partially_occluded");
        assert_eq!(view.nodes[0].occluded_by, ["tooltip"]);
        assert_eq!(view.unknowns[0].provenance, "unknown");
        assert_eq!(view.unknowns[0].reason, "occluded");
        assert_eq!(view.unknowns[0].related_target_ids, ["ax:save"]);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["nodes"][0]["targetId"], "ax:save");
        assert_eq!(json["nodes"][0]["cropRef"], "assets/crops/save.png");
    }

    #[test]
    fn node_corrections_change_effective_view_only_and_mark_user_provided() {
        use std::collections::BTreeMap;

        use supernova_structure::{NormalizedRect, ObservedNode};

        let frame_id = supernova_evidence::FrameId::new("frame-rename").unwrap();
        let node = ObservedNode {
            target_id: "ax:submit".into(),
            frame_id: frame_id.clone(),
            parent_id: None,
            z_index: 1,
            role: "button".into(),
            label: Some("Save".into()),
            state: Some("enabled".into()),
            bbox: NormalizedRect::full(),
            mask_ref: "assets/masks/submit.png".into(),
            crop_ref: "assets/crops/submit.png".into(),
            visibility: Visibility::Visible,
            visible_ratio: 1.0,
            occluded_by: vec![],
            provenance: Provenance::Observed,
            confidence: 0.9,
        };
        let structure = ObservedStructure {
            schema_version: supernova_structure::STRUCTURE_ENGINE_VERSION.into(),
            evidence_id: serde_json::from_value(serde_json::json!("ev-rename")).unwrap(),
            primary_frame_id: frame_id.clone(),
            engine_version: "test".into(),
            nodes: BTreeMap::from([(node.target_id.clone(), node)]),
            unknowns: BTreeMap::new(),
            analyzed_frame_ids: vec![frame_id],
            temporal: Default::default(),
        };
        let rename = CorrectionRecord {
            operation_id: "rename-1".into(),
            operation: CorrectionOperation::Rename {
                target_id: "ax:submit".into(),
                before_label: Some("Save".into()),
                after_label: "Submit order".into(),
            },
        };
        let role = CorrectionRecord {
            operation_id: "role-2".into(),
            operation: CorrectionOperation::SetRole {
                target_id: "ax:submit".into(),
                before_role: Some("button".into()),
                after_role: "primary_action".into(),
            },
        };
        let state = CorrectionRecord {
            operation_id: "state-3".into(),
            operation: CorrectionOperation::SetState {
                target_id: "ax:submit".into(),
                before_state: Some("enabled".into()),
                after_state: None,
            },
        };
        let z = CorrectionRecord {
            operation_id: "z-order-4".into(),
            operation: CorrectionOperation::ReorderZ {
                target_id: "ax:submit".into(),
                before_z_index: Some(1),
                after_z_index: 7,
            },
        };
        let note = CorrectionRecord {
            operation_id: "note-5".into(),
            operation: CorrectionOperation::AddNote {
                target_id: "ax:submit".into(),
                note: "High-risk primary action".into(),
            },
        };
        let exclude = CorrectionRecord {
            operation_id: "exclude-6".into(),
            operation: CorrectionOperation::Exclude {
                target_id: "ax:submit".into(),
                excluded: true,
            },
        };
        let mut records = vec![rename, role, state, z, note, exclude];
        let effective = effective_tree(&structure, &records).unwrap();
        let view = structure_view(&structure, &effective);
        assert_eq!(view.nodes[0].label.as_deref(), Some("Submit order"));
        assert_eq!(view.nodes[0].role, "primary_action");
        assert_eq!(view.nodes[0].state, None);
        assert_eq!(view.nodes[0].z_index, Some(7));
        assert_eq!(view.nodes[0].notes, ["High-risk primary action"]);
        assert!(view.nodes[0].excluded);
        assert_eq!(view.nodes[0].provenance, "user_provided");
        let base = structure.nodes.get("ax:submit").unwrap();
        assert_eq!(base.label.as_deref(), Some("Save"));
        assert_eq!(base.role, "button");
        assert_eq!(base.state.as_deref(), Some("enabled"));
        assert_eq!(base.z_index, 1);
        let base_view = structure.to_structure_tree().unwrap();
        let base_target = base_view.targets.get("ax:submit").unwrap();
        assert!(base_target.notes.is_empty());
        assert!(!base_target.excluded);
        assert_eq!(base.provenance, Provenance::Observed);

        let mut redo = Vec::new();
        let undone = undo_last_correction_view(&structure, &mut records, &mut redo).unwrap();
        assert_eq!(records.len(), 5);
        assert!(!undone.nodes[0].excluded);
        assert_eq!(undone.nodes[0].notes, ["High-risk primary action"]);
        assert_eq!(undone.nodes[0].label.as_deref(), Some("Submit order"));
        let redone = redo_last_correction_view(&structure, &mut records, &mut redo).unwrap();
        assert_eq!(records.len(), 6);
        assert!(redo.is_empty());
        assert!(redone.nodes[0].excluded);
    }

    #[test]
    fn geometry_correction_updates_view_and_derived_targets_without_touching_base() {
        let state = frozen_state();
        let original_bbox = {
            let frozen = state.frozen.lock().unwrap();
            let node = &frozen.as_ref().unwrap().artifacts.structure.nodes["ax:save"];
            [
                node.bbox.x_min,
                node.bbox.y_min,
                node.bbox.x_max,
                node.bbox.y_max,
            ]
        };
        let after = normalized_bbox_to_fixed([0.1, 0.2, 0.8, 0.9]).unwrap();
        let view = apply_node_correction(&state, "ax:save", "geometry", |target| {
            CorrectionOperation::SetGeometry {
                target_id: "ax:save".into(),
                before_bbox: target.bbox,
                after_bbox: after,
            }
        })
        .unwrap();
        assert_eq!(view.nodes[0].bbox, [0.1, 0.2, 0.8, 0.9]);
        assert_eq!(view.nodes[0].provenance, "user_provided");
        let base = {
            let frozen = state.frozen.lock().unwrap();
            let node = &frozen.as_ref().unwrap().artifacts.structure.nodes["ax:save"];
            [
                node.bbox.x_min,
                node.bbox.y_min,
                node.bbox.x_max,
                node.bbox.y_max,
            ]
        };
        assert_eq!(base, original_bbox);

        let split = apply_direct_correction(
            &state,
            "split",
            CorrectionOperation::Split {
                target_id: "ax:save".into(),
                resulting_ids: vec!["left".into(), "right".into()],
            },
        )
        .unwrap();
        let left = split
            .derived_nodes
            .iter()
            .find(|node| node.target_id == "left")
            .unwrap();
        assert_eq!(left.bbox, None);
        let derived_geometry = apply_node_correction(&state, "left", "geometry-left", |target| {
            CorrectionOperation::SetGeometry {
                target_id: "left".into(),
                before_bbox: target.bbox,
                after_bbox: normalized_bbox_to_fixed([0.0, 0.0, 0.4, 0.5]).unwrap(),
            }
        })
        .unwrap();
        let left = derived_geometry
            .derived_nodes
            .iter()
            .find(|node| node.target_id == "left")
            .unwrap();
        assert_eq!(left.bbox, Some([0.0, 0.0, 0.4, 0.5]));
        assert_eq!(left.provenance, "user_provided");
        assert!(normalized_bbox_to_fixed([f64::NAN, 0.0, 0.5, 0.5]).is_none());
    }

    #[test]
    fn merge_and_split_views_distinguish_derived_targets_from_frozen_nodes() {
        use std::collections::BTreeMap;

        use supernova_structure::{NormalizedRect, ObservedNode};

        let frame_id = supernova_evidence::FrameId::new("frame-merge").unwrap();
        let make_node = |id: &str, x0: f64, x1: f64, label: &str| ObservedNode {
            target_id: id.into(),
            frame_id: frame_id.clone(),
            parent_id: None,
            z_index: 1,
            role: "button".into(),
            label: Some(label.into()),
            state: None,
            bbox: NormalizedRect::new(x0, 0.0, x1, 1.0).unwrap(),
            mask_ref: format!("assets/masks/{id}.png"),
            crop_ref: format!("assets/crops/{id}.png"),
            visibility: Visibility::Visible,
            visible_ratio: 1.0,
            occluded_by: vec![],
            provenance: Provenance::Observed,
            confidence: 0.9,
        };
        let nodes = [
            make_node("left", 0.0, 0.5, "Icon"),
            make_node("right", 0.5, 1.0, "Enable"),
        ];
        let structure = ObservedStructure {
            schema_version: supernova_structure::STRUCTURE_ENGINE_VERSION.into(),
            evidence_id: serde_json::from_value(serde_json::json!("ev-merge")).unwrap(),
            primary_frame_id: frame_id.clone(),
            engine_version: "test".into(),
            nodes: nodes
                .into_iter()
                .map(|node| (node.target_id.clone(), node))
                .collect::<BTreeMap<_, _>>(),
            unknowns: BTreeMap::new(),
            analyzed_frame_ids: vec![frame_id],
            temporal: Default::default(),
        };
        let merge = CorrectionRecord {
            operation_id: "merge-1".into(),
            operation: CorrectionOperation::Merge {
                target_ids: vec!["left".into(), "right".into()],
                resulting_id: "enable-group".into(),
                resulting_label: Some("Enable Group".into()),
            },
        };
        let merged = structure_view(&structure, &effective_tree(&structure, &[merge]).unwrap());
        assert!(merged.nodes.is_empty());
        assert_eq!(merged.derived_nodes.len(), 1);
        assert_eq!(merged.derived_nodes[0].target_id, "enable-group");
        assert_eq!(merged.derived_nodes[0].role.as_deref(), Some("group"));
        assert_eq!(merged.derived_nodes[0].provenance, "user_provided");

        let split = CorrectionRecord {
            operation_id: "split-1".into(),
            operation: CorrectionOperation::Split {
                target_id: "left".into(),
                resulting_ids: vec!["icon-part".into(), "label-part".into()],
            },
        };
        let split_view = structure_view(&structure, &effective_tree(&structure, &[split]).unwrap());
        assert_eq!(split_view.nodes.len(), 1);
        assert_eq!(split_view.nodes[0].target_id, "right");
        assert_eq!(split_view.derived_nodes.len(), 2);
        assert!(
            split_view
                .derived_nodes
                .iter()
                .all(|node| node.provenance == "user_provided")
        );
        assert_eq!(
            structure.nodes.len(),
            2,
            "frozen source nodes remain unchanged"
        );
    }

    fn release_test_public_key_pem(public_key: &VerifyingKey) -> String {
        let der = public_key.to_public_key_der().unwrap();
        format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            BASE64_STANDARD.encode(der.as_bytes())
        )
    }

    fn signed_release_fixture(
        temp: &tempfile::TempDir,
        version: &str,
        target: &str,
    ) -> (PathBuf, PathBuf, PathBuf, ReleaseManifest) {
        use ed25519_dalek::{Signer, SigningKey};

        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let public_key_pem = release_test_public_key_pem(&signing_key.verifying_key());
        let artifact_bytes = b"release-artifact-payload";
        let artifact_path = temp.path().join("Supernova-test.zip");
        std::fs::write(&artifact_path, artifact_bytes).unwrap();
        let mut manifest = ReleaseManifest {
            schema_version: RELEASE_MANIFEST_SCHEMA.into(),
            product: RELEASE_PRODUCT.into(),
            channel: "internal".into(),
            target: target.into(),
            version: version.into(),
            published_at_ms: 1_234,
            artifact: ReleaseManifestArtifact {
                file_name: "Supernova-test.zip".into(),
                size: artifact_bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(artifact_bytes)),
            },
            signature: ReleaseManifestSignature {
                algorithm: "ed25519".into(),
                key_id: release_key_id(&signing_key.verifying_key()).unwrap(),
                value: String::new(),
            },
            notes: Some("internal drill".into()),
        };
        let canonical = serde_json::to_vec(&unsigned_release_payload(&manifest)).unwrap();
        let signature: Signature = signing_key.sign(&canonical);
        manifest.signature.value = BASE64_STANDARD.encode(signature.to_bytes());
        let manifest_path = temp.path().join(format!("release-{version}.json"));
        let public_key_path = temp.path().join(format!("public-{version}.pem"));
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        std::fs::write(&public_key_path, public_key_pem).unwrap();
        (manifest_path, public_key_path, artifact_path, manifest)
    }

    #[test]
    fn verifies_signed_release_updates_and_version_order() {
        let temp = tempfile::tempdir().unwrap();
        let target = current_release_target();
        let (manifest_path, public_key_path, artifact_path, manifest) =
            signed_release_fixture(&temp, "0.1.0-alpha.3", target);
        let expected_payload = format!(
            "{{\"schemaVersion\":\"supernova.release-manifest/v1\",\"product\":\"Supernova\",\"channel\":\"internal\",\"target\":\"{target}\",\"version\":\"0.1.0-alpha.3\",\"publishedAtMs\":1234,\"artifact\":{{\"fileName\":\"Supernova-test.zip\",\"size\":24,\"sha256\":\"{}\"}},\"notes\":\"internal drill\"}}",
            manifest.artifact.sha256
        );
        assert_eq!(
            String::from_utf8(serde_json::to_vec(&unsigned_release_payload(&manifest)).unwrap())
                .unwrap(),
            expected_payload
        );
        let verified =
            verify_release_update_snapshot(&manifest_path, &public_key_path, &artifact_path)
                .unwrap();
        assert_eq!(verified.version, "0.1.0-alpha.3");
        assert_eq!(verified.current_version, env!("CARGO_PKG_VERSION"));
        assert!(verified.available);
        assert_eq!(verified.artifact_size, 24);
        assert_eq!(verified.artifact_sha256, manifest.artifact.sha256);
        assert_eq!(verified.key_id, manifest.signature.key_id);

        let older = signed_release_fixture(&temp, "0.1.0-alpha.1", target);
        let older_verified = verify_release_update_snapshot(&older.0, &older.1, &older.2).unwrap();
        assert!(!older_verified.available);
        let current = signed_release_fixture(&temp, env!("CARGO_PKG_VERSION"), target);
        assert!(
            !verify_release_update_snapshot(&current.0, &current.1, &current.2)
                .unwrap()
                .available
        );
    }

    #[test]
    fn rejects_tampered_release_updates_and_wrong_targets() {
        let temp = tempfile::tempdir().unwrap();
        let target = current_release_target();
        let (manifest_path, public_key_path, artifact_path, manifest) =
            signed_release_fixture(&temp, "0.1.0-alpha.3", target);

        let mut tampered = manifest.clone();
        tampered.version = "0.1.0-alpha.4".into();
        let tampered_path = temp.path().join("tampered-version.json");
        std::fs::write(&tampered_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(
            verify_release_update_snapshot(&tampered_path, &public_key_path, &artifact_path)
                .unwrap_err()
                .contains("signature is invalid")
        );

        let wrong_key = temp.path().join("wrong-public.pem");
        use ed25519_dalek::SigningKey;
        let wrong_pem =
            release_test_public_key_pem(&SigningKey::from_bytes(&[8u8; 32]).verifying_key());
        std::fs::write(&wrong_key, wrong_pem).unwrap();
        assert!(
            verify_release_update_snapshot(&manifest_path, &wrong_key, &artifact_path)
                .unwrap_err()
                .contains("keyId does not match")
        );

        let mut artifact_bytes = std::fs::read(&artifact_path).unwrap();
        artifact_bytes[0] = b'X';
        std::fs::write(&artifact_path, artifact_bytes).unwrap();
        assert!(
            verify_release_update_snapshot(&manifest_path, &public_key_path, &artifact_path)
                .unwrap_err()
                .contains("artifact sha256 mismatch")
        );

        let mismatched_target = if target == "macos-arm64" {
            "windows-x86_64"
        } else {
            "macos-arm64"
        };
        let mismatched = signed_release_fixture(&temp, "0.1.0-alpha.3", mismatched_target);
        assert!(
            verify_release_update_snapshot(&mismatched.0, &mismatched.1, &mismatched.2)
                .unwrap_err()
                .contains("release target mismatch")
        );

        let mut unknown = serde_json::to_value(&manifest).unwrap();
        unknown["extra"] = serde_json::json!(true);
        let unknown_path = temp.path().join("unknown-field.json");
        std::fs::write(&unknown_path, serde_json::to_vec(&unknown).unwrap()).unwrap();
        assert!(
            verify_release_update_snapshot(&unknown_path, &public_key_path, &artifact_path)
                .unwrap_err()
                .contains("unknown field")
        );
        assert!(
            verify_release_update(String::new(), String::new(), String::new())
                .unwrap_err()
                .contains("paths are required")
        );
    }

    #[test]
    fn local_model_preferences_persist_and_drive_real_model_ops_status() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config/model-preferences.json");
        let state = LocalModelOpsState::load(Some(path.clone()), 10);
        let initial = model_ops_status_snapshot(&state).unwrap();
        assert!(initial.active_model.is_none());
        assert!(initial.canary_model.is_none());
        assert!(initial.candidate_models.is_empty());
        assert_eq!(initial.release_count, 0);
        assert!(initial.auto_update);
        assert!(!initial.cloud_inference_authorized);
        assert!(!initial.training_authorized);
        assert!(initial.preference_error.is_none());

        let disabled = set_model_auto_update_snapshot(&state, false, 20).unwrap();
        assert!(!disabled.auto_update);
        assert_eq!(load_local_model_auto_update(&path).unwrap(), Some(false));
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["schemaVersion"], LOCAL_MODEL_PREFERENCE_SCHEMA);
        assert_eq!(saved["autoUpdate"], false);

        let reloaded = LocalModelOpsState::load(Some(path.clone()), 30);
        assert!(!model_ops_status_snapshot(&reloaded).unwrap().auto_update);
        assert!(
            set_model_auto_update_snapshot(&reloaded, true, 40)
                .unwrap()
                .auto_update
        );
        assert_eq!(load_local_model_auto_update(&path).unwrap(), Some(true));
    }

    #[test]
    fn local_model_preferences_fail_closed_on_read_and_write_errors() {
        let temp = tempfile::tempdir().unwrap();
        let corrupt = temp.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not-json").unwrap();
        let state = LocalModelOpsState::load(Some(corrupt.clone()), 10);
        let status = model_ops_status_snapshot(&state).unwrap();
        assert!(!status.auto_update);
        assert!(
            status
                .preference_error
                .as_deref()
                .unwrap()
                .contains("model preference JSON is invalid")
        );
        let repaired = set_model_auto_update_snapshot(&state, true, 20).unwrap();
        assert!(repaired.auto_update);
        assert!(repaired.preference_error.is_none());
        assert_eq!(load_local_model_auto_update(&corrupt).unwrap(), Some(true));

        let wrong_schema = temp.path().join("wrong-schema.json");
        std::fs::write(
            &wrong_schema,
            br#"{"schemaVersion":"other/v1","autoUpdate":false}"#,
        )
        .unwrap();
        assert!(
            load_local_model_auto_update(&wrong_schema)
                .unwrap_err()
                .contains("schema is invalid")
        );
        let unknown_field = temp.path().join("unknown-field.json");
        std::fs::write(
            &unknown_field,
            br#"{"schemaVersion":"supernova.model-preferences/v1","autoUpdate":true,"extra":1}"#,
        )
        .unwrap();
        assert!(
            load_local_model_auto_update(&unknown_field)
                .unwrap_err()
                .contains("unknown field")
        );
        let oversized = temp.path().join("oversized.json");
        std::fs::write(&oversized, vec![b' '; 64 * 1024 + 1]).unwrap();
        assert!(
            load_local_model_auto_update(&oversized)
                .unwrap_err()
                .contains("exceeds 64 KiB")
        );

        let blocked_parent = temp.path().join("blocked");
        std::fs::write(&blocked_parent, b"file blocks directory").unwrap();
        let blocked =
            LocalModelOpsState::load(Some(blocked_parent.join("model-preferences.json")), 10);
        assert!(model_ops_status_snapshot(&blocked).unwrap().auto_update);
        assert!(set_model_auto_update_snapshot(&blocked, false, 20).is_err());
        let unchanged = model_ops_status_snapshot(&blocked).unwrap();
        assert!(unchanged.auto_update);
        assert!(unchanged.preference_error.is_some());
    }

    #[test]
    fn stages_and_rolls_back_verified_releases_with_node_compatible_state() {
        let temp = tempfile::tempdir().unwrap();
        let target = current_release_target();
        let state_dir = temp.path().join("release-state");
        let first = signed_release_fixture(&temp, "0.1.0-alpha.3", target);
        let staged =
            stage_verified_release_snapshot(&first.0, &first.1, &first.2, &state_dir, 10).unwrap();
        assert_eq!(staged.active.version, "0.1.0-alpha.3");
        assert!(staged.previous.is_none());
        assert_eq!(staged.history.len(), 1);
        assert_eq!(staged.history[0].action, "stage");
        assert!(state_dir.join(&staged.active.artifact_path).exists());
        let state_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_dir.join("state.json")).unwrap()).unwrap();
        assert_eq!(state_json["schemaVersion"], LOCAL_RELEASE_STATE_SCHEMA);
        assert_eq!(
            state_json["active"]["artifactPath"],
            staged.active.artifact_path
        );

        let error = stage_verified_release_snapshot(&first.0, &first.1, &first.2, &state_dir, 11)
            .unwrap_err();
        assert!(error.contains("version must increase"), "{error}");

        let second = signed_release_fixture(&temp, "0.1.0-alpha.4", target);
        let staged_second =
            stage_verified_release_snapshot(&second.0, &second.1, &second.2, &state_dir, 20)
                .unwrap();
        assert_eq!(staged_second.active.version, "0.1.0-alpha.4");
        assert_eq!(
            staged_second.previous.as_ref().unwrap().version,
            "0.1.0-alpha.3"
        );
        assert_eq!(staged_second.history.len(), 2);
        assert_eq!(
            get_staged_release_status_snapshot(&state_dir)
                .unwrap()
                .active
                .version,
            "0.1.0-alpha.4"
        );

        let previous = staged_second.previous.as_ref().unwrap();
        let previous_path = state_dir.join(
            previous
                .artifact_path
                .replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        let previous_bytes = std::fs::read(&previous_path).unwrap();
        std::fs::write(&previous_path, b"corrupt previous release").unwrap();
        let error = rollback_staged_release_snapshot(&state_dir, 30).unwrap_err();
        assert!(
            error.contains("stored release artifact is corrupt"),
            "{error}"
        );
        let unchanged = load_local_release_state(&state_dir).unwrap().unwrap();
        assert_eq!(unchanged.active.version, "0.1.0-alpha.4");
        assert_eq!(unchanged.history.len(), 2);

        std::fs::write(&previous_path, previous_bytes).unwrap();
        let rolled_back = rollback_staged_release_snapshot(&state_dir, 40).unwrap();
        assert_eq!(rolled_back.active.version, "0.1.0-alpha.3");
        assert_eq!(
            rolled_back.previous.as_ref().unwrap().version,
            "0.1.0-alpha.4"
        );
        assert_eq!(rolled_back.history.len(), 3);
        assert_eq!(rolled_back.history[2].action, "rollback");
        assert!(verify_stored_release_artifact(&state_dir, &rolled_back.active).is_ok());
    }

    #[test]
    fn ui_language_maps_native_window_titles() {
        assert_eq!(localized_window_title("zh-CN").unwrap(), "Supernova 捕获");
        assert_eq!(localized_window_title("en").unwrap(), "Supernova Capture");
        assert!(
            localized_window_title("fr")
                .unwrap_err()
                .contains("unsupported UI language")
        );
    }

    #[test]
    fn native_path_picker_validates_titles_kinds_and_utf8_paths() {
        assert_eq!(
            dialog_title("  Select project folder  ").unwrap(),
            "Select project folder"
        );
        assert!(
            dialog_title("   ")
                .unwrap_err()
                .contains("must not be empty")
        );
        assert!(
            dialog_title(&"x".repeat(81))
                .unwrap_err()
                .contains("exceeds 80 characters")
        );
        assert_eq!(
            serde_json::from_str::<NativePathPickerKind>("\"directory\"").unwrap(),
            NativePathPickerKind::Directory
        );
        assert_eq!(
            serde_json::from_str::<NativePathPickerKind>("\"json_file\"").unwrap(),
            NativePathPickerKind::JsonFile
        );
        let selected =
            selected_path_string(FilePath::Path(PathBuf::from("/private/tmp/candidate.json")))
                .unwrap();
        assert_eq!(selected, "/private/tmp/candidate.json");
    }

    #[cfg(unix)]
    #[test]
    fn native_path_picker_rejects_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;
        let invalid = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff]));
        assert_eq!(
            selected_path_string(FilePath::Path(invalid)).unwrap_err(),
            "selected path is not valid UTF-8"
        );
    }

    #[test]
    fn tray_menu_ids_dispatch_to_expected_commands() {
        assert_eq!(
            tray_menu_command("tray-pause"),
            TrayMenuCommand::Action(CaptureAction::Pause)
        );
        assert_eq!(
            tray_menu_command("tray-resume"),
            TrayMenuCommand::Action(CaptureAction::Resume)
        );
        assert_eq!(
            tray_menu_command("tray-clear"),
            TrayMenuCommand::Action(CaptureAction::Clear)
        );
        assert_eq!(tray_menu_command("tray-show"), TrayMenuCommand::Show);
        assert_eq!(tray_menu_command("tray-quit"), TrayMenuCommand::Quit);
        assert_eq!(tray_menu_command("unknown"), TrayMenuCommand::Ignore);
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
