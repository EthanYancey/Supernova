use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use supernova_evidence::EvidenceId;
use supernova_model_router::{
    CloudInferenceGrant, ConsentRegistry, MinimalDataPackage, PackagePurpose, TrustedClock,
};
use supernova_structure::{NormalizedRect, ObservedStructure};
use supernova_versioning::{BaseTreeVersion, VersionId};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct CandidateJobId(String);

impl CandidateJobId {
    pub fn new(value: impl Into<String>) -> Result<Self, CandidateError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(CandidateError::EmptyJobId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for CandidateJobId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateProvenance {
    Generated,
    Inferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateReview {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateNode {
    pub target_id: String,
    pub parent_id: Option<String>,
    pub role: String,
    pub label: Option<String>,
    pub bbox: NormalizedRect,
    pub provenance: CandidateProvenance,
    pub confidence: f64,
    pub evidence_refs: Vec<String>,
    pub review: CandidateReview,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateLayer {
    evidence_id: EvidenceId,
    base_version_id: VersionId,
    nodes: BTreeMap<String, CandidateNode>,
}

impl CandidateLayer {
    pub fn new(
        base: &BaseTreeVersion,
        nodes: impl IntoIterator<Item = CandidateNode>,
        reserved_user_ids: &BTreeSet<String>,
    ) -> Result<Self, CandidateError> {
        let mut layer_nodes = BTreeMap::new();
        for node in nodes {
            let target_id = node.target_id.clone();
            if layer_nodes.insert(target_id.clone(), node).is_some() {
                return Err(CandidateError::DuplicateNode(target_id));
            }
        }
        let layer = Self {
            evidence_id: base.evidence_id.clone(),
            base_version_id: base.version_id.clone(),
            nodes: layer_nodes,
        };
        layer.validate_against(base, reserved_user_ids)?;
        Ok(layer)
    }

    pub fn validate_against(
        &self,
        base: &BaseTreeVersion,
        reserved_user_ids: &BTreeSet<String>,
    ) -> Result<(), CandidateError> {
        validate_base(base)?;
        if self.evidence_id != base.evidence_id
            || self.base_version_id != base.version_id
            || self.nodes.is_empty()
        {
            return Err(CandidateError::WrongBase);
        }
        validate_nodes(&self.nodes, &base.tree_payload, reserved_user_ids)
    }

    pub fn nodes(&self) -> &BTreeMap<String, CandidateNode> {
        &self.nodes
    }

    pub fn evidence_id(&self) -> &EvidenceId {
        &self.evidence_id
    }

    pub fn base_version_id(&self) -> &VersionId {
        &self.base_version_id
    }

    pub fn get(&self, target_id: &str) -> Option<&CandidateNode> {
        self.nodes.get(target_id)
    }

    pub fn review(
        &mut self,
        target_id: &str,
        decision: CandidateReview,
    ) -> Result<(), CandidateError> {
        if decision == CandidateReview::Pending {
            return Err(CandidateError::InvalidReviewDecision);
        }
        let node = self
            .nodes
            .get_mut(target_id)
            .ok_or_else(|| CandidateError::UnknownNode(target_id.to_owned()))?;
        if node.review != CandidateReview::Pending {
            return Err(CandidateError::AlreadyReviewed(target_id.to_owned()));
        }
        node.review = decision;
        Ok(())
    }
}

fn validate_base(base: &BaseTreeVersion) -> Result<(), CandidateError> {
    if base.evidence_id != base.tree_payload.evidence_id
        || base.tree_payload.validate_base_tree().is_err()
    {
        return Err(CandidateError::InvalidBase);
    }
    Ok(())
}

fn validate_nodes(
    nodes: &BTreeMap<String, CandidateNode>,
    base: &ObservedStructure,
    reserved_user_ids: &BTreeSet<String>,
) -> Result<(), CandidateError> {
    for (key, node) in nodes {
        if key != &node.target_id
            || node.target_id.trim().is_empty()
            || node.role.trim().is_empty()
            || !node.confidence.is_finite()
            || !(0.0..=1.0).contains(&node.confidence)
            || node.evidence_refs.is_empty()
            || node
                .evidence_refs
                .iter()
                .any(|reference| reference.trim().is_empty())
        {
            return Err(CandidateError::InvalidNode(key.clone()));
        }
        if base.nodes.contains_key(key)
            || base.unknowns.contains_key(key)
            || reserved_user_ids.contains(key)
        {
            return Err(CandidateError::BaseCollision(key.clone()));
        }
    }
    for (id, node) in nodes {
        let mut cursor = node.parent_id.as_deref();
        let mut seen = BTreeSet::new();
        while let Some(parent_id) = cursor {
            if parent_id == id || !seen.insert(parent_id.to_owned()) {
                return Err(CandidateError::Cycle(id.clone()));
            }
            if let Some(parent) = nodes.get(parent_id) {
                cursor = parent.parent_id.as_deref();
            } else if base.nodes.contains_key(parent_id) {
                break;
            } else {
                return Err(CandidateError::MissingParent(id.clone()));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CandidateJobState {
    Queued,
    Running,
    Succeeded { layer: CandidateLayer },
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CandidateJob {
    job_id: CandidateJobId,
    evidence_id: EvidenceId,
    base_version_id: VersionId,
    state: CandidateJobState,
}

pub trait CandidateModel {
    fn infer(&mut self, package: &MinimalDataPackage)
    -> Result<Vec<CandidateNode>, CandidateError>;
}

pub struct CandidateRunContext<'a> {
    pub base: &'a BaseTreeVersion,
    pub package: &'a MinimalDataPackage,
    pub consent: &'a ConsentRegistry,
    pub grant: CloudInferenceGrant,
    pub clock: &'a TrustedClock,
    pub reserved_user_ids: &'a BTreeSet<String>,
}

impl CandidateJob {
    pub fn after_base(
        job_id: CandidateJobId,
        base: &BaseTreeVersion,
    ) -> Result<Self, CandidateError> {
        validate_base(base)?;
        Ok(Self {
            job_id,
            evidence_id: base.evidence_id.clone(),
            base_version_id: base.version_id.clone(),
            state: CandidateJobState::Queued,
        })
    }

    pub fn start(&mut self) -> Result<(), CandidateError> {
        if self.state != CandidateJobState::Queued {
            return Err(CandidateError::InvalidTransition);
        }
        self.state = CandidateJobState::Running;
        Ok(())
    }

    pub fn complete(
        &mut self,
        layer: CandidateLayer,
        base: &BaseTreeVersion,
        reserved_user_ids: &BTreeSet<String>,
    ) -> Result<(), CandidateError> {
        if self.state != CandidateJobState::Running
            || self.evidence_id != base.evidence_id
            || self.base_version_id != base.version_id
        {
            return Err(CandidateError::InvalidTransition);
        }
        layer.validate_against(base, reserved_user_ids)?;
        self.state = CandidateJobState::Succeeded { layer };
        Ok(())
    }

    pub fn run(
        &mut self,
        context: CandidateRunContext<'_>,
        model: &mut impl CandidateModel,
    ) -> Result<(), CandidateError> {
        if !context.consent.validate_package(context.package)
            || context.package.purpose() != PackagePurpose::Inference
            || context.package.source_evidence_id() != &context.base.evidence_id
            || !context.grant.is_valid_at(context.clock.now_ms())
            || context.grant.consent_epoch() != context.package.consent_epoch()
            || context.grant.account_id() != context.package.account_id()
            || context.grant.device_id() != context.package.device_id()
        {
            return Err(CandidateError::InvalidRemotePackage);
        }
        self.start()?;
        let nodes = match model.infer(context.package) {
            Ok(nodes) => nodes,
            Err(error) => {
                self.state = CandidateJobState::Failed {
                    message: error.to_string(),
                };
                return Err(error);
            }
        };
        self.finish_run(context.base, nodes, context.reserved_user_ids)
    }

    fn finish_run(
        &mut self,
        base: &BaseTreeVersion,
        nodes: Vec<CandidateNode>,
        reserved_user_ids: &BTreeSet<String>,
    ) -> Result<(), CandidateError> {
        let layer = match CandidateLayer::new(base, nodes, reserved_user_ids) {
            Ok(layer) => layer,
            Err(error) => {
                self.state = CandidateJobState::Failed {
                    message: error.to_string(),
                };
                return Err(error);
            }
        };
        if let Err(error) = self.complete(layer, base, reserved_user_ids) {
            self.state = CandidateJobState::Failed {
                message: error.to_string(),
            };
            return Err(error);
        }
        Ok(())
    }

    pub fn state(&self) -> &CandidateJobState {
        &self.state
    }

    pub fn fail(&mut self, message: impl Into<String>) -> Result<(), CandidateError> {
        if self.state != CandidateJobState::Running {
            return Err(CandidateError::InvalidTransition);
        }
        let message = message.into();
        if message.trim().is_empty() {
            return Err(CandidateError::EmptyFailure);
        }
        self.state = CandidateJobState::Failed { message };
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum CandidateError {
    #[error("candidate job id must not be empty")]
    EmptyJobId,
    #[error("candidate layer does not belong to this base version")]
    WrongBase,
    #[error("base version does not contain a complete trusted observed structure")]
    InvalidBase,
    #[error("candidate node is invalid: {0}")]
    InvalidNode(String),
    #[error("candidate node id is duplicated: {0}")]
    DuplicateNode(String),
    #[error("candidate cannot overwrite base node or unknown: {0}")]
    BaseCollision(String),
    #[error("candidate hierarchy contains a cycle: {0}")]
    Cycle(String),
    #[error("candidate child references missing parent: {0}")]
    MissingParent(String),
    #[error("unknown candidate node: {0}")]
    UnknownNode(String),
    #[error("candidate node was already reviewed: {0}")]
    AlreadyReviewed(String),
    #[error("candidate review decision must be accepted or rejected")]
    InvalidReviewDecision,
    #[error("invalid candidate job transition")]
    InvalidTransition,
    #[error("candidate failure message must not be empty")]
    EmptyFailure,
    #[error("remote candidate model requires an authorized inference package for this evidence")]
    InvalidRemotePackage,
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
    use supernova_model_router::{
        AccountId, ConsentRegistry, DeviceId, PackageId, PackageRequest, RouteDecision, RouteInput,
        TrustedClock,
    };
    use supernova_structure::{ObservedNode, Visibility};
    use supernova_versioning::{GenerationMetadata, VersionTree};

    fn base() -> BaseTreeVersion {
        let frame_id = FrameId::new("frame-1").unwrap();
        let snapshot = EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id: frame_id.clone(),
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
        .unwrap();
        let mut structure = ObservedStructure::new(
            snapshot.evidence_id().clone(),
            frame_id.clone(),
            "observed-v1",
        );
        structure
            .insert_node(ObservedNode {
                target_id: "root".into(),
                frame_id,
                parent_id: None,
                z_index: 0,
                role: "window".into(),
                label: None,
                state: None,
                bbox: NormalizedRect::full(),
                mask_ref: "assets/root.mask.png".into(),
                crop_ref: "assets/root.crop.png".into(),
                visibility: Visibility::Visible,
                visible_ratio: 1.0,
                occluded_by: Vec::new(),
                provenance: Provenance::Observed,
                confidence: 1.0,
            })
            .unwrap();
        let mut versions = VersionTree::new(snapshot.evidence_id().clone());
        versions
            .create_root(
                VersionId::new("v1").unwrap(),
                1,
                GenerationMetadata {
                    model_version: "observed".into(),
                    pipeline_version: "p1".into(),
                    generated_at_ms: 1,
                },
                structure,
            )
            .unwrap()
            .clone()
    }

    fn candidate(id: &str) -> CandidateNode {
        CandidateNode {
            target_id: id.into(),
            parent_id: Some("root".into()),
            role: "button".into(),
            label: Some("Hidden action".into()),
            bbox: NormalizedRect::new(0.1, 0.1, 0.2, 0.2).unwrap(),
            provenance: CandidateProvenance::Generated,
            confidence: 0.8,
            evidence_refs: vec!["frame-1".into()],
            review: CandidateReview::Pending,
        }
    }

    struct OneCandidate;

    impl CandidateModel for OneCandidate {
        fn infer(
            &mut self,
            _package: &MinimalDataPackage,
        ) -> Result<Vec<CandidateNode>, CandidateError> {
            Ok(vec![candidate("hidden-action")])
        }
    }

    #[test]
    fn candidate_runs_only_after_base_and_never_overwrites_base() {
        let base = base();
        let mut job =
            CandidateJob::after_base(CandidateJobId::new("job-1").unwrap(), &base).unwrap();
        let reserved = BTreeSet::new();
        let layer = CandidateLayer::new(&base, [candidate("hidden-action")], &reserved).unwrap();
        assert_eq!(
            job.complete(layer.clone(), &base, &reserved),
            Err(CandidateError::InvalidTransition)
        );
        job.start().unwrap();
        job.complete(layer, &base, &reserved).unwrap();
        assert_eq!(base.tree_payload.nodes.len(), 1);

        let collision = CandidateLayer::new(&base, [candidate("root")], &reserved);
        assert_eq!(collision, Err(CandidateError::BaseCollision("root".into())));

        let reserved = BTreeSet::from(["merged-by-user".to_owned()]);
        assert_eq!(
            CandidateLayer::new(&base, [candidate("merged-by-user")], &reserved),
            Err(CandidateError::BaseCollision("merged-by-user".into()))
        );
        assert_eq!(
            CandidateLayer::new(
                &base,
                [candidate("duplicate-action"), candidate("duplicate-action")],
                &BTreeSet::new(),
            ),
            Err(CandidateError::DuplicateNode("duplicate-action".into()))
        );
    }

    #[test]
    fn acceptance_preserves_generated_provenance() {
        let base = base();
        let reserved = BTreeSet::new();
        let mut layer =
            CandidateLayer::new(&base, [candidate("hidden-action")], &reserved).unwrap();
        layer
            .review("hidden-action", CandidateReview::Accepted)
            .unwrap();
        let node = layer.get("hidden-action").unwrap();
        assert_eq!(node.review, CandidateReview::Accepted);
        assert_eq!(node.provenance, CandidateProvenance::Generated);
        assert_eq!(
            layer.review("hidden-action", CandidateReview::Rejected),
            Err(CandidateError::AlreadyReviewed("hidden-action".into()))
        );
        let mut pending =
            CandidateLayer::new(&base, [candidate("pending")], &BTreeSet::new()).unwrap();
        assert_eq!(
            pending.review("pending", CandidateReview::Pending),
            Err(CandidateError::InvalidReviewDecision)
        );
    }

    #[test]
    fn candidate_model_adapter_runs_through_validation() {
        let base = base();
        let mut consent = ConsentRegistry::default();
        let account = AccountId::new("account-1").unwrap();
        consent.enable_cloud_inference(account.clone(), 1);
        let clock = TrustedClock::system();
        let route = consent
            .choose_inference_route(
                &RouteInput {
                    account_id: account.clone(),
                    device_id: DeviceId::new("device-1").unwrap(),
                    online: true,
                    local_confidence: 0.1,
                    edge_budget_exceeded: true,
                },
                &clock,
            )
            .unwrap();
        let RouteDecision::CloudInference(grant) = route else {
            panic!("expected cloud inference grant");
        };
        let package = consent
            .authorize_package(
                PackageRequest {
                    package_id: PackageId::new("package-1").unwrap(),
                    account_id: account,
                    device_id: DeviceId::new("device-1").unwrap(),
                    purpose: PackagePurpose::Inference,
                    source_evidence_id: base.evidence_id.clone(),
                    source_record_ids: vec!["frame-1".into()],
                    opaque_payload_ref: "opaque://candidate-input".into(),
                    content_sha256: "a".repeat(64),
                    training_kind: None,
                },
                &clock,
            )
            .unwrap();
        let mut job =
            CandidateJob::after_base(CandidateJobId::new("job-model").unwrap(), &base).unwrap();
        job.run(
            CandidateRunContext {
                base: &base,
                package: &package,
                consent: &consent,
                grant,
                clock: &clock,
                reserved_user_ids: &BTreeSet::new(),
            },
            &mut OneCandidate,
        )
        .unwrap();
        assert!(matches!(job.state(), CandidateJobState::Succeeded { .. }));
    }
}
