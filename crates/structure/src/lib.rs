use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_evidence::{EvidenceId, FrameId};
use supernova_model::{Provenance, StructureTree, TargetView, normalized_bbox_to_fixed};
use thiserror::Error;

pub const STRUCTURE_ENGINE_VERSION: &str = "supernova-observed-structure/v1";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NormalizedRect {
    pub x_min: f64,
    pub y_min: f64,
    pub x_max: f64,
    pub y_max: f64,
}

impl<'de> Deserialize<'de> for NormalizedRect {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = RectWire::deserialize(deserializer)?;
        Self::new(wire.x_min, wire.y_min, wire.x_max, wire.y_max).map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
struct RectWire {
    x_min: f64,
    y_min: f64,
    x_max: f64,
    y_max: f64,
}

impl NormalizedRect {
    pub fn new(x_min: f64, y_min: f64, x_max: f64, y_max: f64) -> Result<Self, StructureError> {
        let values = [x_min, y_min, x_max, y_max];
        if values.iter().any(|value| !value.is_finite())
            || !(0.0..=1.0).contains(&x_min)
            || !(0.0..=1.0).contains(&y_min)
            || !(0.0..=1.0).contains(&x_max)
            || !(0.0..=1.0).contains(&y_max)
            || x_min >= x_max
            || y_min >= y_max
        {
            return Err(StructureError::InvalidRect);
        }
        Ok(Self {
            x_min,
            y_min,
            x_max,
            y_max,
        })
    }

    pub fn full() -> Self {
        Self {
            x_min: 0.0,
            y_min: 0.0,
            x_max: 1.0,
            y_max: 1.0,
        }
    }

    pub fn area(self) -> f64 {
        (self.x_max - self.x_min) * (self.y_max - self.y_min)
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x_min < other.x_max
            && self.x_max > other.x_min
            && self.y_min < other.y_max
            && self.y_max > other.y_min
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x_min = self.x_min.max(other.x_min);
        let y_min = self.y_min.max(other.y_min);
        let x_max = self.x_max.min(other.x_max);
        let y_max = self.y_max.min(other.y_max);
        Self::new(x_min, y_min, x_max, y_max).ok()
    }

    pub fn contains(self, other: Self) -> bool {
        self.x_min <= other.x_min
            && self.y_min <= other.y_min
            && self.x_max >= other.x_max
            && self.y_max >= other.y_max
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Visible,
    PartiallyOccluded,
    FullyOccluded,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservedNode {
    pub target_id: String,
    pub frame_id: FrameId,
    pub parent_id: Option<String>,
    pub z_index: i64,
    pub role: String,
    pub label: Option<String>,
    pub state: Option<String>,
    pub bbox: NormalizedRect,
    pub mask_ref: String,
    pub crop_ref: String,
    pub visibility: Visibility,
    pub visible_ratio: f64,
    pub occluded_by: Vec<String>,
    pub provenance: Provenance,
    pub confidence: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    Inaccessible,
    Occluded,
    NoSemanticSignal,
    EngineLimited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownRegion {
    pub unknown_id: String,
    pub frame_id: FrameId,
    pub bbox: NormalizedRect,
    pub mask_ref: String,
    pub reason: UnknownReason,
    pub related_target_ids: Vec<String>,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemporalNodeObservation {
    pub frame_id: FrameId,
    pub state: Option<String>,
    pub visibility: Visibility,
    pub visible_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemporalNodeSummary {
    pub observations: Vec<TemporalNodeObservation>,
    pub identity_min_iou: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TemporalSummary {
    pub evaluated_frame_ids: Vec<FrameId>,
    pub nodes: BTreeMap<String, TemporalNodeSummary>,
    pub appeared_outside_primary: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ObservedStructureWire", into = "ObservedStructureWire")]
pub struct ObservedStructure {
    pub schema_version: String,
    pub evidence_id: EvidenceId,
    pub primary_frame_id: FrameId,
    pub engine_version: String,
    pub nodes: BTreeMap<String, ObservedNode>,
    pub unknowns: BTreeMap<String, UnknownRegion>,
    pub analyzed_frame_ids: Vec<FrameId>,
    #[serde(default)]
    pub temporal: TemporalSummary,
}

#[derive(Serialize, Deserialize)]
struct ObservedStructureWire {
    schema_version: String,
    evidence_id: EvidenceId,
    primary_frame_id: FrameId,
    engine_version: String,
    nodes: BTreeMap<String, ObservedNode>,
    unknowns: BTreeMap<String, UnknownRegion>,
    analyzed_frame_ids: Vec<FrameId>,
    #[serde(default)]
    temporal: TemporalSummary,
}

impl TryFrom<ObservedStructureWire> for ObservedStructure {
    type Error = StructureError;

    fn try_from(wire: ObservedStructureWire) -> Result<Self, Self::Error> {
        let structure = Self {
            schema_version: wire.schema_version,
            evidence_id: wire.evidence_id,
            primary_frame_id: wire.primary_frame_id,
            engine_version: wire.engine_version,
            nodes: wire.nodes,
            unknowns: wire.unknowns,
            analyzed_frame_ids: wire.analyzed_frame_ids,
            temporal: wire.temporal,
        };
        structure.validate_base_tree()?;
        Ok(structure)
    }
}

impl From<ObservedStructure> for ObservedStructureWire {
    fn from(structure: ObservedStructure) -> Self {
        Self {
            schema_version: structure.schema_version,
            evidence_id: structure.evidence_id,
            primary_frame_id: structure.primary_frame_id,
            engine_version: structure.engine_version,
            nodes: structure.nodes,
            unknowns: structure.unknowns,
            analyzed_frame_ids: structure.analyzed_frame_ids,
            temporal: structure.temporal,
        }
    }
}

impl ObservedStructure {
    pub fn new(
        evidence_id: EvidenceId,
        primary_frame_id: FrameId,
        engine_version: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: STRUCTURE_ENGINE_VERSION.into(),
            analyzed_frame_ids: vec![primary_frame_id.clone()],
            evidence_id,
            primary_frame_id,
            engine_version: engine_version.into(),
            nodes: BTreeMap::new(),
            unknowns: BTreeMap::new(),
            temporal: TemporalSummary::default(),
        }
    }

    pub fn insert_node(&mut self, node: ObservedNode) -> Result<(), StructureError> {
        if node.target_id.trim().is_empty()
            || self.nodes.contains_key(&node.target_id)
            || self.unknowns.contains_key(&node.target_id)
        {
            return Err(StructureError::InvalidNodeId(node.target_id));
        }
        self.nodes.insert(node.target_id.clone(), node);
        Ok(())
    }

    pub fn insert_unknown(&mut self, unknown: UnknownRegion) -> Result<(), StructureError> {
        if unknown.unknown_id.trim().is_empty()
            || self.nodes.contains_key(&unknown.unknown_id)
            || self.unknowns.contains_key(&unknown.unknown_id)
        {
            return Err(StructureError::InvalidUnknownId(unknown.unknown_id));
        }
        self.unknowns.insert(unknown.unknown_id.clone(), unknown);
        Ok(())
    }

    pub fn referenced_asset_refs(&self) -> impl Iterator<Item = &str> + '_ {
        self.nodes
            .values()
            .flat_map(|node| [node.crop_ref.as_str(), node.mask_ref.as_str()])
            .chain(
                self.unknowns
                    .values()
                    .map(|unknown| unknown.mask_ref.as_str()),
            )
    }

    /// Enforces the trust rules for a 2-second base tree.
    pub fn validate_base_tree(&self) -> Result<(), StructureError> {
        if self.schema_version != STRUCTURE_ENGINE_VERSION
            || self.engine_version.trim().is_empty()
            || self.analyzed_frame_ids.is_empty()
            || !self.analyzed_frame_ids.contains(&self.primary_frame_id)
        {
            return Err(StructureError::InvalidStructureMetadata);
        }

        for (key, node) in &self.nodes {
            if key != &node.target_id
                || !self.analyzed_frame_ids.contains(&node.frame_id)
                || node.role.trim().is_empty()
                || node.mask_ref.trim().is_empty()
                || node.crop_ref.trim().is_empty()
                || !(0.0..=1.0).contains(&node.confidence)
                || !(0.0..=1.0).contains(&node.visible_ratio)
                || node.z_index < -1
                || self.unknowns.contains_key(key)
            {
                return Err(StructureError::InvalidNode(key.clone()));
            }
            if !matches!(node.provenance, Provenance::Observed | Provenance::Unknown) {
                return Err(StructureError::UnsupportedBaseProvenance {
                    id: key.clone(),
                    provenance: node.provenance,
                });
            }
            let unique_occluders: BTreeSet<_> = node.occluded_by.iter().collect();
            if unique_occluders.len() != node.occluded_by.len()
                || node
                    .occluded_by
                    .iter()
                    .any(|id| !self.nodes.contains_key(id))
                || node.occluded_by.contains(&node.target_id)
            {
                return Err(StructureError::InvalidOcclusion(key.clone()));
            }
            match node.visibility {
                Visibility::Visible
                    if (node.visible_ratio - 1.0).abs() > 0.01 || !node.occluded_by.is_empty() =>
                {
                    return Err(StructureError::InvalidVisibility(key.clone()));
                }
                Visibility::PartiallyOccluded
                    if node.visible_ratio <= 0.0
                        || node.visible_ratio >= 1.0
                        || node.occluded_by.is_empty() =>
                {
                    return Err(StructureError::InvalidVisibility(key.clone()));
                }
                Visibility::FullyOccluded
                    if node.visible_ratio > 0.01 || node.occluded_by.is_empty() =>
                {
                    return Err(StructureError::InvalidVisibility(key.clone()));
                }
                Visibility::Unknown if node.visible_ratio != 0.0 => {
                    return Err(StructureError::InvalidVisibility(key.clone()));
                }
                _ => {}
            }
        }

        for (key, unknown) in &self.unknowns {
            if key != &unknown.unknown_id
                || !self.analyzed_frame_ids.contains(&unknown.frame_id)
                || unknown.mask_ref.trim().is_empty()
                || unknown.provenance != Provenance::Unknown
                || self.nodes.contains_key(&unknown.unknown_id)
                || unknown
                    .related_target_ids
                    .iter()
                    .any(|id| !self.nodes.contains_key(id))
            {
                return Err(StructureError::InvalidUnknown(key.clone()));
            }
        }

        for frame_id in &self.temporal.evaluated_frame_ids {
            if !self.analyzed_frame_ids.contains(frame_id) {
                return Err(StructureError::InvalidTemporalFrame(frame_id.clone()));
            }
        }
        for (target_id, summary) in &self.temporal.nodes {
            if !self.nodes.contains_key(target_id)
                || !summary.identity_min_iou.is_finite()
                || !(0.0..=1.0).contains(&summary.identity_min_iou)
                || summary.observations.iter().any(|observation| {
                    !self.analyzed_frame_ids.contains(&observation.frame_id)
                        || !(0.0..=1.0).contains(&observation.visible_ratio)
                })
            {
                return Err(StructureError::InvalidTemporalNode(target_id.clone()));
            }
        }

        self.validate_hierarchy()?;
        self.validate_coverage()
    }

    /// Projects to the legacy version-tree payload.
    ///
    /// This projection is intentionally lossy: geometry, masks, confidence,
    /// frame binding, visibility ratio, and occlusion evidence remain in the
    /// authoritative `ObservedStructure`.
    pub fn into_structure_tree(self) -> Result<StructureTree, StructureError> {
        self.validate_base_tree()?;
        let mut targets = BTreeMap::new();
        for (id, node) in &self.nodes {
            targets.insert(
                id.clone(),
                TargetView {
                    target_id: id.clone(),
                    label: node.label.clone(),
                    role: Some(node.role.clone()),
                    state: node.state.clone(),
                    parent_id: node.parent_id.clone(),
                    z_index: (node.z_index >= 0).then_some(node.z_index),
                    provenance: node.provenance,
                    notes: Vec::new(),
                    excluded: matches!(
                        node.visibility,
                        Visibility::FullyOccluded | Visibility::Unknown
                    ),
                    generated_review: None,
                    bbox: normalized_bbox_to_fixed([
                        node.bbox.x_min,
                        node.bbox.y_min,
                        node.bbox.x_max,
                        node.bbox.y_max,
                    ]),
                },
            );
        }
        for (id, unknown) in &self.unknowns {
            targets.insert(
                id.clone(),
                TargetView {
                    target_id: id.clone(),
                    label: Some("unknown".into()),
                    role: Some("unknown_region".into()),
                    state: Some(unknown.reason_code().into()),
                    parent_id: None,
                    z_index: Some(i64::MAX),
                    provenance: Provenance::Unknown,
                    notes: unknown.related_target_ids.clone(),
                    excluded: false,
                    generated_review: None,
                    bbox: None,
                },
            );
        }
        Ok(StructureTree { targets })
    }

    pub fn to_structure_tree(&self) -> Result<StructureTree, StructureError> {
        self.clone().into_structure_tree()
    }

    fn validate_hierarchy(&self) -> Result<(), StructureError> {
        for (id, node) in &self.nodes {
            let mut seen = BTreeSet::new();
            let mut cursor = node.parent_id.as_deref();
            while let Some(parent_id) = cursor {
                let parent = self
                    .nodes
                    .get(parent_id)
                    .ok_or_else(|| StructureError::MissingParent(id.clone()))?;
                if parent_id == id || !seen.insert(parent_id.to_owned()) {
                    return Err(StructureError::HierarchyCycle(id.clone()));
                }
                if parent.frame_id != node.frame_id {
                    return Err(StructureError::FrameMismatch(id.clone()));
                }
                cursor = parent.parent_id.as_deref();
            }
            for occluder_id in &node.occluded_by {
                let occluder = self
                    .nodes
                    .get(occluder_id)
                    .expect("validated occluder exists");
                if occluder.frame_id != node.frame_id || occluder.z_index <= node.z_index {
                    return Err(StructureError::InvalidOcclusion(id.clone()));
                }
            }
        }
        Ok(())
    }

    fn validate_coverage(&self) -> Result<(), StructureError> {
        let primary_nodes: Vec<_> = self
            .nodes
            .values()
            .filter(|node| node.frame_id == self.primary_frame_id)
            .collect();
        let primary_unknowns: Vec<_> = self
            .unknowns
            .values()
            .filter(|unknown| unknown.frame_id == self.primary_frame_id)
            .collect();
        if primary_nodes.is_empty() && primary_unknowns.is_empty() {
            return Err(StructureError::EmptyPrimaryObservation);
        }
        let rectangles: Vec<NormalizedRect> = primary_nodes
            .iter()
            .map(|node| node.bbox)
            .chain(primary_unknowns.iter().map(|unknown| unknown.bbox))
            .collect();
        let covered = rect_union_area(&rectangles);
        if covered < 1.0 - 0.000_001 {
            return Err(StructureError::IncompleteCoverage { covered });
        }
        Ok(())
    }
}

fn rect_union_area(rectangles: &[NormalizedRect]) -> f64 {
    if rectangles.is_empty() {
        return 0.0;
    }
    let mut x_edges = Vec::with_capacity(rectangles.len() * 2);
    for rectangle in rectangles {
        x_edges.push(rectangle.x_min);
        x_edges.push(rectangle.x_max);
    }
    x_edges.sort_by(f64::total_cmp);
    x_edges.dedup_by(|left, right| (*left - *right).abs() <= f64::EPSILON);
    let mut area = 0.0;
    for pair in x_edges.windows(2) {
        let width = pair[1] - pair[0];
        if width <= f64::EPSILON {
            continue;
        }
        let midpoint = (pair[0] + pair[1]) / 2.0;
        let mut intervals: Vec<(f64, f64)> = rectangles
            .iter()
            .filter(|rectangle| midpoint >= rectangle.x_min && midpoint <= rectangle.x_max)
            .map(|rectangle| (rectangle.y_min, rectangle.y_max))
            .collect();
        intervals.sort_by(|left, right| left.0.total_cmp(&right.0));
        if intervals.is_empty() {
            continue;
        }
        let mut start = intervals[0].0;
        let mut end = intervals[0].1;
        let mut height = 0.0;
        for (next_start, next_end) in intervals.into_iter().skip(1) {
            if next_start <= end {
                end = end.max(next_end);
            } else {
                height += end - start;
                start = next_start;
                end = next_end;
            }
        }
        height += end - start;
        area += width * height;
    }
    area
}

impl UnknownReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Inaccessible => "inaccessible",
            Self::Occluded => "occluded",
            Self::NoSemanticSignal => "no_semantic_signal",
            Self::EngineLimited => "engine_limited",
        }
    }
}

impl UnknownRegion {
    pub fn reason_code(&self) -> &'static str {
        self.reason.code()
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum StructureError {
    #[error("normalized rectangle is invalid")]
    InvalidRect,
    #[error("structure metadata is invalid")]
    InvalidStructureMetadata,
    #[error("node id is empty or duplicated: {0}")]
    InvalidNodeId(String),
    #[error("unknown id is empty or duplicated: {0}")]
    InvalidUnknownId(String),
    #[error("node is invalid: {0}")]
    InvalidNode(String),
    #[error("unknown region is invalid: {0}")]
    InvalidUnknown(String),
    #[error("base tree cannot contain {provenance:?} provenance at {id}")]
    UnsupportedBaseProvenance { id: String, provenance: Provenance },
    #[error("node has invalid occlusion: {0}")]
    InvalidOcclusion(String),
    #[error("node has invalid visibility: {0}")]
    InvalidVisibility(String),
    #[error("node references missing parent: {0}")]
    MissingParent(String),
    #[error("node hierarchy contains a cycle: {0}")]
    HierarchyCycle(String),
    #[error("parent and child use different frames: {0}")]
    FrameMismatch(String),
    #[error("primary frame has no observed nodes or explicit unknown regions")]
    EmptyPrimaryObservation,
    #[error("primary frame coverage is incomplete: {covered:.6}")]
    IncompleteCoverage { covered: f64 },
    #[error("temporal summary references an unanalyzed frame: {0}")]
    InvalidTemporalFrame(FrameId),
    #[error("temporal node summary is invalid: {0}")]
    InvalidTemporalNode(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (EvidenceId, FrameId) {
        let snapshot = supernova_evidence::EvidenceSnapshot::freeze(
            FrameId::new("frame-1").unwrap(),
            vec![supernova_evidence::EvidenceFrame {
                frame_id: FrameId::new("frame-1").unwrap(),
                captured_at_ms: 1,
                width: 100,
                height: 100,
                scale: 1.0,
                display_id: "display".into(),
                source_window: None,
                frame_hash: "hash".into(),
                asset_ref: "frames/frame-1.rgba".into(),
            }],
            2,
            "privacy/v1",
        )
        .unwrap();
        let evidence_id = snapshot.evidence_id().clone();
        let frame_id = snapshot.primary_frame_id().clone();
        (evidence_id, frame_id)
    }

    fn node(frame_id: FrameId, id: &str, bbox: NormalizedRect) -> ObservedNode {
        ObservedNode {
            target_id: id.into(),
            frame_id,
            parent_id: None,
            z_index: 0,
            role: "button".into(),
            label: Some("Save".into()),
            state: Some("enabled".into()),
            bbox,
            mask_ref: format!("masks/{id}.png"),
            crop_ref: format!("crops/{id}.png"),
            visibility: Visibility::Visible,
            visible_ratio: 1.0,
            occluded_by: Vec::new(),
            provenance: Provenance::Observed,
            confidence: 0.99,
        }
    }

    #[test]
    fn validates_hierarchy_occlusion_and_lossy_legacy_projection() {
        let (evidence_id, frame_id) = ids();
        let mut structure = ObservedStructure::new(evidence_id, frame_id.clone(), "engine-1");
        structure
            .insert_node(node(
                frame_id.clone(),
                "parent",
                NormalizedRect::new(0.0, 0.0, 0.5, 0.5).unwrap(),
            ))
            .unwrap();
        let mut occluded = node(
            frame_id.clone(),
            "child",
            NormalizedRect::new(0.1, 0.1, 0.3, 0.3).unwrap(),
        );
        occluded.parent_id = Some("parent".into());
        occluded.z_index = 0;
        occluded.visibility = Visibility::PartiallyOccluded;
        occluded.visible_ratio = 0.5;
        occluded.occluded_by = vec!["parent".into()];
        structure.insert_node(occluded).unwrap();
        structure.nodes.get_mut("parent").unwrap().z_index = 2;
        structure
            .insert_unknown(UnknownRegion {
                unknown_id: "unknown:background".into(),
                frame_id: frame_id.clone(),
                bbox: NormalizedRect::full(),
                mask_ref: "mask://region/background".into(),
                reason: UnknownReason::NoSemanticSignal,
                related_target_ids: Vec::new(),
                provenance: Provenance::Unknown,
            })
            .unwrap();
        structure.validate_base_tree().unwrap();
        let tree = structure.into_structure_tree().unwrap();
        assert_eq!(tree.len(), 3);
        assert_eq!(
            tree.target("child").unwrap().parent_id.as_deref(),
            Some("parent")
        );
    }

    #[test]
    fn rejects_generated_content_empty_trees_and_invalid_rects() {
        assert!(NormalizedRect::new(f64::NAN, 0.0, 1.0, 1.0).is_err());
        assert!(NormalizedRect::new(0.5, 0.0, 0.5, 1.0).is_err());

        let (evidence_id, frame_id) = ids();
        let empty = ObservedStructure::new(evidence_id.clone(), frame_id.clone(), "engine");
        assert_eq!(
            empty.validate_base_tree(),
            Err(StructureError::EmptyPrimaryObservation)
        );

        let mut generated = ObservedStructure::new(evidence_id, frame_id.clone(), "engine");
        let mut item = node(frame_id.clone(), "generated", NormalizedRect::full());
        item.provenance = Provenance::Generated;
        generated.insert_node(item).unwrap();
        assert!(matches!(
            generated.validate_base_tree(),
            Err(StructureError::UnsupportedBaseProvenance { .. })
        ));
    }

    #[test]
    fn deserialization_rejects_unvalidated_structure_mutation() {
        let (evidence_id, frame_id) = ids();
        let mut structure = ObservedStructure::new(evidence_id, frame_id.clone(), "engine");
        structure
            .insert_node(node(
                frame_id,
                "button",
                NormalizedRect::new(0.0, 0.0, 0.5, 0.5).unwrap(),
            ))
            .unwrap();
        let mut incomplete = structure.clone();
        incomplete.unknowns.clear();
        assert!(matches!(
            incomplete.validate_base_tree(),
            Err(StructureError::IncompleteCoverage { .. })
        ));
        let mut wire = serde_json::to_value(structure).unwrap();
        wire["engine_version"] = serde_json::json!("");
        assert!(serde_json::from_value::<ObservedStructure>(wire).is_err());
    }

    #[test]
    fn rejects_observed_unknown_id_collisions_in_memory_and_on_load() {
        let (evidence_id, frame_id) = ids();
        let unknown = UnknownRegion {
            unknown_id: "button".into(),
            frame_id: frame_id.clone(),
            bbox: NormalizedRect::full(),
            mask_ref: "masks/button-unknown.png".into(),
            reason: UnknownReason::EngineLimited,
            related_target_ids: Vec::new(),
            provenance: Provenance::Unknown,
        };

        let mut structure = ObservedStructure::new(evidence_id.clone(), frame_id.clone(), "engine");
        structure.insert_unknown(unknown.clone()).unwrap();
        assert_eq!(
            structure
                .insert_node(node(frame_id.clone(), "button", NormalizedRect::full()))
                .unwrap_err(),
            StructureError::InvalidNodeId("button".into())
        );

        let mut structure = ObservedStructure::new(evidence_id, frame_id.clone(), "engine");
        structure
            .insert_node(node(frame_id, "button", NormalizedRect::full()))
            .unwrap();
        let mut wire = serde_json::to_value(structure).unwrap();
        wire["unknowns"]["button"] = serde_json::to_value(unknown).unwrap();
        assert!(serde_json::from_value::<ObservedStructure>(wire).is_err());
    }
}
