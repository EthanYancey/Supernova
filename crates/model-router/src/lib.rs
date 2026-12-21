use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_evidence::EvidenceId;
use thiserror::Error;

pub const CLOUD_INFERENCE_RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
pub const TRAINING_DATA_RETENTION_MS: i64 = 60 * 24 * 60 * 60 * 1_000;
pub const LOCAL_CONFIDENCE_FLOOR: f64 = 0.8;
pub const CLOUD_ROUTE_GRANT_TTL_MS: i64 = 30_000;

#[derive(Debug, Clone, Copy)]
pub struct TrustedClock {
    _private: (),
}

impl TrustedClock {
    pub fn system() -> Self {
        Self { _private: () }
    }

    pub fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct AccountId(String);

impl<'de> Deserialize<'de> for AccountId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl AccountId {
    pub fn new(value: impl Into<String>) -> Result<Self, RouterError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(RouterError::EmptyIdentifier("account"));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for AccountId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl<'de> Deserialize<'de> for DeviceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl DeviceId {
    pub fn new(value: impl Into<String>) -> Result<Self, RouterError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(RouterError::EmptyIdentifier("device"));
        }
        Ok(Self(value))
    }
}

impl Display for DeviceId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct PackageId(String);

impl<'de> Deserialize<'de> for PackageId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl PackageId {
    pub fn new(value: impl Into<String>) -> Result<Self, RouterError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(RouterError::EmptyIdentifier("package"));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for PackageId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct AccountConsent {
    cloud_inference_enabled_at_ms: Option<i64>,
    account_auto_upgrade: bool,
    training_granted_at_ms: Option<i64>,
    inference_epoch: u64,
    training_epoch: u64,
}

impl AccountConsent {
    pub fn cloud_inference_enabled(&self) -> bool {
        self.cloud_inference_enabled_at_ms.is_some()
    }

    pub fn account_auto_upgrade(&self) -> bool {
        self.account_auto_upgrade
    }

    pub fn training_granted(&self) -> bool {
        self.training_granted_at_ms.is_some()
    }

    fn inference_epoch(&self) -> u64 {
        self.inference_epoch
    }

    fn training_epoch(&self) -> u64 {
        self.training_epoch
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConsentRegistry {
    accounts: BTreeMap<AccountId, AccountConsent>,
    route_nonce: u64,
}

impl ConsentRegistry {
    pub fn enable_cloud_inference(&mut self, account_id: AccountId, enabled_at_ms: i64) {
        let consent = self.accounts.entry(account_id).or_default();
        consent.cloud_inference_enabled_at_ms = Some(enabled_at_ms);
        consent.account_auto_upgrade = true;
        consent.inference_epoch = consent.inference_epoch.saturating_add(1);
    }

    pub fn disable_cloud_inference(&mut self, account_id: &AccountId) {
        if let Some(consent) = self.accounts.get_mut(account_id) {
            consent.cloud_inference_enabled_at_ms = None;
            consent.account_auto_upgrade = false;
            consent.inference_epoch = consent.inference_epoch.saturating_add(1);
        }
    }

    pub fn grant_training(&mut self, account_id: AccountId, granted_at_ms: i64) {
        let consent = self.accounts.entry(account_id).or_default();
        consent.training_granted_at_ms = Some(granted_at_ms);
        consent.training_epoch = consent.training_epoch.saturating_add(1);
    }

    pub fn revoke_training(&mut self, account_id: &AccountId) {
        if let Some(consent) = self.accounts.get_mut(account_id) {
            consent.training_granted_at_ms = None;
            consent.training_epoch = consent.training_epoch.saturating_add(1);
        }
    }

    pub fn get(&self, account_id: &AccountId) -> Option<&AccountConsent> {
        self.accounts.get(account_id)
    }

    pub fn validate_package(&self, package: &MinimalDataPackage) -> bool {
        self.validate_grant(
            package.account_id(),
            package.purpose(),
            package.consent_epoch(),
        )
    }

    pub fn validate_grant(
        &self,
        account_id: &AccountId,
        purpose: PackagePurpose,
        consent_epoch: u64,
    ) -> bool {
        let Some(consent) = self.get(account_id) else {
            return false;
        };
        match purpose {
            PackagePurpose::Inference => {
                consent.cloud_inference_enabled() && consent_epoch == consent.inference_epoch()
            }
            PackagePurpose::Training => {
                consent.training_granted() && consent_epoch == consent.training_epoch()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackagePurpose {
    Inference,
    Training,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainingEvidenceKind {
    VerifiedCorrection,
    CandidateOutput,
    UnverifiedInference,
}

/// A reference to a payload prepared by a trusted de-identification adapter.
/// This control-plane type intentionally has no bytes, pixels or screenshot fields.
/// It is serializable for audit but cannot be deserialized into an authorization
/// capability; restoration must pass the consent gate again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MinimalDataPackage {
    package_id: PackageId,
    account_id: AccountId,
    device_id: DeviceId,
    purpose: PackagePurpose,
    source_evidence_id: EvidenceId,
    source_record_ids: Vec<String>,
    opaque_payload_ref: String,
    content_sha256: String,
    created_at_ms: i64,
    confirmed_for_training: bool,
    consent_epoch: u64,
}

impl MinimalDataPackage {
    pub fn package_id(&self) -> &PackageId {
        &self.package_id
    }

    pub fn account_id(&self) -> &AccountId {
        &self.account_id
    }

    pub fn device_id(&self) -> &DeviceId {
        &self.device_id
    }

    pub fn purpose(&self) -> PackagePurpose {
        self.purpose
    }

    pub fn source_evidence_id(&self) -> &EvidenceId {
        &self.source_evidence_id
    }

    pub fn source_record_ids(&self) -> &[String] {
        &self.source_record_ids
    }

    pub fn opaque_payload_ref(&self) -> &str {
        &self.opaque_payload_ref
    }

    pub fn content_sha256(&self) -> &str {
        &self.content_sha256
    }

    pub fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }

    pub fn confirmed_for_training(&self) -> bool {
        self.confirmed_for_training
    }

    pub fn consent_epoch(&self) -> u64 {
        self.consent_epoch
    }

    fn validate(&self) -> Result<(), RouterError> {
        if self.source_record_ids.is_empty()
            || self
                .source_record_ids
                .iter()
                .any(|record_id| record_id.trim().is_empty() || record_id.len() > 128)
            || !self.opaque_payload_ref.starts_with("opaque://")
            || self.opaque_payload_ref.len() > 256
            || self
                .opaque_payload_ref
                .chars()
                .any(|character| character.is_whitespace())
            || self.content_sha256.len() != 64
            || !self
                .content_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(RouterError::InvalidPackage);
        }
        Ok(())
    }

    pub fn expires_at_ms(&self) -> i64 {
        self.created_at_ms
            + match self.purpose {
                PackagePurpose::Inference => CLOUD_INFERENCE_RETENTION_MS,
                PackagePurpose::Training => TRAINING_DATA_RETENTION_MS,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRequest {
    pub package_id: PackageId,
    pub account_id: AccountId,
    pub device_id: DeviceId,
    pub purpose: PackagePurpose,
    pub source_evidence_id: EvidenceId,
    pub source_record_ids: Vec<String>,
    pub opaque_payload_ref: String,
    pub content_sha256: String,
    pub training_kind: Option<TrainingEvidenceKind>,
}

impl ConsentRegistry {
    pub fn authorize_package(
        &self,
        request: PackageRequest,
        clock: &TrustedClock,
    ) -> Result<MinimalDataPackage, RouterError> {
        let consent = self
            .accounts
            .get(&request.account_id)
            .ok_or(RouterError::ConsentRequired)?;
        let (confirmed_for_training, consent_epoch) = match request.purpose {
            PackagePurpose::Inference if !consent.cloud_inference_enabled() => {
                return Err(RouterError::ConsentRequired);
            }
            PackagePurpose::Inference => (false, consent.inference_epoch()),
            PackagePurpose::Training if !consent.training_granted() => {
                return Err(RouterError::TrainingConsentRequired);
            }
            PackagePurpose::Training
                if request.training_kind != Some(TrainingEvidenceKind::VerifiedCorrection) =>
            {
                return Err(RouterError::UnverifiedTrainingRecord);
            }
            PackagePurpose::Training => (true, consent.training_epoch()),
        };
        let package = MinimalDataPackage {
            package_id: request.package_id,
            account_id: request.account_id,
            device_id: request.device_id,
            purpose: request.purpose,
            source_evidence_id: request.source_evidence_id,
            source_record_ids: request.source_record_ids,
            opaque_payload_ref: request.opaque_payload_ref,
            content_sha256: request.content_sha256,
            created_at_ms: clock.now_ms(),
            confirmed_for_training,
            consent_epoch,
        };
        package.validate()?;
        Ok(package)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteInput {
    pub account_id: AccountId,
    pub device_id: DeviceId,
    pub online: bool,
    pub local_confidence: f64,
    pub edge_budget_exceeded: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CloudInferenceGrant {
    account_id: AccountId,
    device_id: DeviceId,
    issued_at_ms: i64,
    expires_at_ms: i64,
    nonce: u64,
    consent_epoch: u64,
}

impl CloudInferenceGrant {
    pub fn account_id(&self) -> &AccountId {
        &self.account_id
    }

    pub fn device_id(&self) -> &DeviceId {
        &self.device_id
    }

    pub fn is_valid_at(&self, now_ms: i64) -> bool {
        now_ms >= self.issued_at_ms && now_ms <= self.expires_at_ms && self.nonce > 0
    }

    pub fn consent_epoch(&self) -> u64 {
        self.consent_epoch
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RouteDecision {
    Local,
    CloudInference(CloudInferenceGrant),
    LocalDegraded { reason: DegradedReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DegradedReason {
    Offline,
    CloudDisabled,
}

impl ConsentRegistry {
    pub fn choose_inference_route(
        &mut self,
        input: &RouteInput,
        clock: &TrustedClock,
    ) -> Result<RouteDecision, RouterError> {
        if !input.local_confidence.is_finite() || !(0.0..=1.0).contains(&input.local_confidence) {
            return Err(RouterError::InvalidConfidence);
        }
        if !input.edge_budget_exceeded && input.local_confidence >= LOCAL_CONFIDENCE_FLOOR {
            return Ok(RouteDecision::Local);
        }
        if !input.online {
            return Ok(RouteDecision::LocalDegraded {
                reason: DegradedReason::Offline,
            });
        }
        if self
            .get(&input.account_id)
            .is_some_and(AccountConsent::cloud_inference_enabled)
        {
            let consent_epoch = self.accounts[&input.account_id].inference_epoch();
            self.route_nonce = self.route_nonce.saturating_add(1);
            let issued_at_ms = clock.now_ms();
            Ok(RouteDecision::CloudInference(CloudInferenceGrant {
                account_id: input.account_id.clone(),
                device_id: input.device_id.clone(),
                issued_at_ms,
                expires_at_ms: issued_at_ms.saturating_add(CLOUD_ROUTE_GRANT_TTL_MS),
                nonce: self.route_nonce,
                consent_epoch,
            }))
        } else {
            Ok(RouteDecision::LocalDegraded {
                reason: DegradedReason::CloudDisabled,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrivateAdapter {
    pub account_id: AccountId,
    pub base_model_version: String,
    pub adapter_digest: String,
    pub opaque_local_ref: String,
}

pub trait PrivateAdapterStore {
    fn put(&mut self, adapter: PrivateAdapter) -> Result<(), RouterError>;
    fn get(&self, account_id: &AccountId) -> Option<&PrivateAdapter>;
    fn delete(&mut self, account_id: &AccountId) -> bool;
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryPrivateAdapterStore {
    adapters: BTreeMap<AccountId, PrivateAdapter>,
}

impl PrivateAdapterStore for MemoryPrivateAdapterStore {
    fn put(&mut self, adapter: PrivateAdapter) -> Result<(), RouterError> {
        if adapter.base_model_version.trim().is_empty()
            || adapter.adapter_digest.trim().is_empty()
            || adapter.opaque_local_ref.trim().is_empty()
        {
            return Err(RouterError::InvalidAdapter);
        }
        self.adapters.insert(adapter.account_id.clone(), adapter);
        Ok(())
    }

    fn get(&self, account_id: &AccountId) -> Option<&PrivateAdapter> {
        self.adapters.get(account_id)
    }

    fn delete(&mut self, account_id: &AccountId) -> bool {
        self.adapters.remove(account_id).is_some()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RouterError {
    #[error("{0} identifier must not be empty")]
    EmptyIdentifier(&'static str),
    #[error("explicit cloud inference consent is required")]
    ConsentRequired,
    #[error("separate training consent is required")]
    TrainingConsentRequired,
    #[error("only verified correction increments may enter training")]
    UnverifiedTrainingRecord,
    #[error("minimal data package is invalid")]
    InvalidPackage,
    #[error("local confidence must be finite and within 0..=1")]
    InvalidConfidence,
    #[error("private adapter record is invalid")]
    InvalidAdapter,
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};

    fn evidence_id() -> EvidenceId {
        let frame_id = FrameId::new("frame-1").unwrap();
        EvidenceSnapshot::freeze(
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
        .clone()
    }

    fn package_request(purpose: PackagePurpose) -> PackageRequest {
        PackageRequest {
            package_id: PackageId::new("pkg-1").unwrap(),
            account_id: AccountId::new("account-1").unwrap(),
            device_id: DeviceId::new("device-1").unwrap(),
            purpose,
            source_evidence_id: evidence_id(),
            source_record_ids: vec!["correction-1".into()],
            opaque_payload_ref: "opaque://redacted/package-1".into(),
            content_sha256: "a".repeat(64),
            training_kind: Some(TrainingEvidenceKind::VerifiedCorrection),
        }
    }

    fn authorize(
        registry: &ConsentRegistry,
        request: PackageRequest,
    ) -> Result<MinimalDataPackage, RouterError> {
        registry.authorize_package(request, &TrustedClock::system())
    }

    #[test]
    fn cloud_inference_and_training_consent_are_independent() {
        let account = AccountId::new("account-1").unwrap();
        let mut registry = ConsentRegistry::default();
        assert_eq!(
            authorize(&registry, package_request(PackagePurpose::Inference)),
            Err(RouterError::ConsentRequired)
        );
        registry.enable_cloud_inference(account.clone(), 1);
        let consent = registry.get(&account).unwrap();
        assert!(consent.cloud_inference_enabled());
        assert!(consent.account_auto_upgrade());
        assert!(!consent.training_granted());
        assert!(
            registry
                .authorize_package(
                    package_request(PackagePurpose::Inference),
                    &TrustedClock::system()
                )
                .is_ok()
        );
        assert_eq!(
            authorize(&registry, package_request(PackagePurpose::Training)),
            Err(RouterError::TrainingConsentRequired)
        );
        registry.grant_training(account.clone(), 2);
        assert!(
            registry
                .authorize_package(
                    package_request(PackagePurpose::Training),
                    &TrustedClock::system()
                )
                .is_ok()
        );
        registry.revoke_training(&account);
        assert_eq!(
            authorize(&registry, package_request(PackagePurpose::Training)),
            Err(RouterError::TrainingConsentRequired)
        );
    }

    #[test]
    fn unverified_candidate_output_cannot_enter_training() {
        let account = AccountId::new("account-1").unwrap();
        let mut registry = ConsentRegistry::default();
        registry.grant_training(account, 1);
        let mut request = package_request(PackagePurpose::Training);
        request.training_kind = Some(TrainingEvidenceKind::CandidateOutput);
        assert_eq!(
            authorize(&registry, request),
            Err(RouterError::UnverifiedTrainingRecord)
        );
    }

    #[test]
    fn offline_and_unauthorized_routes_degrade_explicitly() {
        let mut registry = ConsentRegistry::default();
        let account = AccountId::new("account-1").unwrap();
        let input = RouteInput {
            account_id: account.clone(),
            device_id: DeviceId::new("device-1").unwrap(),
            online: false,
            local_confidence: 0.2,
            edge_budget_exceeded: true,
        };
        let clock = TrustedClock::system();
        assert_eq!(
            registry.choose_inference_route(&input, &clock).unwrap(),
            RouteDecision::LocalDegraded {
                reason: DegradedReason::Offline
            }
        );
        let mut online = input;
        online.online = true;
        assert_eq!(
            registry.choose_inference_route(&online, &clock).unwrap(),
            RouteDecision::LocalDegraded {
                reason: DegradedReason::CloudDisabled
            }
        );
        registry.enable_cloud_inference(account, 2);
        assert!(matches!(
            registry.choose_inference_route(&online, &clock).unwrap(),
            RouteDecision::CloudInference(_)
        ));
        let package = registry
            .authorize_package(
                package_request(PackagePurpose::Inference),
                &TrustedClock::system(),
            )
            .unwrap();
        assert_eq!(package.expires_at_ms() - package.created_at_ms, 86_400_000);
        assert!(!package.confirmed_for_training());
    }
}
