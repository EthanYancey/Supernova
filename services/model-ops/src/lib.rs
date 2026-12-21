use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use supernova_model_router::{AccountId, MinimalDataPackage, PackageId, PackagePurpose};
use thiserror::Error;

pub const BACKUP_DELETION_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

macro_rules! string_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, OpsError> {
                let value = value.into();
                if value.trim().is_empty() {
                    return Err(OpsError::EmptyIdentifier(stringify!($name)));
                }
                Ok(Self(value))
            }
        }

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

string_id!(TrainingJobId);
string_id!(ModelVersion);
string_id!(OperationId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletionScope {
    Online,
    Index,
    Cache,
    TrainingQueue,
    Backup,
}

pub trait DataBackend {
    fn store_package(&mut self, package: &MinimalDataPackage) -> Result<(), String>;
    fn delete_scope(&mut self, package_id: &PackageId, scope: DeletionScope) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterministicBackend {
    packages: BTreeSet<PackageId>,
    deleted: BTreeMap<PackageId, BTreeSet<DeletionScope>>,
    fail_scopes: BTreeSet<(PackageId, DeletionScope)>,
}

impl DeterministicBackend {
    pub fn fail_scope(&mut self, package_id: PackageId, scope: DeletionScope) {
        self.fail_scopes.insert((package_id, scope));
    }

    pub fn clear_failure(&mut self, package_id: &PackageId, scope: DeletionScope) {
        self.fail_scopes.remove(&(package_id.clone(), scope));
    }

    pub fn is_deleted(&self, package_id: &PackageId, scope: DeletionScope) -> bool {
        self.deleted
            .get(package_id)
            .is_some_and(|scopes| scopes.contains(&scope))
    }
}

impl DataBackend for DeterministicBackend {
    fn store_package(&mut self, package: &MinimalDataPackage) -> Result<(), String> {
        self.packages.insert(package.package_id().clone());
        Ok(())
    }

    fn delete_scope(&mut self, package_id: &PackageId, scope: DeletionScope) -> Result<(), String> {
        if self.fail_scopes.contains(&(package_id.clone(), scope)) {
            return Err(format!(
                "injected deletion failure for {package_id} {scope:?}"
            ));
        }
        self.packages.remove(package_id);
        self.deleted
            .entry(package_id.clone())
            .or_default()
            .insert(scope);
        Ok(())
    }
}

pub trait SignatureVerifier {
    fn verify(&self, artifact_sha256: &str, signature: &str) -> bool;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicSignatureVerifier;

impl SignatureVerifier for DeterministicSignatureVerifier {
    fn verify(&self, artifact_sha256: &str, signature: &str) -> bool {
        signature == format!("valid:{artifact_sha256}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeRecord {
    pub account_id: AccountId,
    pub purpose: PackagePurpose,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub confirmed_for_training: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionJob {
    pub operation_id: OperationId,
    pub package_id: PackageId,
    pub requested_at_ms: i64,
    pub backup_due_at_ms: i64,
    pub immediate_scopes: BTreeSet<DeletionScope>,
    pub backup_completed: bool,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    pub benchmark_id: String,
    pub benchmark_passed: bool,
    pub regression_passed: bool,
    pub privacy_security_passed: bool,
}

impl GateReport {
    pub fn all_passed(&self) -> bool {
        !self.benchmark_id.trim().is_empty()
            && self.benchmark_passed
            && self.regression_passed
            && self.privacy_security_passed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrainingState {
    Queued,
    Running,
    Evaluated { gates: GateReport },
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrainingJob {
    pub job_id: TrainingJobId,
    pub packages: Vec<PackageId>,
    pub state: TrainingState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStatus {
    Candidate,
    Signed,
    Canary,
    Active,
    RolledBack,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRelease {
    pub model_version: ModelVersion,
    pub artifact_sha256: String,
    pub source_job: TrainingJobId,
    pub gates: GateReport,
    pub signature: Option<String>,
    pub status: ReleaseStatus,
    pub canary_percent: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    PackageStored,
    PackageExpired,
    DeletionRequested,
    DeletionRetried,
    ScopeDeleted,
    DeletionFailed,
    BackupPurged,
    TrainingQueued,
    TrainingStarted,
    TrainingEvaluated,
    TrainingFailed,
    CandidateRegistered,
    SignatureVerified,
    SignatureRejected,
    CanaryStarted,
    ModelPromoted,
    ModelRolledBack,
    AutoUpdateChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub sequence: u64,
    pub recorded_at_ms: i64,
    pub actor: String,
    pub action: AuditAction,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelStatusView {
    pub active: Option<ModelVersion>,
    pub canary: Option<ModelVersion>,
    pub releases: Vec<ModelRelease>,
    pub auto_update: bool,
}

pub struct ModelOps<B, V> {
    backend: B,
    verifier: V,
    packages: BTreeMap<PackageId, IntakeRecord>,
    deletions: BTreeMap<OperationId, DeletionJob>,
    training: BTreeMap<TrainingJobId, TrainingJob>,
    releases: BTreeMap<ModelVersion, ModelRelease>,
    active: Option<ModelVersion>,
    canary: Option<ModelVersion>,
    previous_stable: Option<ModelVersion>,
    audit: Vec<AuditEntry>,
    auto_update: bool,
}

impl<B: DataBackend, V: SignatureVerifier> ModelOps<B, V> {
    pub fn new(backend: B, verifier: V) -> Self {
        Self {
            backend,
            verifier,
            packages: BTreeMap::new(),
            deletions: BTreeMap::new(),
            training: BTreeMap::new(),
            releases: BTreeMap::new(),
            active: None,
            canary: None,
            previous_stable: None,
            audit: Vec::new(),
            auto_update: true,
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn intake(&mut self, package: MinimalDataPackage, at_ms: i64) -> Result<(), OpsError> {
        if package.expires_at_ms() <= package.created_at_ms() {
            return Err(OpsError::InvalidRetention);
        }
        if self.packages.contains_key(package.package_id()) {
            return Err(OpsError::DuplicatePackage(package.package_id().clone()));
        }
        self.backend
            .store_package(&package)
            .map_err(OpsError::Backend)?;
        let expires_at_ms = package.expires_at_ms();
        self.packages.insert(
            package.package_id().clone(),
            IntakeRecord {
                account_id: package.account_id().clone(),
                purpose: package.purpose(),
                created_at_ms: package.created_at_ms(),
                expires_at_ms,
                confirmed_for_training: package.confirmed_for_training(),
                active: true,
            },
        );
        self.audit(
            at_ms,
            "system",
            AuditAction::PackageStored,
            package.package_id().as_str(),
        );
        Ok(())
    }

    pub fn sweep_expired(&mut self, now_ms: i64) -> Result<Vec<OperationId>, OpsError> {
        let expired: Vec<_> = self
            .packages
            .iter()
            .filter(|(_, record)| record.active && record.expires_at_ms <= now_ms)
            .map(|(id, _)| id.clone())
            .collect();
        let mut operations = Vec::new();
        for package_id in expired {
            let operation_id =
                OperationId::new(format!("expiry-{}-{now_ms}", package_id.as_str()))?;
            self.delete_package(&package_id, operation_id.clone(), now_ms)?;
            self.audit(
                now_ms,
                "retention",
                AuditAction::PackageExpired,
                package_id.as_str(),
            );
            operations.push(operation_id);
        }
        Ok(operations)
    }

    pub fn revoke_and_delete(
        &mut self,
        account_id: &AccountId,
        purpose: PackagePurpose,
        operation_id: OperationId,
        now_ms: i64,
    ) -> Result<Vec<PackageId>, OpsError> {
        let package_ids: Vec<_> = self
            .packages
            .iter()
            .filter(|(_, record)| {
                record.active && &record.account_id == account_id && record.purpose == purpose
            })
            .map(|(id, _)| id.clone())
            .collect();
        for package_id in &package_ids {
            let scoped_id =
                OperationId::new(format!("{}-{}", operation_id.0, package_id.as_str()))?;
            self.delete_package(package_id, scoped_id, now_ms)?;
        }
        Ok(package_ids)
    }

    fn delete_package(
        &mut self,
        package_id: &PackageId,
        operation_id: OperationId,
        now_ms: i64,
    ) -> Result<(), OpsError> {
        if let Some(record) = self.packages.get_mut(package_id) {
            record.active = false;
        } else {
            return Err(OpsError::UnknownPackage(package_id.clone()));
        }
        let immediate = [
            DeletionScope::Online,
            DeletionScope::Index,
            DeletionScope::Cache,
            DeletionScope::TrainingQueue,
        ];
        let mut completed = BTreeSet::new();
        let mut failure = None;
        self.audit(
            now_ms,
            "deletion",
            AuditAction::DeletionRequested,
            package_id.as_str(),
        );
        for scope in immediate {
            match self.backend.delete_scope(package_id, scope) {
                Ok(()) => {
                    completed.insert(scope);
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::ScopeDeleted,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                }
                Err(message) => {
                    failure = Some(message);
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::DeletionFailed,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                    break;
                }
            }
        }
        self.deletions.insert(
            operation_id.clone(),
            DeletionJob {
                operation_id,
                package_id: package_id.clone(),
                requested_at_ms: now_ms,
                backup_due_at_ms: now_ms + BACKUP_DELETION_WINDOW_MS,
                immediate_scopes: completed,
                backup_completed: false,
                failure: failure.clone(),
            },
        );
        if let Some(message) = failure {
            return Err(OpsError::DeletionFailed(message));
        }
        Ok(())
    }

    pub fn retry_deletion(
        &mut self,
        operation_id: &OperationId,
        now_ms: i64,
    ) -> Result<(), OpsError> {
        let (package_id, failure) = {
            let job = self
                .deletions
                .get(operation_id)
                .ok_or_else(|| OpsError::UnknownDeletion(operation_id.clone()))?;
            (job.package_id.clone(), job.failure.clone())
        };
        if failure.is_none() {
            return Ok(());
        }
        self.audit(
            now_ms,
            "deletion",
            AuditAction::DeletionRetried,
            package_id.as_str(),
        );
        let remaining: Vec<_> = [
            DeletionScope::Online,
            DeletionScope::Index,
            DeletionScope::Cache,
            DeletionScope::TrainingQueue,
        ]
        .into_iter()
        .filter(|scope| {
            !self.deletions[operation_id]
                .immediate_scopes
                .contains(scope)
        })
        .collect();
        for scope in remaining {
            let result = self.backend.delete_scope(&package_id, scope);
            let job = self
                .deletions
                .get_mut(operation_id)
                .expect("selected deletion job exists");
            match result {
                Ok(()) => {
                    job.immediate_scopes.insert(scope);
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::ScopeDeleted,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                }
                Err(message) => {
                    job.failure = Some(message.clone());
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::DeletionFailed,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                    return Err(OpsError::DeletionFailed(message));
                }
            }
        }
        self.deletions
            .get_mut(operation_id)
            .expect("selected deletion job exists")
            .failure = None;
        Ok(())
    }

    pub fn purge_due_backups(&mut self, now_ms: i64) -> Result<usize, OpsError> {
        let due: Vec<_> = self
            .deletions
            .values()
            .filter(|job| !job.backup_completed && job.backup_due_at_ms <= now_ms)
            .map(|job| job.operation_id.clone())
            .collect();
        let mut purged = 0;
        for operation_id in due {
            let package_id = self.deletions[&operation_id].package_id.clone();
            self.backend
                .delete_scope(&package_id, DeletionScope::Backup)
                .map_err(OpsError::DeletionFailed)?;
            let job = self
                .deletions
                .get_mut(&operation_id)
                .expect("selected deletion job exists");
            job.backup_completed = true;
            self.audit(
                now_ms,
                "deletion",
                AuditAction::BackupPurged,
                package_id.as_str(),
            );
            purged += 1;
        }
        Ok(purged)
    }

    pub fn deletion_job(&self, operation_id: &OperationId) -> Option<&DeletionJob> {
        self.deletions.get(operation_id)
    }

    pub fn queue_training(
        &mut self,
        job_id: TrainingJobId,
        packages: Vec<PackageId>,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        if packages.is_empty() {
            return Err(OpsError::NoTrainingData);
        }
        for package_id in &packages {
            let record = self
                .packages
                .get(package_id)
                .ok_or_else(|| OpsError::UnknownPackage(package_id.clone()))?;
            if !record.active
                || record.purpose != PackagePurpose::Training
                || !record.confirmed_for_training
            {
                return Err(OpsError::UnverifiedTrainingData(package_id.clone()));
            }
        }
        if self.training.contains_key(&job_id) {
            return Err(OpsError::DuplicateTrainingJob(job_id));
        }
        self.training.insert(
            job_id.clone(),
            TrainingJob {
                job_id: job_id.clone(),
                packages,
                state: TrainingState::Queued,
            },
        );
        self.audit(at_ms, "training", AuditAction::TrainingQueued, &job_id.0);
        Ok(())
    }

    pub fn start_training(&mut self, job_id: &TrainingJobId, at_ms: i64) -> Result<(), OpsError> {
        let job = self
            .training
            .get_mut(job_id)
            .ok_or_else(|| OpsError::UnknownTrainingJob(job_id.clone()))?;
        if job.state != TrainingState::Queued {
            return Err(OpsError::InvalidTrainingTransition);
        }
        job.state = TrainingState::Running;
        self.audit(at_ms, "training", AuditAction::TrainingStarted, &job_id.0);
        Ok(())
    }

    pub fn finish_training(
        &mut self,
        job_id: &TrainingJobId,
        gates: GateReport,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let job = self
            .training
            .get_mut(job_id)
            .ok_or_else(|| OpsError::UnknownTrainingJob(job_id.clone()))?;
        if job.state != TrainingState::Running {
            return Err(OpsError::InvalidTrainingTransition);
        }
        let action = if gates.all_passed() {
            AuditAction::TrainingEvaluated
        } else {
            AuditAction::TrainingFailed
        };
        job.state = TrainingState::Evaluated { gates };
        self.audit(at_ms, "training", action, &job_id.0);
        Ok(())
    }

    pub fn register_candidate(
        &mut self,
        model_version: ModelVersion,
        artifact_sha256: String,
        source_job: TrainingJobId,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let gates = match self.training.get(&source_job) {
            Some(TrainingJob {
                state: TrainingState::Evaluated { gates },
                ..
            }) if gates.all_passed() => gates.clone(),
            _ => return Err(OpsError::TrainingGateFailed),
        };
        if artifact_sha256.len() != 64
            || !artifact_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(OpsError::InvalidArtifactDigest);
        }
        if self.releases.contains_key(&model_version) {
            return Err(OpsError::DuplicateModel(model_version));
        }
        self.releases.insert(
            model_version.clone(),
            ModelRelease {
                model_version: model_version.clone(),
                artifact_sha256,
                source_job,
                gates,
                signature: None,
                status: ReleaseStatus::Candidate,
                canary_percent: None,
            },
        );
        self.audit(
            at_ms,
            "registry",
            AuditAction::CandidateRegistered,
            &model_version.0,
        );
        Ok(())
    }

    pub fn verify_signature(
        &mut self,
        model_version: &ModelVersion,
        signature: String,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let release = self
            .releases
            .get_mut(model_version)
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        if !self.verifier.verify(&release.artifact_sha256, &signature) {
            self.audit(
                at_ms,
                "registry",
                AuditAction::SignatureRejected,
                &model_version.0,
            );
            return Err(OpsError::InvalidSignature);
        }
        release.signature = Some(signature);
        release.status = ReleaseStatus::Signed;
        self.audit(
            at_ms,
            "registry",
            AuditAction::SignatureVerified,
            &model_version.0,
        );
        Ok(())
    }

    pub fn start_canary(
        &mut self,
        model_version: &ModelVersion,
        percent: u8,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        if percent == 0 || percent > 100 || self.canary.is_some() {
            return Err(OpsError::InvalidCanary);
        }
        let release = self
            .releases
            .get_mut(model_version)
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        if release.status != ReleaseStatus::Signed {
            return Err(OpsError::UnsignedModel);
        }
        release.status = ReleaseStatus::Canary;
        release.canary_percent = Some(percent);
        self.canary = Some(model_version.clone());
        self.audit(
            at_ms,
            "rollout",
            AuditAction::CanaryStarted,
            &model_version.0,
        );
        Ok(())
    }

    pub fn promote_canary(
        &mut self,
        model_version: &ModelVersion,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        if self.canary.as_ref() != Some(model_version) {
            return Err(OpsError::NotCanaryModel(model_version.clone()));
        }
        self.previous_stable = self.active.replace(model_version.clone());
        let active = self.active.as_ref().expect("active model just set").clone();
        let release = self
            .releases
            .get_mut(&active)
            .expect("canary release exists");
        release.status = ReleaseStatus::Active;
        release.canary_percent = None;
        self.canary = None;
        self.audit(at_ms, "rollout", AuditAction::ModelPromoted, &active.0);
        Ok(())
    }

    pub fn report_canary_regression(
        &mut self,
        model_version: &ModelVersion,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        self.rollback_canary(model_version, at_ms)
    }

    pub fn rollback_canary(
        &mut self,
        model_version: &ModelVersion,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        if self.canary.as_ref() != Some(model_version) {
            return Err(OpsError::NotCanaryModel(model_version.clone()));
        }
        if let Some(release) = self.releases.get_mut(model_version) {
            release.status = ReleaseStatus::RolledBack;
            release.canary_percent = None;
        }
        self.canary = None;
        self.audit(
            at_ms,
            "rollout",
            AuditAction::ModelRolledBack,
            &model_version.0,
        );
        Ok(())
    }

    pub fn set_auto_update(&mut self, enabled: bool, at_ms: i64) {
        self.auto_update = enabled;
        self.audit(
            at_ms,
            "user",
            AuditAction::AutoUpdateChanged,
            if enabled { "enabled" } else { "disabled" },
        );
    }

    pub fn model_status(&self) -> ModelStatusView {
        ModelStatusView {
            active: self.active.clone(),
            canary: self.canary.clone(),
            releases: self.releases.values().cloned().collect(),
            auto_update: self.auto_update,
        }
    }

    pub fn audit_log(&self) -> &[AuditEntry] {
        &self.audit
    }

    fn audit(&mut self, recorded_at_ms: i64, actor: &str, action: AuditAction, target: &str) {
        let sequence = u64::try_from(self.audit.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        self.audit.push(AuditEntry {
            sequence,
            recorded_at_ms,
            actor: actor.into(),
            action,
            target: target.into(),
        });
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OpsError {
    #[error("{0} must not be empty")]
    EmptyIdentifier(&'static str),
    #[error("invalid retention window")]
    InvalidRetention,
    #[error("duplicate package: {0}")]
    DuplicatePackage(PackageId),
    #[error("unknown package: {0}")]
    UnknownPackage(PackageId),
    #[error("backend failure: {0}")]
    Backend(String),
    #[error("deletion failed: {0}")]
    DeletionFailed(String),
    #[error("unknown deletion operation: {0}")]
    UnknownDeletion(OperationId),
    #[error("training data is empty")]
    NoTrainingData,
    #[error("training data is inactive, unconfirmed or not for training: {0}")]
    UnverifiedTrainingData(PackageId),
    #[error("duplicate training job: {0}")]
    DuplicateTrainingJob(TrainingJobId),
    #[error("unknown training job: {0}")]
    UnknownTrainingJob(TrainingJobId),
    #[error("invalid training job transition")]
    InvalidTrainingTransition,
    #[error("training job has not passed all gates")]
    TrainingGateFailed,
    #[error("artifact digest must be 64 hexadecimal characters")]
    InvalidArtifactDigest,
    #[error("duplicate model version: {0}")]
    DuplicateModel(ModelVersion),
    #[error("unknown model version: {0}")]
    UnknownModel(ModelVersion),
    #[error("model signature is invalid")]
    InvalidSignature,
    #[error("model must be signed before canary")]
    UnsignedModel,
    #[error("invalid canary percentage or another canary is active")]
    InvalidCanary,
    #[error("model is not the active canary: {0}")]
    NotCanaryModel(ModelVersion),
}

pub type DeterministicModelOps = ModelOps<DeterministicBackend, DeterministicSignatureVerifier>;

impl DeterministicModelOps {
    pub fn deterministic() -> Self {
        Self::new(
            DeterministicBackend::default(),
            DeterministicSignatureVerifier,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model_router::{
        AccountId, ConsentRegistry, DeviceId, PackagePurpose, PackageRequest, TrainingEvidenceKind,
    };

    fn package(purpose: PackagePurpose, created: i64) -> MinimalDataPackage {
        let mut registry = ConsentRegistry::default();
        let account = AccountId::new("account-1").unwrap();
        registry.enable_cloud_inference(account.clone(), 1);
        registry.grant_training(account.clone(), 1);
        let frame_id = FrameId::new("frame-1").unwrap();
        let evidence_id = EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id,
                captured_at_ms: 1,
                width: 100,
                height: 100,
                scale: 1.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: "hash".into(),
                asset_ref: "assets/frame-1.png".into(),
            }],
            1,
            "privacy-v1",
        )
        .unwrap()
        .evidence_id()
        .clone();
        registry
            .authorize_package(PackageRequest {
                package_id: PackageId::new(format!("pkg-{created}-{purpose:?}")).unwrap(),
                account_id: account,
                device_id: DeviceId::new("device-1").unwrap(),
                purpose,
                source_evidence_id: evidence_id,
                source_record_ids: vec!["record-1".into()],
                opaque_payload_ref: "opaque://redacted".into(),
                content_sha256: "a".repeat(64),
                created_at_ms: created,
                training_kind: Some(TrainingEvidenceKind::VerifiedCorrection),
            })
            .unwrap()
    }

    fn passed_gates() -> GateReport {
        GateReport {
            benchmark_id: "frozen-v1".into(),
            benchmark_passed: true,
            regression_passed: true,
            privacy_security_passed: true,
        }
    }

    #[test]
    fn retention_and_deletion_cover_immediate_scopes_and_30_day_backup() {
        let mut ops = DeterministicModelOps::deterministic();
        let inference = package(PackagePurpose::Inference, 1);
        let training = package(PackagePurpose::Training, 1);
        assert_eq!(inference.expires_at_ms(), 86_400_001);
        assert_eq!(training.expires_at_ms(), 5_184_000_001);
        ops.intake(inference.clone(), 1).unwrap();
        ops.intake(training.clone(), 1).unwrap();
        let jobs = ops.sweep_expired(86_400_001).unwrap();
        assert_eq!(jobs.len(), 1);
        let job = ops.deletion_job(&jobs[0]).unwrap();
        assert_eq!(job.backup_due_at_ms, 86_400_001 + BACKUP_DELETION_WINDOW_MS);
        for scope in [
            DeletionScope::Online,
            DeletionScope::Index,
            DeletionScope::Cache,
            DeletionScope::TrainingQueue,
        ] {
            assert!(job.immediate_scopes.contains(&scope));
        }
        let backup_due_at_ms = job.backup_due_at_ms;
        assert_eq!(ops.purge_due_backups(backup_due_at_ms - 1).unwrap(), 0);
        assert_eq!(ops.purge_due_backups(backup_due_at_ms).unwrap(), 1);
    }

    #[test]
    fn deletion_failure_is_observable_and_retryable() {
        let mut ops = DeterministicModelOps::deterministic();
        let pkg = package(PackagePurpose::Inference, 1);
        let package_id = pkg.package_id().clone();
        ops.intake(pkg.clone(), 1).unwrap();
        ops.backend_mut()
            .fail_scope(package_id.clone(), DeletionScope::Index);
        let operation_id = OperationId::new(format!("delete-{package_id}")).unwrap();
        assert!(matches!(
            ops.revoke_and_delete(
                pkg.account_id(),
                PackagePurpose::Inference,
                OperationId::new("delete").unwrap(),
                2,
            ),
            Err(OpsError::DeletionFailed(_))
        ));
        let scoped_operation = OperationId::new(format!("delete-{package_id}")).unwrap();
        let failed = ops.deletion_job(&scoped_operation).unwrap();
        assert!(failed.failure.is_some());
        assert!(failed.immediate_scopes.contains(&DeletionScope::Online));
        assert!(!failed.immediate_scopes.contains(&DeletionScope::Index));
        ops.backend_mut()
            .clear_failure(&package_id, DeletionScope::Index);
        ops.retry_deletion(&scoped_operation, 3).unwrap();
        let completed = ops.deletion_job(&scoped_operation).unwrap();
        assert!(completed.failure.is_none());
        assert_eq!(completed.immediate_scopes.len(), 4);
        assert!(
            ops.audit_log()
                .iter()
                .any(|entry| entry.action == AuditAction::DeletionRetried)
        );
        assert_eq!(operation_id.0, "delete-pkg-1-Inference");
    }

    #[test]
    fn training_requires_confirmed_package_and_all_release_gates() {
        let mut ops = DeterministicModelOps::deterministic();
        let pkg = package(PackagePurpose::Training, 1);
        ops.intake(pkg.clone(), 1).unwrap();
        let job = TrainingJobId::new("train-1").unwrap();
        ops.queue_training(job.clone(), vec![pkg.package_id().clone()], 2)
            .unwrap();
        ops.start_training(&job, 3).unwrap();
        let mut failed = passed_gates();
        failed.privacy_security_passed = false;
        ops.finish_training(&job, failed, 4).unwrap();
        assert_eq!(
            ops.register_candidate(
                ModelVersion::new("model-1").unwrap(),
                "b".repeat(64),
                job,
                5,
            ),
            Err(OpsError::TrainingGateFailed)
        );
    }

    #[test]
    fn signature_canary_promotion_and_automatic_rollback_are_observable() {
        let mut ops = DeterministicModelOps::deterministic();
        let pkg = package(PackagePurpose::Training, 1);
        ops.intake(pkg.clone(), 1).unwrap();
        let job = TrainingJobId::new("train-1").unwrap();
        ops.queue_training(job.clone(), vec![pkg.package_id().clone()], 2)
            .unwrap();
        ops.start_training(&job, 3).unwrap();
        ops.finish_training(&job, passed_gates(), 4).unwrap();
        let model = ModelVersion::new("model-1").unwrap();
        let digest = "b".repeat(64);
        ops.register_candidate(model.clone(), digest.clone(), job, 5)
            .unwrap();
        assert_eq!(
            ops.start_canary(&model, 10, 6),
            Err(OpsError::UnsignedModel)
        );
        ops.verify_signature(&model, format!("valid:{digest}"), 6)
            .unwrap();
        ops.start_canary(&model, 10, 7).unwrap();
        ops.report_canary_regression(&model, 8).unwrap();
        let status = ops.model_status();
        assert_eq!(status.active, None);
        assert_eq!(status.canary, None);
        assert_eq!(status.releases[0].status, ReleaseStatus::RolledBack);
        assert!(
            ops.audit_log()
                .iter()
                .any(|entry| entry.action == AuditAction::ModelRolledBack)
        );
        ops.set_auto_update(false, 9);
        assert!(!ops.model_status().auto_update);
        assert_eq!(
            supernova_model_router::TRAINING_DATA_RETENTION_MS,
            5_184_000_000
        );
    }
}
