use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use supernova_archive::EvidenceArchive;
use supernova_candidate_engine::CandidateLayer;
use supernova_context_bridge::render_markdown;
use supernova_corrections::{CorrectionConflict, CorrectionLayer, CorrectionOperation};
use supernova_evidence::EvidenceId;
use supernova_project_store::{
    LoadedProject, ProjectAsset, ProjectDocument, ProjectId, ProjectStore,
};
use supernova_task_contract::{ContractStatus, TaskContract, TaskId};
use supernova_versioning::{VersionId, VersionTree};
use thiserror::Error;

pub const STRUCTURE_SCHEMA_VERSION: &str = "supernova.structure/v2";
pub const BUNDLE_SCHEMA_VERSION: &str = "supernova.bundle/v2";
pub const CANDIDATE_SCHEMA_VERSION: &str = "supernova.candidates/v1";
const RESERVED_PATHS: [&str; 5] = [
    "manifest.json",
    "structure.json",
    "task.json",
    "task.md",
    "candidates.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub evidence_id: EvidenceId,
    pub task_id: Option<TaskId>,
    pub annotated_asset_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReceipt {
    pub output_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub clipboard_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReceipt {
    pub project_dir: PathBuf,
    pub revision: u64,
    pub evidence_id: EvidenceId,
    pub task_id: TaskId,
    pub candidate_layers: usize,
    pub assets: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct StructureExport {
    schema_version: String,
    evidence_id: EvidenceId,
    snapshot: supernova_evidence::EvidenceSnapshot,
    versions: VersionTree,
    corrections: BTreeMap<VersionId, Vec<CorrectionLayer>>,
    pending_conflicts: BTreeMap<VersionId, Vec<CorrectionConflict>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CandidateExport {
    schema_version: String,
    evidence_id: EvidenceId,
    layers: BTreeMap<String, CandidateLayer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "StructureBundleManifestWire",
    into = "StructureBundleManifestWire"
)]
pub struct StructureBundleManifest {
    pub schema_version: String,
    pub evidence_id: EvidenceId,
    pub task_id: Option<TaskId>,
    pub generated_at_ms: i64,
    pub files: Vec<BundleFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StructureBundleManifestWire {
    schema_version: String,
    evidence_id: EvidenceId,
    task_id: Option<TaskId>,
    generated_at_ms: i64,
    files: Vec<BundleFile>,
}

impl TryFrom<StructureBundleManifestWire> for StructureBundleManifest {
    type Error = ExportError;

    fn try_from(wire: StructureBundleManifestWire) -> Result<Self, Self::Error> {
        let manifest = Self {
            schema_version: wire.schema_version,
            evidence_id: wire.evidence_id,
            task_id: wire.task_id,
            generated_at_ms: wire.generated_at_ms,
            files: wire.files,
        };
        validate_manifest(&manifest)?;
        Ok(manifest)
    }
}

impl From<StructureBundleManifest> for StructureBundleManifestWire {
    fn from(manifest: StructureBundleManifest) -> Self {
        Self {
            schema_version: manifest.schema_version,
            evidence_id: manifest.evidence_id,
            task_id: manifest.task_id,
            generated_at_ms: manifest.generated_at_ms,
            files: manifest.files,
        }
    }
}

impl StructureBundleManifest {
    fn new(
        evidence_id: &EvidenceId,
        task_id: &TaskId,
        generated_at_ms: i64,
        files: Vec<BundleFile>,
    ) -> Self {
        Self {
            schema_version: BUNDLE_SCHEMA_VERSION.into(),
            evidence_id: evidence_id.clone(),
            task_id: Some(task_id.clone()),
            generated_at_ms,
            files,
        }
    }
}

pub fn publish(
    project: &LoadedProject,
    request: &ExportRequest,
    output_dir: &Path,
    generated_at_ms: i64,
) -> Result<ExportReceipt, ExportError> {
    if output_dir.exists() {
        return Err(ExportError::OutputAlreadyExists(output_dir.to_path_buf()));
    }
    let replay = project
        .document
        .replay_evidence(&request.evidence_id)
        .map_err(|_| ExportError::UnknownEvidence(request.evidence_id.clone()))?;

    let mut corrections = BTreeMap::new();
    let mut pending_conflicts = BTreeMap::new();
    for version in replay.evidence.versions().versions() {
        let version_corrections = replay.evidence.corrections(&version.version_id);
        if !version_corrections.is_empty() {
            corrections.insert(version.version_id.clone(), version_corrections.to_vec());
        }
        let conflicts = replay.evidence.pending_conflicts(&version.version_id);
        if !conflicts.is_empty() {
            pending_conflicts.insert(version.version_id.clone(), conflicts.to_vec());
        }
    }
    let structure = StructureExport {
        schema_version: STRUCTURE_SCHEMA_VERSION.into(),
        evidence_id: request.evidence_id.clone(),
        snapshot: replay.evidence.snapshot().clone(),
        versions: replay.evidence.versions().clone(),
        corrections,
        pending_conflicts,
    };

    let mut files = BTreeMap::<String, Vec<u8>>::new();
    files.insert(
        "structure.json".into(),
        serde_json::to_vec_pretty(&structure)
            .map_err(|error| ExportError::Serialization(error.to_string()))?,
    );
    let candidate_export = CandidateExport {
        schema_version: CANDIDATE_SCHEMA_VERSION.into(),
        evidence_id: request.evidence_id.clone(),
        layers: project
            .document
            .candidate_layers()
            .iter()
            .filter(|(_, layer)| layer.evidence_id() == &request.evidence_id)
            .map(|(layer_id, layer)| (layer_id.clone(), layer.clone()))
            .collect(),
    };
    files.insert(
        "candidates.json".into(),
        serde_json::to_vec_pretty(&candidate_export)
            .map_err(|error| ExportError::Serialization(error.to_string()))?,
    );

    let (task_id, contract) = resolve_task(project, request)?;
    files.insert(
        "task.json".into(),
        serde_json::to_vec_pretty(contract)
            .map_err(|error| ExportError::Serialization(error.to_string()))?,
    );
    let clipboard_text = render_markdown(contract);
    files.insert("task.md".into(), clipboard_text.clone().into_bytes());

    let mut output_paths = BTreeSet::new();
    let annotated_source = request.annotated_asset_ref.clone();
    validate_relative_path(&annotated_source)?;
    let annotated_bytes = project
        .assets
        .get(&annotated_source)
        .ok_or_else(|| ExportError::MissingRequiredAsset(annotated_source.clone()))?;
    validate_image_asset(&annotated_source, annotated_bytes)?;
    insert_bundle_asset(
        &mut files,
        &mut output_paths,
        "annotated.png",
        annotated_bytes,
    )?;

    let mut referenced_assets = BTreeSet::new();
    for frame in replay.evidence.snapshot().frames() {
        referenced_assets.insert(frame.asset_ref.clone());
    }
    for version in replay.evidence.versions().versions() {
        referenced_assets.extend(version.referenced_asset_refs().map(str::to_owned));
    }
    for target in contract.targets() {
        referenced_assets.insert(target.crop_ref.clone());
        referenced_assets.insert(target.mask_ref.clone());
    }
    if let Some(evidence) = contract.evidence() {
        referenced_assets.insert(evidence.primary_asset_ref.clone());
    }
    referenced_assets.extend(
        project
            .assets
            .keys()
            .filter(|path| is_refined_mask_path(path))
            .cloned(),
    );
    for path in referenced_assets {
        validate_relative_path(&path)?;
        if RESERVED_PATHS.contains(&path.as_str()) {
            return Err(ExportError::ReservedAssetPath(path.clone()));
        }
        let bytes = project
            .assets
            .get(&path)
            .ok_or_else(|| ExportError::MissingRequiredAsset(path.clone()))?;
        validate_bundle_asset(&path, bytes)?;
        insert_bundle_asset(&mut files, &mut output_paths, &path, bytes)?;
    }

    let staging_dir = staging_path(output_dir)?;
    fs::create_dir(&staging_dir)?;
    let result = write_bundle(
        &staging_dir,
        &files,
        &request.evidence_id,
        &task_id,
        generated_at_ms,
    );
    if let Err(error) = result {
        return Err(cleanup_after_error(&staging_dir, error));
    }
    if let Err(error) = fs::rename(&staging_dir, output_dir) {
        return Err(cleanup_after_error(&staging_dir, error.into()));
    }

    Ok(ExportReceipt {
        output_dir: output_dir.to_path_buf(),
        manifest_path: output_dir.join("manifest.json"),
        clipboard_text,
    })
}

fn resolve_task<'a>(
    project: &'a LoadedProject,
    request: &ExportRequest,
) -> Result<(TaskId, &'a supernova_task_contract::TaskContract), ExportError> {
    if let Some(task_id) = &request.task_id {
        let contract = project
            .document
            .contracts()
            .get(task_id)
            .ok_or_else(|| ExportError::UnknownTask(task_id.clone()))?;
        validate_selected_contract(task_id, contract, request)?;
        return Ok((task_id.clone(), contract));
    }

    let mut candidates = project.document.contracts().iter().filter(|(_, contract)| {
        contract.status() == ContractStatus::Approved
            && contract
                .evidence()
                .is_some_and(|evidence| evidence.evidence_id == request.evidence_id)
    });
    let Some((task_id, contract)) = candidates.next() else {
        return Err(ExportError::MissingApprovedContract(
            request.evidence_id.clone(),
        ));
    };
    if candidates.next().is_some() {
        return Err(ExportError::MultipleApprovedContracts(
            request.evidence_id.clone(),
        ));
    }
    validate_selected_contract(task_id, contract, request)?;
    Ok((task_id.clone(), contract))
}

fn validate_selected_contract(
    task_id: &TaskId,
    contract: &supernova_task_contract::TaskContract,
    request: &ExportRequest,
) -> Result<(), ExportError> {
    if contract.status() != ContractStatus::Approved {
        return Err(ExportError::ContractNotApproved(task_id.clone()));
    }
    if contract
        .evidence()
        .is_none_or(|evidence| evidence.evidence_id != request.evidence_id)
    {
        return Err(ExportError::ContractEvidenceMismatch(task_id.clone()));
    }
    Ok(())
}

fn validate_image_asset(path: &str, bytes: &[u8]) -> Result<(), ExportError> {
    let extension = image_extension(path)?;
    validate_image_bytes(path, &extension, bytes)
}

fn validate_bundle_asset(path: &str, bytes: &[u8]) -> Result<(), ExportError> {
    let extension = bundle_asset_extension(path)?;
    if extension == "rgba" {
        if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
            return Err(ExportError::InvalidAssetContent(path.into()));
        }
        return Ok(());
    }
    validate_image_bytes(path, &extension, bytes)
}

fn validate_image_bytes(path: &str, extension: &str, bytes: &[u8]) -> Result<(), ExportError> {
    let signature_matches = match extension {
        "png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "jpg" | "jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    };
    if !signature_matches {
        return Err(ExportError::InvalidAssetContent(path.into()));
    }
    Ok(())
}

fn image_extension(path: &str) -> Result<String, ExportError> {
    const ALLOWED: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
    asset_extension(path, &ALLOWED)
}

fn bundle_asset_extension(path: &str) -> Result<String, ExportError> {
    const ALLOWED: [&str; 5] = ["png", "jpg", "jpeg", "webp", "rgba"];
    asset_extension(path, &ALLOWED)
}

fn asset_extension(path: &str, allowed: &[&str]) -> Result<String, ExportError> {
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension {
        Some(extension) if allowed.contains(&extension.as_str()) => Ok(extension),
        _ => Err(ExportError::UnsupportedAssetType(path.into())),
    }
}

fn insert_bundle_asset(
    files: &mut BTreeMap<String, Vec<u8>>,
    output_paths: &mut BTreeSet<String>,
    output_path: &str,
    bytes: &[u8],
) -> Result<(), ExportError> {
    if let Some(existing) = files.get(output_path) {
        if existing == bytes {
            return Ok(());
        }
        return Err(ExportError::DuplicateBundlePath(output_path.into()));
    }
    if !output_paths.insert(output_path.to_ascii_lowercase()) {
        return Err(ExportError::DuplicateBundlePath(output_path.into()));
    }
    files.insert(output_path.into(), bytes.to_vec());
    Ok(())
}

fn write_bundle(
    directory: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    evidence_id: &EvidenceId,
    task_id: &TaskId,
    generated_at_ms: i64,
) -> Result<(), ExportError> {
    let mut manifest_files = Vec::new();
    for (path, bytes) in files {
        let destination = directory.join(path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create(&destination)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        manifest_files.push(BundleFile {
            path: path.clone(),
            bytes: bytes.len() as u64,
            sha256: sha256(bytes),
        });
    }
    let manifest =
        StructureBundleManifest::new(evidence_id, task_id, generated_at_ms, manifest_files);
    let bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| ExportError::Serialization(error.to_string()))?;
    let mut file = fs::File::create(directory.join("manifest.json"))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn validate_relative_path(path: &str) -> Result<(), ExportError> {
    if !supernova_path_safety::is_safe_relative_path(path) {
        return Err(ExportError::InvalidAssetPath(path.into()));
    }
    Ok(())
}

fn is_refined_mask_path(path: &str) -> bool {
    path.starts_with("assets/masks/refined/")
        || path
            .strip_prefix("assets/evidence/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, suffix)| suffix.starts_with("masks/refined/"))
}

fn staging_path(output_dir: &Path) -> Result<PathBuf, ExportError> {
    let parent = output_dir
        .parent()
        .ok_or_else(|| ExportError::InvalidOutputPath(output_dir.to_path_buf()))?;
    fs::create_dir_all(parent)?;
    let name = output_dir
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| ExportError::InvalidOutputPath(output_dir.to_path_buf()))?;
    Ok(parent.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        timestamp_suffix()
    )))
}

fn cleanup_after_error(path: &Path, error: ExportError) -> ExportError {
    match fs::remove_dir_all(path) {
        Ok(()) => error,
        Err(cleanup) => ExportError::CleanupFailed {
            original: error.to_string(),
            cleanup: cleanup.to_string(),
        },
    }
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
pub enum ExportError {
    #[error("output path already exists: {0}")]
    OutputAlreadyExists(PathBuf),
    #[error("output path is invalid: {0}")]
    InvalidOutputPath(PathBuf),
    #[error("evidence is unknown: {0}")]
    UnknownEvidence(EvidenceId),
    #[error("task is unknown: {0}")]
    UnknownTask(TaskId),
    #[error("evidence has no approved task contract: {0}")]
    MissingApprovedContract(EvidenceId),
    #[error("evidence has multiple approved task contracts; select one explicitly: {0}")]
    MultipleApprovedContracts(EvidenceId),
    #[error("task is not approved: {0}")]
    ContractNotApproved(TaskId),
    #[error("task contract does not belong to requested evidence: {0}")]
    ContractEvidenceMismatch(TaskId),
    #[error("required asset is missing: {0}")]
    MissingRequiredAsset(String),
    #[error("asset path collides with a reserved export file: {0}")]
    ReservedAssetPath(String),
    #[error("asset path is invalid: {0}")]
    InvalidAssetPath(String),
    #[error("asset type is not allowed in a portable export: {0}")]
    UnsupportedAssetType(String),
    #[error("asset content does not match its image type: {0}")]
    InvalidAssetContent(String),
    #[error("bundle output path collides with another asset: {0}")]
    DuplicateBundlePath(String),
    #[error("serialization failed: {0}")]
    Serialization(String),
    #[error("manifest schema version is unsupported: {0}")]
    UnsupportedManifestVersion(String),
    #[error("duplicate manifest path: {0}")]
    DuplicateManifestPath(String),
    #[error("manifest hash is invalid: {0}")]
    InvalidManifestHash(String),
    #[error("manifest must contain resolved task_id")]
    MissingManifestTask,
    #[error("manifest is missing required bundle file: {0}")]
    MissingManifestFile(String),
    #[error("bundle file size does not match manifest: {0}")]
    BundleFileSizeMismatch(String),
    #[error("bundle file hash does not match manifest: {0}")]
    BundleFileHashMismatch(String),
    #[error("invalid candidate export: {0}")]
    InvalidCandidateExport(String),
    #[error("invalid bundle import: {0}")]
    InvalidImport(String),
    #[error("export failed: {original}; cleanup also failed: {cleanup}")]
    CleanupFailed { original: String, cleanup: String },
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub fn validate_manifest(manifest: &StructureBundleManifest) -> Result<(), ExportError> {
    if manifest.schema_version != BUNDLE_SCHEMA_VERSION {
        return Err(ExportError::UnsupportedManifestVersion(
            manifest.schema_version.clone(),
        ));
    }
    if manifest.task_id.is_none() {
        return Err(ExportError::MissingManifestTask);
    }
    let mut paths = BTreeSet::new();
    let mut exact_paths = BTreeSet::new();
    for file in &manifest.files {
        validate_relative_path(&file.path)?;
        if !RESERVED_PATHS.contains(&file.path.as_str()) {
            bundle_asset_extension(&file.path)?;
        }
        if !paths.insert(file.path.to_ascii_lowercase()) {
            return Err(ExportError::DuplicateManifestPath(file.path.clone()));
        }
        exact_paths.insert(file.path.as_str());
        if file.sha256.len() != 64 || !file.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ExportError::InvalidManifestHash(file.path.clone()));
        }
    }
    for required in ["structure.json", "task.json", "task.md", "annotated.png"] {
        if !exact_paths.contains(required) {
            return Err(ExportError::MissingManifestFile(required.into()));
        }
    }
    Ok(())
}

pub fn verify_bundle(output_dir: &Path) -> Result<StructureBundleManifest, ExportError> {
    let manifest_bytes = fs::read(output_dir.join("manifest.json"))?;
    let manifest: StructureBundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| ExportError::Serialization(error.to_string()))?;
    validate_manifest(&manifest)?;
    let mut structure: Option<StructureExport> = None;
    let mut candidate_bytes: Option<Vec<u8>> = None;
    for file in &manifest.files {
        let path = output_dir.join(&file.path);
        let bytes =
            fs::read(&path).map_err(|_| ExportError::MissingRequiredAsset(file.path.clone()))?;
        if bytes.len() as u64 != file.bytes {
            return Err(ExportError::BundleFileSizeMismatch(file.path.clone()));
        }
        if sha256(&bytes) != file.sha256 {
            return Err(ExportError::BundleFileHashMismatch(file.path.clone()));
        }
        if !RESERVED_PATHS.contains(&file.path.as_str()) {
            validate_bundle_asset(&file.path, &bytes)?;
        }
        match file.path.as_str() {
            "structure.json" => {
                structure = Some(
                    serde_json::from_slice(&bytes)
                        .map_err(|error| ExportError::Serialization(error.to_string()))?,
                );
            }
            "candidates.json" => candidate_bytes = Some(bytes),
            _ => {}
        }
    }
    if let Some(candidate_bytes) = candidate_bytes {
        let candidate_export: CandidateExport = serde_json::from_slice(&candidate_bytes)
            .map_err(|error| ExportError::Serialization(error.to_string()))?;
        if candidate_export.schema_version != CANDIDATE_SCHEMA_VERSION
            || candidate_export.evidence_id != manifest.evidence_id
        {
            return Err(ExportError::InvalidCandidateExport(
                "candidate schema or evidence binding mismatch".into(),
            ));
        }
        let structure = structure
            .as_ref()
            .ok_or_else(|| ExportError::MissingManifestFile("structure.json".into()))?;
        for layer in candidate_export.layers.values() {
            let base = structure
                .versions
                .get(layer.base_version_id())
                .ok_or_else(|| {
                    ExportError::InvalidCandidateExport("candidate base version is unknown".into())
                })?;
            let mut reserved = BTreeSet::new();
            if let Some(layers) = structure.corrections.get(layer.base_version_id()) {
                for correction_layer in layers {
                    for record in &correction_layer.operations {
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
            }
            layer
                .validate_against(base, &reserved)
                .map_err(|error| ExportError::InvalidCandidateExport(error.to_string()))?;
        }
    }
    Ok(manifest)
}

pub fn import_bundle(
    bundle_dir: &Path,
    project_dir: &Path,
    now_ms: i64,
) -> Result<ImportReceipt, ExportError> {
    if project_dir.exists() {
        return Err(ExportError::OutputAlreadyExists(project_dir.to_path_buf()));
    }
    let manifest = verify_bundle(bundle_dir)?;
    let structure_bytes = fs::read(bundle_dir.join("structure.json"))
        .map_err(|_| ExportError::MissingRequiredAsset("structure.json".into()))?;
    let structure: StructureExport = serde_json::from_slice(&structure_bytes)
        .map_err(|error| ExportError::Serialization(error.to_string()))?;
    if structure.evidence_id != manifest.evidence_id {
        return Err(ExportError::InvalidImport(
            "manifest and structure evidence ids differ".into(),
        ));
    }
    let task_id = manifest
        .task_id
        .clone()
        .ok_or(ExportError::MissingManifestTask)?;
    let task_bytes = fs::read(bundle_dir.join("task.json"))
        .map_err(|_| ExportError::MissingRequiredAsset("task.json".into()))?;
    let contract: TaskContract = serde_json::from_slice(&task_bytes)
        .map_err(|error| ExportError::Serialization(error.to_string()))?;
    if contract.contract_id() != &task_id {
        return Err(ExportError::InvalidImport(
            "task.json contract id does not match manifest".into(),
        ));
    }
    let candidate_layers = if bundle_dir.join("candidates.json").exists() {
        let bytes = fs::read(bundle_dir.join("candidates.json"))?;
        let export: CandidateExport = serde_json::from_slice(&bytes)
            .map_err(|error| ExportError::Serialization(error.to_string()))?;
        if export.schema_version != CANDIDATE_SCHEMA_VERSION
            || export.evidence_id != manifest.evidence_id
        {
            return Err(ExportError::InvalidCandidateExport(
                "candidate schema or evidence binding mismatch".into(),
            ));
        }
        export.layers
    } else {
        BTreeMap::new()
    };
    let archive = EvidenceArchive::from_imported_parts(
        structure.snapshot,
        structure.versions,
        structure.corrections,
        structure.pending_conflicts,
    )
    .map_err(|error| ExportError::InvalidImport(error.to_string()))?;
    let mut document = ProjectDocument::from_imported_parts(
        ProjectId::new("supernova")
            .map_err(|error| ExportError::InvalidImport(error.to_string()))?,
        now_ms,
        archive,
        BTreeMap::from([(task_id.clone(), contract)]),
        candidate_layers,
    )
    .map_err(|error| ExportError::InvalidImport(error.to_string()))?;
    let candidate_layer_count = document.candidate_layers().len();
    let mut assets = Vec::new();
    for file in &manifest.files {
        if RESERVED_PATHS.contains(&file.path.as_str()) || file.path == "annotated.png" {
            continue;
        }
        let bytes = fs::read(bundle_dir.join(&file.path))
            .map_err(|_| ExportError::MissingRequiredAsset(file.path.clone()))?;
        assets.push(ProjectAsset {
            path: file.path.clone(),
            bytes,
        });
    }
    let asset_count = assets.len();
    let receipt = ProjectStore::save(project_dir, &mut document, assets, now_ms)
        .map_err(|error| ExportError::InvalidImport(error.to_string()))?;
    Ok(ImportReceipt {
        project_dir: project_dir.to_path_buf(),
        revision: receipt.revision,
        evidence_id: manifest.evidence_id,
        task_id,
        candidate_layers: candidate_layer_count,
        assets: asset_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_candidate_engine::{CandidateNode, CandidateProvenance, CandidateReview};
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
    use supernova_project_store::{
        LoadedProject, ProjectAsset, ProjectDocument, ProjectId, ProjectStore,
    };
    use supernova_structure::{ObservedNode, ObservedStructure, Visibility};
    use supernova_task_contract::{
        CompletionCriterion, CoordinateSpace, ForbiddenConstraint, FrameCitation, NormalizedRect,
        Operation, OperationKind, Scope, Size, TargetCitation, TaskContract, TaskEvidence,
        TextValue,
    };
    use supernova_versioning::{GenerationMetadata, VersionId};

    fn png(tag: u8) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.push(tag);
        bytes
    }

    fn hash(bytes: &[u8]) -> String {
        sha256(bytes)
    }

    fn frame_hash(width: u32, height: u32, bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(width.to_le_bytes());
        hash.update(height.to_le_bytes());
        hash.update(bytes);
        hex::encode(hash.finalize())
    }

    fn observed_button(snapshot: &EvidenceSnapshot) -> ObservedStructure {
        let frame_id = snapshot.primary_frame_id().clone();
        let mut structure = ObservedStructure::new(
            snapshot.evidence_id().clone(),
            frame_id.clone(),
            "test-engine",
        );
        structure
            .insert_node(ObservedNode {
                target_id: "button".into(),
                frame_id,
                parent_id: None,
                z_index: 0,
                role: "button".into(),
                label: Some("Enable".into()),
                state: None,
                bbox: supernova_structure::NormalizedRect::full(),
                mask_ref: "assets/mask.png".into(),
                crop_ref: "assets/crop.png".into(),
                visibility: Visibility::Visible,
                visible_ratio: 1.0,
                occluded_by: Vec::new(),
                provenance: Provenance::Observed,
                confidence: 1.0,
            })
            .unwrap();
        structure
    }

    fn base_project() -> (LoadedProject, EvidenceId, TaskId, Vec<u8>) {
        base_project_with_frame("evidence.png", png(1), 1440, 900)
    }

    fn base_project_with_frame(
        frame_asset_ref: &str,
        evidence_bytes: Vec<u8>,
        width: u32,
        height: u32,
    ) -> (LoadedProject, EvidenceId, TaskId, Vec<u8>) {
        let asset_hash = hash(&evidence_bytes);
        let frame_hash = frame_hash(width, height, &evidence_bytes);
        let primary = FrameId::new("frame-1").unwrap();
        let snapshot = EvidenceSnapshot::freeze(
            primary.clone(),
            vec![EvidenceFrame {
                frame_id: primary.clone(),
                captured_at_ms: 1,
                width,
                height,
                scale: 2.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: frame_hash.clone(),
                asset_ref: frame_asset_ref.into(),
            }],
            2,
            "privacy-v1",
        )
        .unwrap();
        let evidence_id = snapshot.evidence_id().clone();
        let evidence_hash = snapshot.content_hash().to_owned();
        let mut document = ProjectDocument::new(ProjectId::new("export_project").unwrap(), 1);
        document
            .archive_mut()
            .insert_snapshot(snapshot.clone())
            .unwrap();
        document
            .archive_mut()
            .create_root(
                &evidence_id,
                VersionId::new("v1").unwrap(),
                3,
                GenerationMetadata {
                    model_version: "model-1".into(),
                    pipeline_version: "pipeline-1".into(),
                    generated_at_ms: 3,
                },
                observed_button(&snapshot),
            )
            .unwrap();
        let base_version = document
            .archive()
            .get(&evidence_id)
            .unwrap()
            .versions()
            .get(&VersionId::new("v1").unwrap())
            .unwrap()
            .clone();
        let candidate_layer = CandidateLayer::new(
            &base_version,
            [CandidateNode {
                target_id: "candidate:button".into(),
                parent_id: Some("button".into()),
                role: "inferred_detail".into(),
                label: Some("Inspect button detail".into()),
                bbox: supernova_structure::NormalizedRect::full(),
                provenance: CandidateProvenance::Inferred,
                confidence: 0.4,
                evidence_refs: vec!["button".into()],
                review: CandidateReview::Accepted,
            }],
            &BTreeSet::new(),
        )
        .unwrap();
        document
            .add_candidate_layer("candidates-v1", candidate_layer)
            .unwrap();

        let task_id = TaskId::new("snv_export").unwrap();
        let mut contract = TaskContract::draft(task_id.clone(), 4);
        contract
            .set_goal(
                Some(TextValue::new("Enable order 1048", Provenance::UserProvided).unwrap()),
                4,
            )
            .unwrap();
        contract
            .replace_targets(
                vec![TargetCitation {
                    target_id: "button".into(),
                    frame_id: primary.clone(),
                    bbox: NormalizedRect::new(0.8, 0.4, 0.9, 0.45).unwrap(),
                    mask_ref: "assets/mask.png".into(),
                    crop_ref: "assets/crop.png".into(),
                    evidence_hash: evidence_hash.clone(),
                    provenance: Provenance::Observed,
                    confidence: Some(0.99),
                }],
                4,
            )
            .unwrap();
        contract
            .set_operation(
                Some(Operation {
                    kind: OperationKind::Activate,
                    target_ids: vec!["button".into()],
                    description: None,
                }),
                4,
            )
            .unwrap();
        contract
            .set_scope(
                Some(Scope {
                    include_target_ids: vec!["button".into()],
                    exclude_target_ids: vec![],
                    description: None,
                }),
                4,
            )
            .unwrap();
        contract
            .set_forbidden(
                Some(vec![ForbiddenConstraint {
                    constraint_id: "no-submit".into(),
                    description: TextValue::new("Do not submit", Provenance::UserProvided).unwrap(),
                    target_ids: vec![],
                }]),
                4,
            )
            .unwrap();
        contract
            .set_completion_criteria(
                vec![CompletionCriterion::StateEquals {
                    target_id: "button".into(),
                    expected: "enabled".into(),
                    provenance: Provenance::UserProvided,
                }],
                4,
            )
            .unwrap();
        contract
            .set_evidence(
                Some(TaskEvidence {
                    evidence_id: evidence_id.clone(),
                    evidence_hash,
                    primary_frame_id: primary.clone(),
                    primary_size: Size::new(width, height).unwrap(),
                    primary_asset_ref: frame_asset_ref.into(),
                    primary_asset_sha256: asset_hash,
                    coordinate_space: CoordinateSpace::NormalizedTopLeft,
                    frames: vec![FrameCitation {
                        frame_id: primary,
                        frame_hash,
                        captured_at_ms: 1,
                    }],
                }),
                4,
            )
            .unwrap();
        contract.approve("user", 5).unwrap();
        document.add_contract(contract).unwrap();

        let assets = vec![
            ProjectAsset {
                path: frame_asset_ref.into(),
                bytes: evidence_bytes.clone(),
            },
            ProjectAsset {
                path: "annotated.png".into(),
                bytes: png(8),
            },
            ProjectAsset {
                path: "assets/crop.png".into(),
                bytes: png(5),
            },
            ProjectAsset {
                path: "assets/mask.png".into(),
                bytes: png(7),
            },
            ProjectAsset {
                path: "assets/masks/refined/contrast-v1/button.png".into(),
                bytes: png(0x12),
            },
            ProjectAsset {
                path: "assets/evidence/ev_child/masks/refined/contrast-v1/button.png".into(),
                bytes: png(0x13),
            },
            ProjectAsset {
                path: "other-evidence.png".into(),
                bytes: png(9),
            },
            ProjectAsset {
                path: "poster.psd".into(),
                bytes: vec![6, 6],
            },
            ProjectAsset {
                path: "annotations/evB.png".into(),
                bytes: png(0xb),
            },
        ];
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("project.supernova");
        ProjectStore::save(&project_dir, &mut document, assets, 10).unwrap();
        let loaded = ProjectStore::load(&project_dir).unwrap();
        (loaded, evidence_id, task_id, evidence_bytes)
    }

    #[test]
    fn exports_structure_and_approved_task_with_manifest_hashes() {
        let (loaded, evidence_id, task_id, evidence_bytes) = base_project();
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("export.supernova-bundle");
        let receipt = publish(
            &loaded,
            &ExportRequest {
                evidence_id: evidence_id.clone(),
                task_id: Some(task_id.clone()),
                annotated_asset_ref: "annotations/evB.png".into(),
            },
            &output,
            20,
        )
        .unwrap();

        assert!(output.join("structure.json").exists());
        assert!(output.join("task.json").exists());
        assert!(output.join("task.md").exists());
        assert!(output.join("annotated.png").exists());
        assert!(output.join("candidates.json").exists());
        let candidates_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output.join("candidates.json")).unwrap())
                .unwrap();
        assert_eq!(candidates_json["schema_version"], "supernova.candidates/v1");
        assert_eq!(
            candidates_json["layers"]["candidates-v1"]["nodes"]["candidate:button"]["review"],
            "accepted"
        );
        assert_eq!(
            candidates_json["layers"]["candidates-v1"]["nodes"]["candidate:button"]["provenance"],
            "inferred"
        );
        let structure_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output.join("structure.json")).unwrap()).unwrap();
        assert_eq!(structure_json["schema_version"], "supernova.structure/v2");
        assert!(
            structure_json["versions"]["nodes"]["v1"]["tree_payload"]["nodes"]["button"]
                .is_object()
        );
        assert_eq!(
            std::fs::read(output.join("annotated.png")).unwrap(),
            png(0xb)
        );
        assert!(!output.join("annotations/evB.png").exists());
        assert!(output.join("assets/crop.png").exists());
        assert_eq!(
            std::fs::read(output.join("assets/masks/refined/contrast-v1/button.png")).unwrap(),
            png(0x12)
        );
        assert_eq!(
            std::fs::read(
                output.join("assets/evidence/ev_child/masks/refined/contrast-v1/button.png")
            )
            .unwrap(),
            png(0x13)
        );
        assert_eq!(
            std::fs::read(output.join("evidence.png")).unwrap(),
            evidence_bytes
        );
        assert!(!output.join("other-evidence.png").exists());
        assert!(!output.join("poster.psd").exists());
        assert!(receipt.clipboard_text.contains("Enable order 1048"));

        let manifest: StructureBundleManifest =
            serde_json::from_slice(&std::fs::read(&receipt.manifest_path).unwrap()).unwrap();
        validate_manifest(&manifest).unwrap();
        assert_eq!(manifest.task_id, Some(task_id));
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.path == "structure.json")
        );
        assert!(manifest.files.iter().all(|file| file.sha256.len() == 64));
        let mut missing_task_id = manifest.clone();
        missing_task_id.task_id = None;
        assert!(matches!(
            validate_manifest(&missing_task_id),
            Err(ExportError::MissingManifestTask)
        ));
        let mut missing_file = manifest.clone();
        missing_file.files.retain(|file| file.path != "task.md");
        assert!(matches!(
            validate_manifest(&missing_file),
            Err(ExportError::MissingManifestFile(_))
        ));

        let moved = root.path().join("moved-export.supernova-bundle");
        std::fs::rename(&output, &moved).unwrap();
        assert!(moved.join("manifest.json").exists());
        assert!(moved.join("task.md").exists());
    }

    #[test]
    fn imports_bundle_into_a_new_project_revision() {
        let (loaded, evidence_id, task_id, evidence_bytes) = base_project();
        let bundle_root = tempfile::tempdir().unwrap();
        let output = bundle_root.path().join("export.supernova-bundle");
        publish(
            &loaded,
            &ExportRequest {
                evidence_id: evidence_id.clone(),
                task_id: Some(task_id.clone()),
                annotated_asset_ref: "annotated.png".into(),
            },
            &output,
            20,
        )
        .unwrap();

        let project_root = tempfile::tempdir().unwrap();
        let project_dir = project_root.path().join("imported.supernova");
        let receipt = import_bundle(&output, &project_dir, 30).unwrap();
        assert_eq!(receipt.revision, 1);
        assert_eq!(receipt.evidence_id, evidence_id);
        assert_eq!(receipt.task_id, task_id);
        assert_eq!(receipt.candidate_layers, 1);
        assert!(receipt.assets >= 4);

        let imported = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(imported.revision, 1);
        assert_eq!(imported.assets["evidence.png"], evidence_bytes);
        let replay = imported.document.replay_evidence(&evidence_id).unwrap();
        assert_eq!(
            replay.evidence.snapshot(),
            loaded
                .document
                .archive()
                .get(&evidence_id)
                .unwrap()
                .snapshot()
        );
        assert_eq!(
            replay.contracts[&task_id].status(),
            ContractStatus::Approved
        );
        let candidate = imported.document.candidate_layers()["candidates-v1"]
            .get("candidate:button")
            .unwrap();
        assert_eq!(candidate.review, CandidateReview::Accepted);
        assert_eq!(candidate.provenance, CandidateProvenance::Inferred);
        assert!(!imported.assets.contains_key("annotated.png"));
    }

    #[test]
    fn exports_real_raw_rgba_capture_frame_and_rejects_malformed_raw_data() {
        let raw_frame = (0..4 * 3 * 4).map(|value| value as u8).collect::<Vec<_>>();
        let (loaded, evidence_id, task_id, raw_frame) =
            base_project_with_frame("frames/capture.rgba", raw_frame, 4, 3);
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("raw-capture.supernova-bundle");
        let receipt = publish(
            &loaded,
            &ExportRequest {
                evidence_id,
                task_id: Some(task_id),
                annotated_asset_ref: "annotated.png".into(),
            },
            &output,
            20,
        )
        .unwrap();

        assert_eq!(
            std::fs::read(output.join("frames/capture.rgba")).unwrap(),
            raw_frame
        );
        assert!(output.join("annotated.png").exists());
        let manifest: StructureBundleManifest =
            serde_json::from_slice(&std::fs::read(&receipt.manifest_path).unwrap()).unwrap();
        validate_manifest(&manifest).unwrap();
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.path == "frames/capture.rgba")
        );
        assert!(matches!(
            validate_bundle_asset("frames/broken.rgba", &[0, 1, 2]),
            Err(ExportError::InvalidAssetContent(_))
        ));
        assert!(matches!(
            validate_image_asset("frames/capture.rgba", &[0; 16]),
            Err(ExportError::UnsupportedAssetType(_))
        ));
    }

    #[test]
    fn verifies_bundle_and_detects_tampering_or_missing_files() {
        let (loaded, evidence_id, task_id, _) = base_project();
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("verified-bundle");
        publish(
            &loaded,
            &ExportRequest {
                evidence_id,
                task_id: Some(task_id.clone()),
                annotated_asset_ref: "annotated.png".into(),
            },
            &output,
            20,
        )
        .unwrap();
        let verified = verify_bundle(&output).unwrap();
        assert_eq!(verified.task_id, Some(task_id));
        assert!(
            verified
                .files
                .iter()
                .any(|file| file.path == "annotated.png")
        );

        let annotated = output.join("annotated.png");
        let mut bytes = fs::read(&annotated).unwrap();
        bytes[0] ^= 0xff;
        fs::write(&annotated, bytes).unwrap();
        assert!(matches!(
            verify_bundle(&output),
            Err(ExportError::BundleFileHashMismatch(path)) if path == "annotated.png"
        ));
        fs::remove_file(&annotated).unwrap();
        assert!(matches!(
            verify_bundle(&output),
            Err(ExportError::MissingRequiredAsset(path)) if path == "annotated.png"
        ));
    }

    #[test]
    fn refuses_overwrite_and_missing_annotated_image() {
        let (loaded, evidence_id, task_id, _) = base_project();
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("export.supernova-bundle");
        let request = ExportRequest {
            evidence_id: evidence_id.clone(),
            task_id: None,
            annotated_asset_ref: "annotated.png".into(),
        };
        publish(&loaded, &request, &output, 20).unwrap();
        assert!(output.join("task.json").exists());
        let manifest: StructureBundleManifest =
            serde_json::from_slice(&std::fs::read(output.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest.task_id, Some(task_id));
        assert!(matches!(
            publish(&loaded, &request, &output, 21),
            Err(ExportError::OutputAlreadyExists(_))
        ));

        let mut without_annotated = loaded;
        without_annotated.assets.remove("annotated.png");
        let second = root.path().join("missing-annotated");
        assert!(matches!(
            publish(&without_annotated, &request, &second, 21),
            Err(ExportError::MissingRequiredAsset(_))
        ));
    }
}
