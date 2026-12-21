use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use supernova_evidence::EvidenceId;
use supernova_structure::{NormalizedRect, ObservedStructure};
use supernova_versioning::{BaseTreeVersion, VersionId};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CandidateJobId(pub String);

impl CandidateJobId {
    pub fn new(value: impl Into<String>) -> Result<Self, CandidateError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(CandidateError::EmptyJobId);
        }
        Ok(Self(value))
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
    ) -> Result<Self, CandidateError> {
        let nodes: BTreeMap<_, _> = nodes
            .into_iter()
            .map(|node| (node.target_id.clone(), node))
            .collect();
        let layer = Self {
            evidence_id: base.evidence_id.clone(),
            base_version_id: base.version_id.clone(),
            nodes,
        };
        layer.validate_against(base)?;
        Ok(layer)
    }

    pub fn validate_against(&self, base: &BaseTreeVersion) -> Result<(), CandidateError> {
        if self.evidence_id != base.evidence_id
            || self.base_version_id != base.version_id
            || self.nodes.is_empty()
        {
            return Err(CandidateError::WrongBase);
        }
        validate_nodes(&self.nodes, &base.tree_payload, true)
    }

    pub fn nodes(&self) -> &BTreeMap<String, CandidateNode> {
        &self.nodes
    }

    pub fn get(&self, target_id: &str) -> Option<&CandidateNode> {
        self.nodes.get(target_id)
    }

    pub fn review(
        &mut self,
        target_id: &str,
        decision: CandidateReview,
    ) -> Result<(), CandidateError> {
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

fn validate_nodes(
    nodes: &BTreeMap<String, CandidateNode>,
    base: &ObservedStructure,
    forbid_base_collisions: bool,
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
        if forbid_base_collisions
            && (base.nodes.contains_key(key) || base.unknowns.contains_key(key))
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CandidateJobState {
    Queued,
    Running,
    Succeeded { layer: CandidateLayer },
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateJob {
    pub job_id: CandidateJobId,
    pub evidence_id: EvidenceId,
    pub base_version_id: VersionId,
    pub state: CandidateJobState,
}

impl CandidateJob {
    pub fn after_base(job_id: CandidateJobId, base: &BaseTreeVersion) -> Self {
        Self {
            job_id,
            evidence_id: base.evidence_id.clone(),
            base_version_id: base.version_id.clone(),
            state: CandidateJobState::Queued,
        }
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
    ) -> Result<(), CandidateError> {
        if self.state != CandidateJobState::Running
            || self.evidence_id != base.evidence_id
            || self.base_version_id != base.version_id
        {
            return Err(CandidateError::InvalidTransition);
        }
        layer.validate_against(base)?;
        self.state = CandidateJobState::Succeeded { layer };
        Ok(())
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
    #[error("candidate node is invalid: {0}")]
    InvalidNode(String),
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
    #[error("invalid candidate job transition")]
    InvalidTransition,
    #[error("candidate failure message must not be empty")]
    EmptyFailure,
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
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

    #[test]
    fn candidate_runs_only_after_base_and_never_overwrites_base() {
        let base = base();
        let mut job = CandidateJob::after_base(CandidateJobId::new("job-1").unwrap(), &base);
        let layer = CandidateLayer::new(&base, [candidate("hidden-action")]).unwrap();
        assert_eq!(
            job.complete(layer.clone(), &base),
            Err(CandidateError::InvalidTransition)
        );
        job.start().unwrap();
        job.complete(layer, &base).unwrap();
        assert_eq!(base.tree_payload.nodes.len(), 1);

        let collision = CandidateLayer::new(&base, [candidate("root")]);
        assert_eq!(collision, Err(CandidateError::BaseCollision("root".into())));
    }

    #[test]
    fn acceptance_preserves_generated_provenance() {
        let base = base();
        let mut layer = CandidateLayer::new(&base, [candidate("hidden-action")]).unwrap();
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
    }
}
