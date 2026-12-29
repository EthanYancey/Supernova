use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_model_router::{
    AccountId, ConsentRegistry, MinimalDataPackage, PackageId, PackagePurpose, PackageRequest,
    RouteDecision, RouteInput, RouterError, TrustedClock,
};
use thiserror::Error;

pub const BACKUP_DELETION_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

macro_rules! string_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Self::new(value).map_err(serde::de::Error::custom)
            }
        }

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, OpsError> {
                let value = value.into();
                if value.trim().is_empty() {
                    return Err(OpsError::EmptyIdentifier(stringify!($name)));
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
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

pub const IMMEDIATE_DELETION_SCOPES: [DeletionScope; 4] = [
    DeletionScope::Online,
    DeletionScope::Index,
    DeletionScope::Cache,
    DeletionScope::TrainingQueue,
];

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

pub trait TrainingBackend {
    fn start(&mut self, job_id: &TrainingJobId, packages: &[PackageId]) -> Result<(), String>;
    fn poll(&mut self, job_id: &TrainingJobId) -> Result<TrainingPoll, String>;
    fn cancel(&mut self, job_id: &TrainingJobId, reason: &str) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicTrainingBackend;

impl TrainingBackend for DeterministicTrainingBackend {
    fn start(&mut self, _job_id: &TrainingJobId, _packages: &[PackageId]) -> Result<(), String> {
        Ok(())
    }

    fn poll(&mut self, _job_id: &TrainingJobId) -> Result<TrainingPoll, String> {
        Ok(TrainingPoll::Completed(GateReport {
            benchmark_id: "deterministic-frozen-benchmark".into(),
            benchmark_passed: true,
            regression_passed: true,
            privacy_security_passed: true,
        }))
    }

    fn cancel(&mut self, _job_id: &TrainingJobId, _reason: &str) -> Result<(), String> {
        Ok(())
    }
}

pub trait ModelRegistryStore {
    fn store_release(&mut self, release: &ModelRelease) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicModelRegistryStore;

impl ModelRegistryStore for DeterministicModelRegistryStore {
    fn store_release(&mut self, _release: &ModelRelease) -> Result<(), String> {
        Ok(())
    }
}

pub trait ModelDistributor {
    fn set_canary(&mut self, model: &ModelVersion, percent: u8) -> Result<(), String>;
    fn promote(&mut self, model: &ModelVersion) -> Result<(), String>;
    fn rollback(&mut self, model: &ModelVersion) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicModelDistributor;

impl ModelDistributor for DeterministicModelDistributor {
    fn set_canary(&mut self, _model: &ModelVersion, _percent: u8) -> Result<(), String> {
        Ok(())
    }

    fn promote(&mut self, _model: &ModelVersion) -> Result<(), String> {
        Ok(())
    }

    fn rollback(&mut self, _model: &ModelVersion) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeRecord {
    pub account_id: AccountId,
    pub purpose: PackagePurpose,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub confirmed_for_training: bool,
    pub consent_epoch: u64,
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
    pub backup_failure: Option<String>,
    pub training_cancel_failure: Option<String>,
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
pub enum TrainingPoll {
    Pending,
    Retryable { message: String },
    Completed(GateReport),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrainingState {
    Queued,
    Running,
    Evaluated { gates: GateReport },
    Failed { message: String },
    Cancelled { message: String },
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
    Standby,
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
    DataAccessed,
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
    TrainingCancelled,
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
    consent: ConsentRegistry,
    training_backend: Box<dyn TrainingBackend + Send>,
    registry_store: Box<dyn ModelRegistryStore + Send>,
    distributor: Box<dyn ModelDistributor + Send>,
    packages: BTreeMap<PackageId, IntakeRecord>,
    deletions: BTreeMap<OperationId, DeletionJob>,
    training: BTreeMap<TrainingJobId, TrainingJob>,
    releases: BTreeMap<ModelVersion, ModelRelease>,
    active: Option<ModelVersion>,
    canary: Option<ModelVersion>,
    previous_stable: Option<ModelVersion>,
    audit: Vec<AuditEntry>,
    auto_update: BTreeMap<AccountId, bool>,
}

impl<B: DataBackend, V: SignatureVerifier> ModelOps<B, V> {
    pub fn new(backend: B, verifier: V, consent: ConsentRegistry) -> Self {
        Self {
            backend,
            verifier,
            consent,
            training_backend: Box::new(DeterministicTrainingBackend),
            registry_store: Box::new(DeterministicModelRegistryStore),
            distributor: Box::new(DeterministicModelDistributor),
            packages: BTreeMap::new(),
            deletions: BTreeMap::new(),
            training: BTreeMap::new(),
            releases: BTreeMap::new(),
            active: None,
            canary: None,
            previous_stable: None,
            audit: Vec::new(),
            auto_update: BTreeMap::new(),
        }
    }

    pub fn with_adapters(
        backend: B,
        verifier: V,
        consent: ConsentRegistry,
        training_backend: Box<dyn TrainingBackend + Send>,
        registry_store: Box<dyn ModelRegistryStore + Send>,
        distributor: Box<dyn ModelDistributor + Send>,
    ) -> Self {
        Self {
            backend,
            verifier,
            consent,
            training_backend,
            registry_store,
            distributor,
            packages: BTreeMap::new(),
            deletions: BTreeMap::new(),
            training: BTreeMap::new(),
            releases: BTreeMap::new(),
            active: None,
            canary: None,
            previous_stable: None,
            audit: Vec::new(),
            auto_update: BTreeMap::new(),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn enable_cloud_inference(&mut self, account_id: AccountId, at_ms: i64) {
        self.consent.enable_cloud_inference(account_id, at_ms);
    }

    pub fn grant_training(&mut self, account_id: AccountId, at_ms: i64) {
        self.consent.grant_training(account_id, at_ms);
    }

    pub fn authorize_package(
        &self,
        request: PackageRequest,
        clock: &TrustedClock,
    ) -> Result<MinimalDataPackage, OpsError> {
        Ok(self.consent.authorize_package(request, clock)?)
    }

    pub fn consent(&self) -> &ConsentRegistry {
        &self.consent
    }

    pub fn choose_inference_route(
        &mut self,
        input: &RouteInput,
        clock: &TrustedClock,
    ) -> Result<RouteDecision, OpsError> {
        Ok(self.consent.choose_inference_route(input, clock)?)
    }

    pub fn intake(&mut self, package: MinimalDataPackage, at_ms: i64) -> Result<(), OpsError> {
        if package.expires_at_ms() <= package.created_at_ms() {
            return Err(OpsError::InvalidRetention);
        }
        if self.packages.contains_key(package.package_id()) {
            return Err(OpsError::DuplicatePackage(package.package_id().clone()));
        }
        if !self.consent.validate_package(&package) {
            return Err(OpsError::PackageAuthorizationInvalid(
                package.package_id().clone(),
            ));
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
                consent_epoch: package.consent_epoch(),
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

    pub fn sweep_expired(&mut self, clock: &TrustedClock) -> Result<Vec<OperationId>, OpsError> {
        self.sweep_expired_at(clock.now_ms())
    }

    fn sweep_expired_at(&mut self, now_ms: i64) -> Result<Vec<OperationId>, OpsError> {
        let expired: Vec<_> = self
            .packages
            .iter()
            .filter(|(_, record)| record.active && record.expires_at_ms <= now_ms)
            .map(|(id, _)| id.clone())
            .collect();
        let mut operations = Vec::new();
        let mut failures = Vec::new();
        for package_id in expired {
            let operation_id =
                OperationId::new(format!("expiry-{}-{now_ms}", package_id.as_str()))?;
            let result = self.delete_package(&package_id, operation_id.clone(), now_ms);
            self.audit(
                now_ms,
                "retention",
                AuditAction::PackageExpired,
                package_id.as_str(),
            );
            operations.push(operation_id);
            if let Err(error) = result {
                failures.push(format!("{package_id}: {error}"));
            }
        }
        if !failures.is_empty() {
            return Err(OpsError::BatchDeletionFailed(failures));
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
        match purpose {
            PackagePurpose::Inference => self.consent.disable_cloud_inference(account_id),
            PackagePurpose::Training => self.consent.revoke_training(account_id),
        }
        let package_ids: Vec<_> = self
            .packages
            .iter()
            .filter(|(_, record)| {
                record.active && &record.account_id == account_id && record.purpose == purpose
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut failures = Vec::new();
        for package_id in &package_ids {
            let scoped_id =
                OperationId::new(format!("{}-{}", operation_id.as_str(), package_id.as_str()))?;
            if let Err(error) = self.delete_package(package_id, scoped_id, now_ms) {
                failures.push(format!("{package_id}: {error}"));
            }
        }
        if !failures.is_empty() {
            return Err(OpsError::BatchDeletionFailed(failures));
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
        let mut completed = BTreeSet::new();
        let mut failures = Vec::new();
        self.audit(
            now_ms,
            "deletion",
            AuditAction::DeletionRequested,
            package_id.as_str(),
        );
        let cancel_failures = self.cancel_training_for_package(package_id, now_ms);
        let training_cancel_failure =
            (!cancel_failures.is_empty()).then(|| cancel_failures.join("; "));
        for scope in IMMEDIATE_DELETION_SCOPES {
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
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::DeletionFailed,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                    failures.push(format!("{scope:?}: {message}"));
                }
            }
        }
        let failure = (!failures.is_empty()).then(|| failures.join("; "));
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
                backup_failure: None,
                training_cancel_failure: training_cancel_failure.clone(),
            },
        );
        if let Some(message) = failure {
            return Err(OpsError::DeletionFailed(message));
        }
        if let Some(message) = training_cancel_failure {
            return Err(OpsError::DeletionFailed(message));
        }
        Ok(())
    }

    fn cancel_training_for_package(&mut self, package_id: &PackageId, now_ms: i64) -> Vec<String> {
        let mut cancelled_jobs = Vec::new();
        for job in self.training.values() {
            if job.packages.contains(package_id)
                && matches!(
                    job.state,
                    TrainingState::Queued
                        | TrainingState::Running
                        | TrainingState::Evaluated { .. }
                )
            {
                cancelled_jobs.push(job.job_id.clone());
            }
        }
        let reason = format!("package deleted: {package_id}");
        let mut failures = Vec::new();
        for job_id in cancelled_jobs {
            match self.training_backend.cancel(&job_id, &reason) {
                Ok(()) => {
                    if let Some(job) = self.training.get_mut(&job_id) {
                        job.state = TrainingState::Cancelled {
                            message: reason.clone(),
                        };
                    }
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::TrainingCancelled,
                        job_id.as_str(),
                    );
                }
                Err(message) => {
                    if let Some(job) = self.training.get_mut(&job_id) {
                        job.state = TrainingState::Failed {
                            message: message.clone(),
                        };
                    }
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::TrainingFailed,
                        job_id.as_str(),
                    );
                    failures.push(format!("cancel {job_id}: {message}"));
                }
            }
        }
        failures
    }

    pub fn retry_deletion(
        &mut self,
        operation_id: &OperationId,
        now_ms: i64,
    ) -> Result<(), OpsError> {
        let (package_id, failure, backup_failure, backup_due_at_ms, training_cancel_failure) = {
            let job = self
                .deletions
                .get(operation_id)
                .ok_or_else(|| OpsError::UnknownDeletion(operation_id.clone()))?;
            (
                job.package_id.clone(),
                job.failure.clone(),
                job.backup_failure.clone(),
                job.backup_due_at_ms,
                job.training_cancel_failure.clone(),
            )
        };
        if failure.is_none() {
            if let Some(backup_failure) = backup_failure {
                if now_ms < backup_due_at_ms {
                    return Err(OpsError::BackupDeletionNotDue(backup_due_at_ms));
                }
                match self
                    .backend
                    .delete_scope(&package_id, DeletionScope::Backup)
                {
                    Ok(()) => {
                        let job = self
                            .deletions
                            .get_mut(operation_id)
                            .expect("selected deletion job exists");
                        job.backup_completed = true;
                        job.backup_failure = None;
                        self.audit(
                            now_ms,
                            "deletion",
                            AuditAction::BackupPurged,
                            package_id.as_str(),
                        );
                    }
                    Err(message) => {
                        if let Some(job) = self.deletions.get_mut(operation_id) {
                            job.backup_failure = Some(message.clone());
                        }
                        self.audit(
                            now_ms,
                            "deletion",
                            AuditAction::DeletionFailed,
                            &format!("{}:Backup", package_id.as_str()),
                        );
                        return Err(OpsError::DeletionFailed(format!(
                            "{backup_failure}; retry: {message}"
                        )));
                    }
                }
            }
            if let Some(message) = training_cancel_failure {
                return Err(OpsError::DeletionFailed(message));
            }
            return Ok(());
        }
        self.audit(
            now_ms,
            "deletion",
            AuditAction::DeletionRetried,
            package_id.as_str(),
        );
        let remaining: Vec<_> = IMMEDIATE_DELETION_SCOPES
            .into_iter()
            .filter(|scope| {
                !self.deletions[operation_id]
                    .immediate_scopes
                    .contains(scope)
            })
            .collect();
        let mut failures = Vec::new();
        for scope in remaining {
            let result = self.backend.delete_scope(&package_id, scope);
            match result {
                Ok(()) => {
                    self.deletions
                        .get_mut(operation_id)
                        .expect("selected deletion job exists")
                        .immediate_scopes
                        .insert(scope);
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::ScopeDeleted,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                }
                Err(message) => {
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::DeletionFailed,
                        &format!("{}:{scope:?}", package_id.as_str()),
                    );
                    failures.push(format!("{scope:?}: {message}"));
                }
            }
        }
        let job = self
            .deletions
            .get_mut(operation_id)
            .expect("selected deletion job exists");
        job.failure = (!failures.is_empty()).then(|| failures.join("; "));
        if !failures.is_empty() {
            return Err(OpsError::BatchDeletionFailed(failures));
        }
        let job = self
            .deletions
            .get(operation_id)
            .expect("selected deletion job exists");
        if job.backup_failure.is_some() && !job.backup_completed {
            return Err(OpsError::BackupDeletionNotDue(job.backup_due_at_ms));
        }
        if let Some(message) = training_cancel_failure {
            return Err(OpsError::DeletionFailed(message));
        }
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
        let mut failures = Vec::new();
        for operation_id in due {
            let package_id = self.deletions[&operation_id].package_id.clone();
            match self
                .backend
                .delete_scope(&package_id, DeletionScope::Backup)
            {
                Ok(()) => {
                    let job = self
                        .deletions
                        .get_mut(&operation_id)
                        .expect("selected deletion job exists");
                    job.backup_completed = true;
                    job.backup_failure = None;
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::BackupPurged,
                        package_id.as_str(),
                    );
                    purged += 1;
                }
                Err(message) => {
                    let job = self
                        .deletions
                        .get_mut(&operation_id)
                        .expect("selected deletion job exists");
                    job.backup_failure = Some(message.clone());
                    self.audit(
                        now_ms,
                        "deletion",
                        AuditAction::DeletionFailed,
                        &format!("{}:Backup", package_id.as_str()),
                    );
                    failures.push(format!("{package_id}: {message}"));
                }
            }
        }
        if !failures.is_empty() {
            return Err(OpsError::BatchDeletionFailed(failures));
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
        self.validate_training_packages(&packages)?;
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
        self.audit(
            at_ms,
            "training",
            AuditAction::TrainingQueued,
            job_id.as_str(),
        );
        Ok(())
    }

    fn start_training(&mut self, job_id: &TrainingJobId, at_ms: i64) -> Result<(), OpsError> {
        let job = self
            .training
            .get(job_id)
            .ok_or_else(|| OpsError::UnknownTrainingJob(job_id.clone()))?;
        if job.state != TrainingState::Queued {
            return Err(OpsError::InvalidTrainingTransition);
        }
        let packages = job.packages.clone();
        self.validate_training_packages(&packages)?;
        self.training_backend
            .start(job_id, &packages)
            .map_err(OpsError::Backend)?;
        self.training
            .get_mut(job_id)
            .expect("selected training job exists")
            .state = TrainingState::Running;
        self.audit(
            at_ms,
            "training",
            AuditAction::TrainingStarted,
            job_id.as_str(),
        );
        Ok(())
    }

    pub fn run_training(&mut self, job_id: &TrainingJobId, at_ms: i64) -> Result<(), OpsError> {
        self.start_training(job_id, at_ms)?;
        match self.poll_training(job_id, at_ms)? {
            TrainingPoll::Pending | TrainingPoll::Retryable { .. } | TrainingPoll::Completed(_) => {
                Ok(())
            }
        }
    }

    pub fn poll_training(
        &mut self,
        job_id: &TrainingJobId,
        at_ms: i64,
    ) -> Result<TrainingPoll, OpsError> {
        let job = self
            .training
            .get(job_id)
            .ok_or_else(|| OpsError::UnknownTrainingJob(job_id.clone()))?;
        if job.state != TrainingState::Running {
            return Err(OpsError::InvalidTrainingTransition);
        }
        let poll = match self.training_backend.poll(job_id) {
            Ok(poll) => poll,
            Err(error) => {
                if let Some(job) = self.training.get_mut(job_id) {
                    job.state = TrainingState::Failed {
                        message: error.clone(),
                    };
                }
                self.audit(
                    at_ms,
                    "training",
                    AuditAction::TrainingFailed,
                    job_id.as_str(),
                );
                return Err(OpsError::Backend(error));
            }
        };
        match poll {
            TrainingPoll::Pending => Ok(TrainingPoll::Pending),
            TrainingPoll::Retryable { message } => Ok(TrainingPoll::Retryable { message }),
            TrainingPoll::Completed(gates) => {
                let result = TrainingPoll::Completed(gates.clone());
                self.finish_training(job_id, gates, at_ms)?;
                Ok(result)
            }
        }
    }

    fn finish_training(
        &mut self,
        job_id: &TrainingJobId,
        gates: GateReport,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let job = self
            .training
            .get(job_id)
            .ok_or_else(|| OpsError::UnknownTrainingJob(job_id.clone()))?;
        if job.state != TrainingState::Running {
            return Err(OpsError::InvalidTrainingTransition);
        }
        let packages = job.packages.clone();
        self.validate_training_packages(&packages)?;
        let action = if gates.all_passed() {
            AuditAction::TrainingEvaluated
        } else {
            AuditAction::TrainingFailed
        };
        self.training
            .get_mut(job_id)
            .expect("selected training job exists")
            .state = TrainingState::Evaluated { gates };
        self.audit(at_ms, "training", action, job_id.as_str());
        Ok(())
    }

    pub fn record_data_access(
        &mut self,
        package_id: &PackageId,
        actor: &str,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        if actor.trim().is_empty() {
            return Err(OpsError::EmptyIdentifier("access actor"));
        }
        let record = self
            .packages
            .get(package_id)
            .ok_or_else(|| OpsError::UnknownPackage(package_id.clone()))?;
        if !record.active {
            return Err(OpsError::UnverifiedTrainingData(package_id.clone()));
        }
        self.audit(at_ms, actor, AuditAction::DataAccessed, package_id.as_str());
        Ok(())
    }

    fn validate_training_packages(&self, packages: &[PackageId]) -> Result<(), OpsError> {
        for package_id in packages {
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
            if !self.consent.validate_grant(
                &record.account_id,
                record.purpose,
                record.consent_epoch,
            ) {
                return Err(OpsError::PackageAuthorizationInvalid(package_id.clone()));
            }
        }
        Ok(())
    }

    pub fn register_candidate(
        &mut self,
        model_version: ModelVersion,
        artifact_sha256: String,
        source_job: TrainingJobId,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let job = self
            .training
            .get(&source_job)
            .ok_or_else(|| OpsError::UnknownTrainingJob(source_job.clone()))?;
        let packages = job.packages.clone();
        let gates = match &job.state {
            TrainingState::Evaluated { gates } if gates.all_passed() => gates.clone(),
            _ => return Err(OpsError::TrainingGateFailed),
        };
        self.validate_training_packages(&packages)?;
        if artifact_sha256.len() != 64
            || !artifact_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(OpsError::InvalidArtifactDigest);
        }
        if self.releases.contains_key(&model_version) {
            return Err(OpsError::DuplicateModel(model_version));
        }
        let release = ModelRelease {
            model_version: model_version.clone(),
            artifact_sha256,
            source_job,
            gates,
            signature: None,
            status: ReleaseStatus::Candidate,
            canary_percent: None,
        };
        self.registry_store
            .store_release(&release)
            .map_err(OpsError::Backend)?;
        self.releases.insert(model_version.clone(), release);
        self.audit(
            at_ms,
            "registry",
            AuditAction::CandidateRegistered,
            model_version.as_str(),
        );
        Ok(())
    }

    pub fn verify_signature(
        &mut self,
        model_version: &ModelVersion,
        signature: String,
        at_ms: i64,
    ) -> Result<(), OpsError> {
        let mut release = self
            .releases
            .get(model_version)
            .cloned()
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        if release.status != ReleaseStatus::Candidate {
            return Err(OpsError::InvalidReleaseState(model_version.clone()));
        }
        if !self.verifier.verify(&release.artifact_sha256, &signature) {
            self.audit(
                at_ms,
                "registry",
                AuditAction::SignatureRejected,
                model_version.as_str(),
            );
            return Err(OpsError::InvalidSignature);
        }
        release.signature = Some(signature);
        release.status = ReleaseStatus::Signed;
        self.registry_store
            .store_release(&release)
            .map_err(OpsError::Backend)?;
        self.releases.insert(model_version.clone(), release);
        self.audit(
            at_ms,
            "registry",
            AuditAction::SignatureVerified,
            model_version.as_str(),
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
        let mut release = self
            .releases
            .get(model_version)
            .cloned()
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        if release.status != ReleaseStatus::Signed {
            return Err(OpsError::UnsignedModel);
        }
        let original_release = release.clone();
        release.status = ReleaseStatus::Canary;
        release.canary_percent = Some(percent);
        self.registry_store
            .store_release(&release)
            .map_err(OpsError::Backend)?;
        if let Err(error) = self.distributor.set_canary(model_version, percent) {
            let _ = self.registry_store.store_release(&original_release);
            return Err(OpsError::Backend(error));
        }
        self.releases.insert(model_version.clone(), release);
        self.canary = Some(model_version.clone());
        self.audit(
            at_ms,
            "rollout",
            AuditAction::CanaryStarted,
            model_version.as_str(),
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
        let previous_active = self.active.clone();
        let original_previous_release = previous_active
            .as_ref()
            .and_then(|version| self.releases.get(version).cloned());
        let mut standby_release = original_previous_release.clone();
        if let Some(standby) = standby_release.as_mut() {
            standby.status = ReleaseStatus::Standby;
            self.registry_store
                .store_release(standby)
                .map_err(OpsError::Backend)?;
        }
        let active = model_version.clone();
        let mut release = self
            .releases
            .get(&active)
            .cloned()
            .expect("canary release exists");
        let original_release = release.clone();
        release.status = ReleaseStatus::Active;
        release.canary_percent = None;
        if let Err(error) = self.registry_store.store_release(&release) {
            if let Some(original) = &original_previous_release {
                let _ = self.registry_store.store_release(original);
            }
            return Err(OpsError::Backend(error));
        }
        if let Err(error) = self.distributor.promote(model_version) {
            let _ = self.registry_store.store_release(&original_release);
            if let Some(original) = &original_previous_release {
                let _ = self.registry_store.store_release(original);
            }
            return Err(OpsError::Backend(error));
        }
        self.previous_stable = previous_active;
        self.active = Some(active.clone());
        if let (Some(version), Some(standby)) = (self.previous_stable.clone(), standby_release) {
            self.releases.insert(version, standby);
        }
        self.releases.insert(active.clone(), release);
        self.canary = None;
        self.audit(
            at_ms,
            "rollout",
            AuditAction::ModelPromoted,
            active.as_str(),
        );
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
        let original_release = self
            .releases
            .get(model_version)
            .cloned()
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        let mut release = original_release.clone();
        release.status = ReleaseStatus::RolledBack;
        release.canary_percent = None;
        self.registry_store
            .store_release(&release)
            .map_err(OpsError::Backend)?;
        if let Err(error) = self.distributor.rollback(model_version) {
            let _ = self.registry_store.store_release(&original_release);
            return Err(OpsError::Backend(error));
        }
        self.releases.insert(model_version.clone(), release);
        self.canary = None;
        self.audit(
            at_ms,
            "rollout",
            AuditAction::ModelRolledBack,
            model_version.as_str(),
        );
        Ok(())
    }

    pub fn rollback_active(
        &mut self,
        model_version: &ModelVersion,
        at_ms: i64,
    ) -> Result<ModelVersion, OpsError> {
        if self.active.as_ref() != Some(model_version) {
            return Err(OpsError::NotActiveModel(model_version.clone()));
        }
        let previous = self
            .previous_stable
            .clone()
            .ok_or(OpsError::NoPreviousStableModel)?;
        let original_previous = self
            .releases
            .get(&previous)
            .cloned()
            .ok_or_else(|| OpsError::UnknownModel(previous.clone()))?;
        let original_current = self
            .releases
            .get(model_version)
            .cloned()
            .ok_or_else(|| OpsError::UnknownModel(model_version.clone()))?;
        let mut previous_release = original_previous.clone();
        previous_release.status = ReleaseStatus::Active;
        let mut current_release = original_current.clone();
        current_release.status = ReleaseStatus::RolledBack;
        self.registry_store
            .store_release(&current_release)
            .map_err(OpsError::Backend)?;
        self.registry_store
            .store_release(&previous_release)
            .map_err(|error| {
                let _ = self.registry_store.store_release(&original_current);
                OpsError::Backend(error)
            })?;
        if let Err(error) = self.distributor.rollback(model_version) {
            let _ = self.registry_store.store_release(&original_current);
            let _ = self.registry_store.store_release(&original_previous);
            return Err(OpsError::Backend(error));
        }
        self.releases.insert(previous.clone(), previous_release);
        self.releases.insert(model_version.clone(), current_release);
        self.active = Some(previous.clone());
        self.previous_stable = None;
        self.audit(
            at_ms,
            "rollout",
            AuditAction::ModelRolledBack,
            model_version.as_str(),
        );
        Ok(previous)
    }

    pub fn set_auto_update(&mut self, account_id: &AccountId, enabled: bool, at_ms: i64) {
        self.auto_update.insert(account_id.clone(), enabled);
        self.audit(
            at_ms,
            "user",
            AuditAction::AutoUpdateChanged,
            &format!(
                "{}:{}",
                account_id.as_str(),
                if enabled { "enabled" } else { "disabled" }
            ),
        );
    }

    pub fn model_status(&self, account_id: &AccountId) -> ModelStatusView {
        ModelStatusView {
            active: self.active.clone(),
            canary: self.canary.clone(),
            releases: self.releases.values().cloned().collect(),
            auto_update: self.auto_update.get(account_id).copied().unwrap_or(true),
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
    #[error("package authorization is missing or revoked: {0}")]
    PackageAuthorizationInvalid(PackageId),
    #[error("backend failure: {0}")]
    Backend(String),
    #[error("deletion failed: {0}")]
    DeletionFailed(String),
    #[error("batch deletion completed with failures: {0:?}")]
    BatchDeletionFailed(Vec<String>),
    #[error("unknown deletion operation: {0}")]
    UnknownDeletion(OperationId),
    #[error("backup deletion is not due until {0}")]
    BackupDeletionNotDue(i64),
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
    #[error("model release is not in a state that permits this transition: {0}")]
    InvalidReleaseState(ModelVersion),
    #[error("model signature is invalid")]
    InvalidSignature,
    #[error("model must be signed before canary")]
    UnsignedModel,
    #[error("invalid canary percentage or another canary is active")]
    InvalidCanary,
    #[error("model is not the active canary: {0}")]
    NotCanaryModel(ModelVersion),
    #[error("model is not the active release: {0}")]
    NotActiveModel(ModelVersion),
    #[error("no previous stable model is available for rollback")]
    NoPreviousStableModel,
    #[error(transparent)]
    Router(#[from] RouterError),
}

pub type DeterministicModelOps = ModelOps<DeterministicBackend, DeterministicSignatureVerifier>;

impl DeterministicModelOps {
    pub fn deterministic(consent: ConsentRegistry) -> Self {
        Self::new(
            DeterministicBackend::default(),
            DeterministicSignatureVerifier,
            consent,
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
        let clock = TrustedClock::system();
        registry
            .authorize_package(
                PackageRequest {
                    package_id: PackageId::new(format!("pkg-{created}-{purpose:?}")).unwrap(),
                    account_id: account,
                    device_id: DeviceId::new("device-1").unwrap(),
                    purpose,
                    source_evidence_id: evidence_id,
                    source_record_ids: vec!["record-1".into()],
                    opaque_payload_ref: "opaque://redacted".into(),
                    content_sha256: "a".repeat(64),
                    training_kind: Some(TrainingEvidenceKind::VerifiedCorrection),
                },
                &clock,
            )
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

    fn authorized() -> DeterministicModelOps {
        let mut consent = ConsentRegistry::default();
        let account = AccountId::new("account-1").unwrap();
        consent.enable_cloud_inference(account.clone(), 1);
        consent.grant_training(account, 1);
        DeterministicModelOps::deterministic(consent)
    }

    #[derive(Default)]
    struct PendingTrainingBackend {
        polls: u8,
    }

    impl TrainingBackend for PendingTrainingBackend {
        fn start(
            &mut self,
            _job_id: &TrainingJobId,
            _packages: &[PackageId],
        ) -> Result<(), String> {
            Ok(())
        }

        fn poll(&mut self, _job_id: &TrainingJobId) -> Result<TrainingPoll, String> {
            self.polls = self.polls.saturating_add(1);
            match self.polls {
                1 | 3 => Ok(TrainingPoll::Pending),
                2 => Ok(TrainingPoll::Retryable {
                    message: "temporary provider error".into(),
                }),
                _ => Ok(TrainingPoll::Completed(passed_gates())),
            }
        }

        fn cancel(&mut self, _job_id: &TrainingJobId, _reason: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn promote_model(
        ops: &mut DeterministicModelOps,
        name: &str,
        created_at_ms: i64,
    ) -> ModelVersion {
        let pkg = package(PackagePurpose::Training, created_at_ms);
        ops.intake(pkg.clone(), created_at_ms).unwrap();
        let job = TrainingJobId::new(format!("train-{name}")).unwrap();
        ops.queue_training(job.clone(), vec![pkg.package_id().clone()], created_at_ms)
            .unwrap();
        ops.run_training(&job, created_at_ms).unwrap();
        let model = ModelVersion::new(name).unwrap();
        let digest_character =
            b"0123456789abcdef"[usize::try_from(created_at_ms % 16).unwrap()] as char;
        let digest = digest_character.to_string().repeat(64);
        ops.register_candidate(model.clone(), digest.clone(), job, created_at_ms)
            .unwrap();
        ops.verify_signature(&model, format!("valid:{digest}"), created_at_ms)
            .unwrap();
        ops.start_canary(&model, 10, created_at_ms).unwrap();
        ops.promote_canary(&model, created_at_ms).unwrap();
        model
    }

    #[test]
    fn async_training_pending_is_not_marked_failed() {
        let mut ops = authorized();
        ops.training_backend = Box::new(PendingTrainingBackend::default());
        let pkg = package(PackagePurpose::Training, 1);
        ops.intake(pkg.clone(), 1).unwrap();
        let job = TrainingJobId::new("async-training").unwrap();
        ops.queue_training(job.clone(), vec![pkg.package_id().clone()], 1)
            .unwrap();
        ops.run_training(&job, 2).unwrap();
        assert_eq!(
            ops.training.get(&job).unwrap().state,
            TrainingState::Running
        );
        assert_eq!(
            ops.poll_training(&job, 3).unwrap(),
            TrainingPoll::Retryable {
                message: "temporary provider error".into()
            }
        );
        assert_eq!(
            ops.training.get(&job).unwrap().state,
            TrainingState::Running
        );
        assert_eq!(ops.poll_training(&job, 4).unwrap(), TrainingPoll::Pending);
        assert!(matches!(
            ops.poll_training(&job, 5).unwrap(),
            TrainingPoll::Completed(GateReport {
                benchmark_passed: true,
                regression_passed: true,
                privacy_security_passed: true,
                ..
            })
        ));
        assert!(matches!(
            ops.training.get(&job).unwrap().state,
            TrainingState::Evaluated { .. }
        ));
    }

    #[test]
    fn retention_and_deletion_cover_immediate_scopes_and_30_day_backup() {
        let mut ops = authorized();
        let inference = package(PackagePurpose::Inference, 1);
        let training = package(PackagePurpose::Training, 1);
        assert_eq!(
            inference.expires_at_ms() - inference.created_at_ms(),
            86_400_000
        );
        assert_eq!(
            training.expires_at_ms() - training.created_at_ms(),
            5_184_000_000
        );
        ops.intake(inference.clone(), 1).unwrap();
        ops.intake(training.clone(), 1).unwrap();
        ops.record_data_access(inference.package_id(), "worker-1", 2)
            .unwrap();
        assert!(
            ops.audit_log()
                .iter()
                .any(|entry| entry.action == AuditAction::DataAccessed)
        );
        let expiry = inference.expires_at_ms();
        let jobs = ops.sweep_expired_at(expiry).unwrap();
        assert_eq!(jobs.len(), 1);
        let job = ops.deletion_job(&jobs[0]).unwrap();
        assert_eq!(job.backup_due_at_ms, expiry + BACKUP_DELETION_WINDOW_MS);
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
        let mut ops = authorized();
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
            Err(OpsError::BatchDeletionFailed(_))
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
        assert_eq!(operation_id, scoped_operation);
    }

    #[test]
    fn batch_revocation_continues_and_cancels_training() {
        let mut ops = authorized();
        let first = package(PackagePurpose::Inference, 1);
        let second = package(PackagePurpose::Inference, 2);
        ops.backend_mut()
            .fail_scope(first.package_id().clone(), DeletionScope::Online);
        ops.intake(first.clone(), 1).unwrap();
        ops.intake(second, 2).unwrap();
        assert!(matches!(
            ops.revoke_and_delete(
                first.account_id(),
                PackagePurpose::Inference,
                OperationId::new("batch").unwrap(),
                3,
            ),
            Err(OpsError::BatchDeletionFailed(_))
        ));
        assert!(ops.packages.values().all(|record| !record.active));
        assert_eq!(ops.deletions.len(), 2);

        let training = package(PackagePurpose::Training, 3);
        ops.intake(training.clone(), 3).unwrap();
        let job = TrainingJobId::new("cancelled-training").unwrap();
        ops.queue_training(job.clone(), vec![training.package_id().clone()], 4)
            .unwrap();
        ops.start_training(&job, 5).unwrap();
        ops.revoke_and_delete(
            training.account_id(),
            PackagePurpose::Training,
            OperationId::new("revoke-training").unwrap(),
            6,
        )
        .unwrap();
        assert!(matches!(
            ops.training[&job].state,
            TrainingState::Cancelled { .. }
        ));
        assert_eq!(
            ops.finish_training(&job, passed_gates(), 7),
            Err(OpsError::InvalidTrainingTransition)
        );

        let mut evaluated_ops = authorized();
        let evaluated = package(PackagePurpose::Training, 4);
        evaluated_ops.intake(evaluated.clone(), 4).unwrap();
        let evaluated_job = TrainingJobId::new("evaluated-before-revoke").unwrap();
        evaluated_ops
            .queue_training(
                evaluated_job.clone(),
                vec![evaluated.package_id().clone()],
                5,
            )
            .unwrap();
        evaluated_ops.start_training(&evaluated_job, 6).unwrap();
        evaluated_ops
            .finish_training(&evaluated_job, passed_gates(), 7)
            .unwrap();
        evaluated_ops
            .revoke_and_delete(
                evaluated.account_id(),
                PackagePurpose::Training,
                OperationId::new("revoke-evaluated").unwrap(),
                8,
            )
            .unwrap();
        assert!(matches!(
            evaluated_ops.training[&evaluated_job].state,
            TrainingState::Cancelled { .. }
        ));
        assert_eq!(
            evaluated_ops.register_candidate(
                ModelVersion::new("blocked-model").unwrap(),
                "c".repeat(64),
                evaluated_job,
                9,
            ),
            Err(OpsError::TrainingGateFailed)
        );
    }

    #[test]
    fn backup_failure_is_recorded_and_retryable() {
        let mut ops = authorized();
        let pkg = package(PackagePurpose::Inference, 1);
        let package_id = pkg.package_id().clone();
        ops.intake(pkg.clone(), 1).unwrap();
        ops.revoke_and_delete(
            pkg.account_id(),
            PackagePurpose::Inference,
            OperationId::new("delete").unwrap(),
            2,
        )
        .unwrap();
        let operation_id = OperationId::new(format!("delete-{package_id}")).unwrap();
        let due = ops.deletion_job(&operation_id).unwrap().backup_due_at_ms;
        ops.backend_mut()
            .fail_scope(package_id.clone(), DeletionScope::Backup);
        assert!(matches!(
            ops.purge_due_backups(due),
            Err(OpsError::BatchDeletionFailed(_))
        ));
        assert!(!ops.deletion_job(&operation_id).unwrap().backup_completed);
        assert!(
            ops.deletion_job(&operation_id)
                .unwrap()
                .backup_failure
                .is_some()
        );
        ops.backend_mut()
            .clear_failure(&package_id, DeletionScope::Backup);
        assert_eq!(ops.purge_due_backups(due).unwrap(), 1);
    }

    #[test]
    fn training_requires_confirmed_package_and_all_release_gates() {
        let mut ops = authorized();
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
        let mut ops = authorized();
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
        let status = ops.model_status(pkg.account_id());
        assert_eq!(status.active, None);
        assert_eq!(status.canary, None);
        assert_eq!(status.releases[0].status, ReleaseStatus::RolledBack);
        assert!(
            ops.audit_log()
                .iter()
                .any(|entry| entry.action == AuditAction::ModelRolledBack)
        );
        ops.set_auto_update(pkg.account_id(), false, 9);
        assert!(!ops.model_status(pkg.account_id()).auto_update);
        assert!(
            ops.model_status(&AccountId::new("account-2").unwrap())
                .auto_update
        );
        assert_eq!(
            supernova_model_router::TRAINING_DATA_RETENTION_MS,
            5_184_000_000
        );
    }

    #[test]
    fn active_model_rolls_back_to_previous_stable_and_cannot_be_resigned() {
        let mut ops = authorized();
        let account = AccountId::new("account-1").unwrap();
        let first = promote_model(&mut ops, "model-1", 10);
        let second = promote_model(&mut ops, "model-2", 20);
        assert_eq!(ops.model_status(&account).active, Some(second.clone()));
        assert!(
            ops.model_status(&account)
                .releases
                .iter()
                .any(|release| release.model_version == first
                    && release.status == ReleaseStatus::Standby)
        );
        assert_eq!(ops.rollback_active(&second, 21).unwrap(), first.clone());
        assert_eq!(ops.model_status(&account).active, Some(first.clone()));
        assert_eq!(
            ops.verify_signature(&first, "valid:ignored".into(), 22),
            Err(OpsError::InvalidReleaseState(first))
        );
        assert_eq!(
            ops.verify_signature(&second, "valid:ignored".into(), 23),
            Err(OpsError::InvalidReleaseState(second))
        );
    }

    #[test]
    fn issued_package_becomes_invalid_after_revocation() {
        let mut ops = authorized();
        let pkg = package(PackagePurpose::Inference, 10);
        ops.revoke_and_delete(
            pkg.account_id(),
            PackagePurpose::Inference,
            OperationId::new("revoke-without-intake").unwrap(),
            11,
        )
        .unwrap();
        assert_eq!(
            ops.intake(pkg.clone(), 11),
            Err(OpsError::PackageAuthorizationInvalid(
                pkg.package_id().clone()
            ))
        );
    }

    #[test]
    fn runtime_consent_can_enable_and_authorize_without_rebuilding_control_plane() {
        let template = package(PackagePurpose::Inference, 20);
        let request = PackageRequest {
            package_id: PackageId::new("runtime-package").unwrap(),
            account_id: template.account_id().clone(),
            device_id: template.device_id().clone(),
            purpose: PackagePurpose::Inference,
            source_evidence_id: template.source_evidence_id().clone(),
            source_record_ids: vec!["record-runtime".into()],
            opaque_payload_ref: "opaque://runtime".into(),
            content_sha256: "d".repeat(64),
            training_kind: None,
        };
        let clock = TrustedClock::system();
        let mut ops = DeterministicModelOps::deterministic(ConsentRegistry::default());
        assert!(matches!(
            ops.authorize_package(request.clone(), &clock),
            Err(OpsError::Router(RouterError::ConsentRequired))
        ));
        ops.enable_cloud_inference(template.account_id().clone(), 22);
        let route = ops
            .choose_inference_route(
                &RouteInput {
                    account_id: template.account_id().clone(),
                    device_id: template.device_id().clone(),
                    online: true,
                    local_confidence: 0.1,
                    edge_budget_exceeded: true,
                },
                &clock,
            )
            .unwrap();
        assert!(matches!(&route, RouteDecision::CloudInference(_)));
        let authorized = ops.authorize_package(request, &clock).unwrap();
        if let RouteDecision::CloudInference(grant) = route {
            assert_eq!(grant.consent_epoch(), authorized.consent_epoch());
        }
        ops.intake(authorized, 22).unwrap();
    }
}
