use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_evidence::EvidenceId;
use supernova_structure::{ObservedStructure, StructureError};
use thiserror::Error;

pub const MAX_VERSION_NODES: usize = 8;
pub const MAX_VERSION_DEPTH: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct VersionId(String);

impl<'de> Deserialize<'de> for VersionId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl VersionId {
    pub fn new(value: impl Into<String>) -> Result<Self, VersionError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(VersionError::EmptyVersionId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for VersionId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationMetadata {
    pub model_version: String,
    pub pipeline_version: String,
    pub generated_at_ms: i64,
}

impl GenerationMetadata {
    fn validate(&self) -> Result<(), VersionError> {
        if self.model_version.trim().is_empty() || self.pipeline_version.trim().is_empty() {
            return Err(VersionError::EmptyGenerationMetadata);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserFeedback {
    pub summary: String,
    pub details: Option<String>,
}

impl UserFeedback {
    pub fn new(summary: impl Into<String>, details: Option<String>) -> Result<Self, VersionError> {
        let summary = summary.into();
        if summary.trim().is_empty() {
            return Err(VersionError::EmptyUserFeedback);
        }
        Ok(Self { summary, details })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionStatus {
    Draft,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseTreeVersion {
    pub version_id: VersionId,
    pub parent_version_id: Option<VersionId>,
    pub evidence_id: EvidenceId,
    pub depth: u8,
    pub created_at_ms: i64,
    pub feedback: Option<UserFeedback>,
    pub generation: GenerationMetadata,
    pub status: VersionStatus,
    pub tree_payload: ObservedStructure,
}

impl BaseTreeVersion {
    pub fn referenced_asset_refs(&self) -> impl Iterator<Item = &str> + '_ {
        self.tree_payload.referenced_asset_refs()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionComparison {
    pub left_id: VersionId,
    pub right_id: VersionId,
    pub same_evidence: bool,
    pub same_payload: bool,
    pub left_is_ancestor_of_right: bool,
    pub right_is_ancestor_of_left: bool,
    pub left_status: VersionStatus,
    pub right_status: VersionStatus,
    pub added_targets: Vec<String>,
    pub removed_targets: Vec<String>,
    pub changed_targets: Vec<String>,
    pub added_unknowns: Vec<String>,
    pub removed_unknowns: Vec<String>,
    pub changed_unknowns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "VersionTreeWire", into = "VersionTreeWire")]
pub struct VersionTree {
    pub evidence_id: EvidenceId,
    nodes: BTreeMap<VersionId, BaseTreeVersion>,
    current_version_id: Option<VersionId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VersionTreeWire {
    evidence_id: EvidenceId,
    nodes: BTreeMap<VersionId, BaseTreeVersion>,
    current_version_id: Option<VersionId>,
}

impl TryFrom<VersionTreeWire> for VersionTree {
    type Error = VersionError;

    fn try_from(wire: VersionTreeWire) -> Result<Self, Self::Error> {
        let tree = Self {
            evidence_id: wire.evidence_id,
            nodes: wire.nodes,
            current_version_id: wire.current_version_id,
        };
        tree.validate()?;
        Ok(tree)
    }
}

impl From<VersionTree> for VersionTreeWire {
    fn from(tree: VersionTree) -> Self {
        Self {
            evidence_id: tree.evidence_id,
            nodes: tree.nodes,
            current_version_id: tree.current_version_id,
        }
    }
}

impl VersionTree {
    pub fn new(evidence_id: EvidenceId) -> Self {
        Self {
            evidence_id,
            nodes: BTreeMap::new(),
            current_version_id: None,
        }
    }

    pub fn create_root(
        &mut self,
        version_id: VersionId,
        created_at_ms: i64,
        generation: GenerationMetadata,
        tree_payload: ObservedStructure,
    ) -> Result<&BaseTreeVersion, VersionError> {
        if !self.nodes.is_empty() {
            return Err(VersionError::RootAlreadyExists);
        }
        generation.validate()?;
        self.validate_payload(&tree_payload)?;
        let version = BaseTreeVersion {
            version_id: version_id.clone(),
            parent_version_id: None,
            evidence_id: self.evidence_id.clone(),
            depth: 1,
            created_at_ms,
            feedback: None,
            generation,
            status: VersionStatus::Draft,
            tree_payload,
        };
        self.nodes.insert(version_id.clone(), version);
        self.current_version_id = Some(version_id.clone());
        Ok(self.nodes.get(&version_id).expect("just inserted"))
    }

    pub fn regenerate(
        &mut self,
        parent_version_id: &VersionId,
        new_version_id: VersionId,
        created_at_ms: i64,
        feedback: UserFeedback,
        generation: GenerationMetadata,
        tree_payload: ObservedStructure,
    ) -> Result<&BaseTreeVersion, VersionError> {
        if self.nodes.len() >= MAX_VERSION_NODES {
            return Err(VersionError::NodeLimitExceeded {
                limit: MAX_VERSION_NODES,
            });
        }
        if self.nodes.contains_key(&new_version_id) {
            return Err(VersionError::DuplicateVersionId(new_version_id));
        }
        if feedback.summary.trim().is_empty() {
            return Err(VersionError::EmptyUserFeedback);
        }
        generation.validate()?;
        self.validate_payload(&tree_payload)?;

        let parent = self
            .nodes
            .get(parent_version_id)
            .ok_or_else(|| VersionError::UnknownVersion(parent_version_id.clone()))?;
        let depth = parent
            .depth
            .checked_add(1)
            .ok_or(VersionError::DepthOverflow)?;
        if depth > MAX_VERSION_DEPTH {
            return Err(VersionError::DepthLimitExceeded {
                limit: MAX_VERSION_DEPTH,
            });
        }

        let version = BaseTreeVersion {
            version_id: new_version_id.clone(),
            parent_version_id: Some(parent_version_id.clone()),
            evidence_id: self.evidence_id.clone(),
            depth,
            created_at_ms,
            feedback: Some(feedback),
            generation,
            status: VersionStatus::Draft,
            tree_payload,
        };
        self.nodes.insert(new_version_id.clone(), version);
        self.current_version_id = Some(new_version_id.clone());
        Ok(self.nodes.get(&new_version_id).expect("just inserted"))
    }

    pub fn switch(&mut self, version_id: &VersionId) -> Result<&BaseTreeVersion, VersionError> {
        let version = self
            .nodes
            .get(version_id)
            .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
        self.current_version_id = Some(version_id.clone());
        Ok(version)
    }

    pub fn current(&self) -> Option<&BaseTreeVersion> {
        self.current_version_id
            .as_ref()
            .and_then(|version_id| self.nodes.get(version_id))
    }

    pub fn current_version_id(&self) -> Option<&VersionId> {
        self.current_version_id.as_ref()
    }

    pub fn get(&self, version_id: &VersionId) -> Option<&BaseTreeVersion> {
        self.nodes.get(version_id)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn versions(&self) -> impl Iterator<Item = &BaseTreeVersion> {
        self.nodes.values()
    }

    pub fn children(&self, version_id: &VersionId) -> Vec<&BaseTreeVersion> {
        self.nodes
            .values()
            .filter(|version| version.parent_version_id.as_ref() == Some(version_id))
            .collect()
    }

    pub fn ancestors(&self, version_id: &VersionId) -> Result<Vec<&BaseTreeVersion>, VersionError> {
        let mut cursor = Some(version_id);
        let mut result = Vec::new();
        let mut seen = BTreeSet::new();

        while let Some(id) = cursor {
            if !seen.insert(id) {
                return Err(VersionError::CycleDetected(id.clone()));
            }
            let version = self
                .nodes
                .get(id)
                .ok_or_else(|| VersionError::UnknownVersion(id.clone()))?;
            result.push(version);
            cursor = version.parent_version_id.as_ref();
        }
        result.reverse();
        Ok(result)
    }

    pub fn is_ancestor(&self, ancestor: &VersionId, descendant: &VersionId) -> bool {
        if ancestor == descendant {
            return false;
        }
        self.ancestors(descendant)
            .map(|path| path.iter().any(|version| &version.version_id == ancestor))
            .unwrap_or(false)
    }

    pub fn set_status(
        &mut self,
        version_id: &VersionId,
        status: VersionStatus,
    ) -> Result<(), VersionError> {
        let version = self
            .nodes
            .get_mut(version_id)
            .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
        version.status = status;
        Ok(())
    }

    pub fn compare(
        &self,
        left_id: &VersionId,
        right_id: &VersionId,
    ) -> Result<VersionComparison, VersionError> {
        let left = self
            .nodes
            .get(left_id)
            .ok_or_else(|| VersionError::UnknownVersion(left_id.clone()))?;
        let right = self
            .nodes
            .get(right_id)
            .ok_or_else(|| VersionError::UnknownVersion(right_id.clone()))?;
        let mut added_targets = Vec::new();
        let mut removed_targets = Vec::new();
        let mut changed_targets = Vec::new();
        let all_target_ids: BTreeSet<_> = left
            .tree_payload
            .nodes
            .keys()
            .chain(right.tree_payload.nodes.keys())
            .cloned()
            .collect();
        for target_id in all_target_ids {
            match (
                left.tree_payload.nodes.get(&target_id),
                right.tree_payload.nodes.get(&target_id),
            ) {
                (None, Some(_)) => added_targets.push(target_id),
                (Some(_), None) => removed_targets.push(target_id),
                (Some(left), Some(right)) if left != right => {
                    changed_targets.push(target_id);
                }
                _ => {}
            }
        }
        let mut added_unknowns = Vec::new();
        let mut removed_unknowns = Vec::new();
        let mut changed_unknowns = Vec::new();
        let all_unknown_ids: BTreeSet<_> = left
            .tree_payload
            .unknowns
            .keys()
            .chain(right.tree_payload.unknowns.keys())
            .cloned()
            .collect();
        for unknown_id in all_unknown_ids {
            match (
                left.tree_payload.unknowns.get(&unknown_id),
                right.tree_payload.unknowns.get(&unknown_id),
            ) {
                (None, Some(_)) => added_unknowns.push(unknown_id),
                (Some(_), None) => removed_unknowns.push(unknown_id),
                (Some(left), Some(right)) if left != right => {
                    changed_unknowns.push(unknown_id);
                }
                _ => {}
            }
        }
        Ok(VersionComparison {
            left_id: left_id.clone(),
            right_id: right_id.clone(),
            same_evidence: left.evidence_id == right.evidence_id,
            same_payload: left.tree_payload == right.tree_payload,
            left_is_ancestor_of_right: self.is_ancestor(left_id, right_id),
            right_is_ancestor_of_left: self.is_ancestor(right_id, left_id),
            left_status: left.status,
            right_status: right.status,
            added_targets,
            removed_targets,
            changed_targets,
            added_unknowns,
            removed_unknowns,
            changed_unknowns,
        })
    }

    pub fn validate(&self) -> Result<(), VersionError> {
        if self.nodes.len() > MAX_VERSION_NODES {
            return Err(VersionError::NodeLimitExceeded {
                limit: MAX_VERSION_NODES,
            });
        }
        let mut roots = 0;
        for (key, version) in &self.nodes {
            if key != &version.version_id {
                return Err(VersionError::KeyMismatch(key.clone()));
            }
            version.generation.validate()?;
            if version.evidence_id != self.evidence_id {
                return Err(VersionError::EvidenceMismatch(version.version_id.clone()));
            }
            self.validate_payload(&version.tree_payload)?;
            if version.depth == 0 || version.depth > MAX_VERSION_DEPTH {
                return Err(VersionError::DepthLimitExceeded {
                    limit: MAX_VERSION_DEPTH,
                });
            }
            match &version.parent_version_id {
                None => {
                    roots += 1;
                    if version.depth != 1 || version.feedback.is_some() {
                        return Err(VersionError::InvalidRoot(version.version_id.clone()));
                    }
                }
                Some(parent_id) => {
                    let parent = self
                        .nodes
                        .get(parent_id)
                        .ok_or_else(|| VersionError::UnknownVersion(parent_id.clone()))?;
                    if version.depth != parent.depth.saturating_add(1) {
                        return Err(VersionError::InvalidDepth(version.version_id.clone()));
                    }
                    let feedback = version
                        .feedback
                        .as_ref()
                        .ok_or_else(|| VersionError::MissingFeedback(version.version_id.clone()))?;
                    if feedback.summary.trim().is_empty() {
                        return Err(VersionError::EmptyUserFeedback);
                    }
                }
            }
            self.ancestors(&version.version_id)?;
        }
        if self.nodes.is_empty() {
            if self.current_version_id.is_some() {
                return Err(VersionError::CurrentMissing);
            }
            return Ok(());
        }
        if roots != 1 {
            return Err(VersionError::InvalidRootCount(roots));
        }
        if let Some(current) = &self.current_version_id {
            if !self.nodes.contains_key(current) {
                return Err(VersionError::CurrentMissing);
            }
        } else {
            return Err(VersionError::CurrentMissing);
        }
        Ok(())
    }

    fn validate_payload(&self, payload: &ObservedStructure) -> Result<(), VersionError> {
        payload.validate_base_tree()?;
        if payload.evidence_id != self.evidence_id {
            return Err(VersionError::PayloadEvidenceMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum VersionError {
    #[error("version id must not be empty")]
    EmptyVersionId,
    #[error("generation metadata must contain model and pipeline versions")]
    EmptyGenerationMetadata,
    #[error("root already exists")]
    RootAlreadyExists,
    #[error("user feedback must not be empty")]
    EmptyUserFeedback,
    #[error("duplicate version id: {0}")]
    DuplicateVersionId(VersionId),
    #[error("unknown version: {0}")]
    UnknownVersion(VersionId),
    #[error("version tree node limit exceeded: {limit}")]
    NodeLimitExceeded { limit: usize },
    #[error("version tree depth limit exceeded: {limit}")]
    DepthLimitExceeded { limit: u8 },
    #[error("version depth overflow")]
    DepthOverflow,
    #[error("cycle detected at version: {0}")]
    CycleDetected(VersionId),
    #[error("tree map key does not match version id: {0}")]
    KeyMismatch(VersionId),
    #[error("version belongs to a different evidence snapshot: {0}")]
    EvidenceMismatch(VersionId),
    #[error("invalid root version: {0}")]
    InvalidRoot(VersionId),
    #[error("returned version does not have the expected parent or depth: {0}")]
    InvalidDepth(VersionId),
    #[error("regenerated version is missing user feedback: {0}")]
    MissingFeedback(VersionId),
    #[error("version tree has {0} roots")]
    InvalidRootCount(usize),
    #[error("current version is missing")]
    CurrentMissing,
    #[error("tree payload belongs to a different evidence snapshot")]
    PayloadEvidenceMismatch,
    #[error(transparent)]
    Structure(#[from] StructureError),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence_id() -> EvidenceId {
        // EvidenceId is intentionally constructible only by freezing evidence.
        let frame = supernova_evidence::EvidenceFrame {
            frame_id: supernova_evidence::FrameId::new("frame-1").unwrap(),
            captured_at_ms: 1,
            width: 1440,
            height: 900,
            scale: 2.0,
            display_id: "main".into(),
            source_window: None,
            frame_hash: "hash".into(),
            asset_ref: "assets/frame-1.png".into(),
        };
        supernova_evidence::EvidenceSnapshot::freeze(
            frame.frame_id.clone(),
            vec![frame],
            1,
            "privacy-v1",
        )
        .unwrap()
        .evidence_id()
        .clone()
    }

    fn generation(at_ms: i64) -> GenerationMetadata {
        GenerationMetadata {
            model_version: "m1".into(),
            pipeline_version: "p1".into(),
            generated_at_ms: at_ms,
        }
    }

    fn feedback(text: &str) -> UserFeedback {
        UserFeedback::new(text, None).unwrap()
    }

    fn observed_structure(node_ids: &[&str]) -> ObservedStructure {
        let evidence_id = evidence_id();
        let frame_id = supernova_evidence::FrameId::new("frame-1").unwrap();
        let mut structure = ObservedStructure::new(evidence_id, frame_id.clone(), "test-engine");
        for (index, id) in node_ids.iter().enumerate() {
            let bbox = if index == 0 {
                supernova_structure::NormalizedRect::full()
            } else {
                supernova_structure::NormalizedRect::new(0.1, 0.1, 0.2, 0.2).unwrap()
            };
            structure
                .insert_node(supernova_structure::ObservedNode {
                    target_id: (*id).into(),
                    frame_id: frame_id.clone(),
                    parent_id: None,
                    z_index: 0,
                    role: "button".into(),
                    label: None,
                    state: None,
                    bbox,
                    mask_ref: format!("mask://{id}"),
                    crop_ref: format!("crop://{id}"),
                    visibility: supernova_structure::Visibility::Visible,
                    visible_ratio: 1.0,
                    occluded_by: Vec::new(),
                    provenance: supernova_model::Provenance::Observed,
                    confidence: 1.0,
                })
                .unwrap();
        }
        structure
    }

    #[test]
    fn retains_old_descendants_after_branching_and_switching() {
        let mut tree = VersionTree::new(evidence_id());
        let root = VersionId::new("v1").unwrap();
        let first = VersionId::new("v2").unwrap();
        let branch = VersionId::new("v3").unwrap();
        tree.create_root(
            root.clone(),
            1,
            generation(1),
            observed_structure(&["root"]),
        )
        .unwrap();
        tree.regenerate(
            &root,
            first.clone(),
            2,
            feedback("too coarse"),
            generation(2),
            observed_structure(&["root", "child"]),
        )
        .unwrap();
        tree.switch(&root).unwrap();
        tree.regenerate(
            &root,
            branch.clone(),
            3,
            feedback("split the card differently"),
            generation(3),
            {
                let mut structure = observed_structure(&["root", "card"]);
                structure
                    .insert_unknown(supernova_structure::UnknownRegion {
                        unknown_id: "unknown:background".into(),
                        frame_id: supernova_evidence::FrameId::new("frame-1").unwrap(),
                        bbox: supernova_structure::NormalizedRect::full(),
                        mask_ref: "mask://unknown/background".into(),
                        reason: supernova_structure::UnknownReason::NoSemanticSignal,
                        related_target_ids: Vec::new(),
                        provenance: supernova_model::Provenance::Unknown,
                    })
                    .unwrap();
                structure
            },
        )
        .unwrap();

        assert_eq!(tree.current_version_id(), Some(&branch));
        assert!(tree.get(&first).is_some());
        assert_eq!(tree.children(&root).len(), 2);
        assert_eq!(tree.ancestors(&first).unwrap().len(), 2);
        assert!(
            tree.compare(&root, &first)
                .unwrap()
                .left_is_ancestor_of_right
        );
        assert_eq!(
            tree.compare(&root, &first).unwrap().added_targets,
            vec!["child".to_owned()]
        );
        let branch_comparison = tree.compare(&root, &branch).unwrap();
        assert_eq!(branch_comparison.added_targets, vec!["card".to_owned()]);
        assert_eq!(
            branch_comparison.added_unknowns,
            vec!["unknown:background".to_owned()]
        );
        tree.validate().unwrap();
    }

    #[test]
    fn enforces_depth_four_and_requires_feedback() {
        let mut tree = VersionTree::new(evidence_id());
        let v1 = VersionId::new("v1").unwrap();
        tree.create_root(v1.clone(), 1, generation(1), observed_structure(&["root"]))
            .unwrap();

        assert!(matches!(
            tree.regenerate(
                &v1,
                VersionId::new("bad").unwrap(),
                2,
                UserFeedback {
                    summary: " ".into(),
                    details: None
                },
                generation(2),
                observed_structure(&["root"]),
            ),
            Err(VersionError::EmptyUserFeedback)
        ));

        let mut parent = v1;
        for index in 2..=4 {
            let id = VersionId::new(format!("v{index}")).unwrap();
            tree.regenerate(
                &parent,
                id.clone(),
                index,
                feedback("refine"),
                generation(index),
                observed_structure(&["root"]),
            )
            .unwrap();
            parent = id;
        }
        let overflow = tree.regenerate(
            &parent,
            VersionId::new("v5").unwrap(),
            5,
            feedback("deeper"),
            generation(5),
            observed_structure(&["root"]),
        );
        assert!(matches!(
            overflow,
            Err(VersionError::DepthLimitExceeded { limit: 4 })
        ));
    }

    #[test]
    fn enforces_eight_node_limit_and_serializes_roundtrip() {
        let mut tree = VersionTree::new(evidence_id());
        let v1 = VersionId::new("v1").unwrap();
        tree.create_root(v1.clone(), 1, generation(1), observed_structure(&["root"]))
            .unwrap();

        let add = |tree: &mut VersionTree, parent: &str, child: &str, at: i64| {
            tree.regenerate(
                &VersionId::new(parent).unwrap(),
                VersionId::new(child).unwrap(),
                at,
                feedback("explicit request"),
                generation(at),
                observed_structure(&["root"]),
            )
            .unwrap();
        };
        add(&mut tree, "v1", "v2", 2);
        add(&mut tree, "v2", "v3", 3);
        add(&mut tree, "v3", "v4", 4);
        add(&mut tree, "v1", "v5", 5);
        add(&mut tree, "v5", "v6", 6);
        add(&mut tree, "v6", "v7", 7);
        add(&mut tree, "v1", "v8", 8);

        let ninth = tree.regenerate(
            &v1,
            VersionId::new("v9").unwrap(),
            9,
            feedback("one more"),
            generation(9),
            observed_structure(&["root"]),
        );
        assert!(matches!(
            ninth,
            Err(VersionError::NodeLimitExceeded { limit: 8 })
        ));

        let json = serde_json::to_string(&tree).unwrap();
        let decoded: VersionTree = serde_json::from_str(&json).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded, tree);
    }

    #[test]
    fn rejects_invalid_ids_and_corrupt_tree_during_deserialization() {
        assert!(serde_json::from_str::<VersionId>("\"\"").is_err());

        let mut tree = VersionTree::new(evidence_id());
        let root = VersionId::new("v1").unwrap();
        tree.create_root(root, 1, generation(1), observed_structure(&["root"]))
            .unwrap();
        let mut encoded = serde_json::to_value(&tree).unwrap();
        encoded["nodes"]["v1"]["parent_version_id"] = serde_json::json!("missing");
        assert!(serde_json::from_value::<VersionTree>(encoded).is_err());
    }
}
