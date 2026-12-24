use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use supernova_archive::{ArchivedEvidence, EvidenceArchive};
use supernova_candidate_engine::{CandidateLayer, CandidateReview};
use supernova_corrections::CorrectionOperation;
use supernova_evidence::EvidenceId;
use supernova_task_contract::{ContractStatus, TaskContract, TaskId};
use thiserror::Error;

pub const PROJECT_SCHEMA_VERSION: &str = "supernova.project/v2";
const REVISIONS_DIRECTORY: &str = "revisions";
const ASSETS_DIRECTORY: &str = "assets";
const PROJECT_LOCK_FILE: &str = ".project.lock";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn new(value: impl Into<String>) -> Result<Self, ProjectError> {
        let value = value.into();
        if value.is_empty()
            || !value.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
            || supernova_path_safety::is_windows_reserved_name(&value)
        {
            return Err(ProjectError::InvalidProjectId(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ProjectId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl Display for ProjectId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRecord {
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAsset {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedProject {
    pub document: ProjectDocument,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveReceipt {
    pub revision: u64,
    pub revision_path: PathBuf,
    pub document_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvidenceReplay {
    pub evidence_id: EvidenceId,
    pub evidence: ArchivedEvidence,
    pub contracts: BTreeMap<TaskId, TaskContract>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ProjectDocumentWire", into = "ProjectDocumentWire")]
pub struct ProjectDocument {
    schema_version: String,
    project_id: ProjectId,
    created_at_ms: i64,
    updated_at_ms: i64,
    archive: EvidenceArchive,
    contracts: BTreeMap<TaskId, TaskContract>,
    candidate_layers: BTreeMap<String, CandidateLayer>,
    asset_manifest: BTreeMap<String, AssetRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectDocumentWire {
    schema_version: String,
    project_id: ProjectId,
    created_at_ms: i64,
    updated_at_ms: i64,
    archive: EvidenceArchive,
    contracts: BTreeMap<TaskId, TaskContract>,
    #[serde(default)]
    candidate_layers: BTreeMap<String, CandidateLayer>,
    asset_manifest: BTreeMap<String, AssetRecord>,
}

impl TryFrom<ProjectDocumentWire> for ProjectDocument {
    type Error = ProjectError;

    fn try_from(wire: ProjectDocumentWire) -> Result<Self, Self::Error> {
        let document = Self {
            schema_version: wire.schema_version,
            project_id: wire.project_id,
            created_at_ms: wire.created_at_ms,
            updated_at_ms: wire.updated_at_ms,
            archive: wire.archive,
            contracts: wire.contracts,
            candidate_layers: wire.candidate_layers,
            asset_manifest: wire.asset_manifest,
        };
        document.validate_metadata()?;
        Ok(document)
    }
}

impl From<ProjectDocument> for ProjectDocumentWire {
    fn from(document: ProjectDocument) -> Self {
        Self {
            schema_version: document.schema_version,
            project_id: document.project_id,
            created_at_ms: document.created_at_ms,
            updated_at_ms: document.updated_at_ms,
            archive: document.archive,
            contracts: document.contracts,
            candidate_layers: document.candidate_layers,
            asset_manifest: document.asset_manifest,
        }
    }
}

impl ProjectDocument {
    pub fn new(project_id: ProjectId, created_at_ms: i64) -> Self {
        Self {
            schema_version: PROJECT_SCHEMA_VERSION.into(),
            project_id,
            created_at_ms,
            updated_at_ms: created_at_ms,
            archive: EvidenceArchive::default(),
            contracts: BTreeMap::new(),
            candidate_layers: BTreeMap::new(),
            asset_manifest: BTreeMap::new(),
        }
    }

    pub fn from_imported_parts(
        project_id: ProjectId,
        created_at_ms: i64,
        archive: EvidenceArchive,
        contracts: BTreeMap<TaskId, TaskContract>,
        candidate_layers: BTreeMap<String, CandidateLayer>,
    ) -> Result<Self, ProjectError> {
        let document = Self {
            schema_version: PROJECT_SCHEMA_VERSION.into(),
            project_id,
            created_at_ms,
            updated_at_ms: created_at_ms,
            archive,
            contracts,
            candidate_layers,
            asset_manifest: BTreeMap::new(),
        };
        document.validate_metadata()?;
        Ok(document)
    }

    pub fn schema_version(&self) -> &str {
        &self.schema_version
    }

    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }

    pub fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }

    pub fn updated_at_ms(&self) -> i64 {
        self.updated_at_ms
    }

    pub fn archive(&self) -> &EvidenceArchive {
        &self.archive
    }

    pub fn archive_mut(&mut self) -> &mut EvidenceArchive {
        &mut self.archive
    }

    pub fn contracts(&self) -> &BTreeMap<TaskId, TaskContract> {
        &self.contracts
    }

    pub fn candidate_layers(&self) -> &BTreeMap<String, CandidateLayer> {
        &self.candidate_layers
    }

    pub fn asset_manifest(&self) -> &BTreeMap<String, AssetRecord> {
        &self.asset_manifest
    }

    pub fn add_contract(&mut self, contract: TaskContract) -> Result<(), ProjectError> {
        contract.validate()?;
        if self.contracts.contains_key(contract.contract_id()) {
            return Err(ProjectError::DuplicateContract(
                contract.contract_id().clone(),
            ));
        }
        if let Some(evidence) = contract.evidence()
            && self.archive.get(&evidence.evidence_id).is_none()
        {
            return Err(ProjectError::UnknownEvidence(evidence.evidence_id.clone()));
        }
        self.contracts
            .insert(contract.contract_id().clone(), contract);
        Ok(())
    }

    pub fn replace_draft_contract(&mut self, contract: TaskContract) -> Result<(), ProjectError> {
        contract.validate()?;
        let task_id = contract.contract_id().clone();
        let existing = self
            .contracts
            .get(&task_id)
            .ok_or_else(|| ProjectError::UnknownContract(task_id.clone()))?;
        if existing.status() == ContractStatus::Approved {
            return Err(ProjectError::ApprovedContractImmutable(task_id));
        }
        if let Some(evidence) = contract.evidence()
            && self.archive.get(&evidence.evidence_id).is_none()
        {
            return Err(ProjectError::UnknownEvidence(evidence.evidence_id.clone()));
        }
        self.contracts.insert(task_id, contract);
        Ok(())
    }

    pub fn add_candidate_layer(
        &mut self,
        layer_id: impl Into<String>,
        layer: CandidateLayer,
    ) -> Result<(), ProjectError> {
        let layer_id = layer_id.into();
        if layer_id.is_empty()
            || !layer_id.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
            })
        {
            return Err(ProjectError::InvalidCandidateLayerId(layer_id));
        }
        if self.candidate_layers.contains_key(&layer_id) {
            return Err(ProjectError::DuplicateCandidateLayer(layer_id));
        }
        self.validate_candidate_layer(&layer)?;
        self.candidate_layers.insert(layer_id, layer);
        Ok(())
    }

    pub fn review_candidate(
        &mut self,
        layer_id: &str,
        target_id: &str,
        decision: CandidateReview,
    ) -> Result<(), ProjectError> {
        let layer = self
            .candidate_layers
            .get_mut(layer_id)
            .ok_or_else(|| ProjectError::UnknownCandidateLayer(layer_id.to_owned()))?;
        layer.review(target_id, decision)?;
        Ok(())
    }

    fn validate_candidate_layer(&self, layer: &CandidateLayer) -> Result<(), ProjectError> {
        let archived = self
            .archive
            .get(layer.evidence_id())
            .ok_or_else(|| ProjectError::UnknownEvidence(layer.evidence_id().clone()))?;
        let base = archived
            .versions()
            .get(layer.base_version_id())
            .ok_or_else(|| {
                ProjectError::UnknownCandidateVersion(layer.base_version_id().to_string())
            })?;
        let mut reserved_user_ids = BTreeSet::new();
        for correction_layer in archived.corrections(layer.base_version_id()) {
            for record in &correction_layer.operations {
                match &record.operation {
                    CorrectionOperation::Merge { resulting_id, .. } => {
                        reserved_user_ids.insert(resulting_id.clone());
                    }
                    CorrectionOperation::Split { resulting_ids, .. } => {
                        reserved_user_ids.extend(resulting_ids.iter().cloned());
                    }
                    _ => {}
                }
            }
        }
        layer.validate_against(base, &reserved_user_ids)?;
        Ok(())
    }

    pub fn replay_evidence(
        &self,
        evidence_id: &EvidenceId,
    ) -> Result<EvidenceReplay, ProjectError> {
        let evidence = self
            .archive
            .get(evidence_id)
            .cloned()
            .ok_or_else(|| ProjectError::UnknownEvidence(evidence_id.clone()))?;
        let contracts = self
            .contracts
            .iter()
            .filter(|(_, contract)| {
                contract
                    .evidence()
                    .is_some_and(|reference| &reference.evidence_id == evidence_id)
            })
            .map(|(task_id, contract)| (task_id.clone(), contract.clone()))
            .collect();
        Ok(EvidenceReplay {
            evidence_id: evidence_id.clone(),
            evidence,
            contracts,
        })
    }

    pub fn validate_metadata(&self) -> Result<(), ProjectError> {
        if self.schema_version != PROJECT_SCHEMA_VERSION {
            return Err(ProjectError::UnsupportedSchemaVersion(
                self.schema_version.clone(),
            ));
        }
        if self.created_at_ms > self.updated_at_ms {
            return Err(ProjectError::InvalidTimestamps);
        }
        self.archive.validate()?;
        for (task_id, contract) in &self.contracts {
            if task_id != contract.contract_id() {
                return Err(ProjectError::ContractKeyMismatch(task_id.clone()));
            }
            contract.validate()?;
            if let Some(evidence) = contract.evidence()
                && self.archive.get(&evidence.evidence_id).is_none()
            {
                return Err(ProjectError::UnknownEvidence(evidence.evidence_id.clone()));
            }
        }
        for (layer_id, layer) in &self.candidate_layers {
            if layer_id.is_empty()
                || !layer_id.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                })
            {
                return Err(ProjectError::InvalidCandidateLayerId(layer_id.clone()));
            }
            self.validate_candidate_layer(layer)?;
        }
        let mut case_insensitive_paths = BTreeSet::new();
        for (path, asset) in &self.asset_manifest {
            validate_relative_path(path)?;
            if !case_insensitive_paths.insert(path.to_ascii_lowercase()) {
                return Err(ProjectError::DuplicateAsset(path.clone()));
            }
            if asset.sha256.len() != 64
                || !asset
                    .sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(ProjectError::InvalidAssetHash(path.clone()));
            }
        }
        Ok(())
    }

    fn validate_for_save(&self, assets: &BTreeMap<String, Vec<u8>>) -> Result<(), ProjectError> {
        self.validate_metadata()?;
        for path in assets.keys() {
            validate_relative_path(path)?;
        }

        let mut referenced = BTreeSet::new();
        for evidence_id in self.archive_evidence_ids() {
            let evidence = self
                .archive
                .get(&evidence_id)
                .expect("id came from archive");
            for frame in evidence.snapshot().frames() {
                referenced.insert(frame.asset_ref.clone());
                let bytes = assets
                    .get(&frame.asset_ref)
                    .ok_or_else(|| ProjectError::MissingAsset(frame.asset_ref.clone()))?;
                if frame.frame_hash != frame_hash(frame.width, frame.height, bytes) {
                    return Err(ProjectError::FrameHashMismatch(frame.asset_ref.clone()));
                }
            }
            for version in evidence.versions().versions() {
                referenced.extend(version.referenced_asset_refs().map(str::to_owned));
            }
        }
        for contract in self.contracts.values() {
            for target in contract.targets() {
                referenced.insert(target.crop_ref.clone());
                referenced.insert(target.mask_ref.clone());
            }
            if let Some(evidence) = contract.evidence() {
                referenced.insert(evidence.primary_asset_ref.clone());
                let bytes = assets.get(&evidence.primary_asset_ref).ok_or_else(|| {
                    ProjectError::MissingAsset(evidence.primary_asset_ref.clone())
                })?;
                if evidence.primary_asset_sha256 != sha256(bytes) {
                    return Err(ProjectError::EvidenceAssetHashMismatch);
                }
            }
        }
        for path in referenced {
            if !assets.contains_key(&path) {
                return Err(ProjectError::MissingAsset(path));
            }
        }
        Ok(())
    }

    fn archive_evidence_ids(&self) -> Vec<EvidenceId> {
        self.archive.evidence_ids().cloned().collect()
    }
}

pub struct ProjectStore;

impl ProjectStore {
    pub fn save(
        project_dir: &Path,
        document: &mut ProjectDocument,
        assets: Vec<ProjectAsset>,
        now_ms: i64,
    ) -> Result<SaveReceipt, ProjectError> {
        let asset_map = collect_assets(assets)?;
        let mut candidate = document.clone();
        candidate.validate_for_save(&asset_map)?;
        let lock = ProjectLock::acquire(project_dir)?;

        let revisions_dir = project_dir.join(REVISIONS_DIRECTORY);
        let assets_dir = project_dir.join(ASSETS_DIRECTORY);
        fs::create_dir_all(&revisions_dir)?;
        fs::create_dir_all(&assets_dir)?;
        write_content_addressed_assets(&assets_dir, &asset_map)?;

        candidate.asset_manifest = asset_map
            .iter()
            .map(|(path, bytes)| {
                (
                    path.clone(),
                    AssetRecord {
                        sha256: sha256(bytes),
                        bytes: bytes.len() as u64,
                    },
                )
            })
            .collect();
        candidate.updated_at_ms = now_ms.max(candidate.updated_at_ms);
        candidate.validate_metadata()?;

        let bytes = serde_json::to_vec_pretty(&candidate)
            .map_err(|error| ProjectError::Serialization(error.to_string()))?;
        let document_hash = sha256(&bytes);
        let revision = next_revision(&revisions_dir)?;
        let revision_path = revisions_dir.join(format!("{revision:020}-{document_hash}.json"));
        write_new_file(&revision_path, &bytes)?;
        *document = candidate;
        drop(lock);

        Ok(SaveReceipt {
            revision,
            revision_path,
            document_hash,
        })
    }

    pub fn load(project_dir: &Path) -> Result<LoadedProject, ProjectError> {
        let revisions_dir = project_dir.join(REVISIONS_DIRECTORY);
        let (revision, path) = latest_revision(&revisions_dir)?;
        load_revision_file(project_dir, revision, &path)
    }

    pub fn load_revision(project_dir: &Path, revision: u64) -> Result<LoadedProject, ProjectError> {
        let path = revision_entries(&project_dir.join(REVISIONS_DIRECTORY))?
            .into_iter()
            .find_map(|(candidate, path)| (candidate == revision).then_some(path))
            .ok_or(ProjectError::UnknownRevision(revision))?;
        load_revision_file(project_dir, revision, &path)
    }

    pub fn list_revisions(project_dir: &Path) -> Result<Vec<u64>, ProjectError> {
        revision_numbers(&project_dir.join(REVISIONS_DIRECTORY))
    }

    pub fn verify_all_revisions(project_dir: &Path) -> Result<Vec<u64>, ProjectError> {
        let revisions = Self::list_revisions(project_dir)?;
        for revision in &revisions {
            Self::load_revision(project_dir, *revision)?;
        }
        Ok(revisions)
    }
}

fn load_revision_file(
    project_dir: &Path,
    revision: u64,
    path: &Path,
) -> Result<LoadedProject, ProjectError> {
    let bytes = fs::read(path)?;
    let expected_hash = file_hash_from_revision_name(path)?;
    if sha256(&bytes) != expected_hash {
        return Err(ProjectError::RevisionHashMismatch(path.to_path_buf()));
    }
    let document: ProjectDocument = serde_json::from_slice(&bytes)
        .map_err(|error| ProjectError::InvalidDocument(error.to_string()))?;
    document.validate_metadata()?;

    let mut assets = BTreeMap::new();
    for (logical_path, record) in &document.asset_manifest {
        let asset_path = project_dir.join(ASSETS_DIRECTORY).join(&record.sha256);
        let bytes =
            fs::read(&asset_path).map_err(|_| ProjectError::MissingAsset(logical_path.clone()))?;
        if bytes.len() as u64 != record.bytes || sha256(&bytes) != record.sha256 {
            return Err(ProjectError::AssetHashMismatch(logical_path.clone()));
        }
        assets.insert(logical_path.clone(), bytes);
    }
    document.validate_for_save(&assets)?;
    Ok(LoadedProject {
        document,
        assets,
        revision,
    })
}

fn collect_assets(assets: Vec<ProjectAsset>) -> Result<BTreeMap<String, Vec<u8>>, ProjectError> {
    let mut map = BTreeMap::new();
    let mut case_insensitive = BTreeSet::new();
    for asset in assets {
        validate_relative_path(&asset.path)?;
        if !case_insensitive.insert(asset.path.to_ascii_lowercase()) {
            return Err(ProjectError::DuplicateAsset(asset.path));
        }
        map.insert(asset.path, asset.bytes);
    }
    Ok(map)
}

fn write_content_addressed_assets(
    assets_dir: &Path,
    assets: &BTreeMap<String, Vec<u8>>,
) -> Result<(), ProjectError> {
    for bytes in assets.values() {
        let hash = sha256(bytes);
        let destination = assets_dir.join(&hash);
        if destination.exists() {
            let existing = fs::read(&destination)?;
            if existing != *bytes {
                return Err(ProjectError::AssetHashMismatch(hash));
            }
            continue;
        }
        let temporary = assets_dir.join(format!(
            ".{hash}.tmp-{}-{}",
            std::process::id(),
            timestamp_suffix()
        ));
        if let Err(error) = write_file_and_sync(&temporary, bytes) {
            return Err(cleanup_temporary_file(&temporary, error));
        }
        if let Err(error) = fs::rename(&temporary, &destination) {
            return Err(cleanup_temporary_file(&temporary, error.into()));
        }
    }
    Ok(())
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), ProjectError> {
    if path.exists() {
        return Err(ProjectError::RevisionAlreadyExists(path.to_path_buf()));
    }
    let temporary =
        path.with_extension(format!("tmp-{}-{}", std::process::id(), timestamp_suffix()));
    if let Err(error) = write_file_and_sync(&temporary, bytes) {
        return Err(cleanup_temporary_file(&temporary, error));
    }
    if let Err(error) = fs::rename(&temporary, path) {
        return Err(cleanup_temporary_file(&temporary, error.into()));
    }
    Ok(())
}

fn cleanup_temporary_file(path: &Path, error: ProjectError) -> ProjectError {
    match fs::remove_file(path) {
        Ok(()) => error,
        Err(cleanup) => ProjectError::CleanupFailed {
            original: error.to_string(),
            cleanup: cleanup.to_string(),
        },
    }
}

fn write_file_and_sync(path: &Path, bytes: &[u8]) -> Result<(), ProjectError> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn next_revision(revisions_dir: &Path) -> Result<u64, ProjectError> {
    Ok(revision_numbers(revisions_dir)?
        .last()
        .copied()
        .unwrap_or(0)
        + 1)
}

fn latest_revision(revisions_dir: &Path) -> Result<(u64, PathBuf), ProjectError> {
    revision_entries(revisions_dir)?
        .pop()
        .ok_or(ProjectError::NoRevisions)
}

fn revision_numbers(revisions_dir: &Path) -> Result<Vec<u64>, ProjectError> {
    Ok(revision_entries(revisions_dir)?
        .into_iter()
        .map(|(revision, _)| revision)
        .collect())
}

fn revision_entries(revisions_dir: &Path) -> Result<Vec<(u64, PathBuf)>, ProjectError> {
    if !revisions_dir.exists() {
        return Ok(Vec::new());
    }
    let mut revisions = Vec::new();
    for entry in fs::read_dir(revisions_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) == Some("json")
            && let Ok((revision, _)) = revision_from_file_name(&path)
        {
            revisions.push((revision, path));
        }
    }
    revisions.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    for pair in revisions.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(ProjectError::DuplicateRevisionNumber(pair[0].0));
        }
    }
    Ok(revisions)
}

fn revision_from_file_name(path: &Path) -> Result<(u64, String), ProjectError> {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| ProjectError::InvalidRevisionPath(path.to_path_buf()))?;
    let (revision, hash) = stem
        .split_once('-')
        .ok_or_else(|| ProjectError::InvalidRevisionPath(path.to_path_buf()))?;
    let revision = revision
        .parse::<u64>()
        .map_err(|_| ProjectError::InvalidRevisionPath(path.to_path_buf()))?;
    if hash.len() != 64 {
        return Err(ProjectError::InvalidRevisionPath(path.to_path_buf()));
    }
    Ok((revision, hash.into()))
}

fn file_hash_from_revision_name(path: &Path) -> Result<String, ProjectError> {
    revision_from_file_name(path).map(|(_, hash)| hash)
}

fn validate_relative_path(path: &str) -> Result<(), ProjectError> {
    if !supernova_path_safety::is_safe_relative_path(path) {
        return Err(ProjectError::InvalidAssetPath(path.into()));
    }
    Ok(())
}

struct ProjectLock {
    path: PathBuf,
}

impl ProjectLock {
    fn acquire(project_dir: &Path) -> Result<Self, ProjectError> {
        if let Some(parent) = project_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let name = project_dir
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| ProjectError::InvalidProjectPath(project_dir.to_path_buf()))?;
        let path = project_dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!(".{name}{PROJECT_LOCK_FILE}"));
        if try_acquire_project_lock(&path)? {
            return Ok(Self { path });
        }
        let stale = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age > Duration::from_secs(15 * 60));
        if stale {
            fs::remove_file(&path)?;
            if try_acquire_project_lock(&path)? {
                return Ok(Self { path });
            }
        }
        Err(ProjectError::ProjectLocked)
    }
}

fn try_acquire_project_lock(path: &Path) -> Result<bool, io::Error> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

impl Drop for ProjectLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn frame_hash(width: u32, height: u32, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(bytes);
    hex::encode(hash.finalize())
}

fn timestamp_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("invalid project id: {0}")]
    InvalidProjectId(String),
    #[error("project schema version is unsupported: {0}")]
    UnsupportedSchemaVersion(String),
    #[error("project timestamps are invalid")]
    InvalidTimestamps,
    #[error("project path is invalid: {0}")]
    InvalidProjectPath(PathBuf),
    #[error("asset path is invalid: {0}")]
    InvalidAssetPath(String),
    #[error("duplicate asset path: {0}")]
    DuplicateAsset(String),
    #[error("asset is missing: {0}")]
    MissingAsset(String),
    #[error("asset hash is invalid: {0}")]
    InvalidAssetHash(String),
    #[error("asset hash does not match: {0}")]
    AssetHashMismatch(String),
    #[error("frame hash does not match its asset: {0}")]
    FrameHashMismatch(String),
    #[error("primary evidence asset hash does not match contract")]
    EvidenceAssetHashMismatch,
    #[error("duplicate contract id: {0}")]
    DuplicateContract(TaskId),
    #[error("contract draft is unknown: {0}")]
    UnknownContract(TaskId),
    #[error("approved contract is immutable: {0}")]
    ApprovedContractImmutable(TaskId),
    #[error("candidate layer id is invalid: {0}")]
    InvalidCandidateLayerId(String),
    #[error("candidate layer already exists: {0}")]
    DuplicateCandidateLayer(String),
    #[error("candidate layer is unknown: {0}")]
    UnknownCandidateLayer(String),
    #[error("candidate layer base version is unknown: {0}")]
    UnknownCandidateVersion(String),
    #[error(transparent)]
    Candidate(#[from] supernova_candidate_engine::CandidateError),
    #[error("contract map key does not match contract id: {0}")]
    ContractKeyMismatch(TaskId),
    #[error("contract references unknown evidence: {0}")]
    UnknownEvidence(EvidenceId),
    #[error("project has no revisions")]
    NoRevisions,
    #[error("project revision is unknown: {0}")]
    UnknownRevision(u64),
    #[error("project revision path is invalid: {0}")]
    InvalidRevisionPath(PathBuf),
    #[error("project revision hash does not match file name: {0}")]
    RevisionHashMismatch(PathBuf),
    #[error("project revision already exists: {0}")]
    RevisionAlreadyExists(PathBuf),
    #[error("multiple revision files share sequence number {0}")]
    DuplicateRevisionNumber(u64),
    #[error("project is locked by another writer")]
    ProjectLocked,
    #[error("project document is invalid: {0}")]
    InvalidDocument(String),
    #[error("project serialization failed: {0}")]
    Serialization(String),
    #[error("project save failed: {original}; temporary-file cleanup failed: {cleanup}")]
    CleanupFailed { original: String, cleanup: String },
    #[error("archive validation failed: {0}")]
    Archive(#[from] supernova_archive::ArchiveError),
    #[error("contract validation failed: {0}")]
    Contract(#[from] supernova_task_contract::ContractError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_candidate_engine::{CandidateNode, CandidateProvenance};
    use supernova_corrections::{
        CorrectionLayer, CorrectionOperation, CorrectionRecord, CorrectionSource, PatchId,
    };
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
    use supernova_structure::{
        ObservedNode, ObservedStructure, UnknownReason, UnknownRegion, Visibility,
    };
    use supernova_task_contract::{
        CompletionCriterion, ContractStatus, CoordinateSpace, ForbiddenConstraint, FrameCitation,
        NormalizedRect, Operation, OperationKind, Scope, Size, TargetCitation, TaskContract,
        TaskEvidence, TextValue,
    };
    use supernova_versioning::{GenerationMetadata, VersionId};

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

    fn fixture() -> (ProjectDocument, Vec<ProjectAsset>, EvidenceId, TaskId) {
        let evidence_bytes = vec![1, 2, 3, 4];
        let asset_hash = sha256(&evidence_bytes);
        let frame_hash = frame_hash(1440, 900, &evidence_bytes);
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
                frame_hash: frame_hash.clone(),
                asset_ref: "evidence.png".into(),
            }],
            2,
            "privacy-v1",
        )
        .unwrap();
        let evidence_id = snapshot.evidence_id().clone();
        let evidence_hash = snapshot.content_hash().to_owned();
        let version_id = VersionId::new("v1").unwrap();
        let mut document = ProjectDocument::new(ProjectId::new("project_1").unwrap(), 1);
        document
            .archive_mut()
            .insert_snapshot(snapshot.clone())
            .unwrap();
        document
            .archive_mut()
            .create_root(
                &evidence_id,
                version_id.clone(),
                3,
                GenerationMetadata {
                    model_version: "model-1".into(),
                    pipeline_version: "pipeline-1".into(),
                    generated_at_ms: 3,
                },
                observed_button(&snapshot),
            )
            .unwrap();
        document
            .archive_mut()
            .add_correction_layer(
                &evidence_id,
                CorrectionLayer::new(
                    PatchId::new("patch-1").unwrap(),
                    version_id,
                    vec![CorrectionRecord {
                        operation_id: "note-1".into(),
                        operation: CorrectionOperation::AddNote {
                            target_id: "button".into(),
                            note: "Enable only order 1048".into(),
                        },
                    }],
                    CorrectionSource::User,
                    4,
                    None,
                )
                .unwrap(),
            )
            .unwrap();

        let task_id = TaskId::new("snv_001").unwrap();
        let mut contract = TaskContract::draft(task_id.clone(), 5);
        contract
            .set_goal(
                Some(TextValue::new("Enable order 1048", Provenance::UserProvided).unwrap()),
                5,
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
                5,
            )
            .unwrap();
        contract
            .set_operation(
                Some(Operation {
                    kind: OperationKind::Activate,
                    target_ids: vec!["button".into()],
                    description: None,
                }),
                5,
            )
            .unwrap();
        contract
            .set_scope(
                Some(Scope {
                    include_target_ids: vec!["button".into()],
                    exclude_target_ids: vec![],
                    description: None,
                }),
                5,
            )
            .unwrap();
        contract
            .set_forbidden(
                Some(vec![ForbiddenConstraint {
                    constraint_id: "no-submit".into(),
                    description: TextValue::new("Do not submit", Provenance::UserProvided).unwrap(),
                    target_ids: vec![],
                }]),
                5,
            )
            .unwrap();
        contract
            .set_completion_criteria(
                vec![CompletionCriterion::StateEquals {
                    target_id: "button".into(),
                    expected: "enabled".into(),
                    provenance: Provenance::UserProvided,
                }],
                5,
            )
            .unwrap();
        contract
            .set_evidence(
                Some(TaskEvidence {
                    evidence_id: evidence_id.clone(),
                    evidence_hash,
                    primary_frame_id: primary.clone(),
                    primary_size: Size::new(1440, 900).unwrap(),
                    primary_asset_ref: "evidence.png".into(),
                    primary_asset_sha256: asset_hash,
                    coordinate_space: CoordinateSpace::NormalizedTopLeft,
                    frames: vec![FrameCitation {
                        frame_id: primary,
                        frame_hash,
                        captured_at_ms: 1,
                    }],
                }),
                5,
            )
            .unwrap();
        contract.approve("user", 6).unwrap();
        document.add_contract(contract).unwrap();

        (
            document,
            vec![
                ProjectAsset {
                    path: "evidence.png".into(),
                    bytes: evidence_bytes,
                },
                ProjectAsset {
                    path: "assets/crop.png".into(),
                    bytes: vec![5, 6],
                },
                ProjectAsset {
                    path: "assets/mask.png".into(),
                    bytes: vec![7, 8],
                },
            ],
            evidence_id,
            task_id,
        )
    }

    #[test]
    fn saves_appends_revisions_and_replays_project_offline() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("demo.supernova");
        let (mut document, assets, evidence_id, task_id) = fixture();

        let first = ProjectStore::save(&project_dir, &mut document, assets.clone(), 10).unwrap();
        assert_eq!(first.revision, 1);
        let first_bytes = fs::read(&first.revision_path).unwrap();

        let second = ProjectStore::save(&project_dir, &mut document, assets, 11).unwrap();
        assert_eq!(second.revision, 2);
        assert_eq!(fs::read(&first.revision_path).unwrap(), first_bytes);
        assert_eq!(
            ProjectStore::list_revisions(&project_dir).unwrap(),
            vec![1, 2]
        );
        let historical = ProjectStore::load_revision(&project_dir, 1).unwrap();
        assert_eq!(historical.revision, 1);
        assert_eq!(historical.assets["evidence.png"], vec![1, 2, 3, 4]);
        assert!(matches!(
            ProjectStore::load_revision(&project_dir, 9),
            Err(ProjectError::UnknownRevision(9))
        ));

        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert_eq!(loaded.revision, 2);
        let replay = loaded.document.replay_evidence(&evidence_id).unwrap();
        assert_eq!(replay.evidence.versions().len(), 1);
        assert_eq!(
            replay
                .evidence
                .corrections(&VersionId::new("v1").unwrap())
                .len(),
            1
        );
        assert_eq!(replay.contracts.len(), 1);
        assert_eq!(
            replay.contracts[&task_id].status(),
            ContractStatus::Approved
        );
        assert_eq!(loaded.assets["evidence.png"], vec![1, 2, 3, 4]);

        let moved = root.path().join("moved.supernova");
        fs::rename(&project_dir, &moved).unwrap();
        let moved_project = ProjectStore::load(&moved).unwrap();
        assert_eq!(moved_project.revision, 2);
        assert!(moved_project.document.replay_evidence(&evidence_id).is_ok());
    }

    #[test]
    fn requires_authoritative_structure_assets_without_contract_references() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("missing-node-mask.supernova");
        let (mut document, mut assets, _, _) = fixture();
        document.contracts.clear();
        assets.retain(|asset| asset.path != "assets/mask.png");

        let error = ProjectStore::save(&project_dir, &mut document, assets, 10).unwrap_err();
        assert!(matches!(
            error,
            ProjectError::MissingAsset(ref path) if path == "assets/mask.png"
        ));
        assert!(!project_dir.exists());

        let project_dir = root.path().join("missing-unknown-mask.supernova");
        let (document, assets, evidence_id, _) = fixture();
        let snapshot = document
            .archive()
            .get(&evidence_id)
            .unwrap()
            .snapshot()
            .clone();
        let evidence_asset = assets
            .into_iter()
            .find(|asset| asset.path == "evidence.png")
            .unwrap();
        let mut unknown_document = ProjectDocument::new(ProjectId::new("unknown_only").unwrap(), 1);
        unknown_document
            .archive_mut()
            .insert_snapshot(snapshot.clone())
            .unwrap();
        let frame_id = snapshot.primary_frame_id().clone();
        let mut structure =
            ObservedStructure::new(evidence_id.clone(), frame_id.clone(), "test-engine");
        structure
            .insert_unknown(UnknownRegion {
                unknown_id: "unknown:full-frame".into(),
                frame_id,
                bbox: supernova_structure::NormalizedRect::full(),
                mask_ref: "assets/unknown-mask.png".into(),
                reason: UnknownReason::NoSemanticSignal,
                related_target_ids: Vec::new(),
                provenance: Provenance::Unknown,
            })
            .unwrap();
        unknown_document
            .archive_mut()
            .create_root(
                &evidence_id,
                VersionId::new("v1").unwrap(),
                1,
                GenerationMetadata {
                    model_version: "model-1".into(),
                    pipeline_version: "pipeline-1".into(),
                    generated_at_ms: 1,
                },
                structure,
            )
            .unwrap();

        let error = ProjectStore::save(
            &project_dir,
            &mut unknown_document,
            vec![evidence_asset],
            10,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            ProjectError::MissingAsset(ref path) if path == "assets/unknown-mask.png"
        ));
        assert!(!project_dir.exists());
    }

    #[test]
    fn failed_second_save_does_not_replace_previous_revision() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("demo.supernova");
        let (mut document, mut assets, evidence_id, _) = fixture();
        ProjectStore::save(&project_dir, &mut document, assets.clone(), 10).unwrap();
        let persisted_timestamp = document.updated_at_ms;
        let persisted_manifest = document.asset_manifest.clone();

        assets.retain(|asset| asset.path != "assets/mask.png");
        let error = ProjectStore::save(&project_dir, &mut document, assets, 11).unwrap_err();
        assert!(matches!(error, ProjectError::MissingAsset(_)));
        assert_eq!(document.updated_at_ms, persisted_timestamp);
        assert_eq!(document.asset_manifest, persisted_manifest);
        assert_eq!(ProjectStore::list_revisions(&project_dir).unwrap(), vec![1]);
        let loaded = ProjectStore::load(&project_dir).unwrap();
        assert!(loaded.document.replay_evidence(&evidence_id).is_ok());
    }

    #[test]
    fn verifies_all_historical_revisions_and_detects_old_revision_corruption() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("history.supernova");
        let (mut document, assets, _, _) = fixture();
        let first = ProjectStore::save(&project_dir, &mut document, assets.clone(), 10).unwrap();
        ProjectStore::save(&project_dir, &mut document, assets, 11).unwrap();
        assert_eq!(
            ProjectStore::verify_all_revisions(&project_dir).unwrap(),
            [1, 2]
        );

        let mut bytes = fs::read(&first.revision_path).unwrap();
        bytes.push(b' ');
        fs::write(&first.revision_path, bytes).unwrap();
        assert!(matches!(
            ProjectStore::verify_all_revisions(&project_dir),
            Err(ProjectError::RevisionHashMismatch(path)) if path == first.revision_path
        ));
        assert_eq!(ProjectStore::load(&project_dir).unwrap().revision, 2);
    }

    #[test]
    fn detects_corrupt_or_missing_assets_and_invalid_project_id() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("demo.supernova");
        let (mut document, assets, _, _) = fixture();
        ProjectStore::save(&project_dir, &mut document, assets, 10).unwrap();
        let loaded = ProjectStore::load(&project_dir).unwrap();
        let evidence_hash = loaded.document.asset_manifest()["evidence.png"]
            .sha256
            .clone();
        let asset_path = project_dir.join(ASSETS_DIRECTORY).join(evidence_hash);
        let mut bytes = fs::read(&asset_path).unwrap();
        bytes[0] ^= 0xff;
        fs::write(&asset_path, bytes).unwrap();
        assert!(matches!(
            ProjectStore::load(&project_dir),
            Err(ProjectError::AssetHashMismatch(_))
        ));

        assert!(ProjectId::new("CON").is_err());
        assert!(ProjectId::new("../escape").is_err());
    }

    #[test]
    fn detects_duplicate_revision_numbers_and_case_colliding_asset_manifest() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("demo.supernova");
        let (mut document, assets, _, _) = fixture();
        let receipt = ProjectStore::save(&project_dir, &mut document, assets, 10).unwrap();
        let revisions_dir = project_dir.join(REVISIONS_DIRECTORY);
        let duplicate =
            revisions_dir.join(format!("{:020}-{}.json", receipt.revision, "b".repeat(64)));
        fs::copy(&receipt.revision_path, &duplicate).unwrap();
        assert!(matches!(
            ProjectStore::list_revisions(&project_dir),
            Err(ProjectError::DuplicateRevisionNumber(1))
        ));

        document.asset_manifest.insert(
            "Picture.png".into(),
            AssetRecord {
                sha256: "a".repeat(64),
                bytes: 1,
            },
        );
        document.asset_manifest.insert(
            "picture.png".into(),
            AssetRecord {
                sha256: "b".repeat(64),
                bytes: 1,
            },
        );
        assert!(matches!(
            document.validate_metadata(),
            Err(ProjectError::DuplicateAsset(_))
        ));
    }

    #[test]
    fn replaces_editable_drafts_but_rejects_approved_or_unknown_contracts() {
        let (mut document, _, _, _) = fixture();
        let approved_id = document.contracts.keys().next().unwrap().clone();
        let approved = document.contracts[&approved_id].clone();
        assert!(matches!(
            document.replace_draft_contract(approved),
            Err(ProjectError::ApprovedContractImmutable(id)) if id == approved_id
        ));

        let draft_id = TaskId::new("snv_draft_edit").unwrap();
        let draft = TaskContract::draft(draft_id.clone(), 1);
        document.add_contract(draft.clone()).unwrap();
        let mut revised = draft;
        revised
            .set_goal(
                Some(TextValue::new("Draft goal", Provenance::UserProvided).unwrap()),
                2,
            )
            .unwrap();
        document.replace_draft_contract(revised).unwrap();
        assert_eq!(
            document.contracts()[&draft_id]
                .goal()
                .map(|goal| goal.text.as_str()),
            Some("Draft goal")
        );
        let missing_id = TaskId::new("snv_missing").unwrap();
        assert!(matches!(
            document.replace_draft_contract(TaskContract::draft(missing_id.clone(), 3)),
            Err(ProjectError::UnknownContract(id)) if id == missing_id
        ));
    }

    #[test]
    fn candidate_layers_persist_and_review_without_changing_base_tree() {
        let root = tempfile::tempdir().unwrap();
        let project_dir = root.path().join("candidates.supernova");
        let (mut document, assets, evidence_id, _) = fixture();
        let base = document
            .archive()
            .get(&evidence_id)
            .unwrap()
            .versions()
            .get(&VersionId::new("v1").unwrap())
            .unwrap()
            .clone();
        let layer = CandidateLayer::new(
            &base,
            [CandidateNode {
                target_id: "candidate:button".into(),
                parent_id: Some("button".into()),
                role: "inferred_detail".into(),
                label: Some("Inspect button detail".into()),
                bbox: supernova_structure::NormalizedRect::full(),
                provenance: CandidateProvenance::Inferred,
                confidence: 0.42,
                evidence_refs: vec!["button".into()],
                review: CandidateReview::Pending,
            }],
            &BTreeSet::new(),
        )
        .unwrap();
        document.add_candidate_layer("candidate-v1", layer).unwrap();
        assert!(matches!(
            document.add_candidate_layer(
                "candidate-v1",
                CandidateLayer::new(
                    &base,
                    [CandidateNode {
                        target_id: "candidate:other".into(),
                        parent_id: Some("button".into()),
                        role: "inferred_detail".into(),
                        label: None,
                        bbox: supernova_structure::NormalizedRect::full(),
                        provenance: CandidateProvenance::Inferred,
                        confidence: 0.3,
                        evidence_refs: vec!["button".into()],
                        review: CandidateReview::Pending,
                    }],
                    &BTreeSet::new(),
                )
                .unwrap()
            ),
            Err(ProjectError::DuplicateCandidateLayer(_))
        ));
        document
            .review_candidate(
                "candidate-v1",
                "candidate:button",
                CandidateReview::Accepted,
            )
            .unwrap();
        assert!(matches!(
            document.review_candidate(
                "candidate-v1",
                "candidate:button",
                CandidateReview::Rejected,
            ),
            Err(ProjectError::Candidate(
                supernova_candidate_engine::CandidateError::AlreadyReviewed(_)
            ))
        ));

        ProjectStore::save(&project_dir, &mut document, assets, 20).unwrap();
        let loaded = ProjectStore::load(&project_dir).unwrap();
        let persisted = loaded.document.candidate_layers()["candidate-v1"]
            .get("candidate:button")
            .unwrap();
        assert_eq!(persisted.review, CandidateReview::Accepted);
        assert_eq!(persisted.provenance, CandidateProvenance::Inferred);
        assert_eq!(
            loaded
                .document
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .len(),
            1
        );
    }
}
