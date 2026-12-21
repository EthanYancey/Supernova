use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use supernova_task_contract::{
    ContractError, ContractStatus, OperationKind, TASK_SCHEMA_VERSION, TaskContract, TaskId,
};
use thiserror::Error;

pub const CONTEXT_ROOT_NAME: &str = ".supernova";
pub const TASKS_DIRECTORY: &str = "tasks";
pub const INDEX_SCHEMA_VERSION: &str = "supernova.task-index/v1";
const REQUIRED_ASSETS: [&str; 2] = ["annotated.png", "evidence.png"];
const RESERVED_ASSET_PATHS: [&str; 3] = ["manifest.json", "task.json", "task.md"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAsset {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedBundle {
    pub task_id: TaskId,
    pub bundle_dir: PathBuf,
    pub task_json_path: PathBuf,
    pub task_markdown_path: PathBuf,
    pub manifest_path: PathBuf,
    pub clipboard_reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "BundleManifestWire", into = "BundleManifestWire")]
pub struct BundleManifest {
    pub schema_version: String,
    pub task_id: TaskId,
    pub status: ContractStatus,
    pub canonical_contract: String,
    pub human_projection: String,
    pub generated_at_ms: i64,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundleManifestWire {
    schema_version: String,
    task_id: TaskId,
    status: ContractStatus,
    canonical_contract: String,
    human_projection: String,
    generated_at_ms: i64,
    files: Vec<ManifestFile>,
}

impl TryFrom<BundleManifestWire> for BundleManifest {
    type Error = BridgeError;

    fn try_from(wire: BundleManifestWire) -> Result<Self, Self::Error> {
        let manifest = Self {
            schema_version: wire.schema_version,
            task_id: wire.task_id,
            status: wire.status,
            canonical_contract: wire.canonical_contract,
            human_projection: wire.human_projection,
            generated_at_ms: wire.generated_at_ms,
            files: wire.files,
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

impl From<BundleManifest> for BundleManifestWire {
    fn from(manifest: BundleManifest) -> Self {
        Self {
            schema_version: manifest.schema_version,
            task_id: manifest.task_id,
            status: manifest.status,
            canonical_contract: manifest.canonical_contract,
            human_projection: manifest.human_projection,
            generated_at_ms: manifest.generated_at_ms,
            files: manifest.files,
        }
    }
}

impl BundleManifest {
    fn validate(&self) -> Result<(), BridgeError> {
        if self.schema_version != TASK_SCHEMA_VERSION {
            return Err(BridgeError::UnsupportedManifestVersion(
                self.schema_version.clone(),
            ));
        }
        if self.status != ContractStatus::Approved
            || self.canonical_contract != "task.json"
            || self.human_projection != "task.md"
        {
            return Err(BridgeError::InvalidManifest);
        }
        let mut paths = BTreeSet::new();
        for file in &self.files {
            validate_relative_path(&file.path)?;
            if !paths.insert(file.path.to_ascii_lowercase()) {
                return Err(BridgeError::DuplicateManifestPath(file.path.clone()));
            }
            if file.sha256.len() != 64 || !file.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(BridgeError::InvalidManifestHash(file.path.clone()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub task_id: TaskId,
    pub title: String,
    pub status: ContractStatus,
    pub bundle_path: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "TaskIndexWire", into = "TaskIndexWire")]
pub struct TaskIndex {
    pub schema_version: String,
    pub tasks: Vec<IndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TaskIndexWire {
    schema_version: String,
    tasks: Vec<IndexEntry>,
}

impl TryFrom<TaskIndexWire> for TaskIndex {
    type Error = BridgeError;

    fn try_from(wire: TaskIndexWire) -> Result<Self, Self::Error> {
        let index = Self {
            schema_version: wire.schema_version,
            tasks: wire.tasks,
        };
        index.validate()?;
        Ok(index)
    }
}

impl From<TaskIndex> for TaskIndexWire {
    fn from(index: TaskIndex) -> Self {
        Self {
            schema_version: index.schema_version,
            tasks: index.tasks,
        }
    }
}

impl TaskIndex {
    fn validate(&self) -> Result<(), BridgeError> {
        if self.schema_version != INDEX_SCHEMA_VERSION {
            return Err(BridgeError::UnsupportedIndexVersion(
                self.schema_version.clone(),
            ));
        }
        let mut ids = BTreeSet::new();
        for entry in &self.tasks {
            if !entry.status.is_searchable() {
                return Err(BridgeError::UnapprovedIndexEntry(entry.task_id.clone()));
            }
            if !ids.insert(&entry.task_id) {
                return Err(BridgeError::DuplicateIndexEntry(entry.task_id.clone()));
            }
            validate_relative_path(&entry.bundle_path)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct ContextBridge;

impl ContextBridge {
    pub fn publish(
        context_root: &Path,
        contract: &TaskContract,
        assets: Vec<BundleAsset>,
    ) -> Result<PublishedBundle, BridgeError> {
        contract.validate()?;
        if contract.status() != ContractStatus::Approved {
            return Err(BridgeError::ContractNotApproved(contract.status()));
        }
        validate_assets(&assets)?;
        validate_referenced_assets(contract, &assets)?;

        let tasks_root = context_root.join(CONTEXT_ROOT_NAME).join(TASKS_DIRECTORY);
        fs::create_dir_all(&tasks_root)?;
        let _lock = IndexLock::acquire(&tasks_root)?;
        let bundle_dir = tasks_root.join(contract.contract_id().as_str());
        if bundle_dir.exists() {
            return Err(BridgeError::BundleAlreadyExists(
                contract.contract_id().clone(),
            ));
        }

        let temporary_dir = tasks_root.join(format!(
            ".{}.tmp-{}-{}",
            contract.contract_id(),
            std::process::id(),
            timestamp_suffix()
        ));
        fs::create_dir(&temporary_dir)?;

        let result = write_bundle(&temporary_dir, contract, &assets);
        if let Err(error) = result {
            return Err(cleanup_after_error(&temporary_dir, error, "bundle write"));
        }
        if let Err(error) = fs::rename(&temporary_dir, &bundle_dir) {
            return Err(cleanup_after_error(
                &temporary_dir,
                error.into(),
                "bundle rename",
            ));
        }

        let task_json_path = bundle_dir.join("task.json");
        let task_markdown_path = bundle_dir.join("task.md");
        let manifest_path = bundle_dir.join("manifest.json");
        let entry = IndexEntry {
            task_id: contract.contract_id().clone(),
            title: contract
                .goal()
                .map(|goal| single_line(&goal.text))
                .unwrap_or_else(|| contract.contract_id().to_string()),
            status: ContractStatus::Approved,
            bundle_path: format!(
                "{CONTEXT_ROOT_NAME}/{TASKS_DIRECTORY}/{}",
                contract.contract_id()
            ),
            updated_at_ms: contract.updated_at_ms(),
        };
        if let Err(error) = upsert_index(&tasks_root, entry) {
            return Err(cleanup_after_error(&bundle_dir, error, "index update"));
        }

        let clipboard_reference = format!(
            "Supernova approved task {} — read {}",
            contract.contract_id(),
            task_markdown_path.to_string_lossy()
        );
        Ok(PublishedBundle {
            task_id: contract.contract_id().clone(),
            bundle_dir,
            task_json_path,
            task_markdown_path,
            manifest_path,
            clipboard_reference,
        })
    }
}

fn cleanup_after_error(path: &Path, error: BridgeError, operation: &str) -> BridgeError {
    match fs::remove_dir_all(path) {
        Ok(()) => error,
        Err(cleanup_error) => BridgeError::CleanupFailed {
            operation: operation.into(),
            original: error.to_string(),
            cleanup: cleanup_error.to_string(),
        },
    }
}

struct IndexLock {
    path: PathBuf,
}

impl IndexLock {
    fn acquire(tasks_root: &Path) -> Result<Self, BridgeError> {
        let path = tasks_root.join(".index.lock");
        if try_acquire_lock(&path)? {
            return Ok(Self { path });
        }

        let stale = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age > Duration::from_secs(15 * 60));
        if stale {
            fs::remove_file(&path)?;
            if try_acquire_lock(&path)? {
                return Ok(Self { path });
            }
        }
        Err(BridgeError::IndexLocked)
    }
}

fn try_acquire_lock(path: &Path) -> Result<bool, io::Error> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn write_bundle(
    directory: &Path,
    contract: &TaskContract,
    assets: &[BundleAsset],
) -> Result<(), BridgeError> {
    let task_json = serde_json::to_vec_pretty(contract)
        .map_err(|error| BridgeError::Serialization(error.to_string()))?;
    let task_markdown = render_markdown(contract);

    let mut files = BTreeMap::<String, Vec<u8>>::new();
    files.insert("task.json".into(), task_json);
    files.insert("task.md".into(), task_markdown.into_bytes());
    for asset in assets {
        files.insert(asset.path.clone(), asset.bytes.clone());
    }

    let mut manifest_files = Vec::new();
    for (relative_path, bytes) in &files {
        let destination = directory.join(relative_path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&destination, bytes)?;
        manifest_files.push(ManifestFile {
            path: relative_path.clone(),
            bytes: bytes.len() as u64,
            sha256: sha256(bytes),
        });
    }

    let manifest = BundleManifest {
        schema_version: TASK_SCHEMA_VERSION.into(),
        task_id: contract.contract_id().clone(),
        status: contract.status(),
        canonical_contract: "task.json".into(),
        human_projection: "task.md".into(),
        generated_at_ms: contract.updated_at_ms(),
        files: manifest_files,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| BridgeError::Serialization(error.to_string()))?;
    fs::write(directory.join("manifest.json"), manifest_bytes)?;
    Ok(())
}

fn upsert_index(tasks_root: &Path, entry: IndexEntry) -> Result<(), BridgeError> {
    let index_path = tasks_root.join("index.json");
    let mut index = if index_path.exists() {
        let bytes = fs::read(&index_path)?;
        let index: TaskIndex = serde_json::from_slice(&bytes)
            .map_err(|error| BridgeError::InvalidIndex(error.to_string()))?;
        index.validate()?;
        index
    } else {
        TaskIndex {
            schema_version: INDEX_SCHEMA_VERSION.into(),
            tasks: Vec::new(),
        }
    };
    if index
        .tasks
        .iter()
        .any(|existing| existing.task_id == entry.task_id)
    {
        return Err(BridgeError::DuplicateIndexEntry(entry.task_id));
    }
    index.tasks.push(entry);
    index
        .tasks
        .sort_by(|left, right| left.task_id.cmp(&right.task_id));
    index.validate()?;

    let bytes = serde_json::to_vec_pretty(&index)
        .map_err(|error| BridgeError::Serialization(error.to_string()))?;
    let temporary_path = tasks_root.join(format!(
        ".index.json.tmp-{}-{}",
        std::process::id(),
        timestamp_suffix()
    ));
    fs::write(&temporary_path, bytes)?;
    fs::rename(temporary_path, index_path)?;
    Ok(())
}

fn render_markdown(contract: &TaskContract) -> String {
    let mut output = String::new();
    output.push_str("---\n");
    output.push_str(&format!("schema: {}\n", TASK_SCHEMA_VERSION));
    output.push_str(&format!("task_id: {}\n", contract.contract_id()));
    output.push_str(&format!("status: {}\n", status_name(contract.status())));
    output.push_str("contract: ./task.json\n");
    output.push_str("---\n\n");
    output.push_str(&format!(
        "# {}\n\n",
        contract
            .goal()
            .map(|goal| single_line(&goal.text))
            .unwrap_or_else(|| contract.contract_id().to_string())
    ));
    output.push_str("## Goal\n\n");
    if let Some(goal) = contract.goal() {
        output.push_str(&format!(
            "- {} ({})\n",
            goal.text,
            provenance_name(goal.provenance)
        ));
    }
    output.push_str("\n## Targets\n\n");
    for target in contract.targets() {
        output.push_str(&format!(
            "- `{}` — frame `{}`, bbox `[{:.4}, {:.4}, {:.4}, {:.4}]`",
            target.target_id,
            target.frame_id,
            target.bbox.x_min,
            target.bbox.y_min,
            target.bbox.x_max,
            target.bbox.y_max
        ));
        output.push_str(&format!(
            ", crop `{}`, mask `{}`",
            target.crop_ref, target.mask_ref
        ));
        output.push('\n');
    }
    output.push_str("\n## Operation\n\n");
    if let Some(operation) = contract.operation() {
        output.push_str(&format!(
            "- {} on {}\n",
            operation_name(&operation.kind),
            operation.target_ids.join(", ")
        ));
    }
    output.push_str("\n## Scope\n\n");
    if let Some(scope) = contract.scope() {
        output.push_str(&format!(
            "- Include: {}\n- Exclude: {}\n",
            display_ids(&scope.include_target_ids),
            display_ids(&scope.exclude_target_ids)
        ));
    }
    output.push_str("\n## Forbidden\n\n");
    if let Some(forbidden) = contract.forbidden() {
        if forbidden.is_empty() {
            output.push_str("- Explicitly none\n");
        } else {
            for constraint in forbidden {
                output.push_str(&format!("- {}\n", constraint.description.text));
            }
        }
    }
    output.push_str("\n## Completion criteria\n\n");
    for criterion in contract.completion_criteria() {
        output.push_str(&format!("- {}\n", completion_text(criterion)));
    }
    output.push_str("\n## Evidence\n\n");
    if let Some(evidence) = contract.evidence() {
        output.push_str(&format!(
            "- evidence_id: `{}`\n- content_hash: `{}`\n- primary_frame: `{}`\n- primary_size: {}×{}\n- coordinate_space: {}\n- primary_asset: `{}`\n- primary_asset_sha256: `{}`\n",
            evidence.evidence_id,
            evidence.evidence_hash,
            evidence.primary_frame_id,
            evidence.primary_size.width,
            evidence.primary_size.height,
            coordinate_space_name(evidence.coordinate_space),
            evidence.primary_asset_ref,
            evidence.primary_asset_sha256
        ));
    }
    output.push_str("\n## Unknowns and clarification\n\n");
    if contract.unknowns().is_empty() {
        output.push_str("- No unresolved unknowns\n");
    } else {
        for unknown in contract.unknowns() {
            output.push_str(&format!("- {}\n", unknown.description));
        }
    }
    output.push_str("\n> `task.json` is the canonical machine-readable contract; `task.md` is generated from the same data.\n");
    output
}

fn completion_text(criterion: &supernova_task_contract::CompletionCriterion) -> String {
    use supernova_task_contract::CompletionCriterion;
    match criterion {
        CompletionCriterion::ObjectExists { target_id, .. } => {
            format!("`{target_id}` exists")
        }
        CompletionCriterion::ObjectDisappeared { target_id, .. } => {
            format!("`{target_id}` disappeared")
        }
        CompletionCriterion::TextMatches {
            target_id,
            expected,
            ..
        } => format!("`{target_id}` text equals `{expected}`"),
        CompletionCriterion::StateEquals {
            target_id,
            expected,
            ..
        } => format!("`{target_id}` state equals `{expected}`"),
        CompletionCriterion::ValueEquals {
            target_id,
            expected,
            ..
        } => format!("`{target_id}` value equals `{expected}`"),
        CompletionCriterion::ScreenshotDelta {
            region_id,
            expectation,
            ..
        } => format!("region `{region_id}` screenshot change: {expectation}"),
        CompletionCriterion::ManualConfirmation { description, .. } => {
            format!("Manual confirmation required: {description}")
        }
    }
}

fn validate_assets(assets: &[BundleAsset]) -> Result<(), BridgeError> {
    let mut case_insensitive_paths = BTreeSet::new();
    let mut exact_paths = BTreeSet::new();
    for asset in assets {
        validate_relative_path(&asset.path)?;
        if RESERVED_ASSET_PATHS.contains(&asset.path.as_str()) {
            return Err(BridgeError::ReservedAssetPath(asset.path.clone()));
        }
        if !case_insensitive_paths.insert(asset.path.to_ascii_lowercase()) {
            return Err(BridgeError::DuplicateAssetPath(asset.path.clone()));
        }
        exact_paths.insert(asset.path.as_str());
    }
    for required in REQUIRED_ASSETS {
        if !exact_paths.contains(required) {
            return Err(BridgeError::MissingRequiredAsset(required.into()));
        }
    }
    Ok(())
}

fn validate_referenced_assets(
    contract: &TaskContract,
    assets: &[BundleAsset],
) -> Result<(), BridgeError> {
    let by_path: BTreeMap<_, _> = assets
        .iter()
        .map(|asset| (asset.path.as_str(), asset))
        .collect();
    for target in contract.targets() {
        for referenced in [&target.mask_ref, &target.crop_ref] {
            if !by_path.contains_key(referenced.as_str()) {
                return Err(BridgeError::MissingReferencedAsset(referenced.clone()));
            }
        }
    }
    if let Some(evidence) = contract.evidence() {
        let asset = by_path
            .get(evidence.primary_asset_ref.as_str())
            .ok_or_else(|| {
                BridgeError::MissingReferencedAsset(evidence.primary_asset_ref.clone())
            })?;
        if sha256(&asset.bytes) != evidence.primary_asset_sha256 {
            return Err(BridgeError::EvidenceAssetHashMismatch);
        }
    }
    Ok(())
}

fn validate_relative_path(path: &str) -> Result<(), BridgeError> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(|character| character.is_control())
    {
        return Err(BridgeError::InvalidRelativePath(path.into()));
    }
    let parsed = Path::new(path);
    let components: Vec<_> = parsed.components().collect();
    if parsed.is_absolute()
        || components.is_empty()
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
        || path
            .split('/')
            .any(|component| component.is_empty() || component.ends_with(['.', ' ']))
        || path.split('/').any(is_windows_reserved_name)
    {
        return Err(BridgeError::InvalidRelativePath(path.into()));
    }
    Ok(())
}

fn is_windows_reserved_name(component: &str) -> bool {
    let base = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|number| number.len() == 1 && matches!(number.as_bytes()[0], b'1'..=b'9'))
}

fn display_ids(ids: &[String]) -> String {
    if ids.is_empty() {
        "None".into()
    } else {
        ids.join(", ")
    }
}

fn status_name(status: ContractStatus) -> &'static str {
    match status {
        ContractStatus::Draft => "draft",
        ContractStatus::RequiresClarification => "requires_clarification",
        ContractStatus::Approved => "approved",
    }
}

fn provenance_name(provenance: supernova_model::Provenance) -> &'static str {
    use supernova_model::Provenance;
    match provenance {
        Provenance::Observed => "observed",
        Provenance::UserProvided => "user_provided",
        Provenance::Inferred => "inferred",
        Provenance::Generated => "generated",
        Provenance::Unknown => "unknown",
    }
}

fn coordinate_space_name(space: supernova_task_contract::CoordinateSpace) -> &'static str {
    use supernova_task_contract::CoordinateSpace;
    match space {
        CoordinateSpace::NormalizedTopLeft => "normalized_top_left",
    }
}

fn operation_name(operation: &OperationKind) -> String {
    match operation {
        OperationKind::Inspect => "inspect".into(),
        OperationKind::Locate => "locate".into(),
        OperationKind::Activate => "activate".into(),
        OperationKind::Toggle => "toggle".into(),
        OperationKind::SetValue => "set_value".into(),
        OperationKind::Select => "select".into(),
        OperationKind::Scroll => "scroll".into(),
        OperationKind::Drag => "drag".into(),
        OperationKind::Annotate => "annotate".into(),
        OperationKind::Extension { namespace, name } => format!("extension:{namespace}:{name}"),
    }
}

fn single_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn timestamp_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("contract is not approved: {0:?}")]
    ContractNotApproved(ContractStatus),
    #[error("contract validation failed: {0}")]
    Contract(#[from] ContractError),
    #[error("bundle already exists for task: {0}")]
    BundleAlreadyExists(TaskId),
    #[error("required bundle asset is missing: {0}")]
    MissingRequiredAsset(String),
    #[error("asset referenced by a contract target is missing: {0}")]
    MissingReferencedAsset(String),
    #[error("primary evidence asset does not match the contract sha256")]
    EvidenceAssetHashMismatch,
    #[error("asset path collides with a reserved bundle file: {0}")]
    ReservedAssetPath(String),
    #[error("duplicate asset path: {0}")]
    DuplicateAssetPath(String),
    #[error("asset path must be a safe relative path: {0}")]
    InvalidRelativePath(String),
    #[error("index schema version is unsupported: {0}")]
    UnsupportedIndexVersion(String),
    #[error("manifest schema version is unsupported: {0}")]
    UnsupportedManifestVersion(String),
    #[error("manifest metadata is invalid")]
    InvalidManifest,
    #[error("duplicate manifest path: {0}")]
    DuplicateManifestPath(String),
    #[error("manifest sha256 is invalid: {0}")]
    InvalidManifestHash(String),
    #[error("index contains an unapproved task: {0}")]
    UnapprovedIndexEntry(TaskId),
    #[error("index already contains task: {0}")]
    DuplicateIndexEntry(TaskId),
    #[error("task index is locked by another publisher")]
    IndexLocked,
    #[error("task index is invalid: {0}")]
    InvalidIndex(String),
    #[error("{operation} failed: {original}; cleanup also failed: {cleanup}")]
    CleanupFailed {
        operation: String,
        original: String,
        cleanup: String,
    },
    #[error("serialization failed: {0}")]
    Serialization(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
    use supernova_task_contract::{
        CompletionCriterion, CoordinateSpace, ForbiddenConstraint, FrameCitation, NormalizedRect,
        Operation, Scope, Size, TargetCitation, TaskEvidence, TaskId, TextValue,
    };

    fn approved_contract() -> TaskContract {
        let primary = FrameId::new("frame-1").unwrap();
        let snapshot = EvidenceSnapshot::freeze(
            primary.clone(),
            vec![EvidenceFrame {
                frame_id: primary.clone(),
                captured_at_ms: 1,
                width: 1440,
                height: 900,
                scale: 2.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: "frame-hash".into(),
                asset_ref: "assets/frame-1.png".into(),
            }],
            2,
            "privacy-v1",
        )
        .unwrap();
        let hash = snapshot.content_hash().to_owned();
        let mut contract = TaskContract::draft(TaskId::new("snv_001").unwrap(), 1);
        contract
            .set_goal(
                Some(TextValue::new("Enable order 1048", Provenance::UserProvided).unwrap()),
                2,
            )
            .unwrap();
        contract
            .replace_targets(
                vec![TargetCitation {
                    target_id: "enable-1048".into(),
                    frame_id: primary.clone(),
                    bbox: NormalizedRect::new(0.8, 0.4, 0.9, 0.45).unwrap(),
                    mask_ref: "assets/mask.png".into(),
                    crop_ref: "assets/crop.png".into(),
                    evidence_hash: hash.clone(),
                    provenance: Provenance::UserProvided,
                    confidence: Some(0.99),
                }],
                2,
            )
            .unwrap();
        contract
            .set_operation(
                Some(Operation {
                    kind: OperationKind::Activate,
                    target_ids: vec!["enable-1048".into()],
                    description: None,
                }),
                2,
            )
            .unwrap();
        contract
            .set_scope(
                Some(Scope {
                    include_target_ids: vec!["enable-1048".into()],
                    exclude_target_ids: vec![],
                    description: None,
                }),
                2,
            )
            .unwrap();
        contract
            .set_forbidden(
                Some(vec![ForbiddenConstraint {
                    constraint_id: "no-submit".into(),
                    description: TextValue::new("Do not submit", Provenance::UserProvided).unwrap(),
                    target_ids: vec![],
                }]),
                2,
            )
            .unwrap();
        contract
            .set_completion_criteria(
                vec![CompletionCriterion::StateEquals {
                    target_id: "enable-1048".into(),
                    expected: "enabled".into(),
                    provenance: Provenance::UserProvided,
                }],
                2,
            )
            .unwrap();
        contract
            .set_evidence(
                Some(TaskEvidence {
                    evidence_id: snapshot.evidence_id().clone(),
                    evidence_hash: hash,
                    primary_frame_id: primary.clone(),
                    primary_size: Size::new(1440, 900).unwrap(),
                    primary_asset_ref: "evidence.png".into(),
                    primary_asset_sha256: sha256(&[4, 5, 6]),
                    coordinate_space: CoordinateSpace::NormalizedTopLeft,
                    frames: vec![FrameCitation {
                        frame_id: primary,
                        frame_hash: "frame-hash".into(),
                        captured_at_ms: 1,
                    }],
                }),
                2,
            )
            .unwrap();
        contract.approve("user", 3).unwrap();
        contract
    }

    fn assets() -> Vec<BundleAsset> {
        vec![
            BundleAsset {
                path: "annotated.png".into(),
                bytes: vec![1, 2, 3],
            },
            BundleAsset {
                path: "evidence.png".into(),
                bytes: vec![4, 5, 6],
            },
            BundleAsset {
                path: "assets/crop.png".into(),
                bytes: vec![7, 8],
            },
            BundleAsset {
                path: "assets/mask.png".into(),
                bytes: vec![9, 10],
            },
        ]
    }

    #[test]
    fn publishes_approved_contract_as_self_contained_bundle() {
        let root = tempfile::tempdir().unwrap();
        let contract = approved_contract();
        let published = ContextBridge::publish(root.path(), &contract, assets()).unwrap();
        assert!(published.task_json_path.exists());
        assert!(published.task_markdown_path.exists());
        assert!(published.manifest_path.exists());
        assert!(published.bundle_dir.join("annotated.png").exists());
        assert!(published.clipboard_reference.contains("snv_001"));

        let json = fs::read_to_string(&published.task_json_path).unwrap();
        let decoded: TaskContract = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, contract);
        let markdown = fs::read_to_string(&published.task_markdown_path).unwrap();
        assert_eq!(markdown, render_markdown(&decoded));

        let manifest: BundleManifest =
            serde_json::from_slice(&fs::read(&published.manifest_path).unwrap()).unwrap();
        assert!(manifest.files.iter().any(|file| file.path == "task.json"));
        assert!(manifest.files.iter().all(|file| file.sha256.len() == 64));

        let index: TaskIndex = serde_json::from_slice(
            &fs::read(root.path().join(".supernova/tasks/index.json")).unwrap(),
        )
        .unwrap();
        index.validate().unwrap();
        assert_eq!(index.tasks.len(), 1);
        assert_eq!(&index.tasks[0].task_id, contract.contract_id());
    }

    #[test]
    fn rejects_draft_and_never_adds_it_to_index() {
        let root = tempfile::tempdir().unwrap();
        let contract = TaskContract::draft(TaskId::new("snv_draft").unwrap(), 1);
        let error = ContextBridge::publish(root.path(), &contract, assets()).unwrap_err();
        assert!(matches!(error, BridgeError::ContractNotApproved(_)));
        assert!(!root.path().join(".supernova/tasks/index.json").exists());
    }

    #[test]
    fn rejects_traversal_and_missing_required_assets() {
        let root = tempfile::tempdir().unwrap();
        let contract = approved_contract();
        let mut unsafe_assets = assets();
        unsafe_assets.push(BundleAsset {
            path: "../escape.png".into(),
            bytes: vec![],
        });
        let error = ContextBridge::publish(root.path(), &contract, unsafe_assets).unwrap_err();
        assert!(matches!(error, BridgeError::InvalidRelativePath(_)));

        let error = ContextBridge::publish(
            root.path(),
            &contract,
            vec![BundleAsset {
                path: "annotated.png".into(),
                bytes: vec![1],
            }],
        )
        .unwrap_err();
        assert!(matches!(error, BridgeError::MissingRequiredAsset(_)));

        let error = ContextBridge::publish(
            root.path(),
            &contract,
            vec![
                BundleAsset {
                    path: "annotated.png".into(),
                    bytes: vec![1],
                },
                BundleAsset {
                    path: "evidence.png".into(),
                    bytes: vec![2],
                },
            ],
        )
        .unwrap_err();
        assert!(matches!(error, BridgeError::MissingReferencedAsset(_)));
    }

    #[test]
    fn duplicate_bundle_is_not_silently_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let contract = approved_contract();
        ContextBridge::publish(root.path(), &contract, assets()).unwrap();
        let error = ContextBridge::publish(root.path(), &contract, assets()).unwrap_err();
        assert!(matches!(error, BridgeError::BundleAlreadyExists(_)));
    }

    #[test]
    fn rejects_windows_reserved_paths_case_collisions_and_bad_evidence_hash() {
        let root = tempfile::tempdir().unwrap();
        let contract = approved_contract();

        let mut reserved = assets();
        reserved.push(BundleAsset {
            path: "assets/CON.png".into(),
            bytes: vec![1],
        });
        assert!(matches!(
            ContextBridge::publish(root.path(), &contract, reserved),
            Err(BridgeError::InvalidRelativePath(_))
        ));

        let mut colliding = assets();
        colliding.push(BundleAsset {
            path: "ANNOTATED.PNG".into(),
            bytes: vec![1],
        });
        assert!(matches!(
            ContextBridge::publish(root.path(), &contract, colliding),
            Err(BridgeError::DuplicateAssetPath(_))
        ));

        let mut changed = assets();
        changed[1].bytes = vec![9, 9, 9];
        assert!(matches!(
            ContextBridge::publish(root.path(), &contract, changed),
            Err(BridgeError::EvidenceAssetHashMismatch)
        ));
    }

    #[test]
    fn rejects_publish_when_index_lock_is_held() {
        let root = tempfile::tempdir().unwrap();
        let tasks = root.path().join(".supernova/tasks");
        fs::create_dir_all(&tasks).unwrap();
        fs::write(tasks.join(".index.lock"), b"busy").unwrap();
        let error =
            ContextBridge::publish(root.path(), &approved_contract(), assets()).unwrap_err();
        assert!(matches!(error, BridgeError::IndexLocked));
    }
}
