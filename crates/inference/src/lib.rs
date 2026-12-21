use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use supernova_evidence::{EvidenceId, EvidenceSnapshot, FrameId};
use supernova_model::Provenance;
use supernova_structure::{
    NormalizedRect, ObservedNode, ObservedStructure, STRUCTURE_ENGINE_VERSION, StructureError,
    UnknownReason, UnknownRegion, Visibility,
};
use thiserror::Error;

pub const MAX_ACCESSIBILITY_NODES: usize = 512;
pub const ENGINE_VERSION: &str = "accessibility-first/deterministic-v1";
pub const Z_INDEX_UNKNOWN: i64 = -1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessibilitySnapshot {
    pub evidence_id: EvidenceId,
    pub frame_id: FrameId,
    pub captured_at_ms: i64,
    pub provider_version: String,
    pub nodes: Vec<AccessibilityNode>,
    pub inaccessible_regions: Vec<InaccessibleRegion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilityTarget {
    pub window_id: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapturedAccessibilitySnapshot {
    pub target: AccessibilityTarget,
    pub captured_at_ms: i64,
    pub provider_version: String,
    pub nodes: Vec<AccessibilityNode>,
    pub inaccessible_regions: Vec<InaccessibleRegion>,
}

impl CapturedAccessibilitySnapshot {
    pub fn bind(
        self,
        evidence: &EvidenceSnapshot,
        frame_id: FrameId,
    ) -> Result<AccessibilitySnapshot, InferenceError> {
        if frame_id != *evidence.primary_frame_id() {
            return Err(InferenceError::PrimaryFrameMismatch);
        }
        let frame = evidence
            .frames()
            .iter()
            .find(|frame| frame.frame_id == frame_id)
            .ok_or_else(|| InferenceError::UnknownFrame(frame_id.clone()))?;
        if frame.width != self.target.width || frame.height != self.target.height {
            return Err(InferenceError::AccessibilityWindowChanged);
        }
        let window_matches = frame
            .source_window
            .as_ref()
            .is_some_and(|window| window.window_id == self.target.window_id);
        if !window_matches {
            return Err(InferenceError::AccessibilityWindowChanged);
        }
        if self.captured_at_ms < frame.captured_at_ms
            || self.captured_at_ms > evidence.created_at_ms()
        {
            return Err(InferenceError::SnapshotOutsideFrozenWindow);
        }
        if self.provider_version.trim().is_empty() {
            return Err(InferenceError::MissingProviderVersion);
        }
        Ok(AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id,
            captured_at_ms: self.captured_at_ms,
            provider_version: self.provider_version,
            nodes: self.nodes,
            inaccessible_regions: self.inaccessible_regions,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessibilityNode {
    pub stable_id: String,
    pub parent_id: Option<String>,
    pub role: String,
    pub label: Option<String>,
    pub state: Option<String>,
    pub pixel_bbox: PixelRect,
    pub z_index: i64,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InaccessibleRegion {
    pub region_id: String,
    pub pixel_bbox: PixelRect,
    pub reason: UnknownReason,
}

/// Platform adapter contract. Capture must happen before freeze and returns an
/// unbound snapshot. The observation coordinator binds it to frozen evidence.
pub trait AccessibilitySnapshotSource {
    fn capture(
        &self,
        target: &AccessibilityTarget,
        captured_at_ms: i64,
    ) -> Result<CapturedAccessibilitySnapshot, InferenceError>;
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MacOsAccessibilitySource;
#[cfg(target_os = "windows")]
mod windows_platform;
#[cfg(target_os = "windows")]
pub use windows_platform::WindowsAccessibilitySource;

pub struct ObservedStructureEngine;

#[derive(Clone)]
pub struct ObservedFrame {
    pub frame_id: FrameId,
    pub width: u32,
    pub height: u32,
    pixels: Arc<[u8]>,
}

impl ObservedFrame {
    pub fn from_rgba(
        frame_id: FrameId,
        width: u32,
        height: u32,
        pixels: impl Into<Vec<u8>>,
    ) -> Result<Self, InferenceError> {
        let pixels = pixels.into();
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(InferenceError::InvalidPixelBuffer)?;
        if width == 0 || height == 0 || pixels.len() != expected {
            return Err(InferenceError::InvalidPixelBuffer);
        }
        Ok(Self {
            frame_id,
            width,
            height,
            pixels: pixels.into(),
        })
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

pub struct StructureArtifacts {
    pub structure: ObservedStructure,
    pub assets: BTreeMap<String, Vec<u8>>,
}

impl ObservedStructureEngine {
    pub fn build(
        &self,
        evidence: &EvidenceSnapshot,
        snapshot: &AccessibilitySnapshot,
    ) -> Result<ObservedStructure, InferenceError> {
        self.build_internal(evidence, snapshot, None)
    }

    fn build_internal(
        &self,
        evidence: &EvidenceSnapshot,
        snapshot: &AccessibilitySnapshot,
        pixels: Option<&ObservedFrame>,
    ) -> Result<ObservedStructure, InferenceError> {
        validate_snapshot_binding(evidence, snapshot)?;
        let frame = evidence
            .frames()
            .iter()
            .find(|frame| frame.frame_id == snapshot.frame_id)
            .ok_or_else(|| InferenceError::UnknownFrame(snapshot.frame_id.clone()))?;
        if frame.width == 0 || frame.height == 0 {
            return Err(InferenceError::InvalidFrameDimensions);
        }
        if snapshot.nodes.len() > MAX_ACCESSIBILITY_NODES {
            return Err(InferenceError::NodeBudgetExceeded {
                limit: MAX_ACCESSIBILITY_NODES,
            });
        }

        let mut structure = ObservedStructure::new(
            evidence.evidence_id().clone(),
            evidence.primary_frame_id().clone(),
            format!("{ENGINE_VERSION}/{STRUCTURE_ENGINE_VERSION}"),
        );
        structure.analyzed_frame_ids = vec![snapshot.frame_id.clone()];

        let mut candidates = Vec::new();
        for raw in &snapshot.nodes {
            match normalize_node(raw, frame.width as f64, frame.height as f64) {
                Some(bbox) => candidates.push((raw, bbox)),
                None => {
                    return Err(InferenceError::InvalidAccessibilityNode(
                        raw.stable_id.clone(),
                    ));
                }
            }
        }
        candidates.sort_by(|(left, _), (right, _)| {
            left.z_index
                .cmp(&right.z_index)
                .then_with(|| left.stable_id.cmp(&right.stable_id))
        });
        let parent_by_id: BTreeMap<&str, &str> = candidates
            .iter()
            .filter_map(|(node, _)| {
                node.parent_id
                    .as_deref()
                    .map(|parent| (node.stable_id.as_str(), parent))
            })
            .collect();

        for (index, (raw, bbox)) in candidates.iter().enumerate() {
            let mut occluded_by = Vec::new();
            let mut overlaps = Vec::new();
            for (higher, other_bbox) in candidates.iter().skip(index + 1) {
                if higher.z_index <= raw.z_index
                    || raw.z_index < 0
                    || higher.z_index < 0
                    || !bbox.intersects(*other_bbox)
                    || ancestry_related(&raw.stable_id, &higher.stable_id, &parent_by_id)
                {
                    continue;
                }
                if let Some(overlap) = bbox.intersection(*other_bbox) {
                    occluded_by.push(higher.stable_id.clone());
                    overlaps.push(overlap);
                }
            }
            let occluded_area = rect_union_area(&overlaps);
            let occlusion_ratio = (occluded_area / bbox.area()).clamp(0.0, 1.0);
            let ambiguous_z_overlap =
                candidates
                    .iter()
                    .enumerate()
                    .any(|(other_index, (other, other_bbox))| {
                        other_index != index
                            && bbox.intersects(*other_bbox)
                            && (raw.z_index < 0 || other.z_index < 0)
                            && !ancestry_related(&raw.stable_id, &other.stable_id, &parent_by_id)
                    });
            let visible_ratio = if raw.visible && !ambiguous_z_overlap {
                1.0 - occlusion_ratio
            } else {
                0.0
            };
            let visibility = if !raw.visible || ambiguous_z_overlap {
                Visibility::Unknown
            } else if visible_ratio <= 0.01 {
                Visibility::FullyOccluded
            } else if visible_ratio < 0.99 {
                Visibility::PartiallyOccluded
            } else {
                Visibility::Visible
            };

            let target_id = format!("ax:{}", raw.stable_id);
            let parent_id = raw
                .parent_id
                .as_ref()
                .filter(|parent| {
                    candidates
                        .iter()
                        .any(|(candidate, _)| &candidate.stable_id == *parent)
                })
                .map(|parent| format!("ax:{parent}"));
            structure
                .insert_node(ObservedNode {
                    target_id: target_id.clone(),
                    frame_id: snapshot.frame_id.clone(),
                    parent_id,
                    z_index: raw.z_index,
                    role: non_empty(&raw.role, "unknown_accessibility_node"),
                    label: raw.label.clone().filter(|value| !value.trim().is_empty()),
                    state: raw.state.clone().filter(|value| !value.trim().is_empty()),
                    bbox: *bbox,
                    mask_ref: format!("mask://rect/{target_id}"),
                    crop_ref: format!("crop://frame/{}/{}", snapshot.frame_id, target_id),
                    visibility,
                    visible_ratio,
                    occluded_by: occluded_by
                        .into_iter()
                        .map(|id| format!("ax:{id}"))
                        .collect(),
                    provenance: Provenance::Observed,
                    confidence: 1.0,
                })
                .map_err(InferenceError::Structure)?;
        }

        let mut fallback_bboxes = Vec::new();
        if let Some(pixels) = pixels {
            let mut blocked: Vec<_> = candidates
                .iter()
                .filter(|(raw, _)| !is_container_role(&raw.role))
                .map(|(_, bbox)| *bbox)
                .collect();
            for region in &snapshot.inaccessible_regions {
                if let Ok(bbox) = NormalizedRect::new(
                    region.pixel_bbox.x,
                    region.pixel_bbox.y,
                    region.pixel_bbox.x + region.pixel_bbox.width,
                    region.pixel_bbox.y + region.pixel_bbox.height,
                ) {
                    blocked.push(bbox);
                }
            }
            for region in pixel_fallback::detect_regions(pixels, &blocked) {
                fallback_bboxes.push(region.bbox);
                structure
                    .insert_node(ObservedNode {
                        target_id: region.region_id.clone(),
                        frame_id: snapshot.frame_id.clone(),
                        parent_id: None,
                        z_index: Z_INDEX_UNKNOWN,
                        role: "visual_region".into(),
                        label: None,
                        state: None,
                        bbox: region.bbox,
                        mask_ref: format!("mask://contrast/{}", region.region_id),
                        crop_ref: format!(
                            "crop://frame/{}/{}",
                            snapshot.frame_id, region.region_id
                        ),
                        visibility: Visibility::Visible,
                        visible_ratio: 1.0,
                        occluded_by: Vec::new(),
                        provenance: Provenance::Observed,
                        confidence: region.confidence,
                    })
                    .map_err(InferenceError::Structure)?;
            }
        }
        add_unknown_residue(
            &candidates,
            &snapshot.inaccessible_regions,
            &fallback_bboxes,
            &mut structure,
        )?;
        structure
            .validate_base_tree()
            .map_err(InferenceError::Structure)?;
        Ok(structure)
    }

    /// Enriches a primary-frame structure with short temporal evidence without
    /// replacing primary visibility, state, or geometry.
    pub fn build_temporal(
        &self,
        evidence: &EvidenceSnapshot,
        primary: &AccessibilitySnapshot,
        additional: &[AccessibilitySnapshot],
    ) -> Result<ObservedStructure, InferenceError> {
        let mut structure = self.build(evidence, primary)?;
        structure
            .temporal
            .evaluated_frame_ids
            .push(primary.frame_id.clone());
        let mut primary_ids = BTreeSet::new();
        for (target_id, node) in &structure.nodes {
            let stable_id = target_id
                .strip_prefix("ax:")
                .ok_or_else(|| InferenceError::InvalidTemporalIdentity(target_id.clone()))?;
            primary_ids.insert(stable_id.to_owned());
            structure.temporal.nodes.insert(
                target_id.clone(),
                supernova_structure::TemporalNodeSummary {
                    observations: vec![supernova_structure::TemporalNodeObservation {
                        frame_id: node.frame_id.clone(),
                        state: node.state.clone(),
                        visibility: node.visibility,
                        visible_ratio: node.visible_ratio,
                    }],
                    identity_min_iou: 1.0,
                },
            );
        }

        for snapshot in additional {
            if snapshot.evidence_id != *evidence.evidence_id() {
                return Err(InferenceError::EvidenceMismatch);
            }
            if snapshot.captured_at_ms > evidence.created_at_ms() {
                return Err(InferenceError::SnapshotAfterFreeze);
            }
            if structure
                .temporal
                .evaluated_frame_ids
                .contains(&snapshot.frame_id)
            {
                continue;
            }
            let frame = evidence
                .frames()
                .iter()
                .find(|frame| frame.frame_id == snapshot.frame_id)
                .ok_or_else(|| InferenceError::UnknownFrame(snapshot.frame_id.clone()))?;
            if snapshot.captured_at_ms < frame.captured_at_ms {
                return Err(InferenceError::SnapshotOutsideFrozenWindow);
            }
            let observed = visibility_for_frame(&snapshot.nodes, frame.width, frame.height);
            for (target_id, node) in &mut structure.nodes {
                let stable_id = target_id
                    .strip_prefix("ax:")
                    .ok_or_else(|| InferenceError::InvalidTemporalIdentity(target_id.clone()))?;
                let Some(observation) = observed.get(stable_id) else {
                    continue;
                };
                let iou = bbox_iou(node.bbox, observation.bbox);
                if let Some(summary) = structure.temporal.nodes.get_mut(target_id) {
                    summary.identity_min_iou = summary.identity_min_iou.min(iou);
                    summary
                        .observations
                        .push(supernova_structure::TemporalNodeObservation {
                            frame_id: snapshot.frame_id.clone(),
                            state: observation.state.clone(),
                            visibility: observation.visibility,
                            visible_ratio: observation.visible_ratio,
                        });
                }
            }
            for stable_id in observed.keys() {
                if !primary_ids.contains(stable_id) {
                    structure
                        .temporal
                        .appeared_outside_primary
                        .insert(stable_id.clone());
                }
            }
            structure.analyzed_frame_ids.push(snapshot.frame_id.clone());
            structure
                .temporal
                .evaluated_frame_ids
                .push(snapshot.frame_id.clone());
        }
        structure
            .validate_base_tree()
            .map_err(InferenceError::Structure)?;
        Ok(structure)
    }

    pub fn build_with_assets(
        &self,
        evidence: &EvidenceSnapshot,
        snapshot: &AccessibilitySnapshot,
        pixels: &ObservedFrame,
    ) -> Result<StructureArtifacts, InferenceError> {
        validate_primary_pixels(evidence, pixels)?;
        let mut structure = self.build_internal(evidence, snapshot, Some(pixels))?;
        let assets = assets::attach_rect_assets(&mut structure, pixels)?;
        structure
            .validate_base_tree()
            .map_err(InferenceError::Structure)?;
        Ok(StructureArtifacts { structure, assets })
    }
}

fn validate_primary_pixels(
    evidence: &EvidenceSnapshot,
    pixels: &ObservedFrame,
) -> Result<(), InferenceError> {
    let frame = evidence
        .frames()
        .iter()
        .find(|frame| frame.frame_id == pixels.frame_id)
        .ok_or(InferenceError::PixelFrameMismatch)?;
    if frame.width != pixels.width
        || frame.height != pixels.height
        || frame_hash(pixels.width, pixels.height, pixels.pixels()) != frame.frame_hash
    {
        return Err(InferenceError::PixelFrameMismatch);
    }
    Ok(())
}

fn frame_hash(width: u32, height: u32, pixels: &[u8]) -> String {
    let mut hash = sha2::Sha256::new();
    use sha2::Digest;
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(pixels);
    hex::encode(hash.finalize())
}

fn validate_snapshot_binding(
    evidence: &EvidenceSnapshot,
    snapshot: &AccessibilitySnapshot,
) -> Result<(), InferenceError> {
    if snapshot.evidence_id != *evidence.evidence_id() {
        return Err(InferenceError::EvidenceMismatch);
    }
    if snapshot.frame_id != *evidence.primary_frame_id() {
        return Err(InferenceError::PrimaryFrameMismatch);
    }
    if snapshot.captured_at_ms > evidence.created_at_ms() {
        return Err(InferenceError::SnapshotAfterFreeze);
    }
    let frame = evidence
        .frames()
        .iter()
        .find(|frame| frame.frame_id == snapshot.frame_id)
        .ok_or_else(|| InferenceError::UnknownFrame(snapshot.frame_id.clone()))?;
    if snapshot.captured_at_ms < frame.captured_at_ms {
        return Err(InferenceError::SnapshotOutsideFrozenWindow);
    }
    if snapshot.provider_version.trim().is_empty() {
        return Err(InferenceError::MissingProviderVersion);
    }
    Ok(())
}

fn normalize_node(raw: &AccessibilityNode, width: f64, height: f64) -> Option<NormalizedRect> {
    if raw.stable_id.trim().is_empty()
        || !raw.pixel_bbox.x.is_finite()
        || !raw.pixel_bbox.y.is_finite()
        || !raw.pixel_bbox.width.is_finite()
        || !raw.pixel_bbox.height.is_finite()
        || raw.pixel_bbox.width <= 0.0
        || raw.pixel_bbox.height <= 0.0
    {
        return None;
    }
    let x_min = (raw.pixel_bbox.x / width).clamp(0.0, 1.0);
    let y_min = (raw.pixel_bbox.y / height).clamp(0.0, 1.0);
    let x_max = ((raw.pixel_bbox.x + raw.pixel_bbox.width) / width).clamp(0.0, 1.0);
    let y_max = ((raw.pixel_bbox.y + raw.pixel_bbox.height) / height).clamp(0.0, 1.0);
    NormalizedRect::new(x_min, y_min, x_max, y_max).ok()
}

fn add_unknown_residue(
    candidates: &[(&AccessibilityNode, NormalizedRect)],
    explicit: &[InaccessibleRegion],
    fallback: &[NormalizedRect],
    structure: &mut ObservedStructure,
) -> Result<(), InferenceError> {
    let mut covered = Vec::new();
    for (raw, bbox) in candidates {
        if !is_container_role(&raw.role) {
            covered.push(*bbox);
        }
    }
    covered.extend_from_slice(fallback);
    for region in explicit {
        if region.region_id.trim().is_empty() {
            return Err(InferenceError::InvalidUnknownIdentity);
        }
        if let Some(bbox) = normalize_node(
            &AccessibilityNode {
                stable_id: region.region_id.clone(),
                parent_id: None,
                role: String::new(),
                label: None,
                state: None,
                pixel_bbox: region.pixel_bbox,
                z_index: 0,
                visible: true,
            },
            1.0,
            1.0,
        ) {
            let unknown_id = format!("unknown:explicit:{}", region.region_id);
            structure
                .insert_unknown(UnknownRegion {
                    unknown_id: unknown_id.clone(),
                    frame_id: structure.primary_frame_id.clone(),
                    bbox,
                    mask_ref: format!("mask://rect/{unknown_id}"),
                    reason: region.reason,
                    related_target_ids: Vec::new(),
                    provenance: Provenance::Unknown,
                })
                .map_err(InferenceError::Structure)?;
            covered.push(bbox);
        } else {
            return Err(InferenceError::InvalidUnknownRegion);
        }
    }
    const EDGE_SCALE: f64 = 1_000_000.0;
    let mut x_edges: BTreeSet<u64> = [0, 1_000_000].into_iter().collect();
    let mut y_edges: BTreeSet<u64> = [0, 1_000_000].into_iter().collect();
    for bbox in &covered {
        x_edges.insert((bbox.x_min * EDGE_SCALE).round() as u64);
        x_edges.insert((bbox.x_max * EDGE_SCALE).round() as u64);
        y_edges.insert((bbox.y_min * EDGE_SCALE).round() as u64);
        y_edges.insert((bbox.y_max * EDGE_SCALE).round() as u64);
    }
    let x_edges: Vec<_> = x_edges
        .into_iter()
        .map(|edge| edge as f64 / EDGE_SCALE)
        .collect();
    let y_edges: Vec<_> = y_edges
        .into_iter()
        .map(|edge| edge as f64 / EDGE_SCALE)
        .collect();
    for y_pair in y_edges.windows(2) {
        let y_min = y_pair[0];
        let y_max = y_pair[1];
        let y_midpoint = (y_min + y_max) / 2.0;
        for x_pair in x_edges.windows(2) {
            let x_min = x_pair[0];
            let x_max = x_pair[1];
            let x_midpoint = (x_min + x_max) / 2.0;
            let is_covered = covered.iter().any(|bbox| {
                x_midpoint >= bbox.x_min
                    && x_midpoint <= bbox.x_max
                    && y_midpoint >= bbox.y_min
                    && y_midpoint <= bbox.y_max
            });
            if is_covered {
                continue;
            }
            let id = format!("unknown:residue:{}", structure.unknowns.len());
            structure
                .insert_unknown(UnknownRegion {
                    unknown_id: id.clone(),
                    frame_id: structure.primary_frame_id.clone(),
                    bbox: NormalizedRect::new(x_min, y_min, x_max, y_max)
                        .map_err(|_| InferenceError::InvalidUnknownRegion)?,
                    mask_ref: format!("mask://rect/{id}"),
                    reason: UnknownReason::NoSemanticSignal,
                    related_target_ids: Vec::new(),
                    provenance: Provenance::Unknown,
                })
                .map_err(InferenceError::Structure)?;
        }
    }
    Ok(())
}

fn non_empty(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.into()
    } else {
        trimmed.into()
    }
}

fn is_container_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "window" | "pane" | "group" | "document" | "application" | "scroll_area"
    )
}

struct TemporalVisibility {
    bbox: NormalizedRect,
    state: Option<String>,
    visibility: Visibility,
    visible_ratio: f64,
}

fn visibility_for_frame(
    nodes: &[AccessibilityNode],
    width: u32,
    height: u32,
) -> BTreeMap<String, TemporalVisibility> {
    let mut candidates = Vec::new();
    for raw in nodes {
        if let Some(bbox) = normalize_node(raw, width as f64, height as f64) {
            candidates.push((raw, bbox));
        }
    }
    candidates.sort_by(|(left, _), (right, _)| {
        left.z_index
            .cmp(&right.z_index)
            .then_with(|| left.stable_id.cmp(&right.stable_id))
    });
    let parent_by_id: BTreeMap<&str, &str> = candidates
        .iter()
        .filter_map(|(node, _)| {
            node.parent_id
                .as_deref()
                .map(|parent| (node.stable_id.as_str(), parent))
        })
        .collect();
    let mut result = BTreeMap::new();
    for (index, (raw, bbox)) in candidates.iter().enumerate() {
        let mut overlaps = Vec::new();
        for (higher, other_bbox) in candidates.iter().skip(index + 1) {
            if higher.z_index <= raw.z_index
                || raw.z_index < 0
                || higher.z_index < 0
                || !bbox.intersects(*other_bbox)
                || ancestry_related(&raw.stable_id, &higher.stable_id, &parent_by_id)
            {
                continue;
            }
            if let Some(overlap) = bbox.intersection(*other_bbox) {
                overlaps.push(overlap);
            }
        }
        let occluded_area = rect_union_area(&overlaps);
        let ambiguous_z_overlap =
            candidates
                .iter()
                .enumerate()
                .any(|(other_index, (other, other_bbox))| {
                    other_index != index
                        && bbox.intersects(*other_bbox)
                        && (raw.z_index < 0 || other.z_index < 0)
                        && !ancestry_related(&raw.stable_id, &other.stable_id, &parent_by_id)
                });
        let visible_ratio = if raw.visible && !ambiguous_z_overlap {
            (1.0 - occluded_area / bbox.area()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let visibility = if !raw.visible || ambiguous_z_overlap {
            Visibility::Unknown
        } else if visible_ratio <= 0.01 {
            Visibility::FullyOccluded
        } else if visible_ratio < 0.99 {
            Visibility::PartiallyOccluded
        } else {
            Visibility::Visible
        };
        result.insert(
            raw.stable_id.clone(),
            TemporalVisibility {
                bbox: *bbox,
                state: raw.state.clone(),
                visibility,
                visible_ratio,
            },
        );
    }
    result
}

fn bbox_iou(left: NormalizedRect, right: NormalizedRect) -> f64 {
    let Some(intersection) = left.intersection(right) else {
        return 0.0;
    };
    let union = left.area() + right.area() - intersection.area();
    if union <= 0.0 {
        0.0
    } else {
        (intersection.area() / union).clamp(0.0, 1.0)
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
        let mut covered_height = 0.0;
        for (next_start, next_end) in intervals.into_iter().skip(1) {
            if next_start <= end {
                end = end.max(next_end);
            } else {
                covered_height += end - start;
                start = next_start;
                end = next_end;
            }
        }
        covered_height += end - start;
        area += width * covered_height;
    }
    area
}

fn ancestry_related(left: &str, right: &str, parents: &BTreeMap<&str, &str>) -> bool {
    is_ancestor(left, right, parents) || is_ancestor(right, left, parents)
}

fn is_ancestor(ancestor: &str, descendant: &str, parents: &BTreeMap<&str, &str>) -> bool {
    let mut seen = BTreeSet::new();
    let mut cursor = parents.get(descendant).copied();
    while let Some(parent) = cursor {
        if parent == ancestor {
            return true;
        }
        if !seen.insert(parent) {
            return false;
        }
        cursor = parents.get(parent).copied();
    }
    false
}

#[derive(Debug, Error)]
pub enum InferenceError {
    #[error("accessibility snapshot belongs to different evidence")]
    EvidenceMismatch,
    #[error("accessibility snapshot must bind to the primary frozen frame")]
    PrimaryFrameMismatch,
    #[error("accessibility snapshot was captured after evidence freeze")]
    SnapshotAfterFreeze,
    #[error("accessibility snapshot timestamp is outside the frozen frame and freeze window")]
    SnapshotOutsideFrozenWindow,
    #[error("accessibility provider version is empty")]
    MissingProviderVersion,
    #[error("unknown frozen frame: {0}")]
    UnknownFrame(FrameId),
    #[error("frozen frame dimensions are invalid")]
    InvalidFrameDimensions,
    #[error("accessibility node budget exceeded: {limit}")]
    NodeBudgetExceeded { limit: usize },
    #[error("accessibility tree depth exceeded: {limit}")]
    AccessibilityDepthExceeded { limit: usize },
    #[error("accessibility node has invalid identity or geometry: {0}")]
    InvalidAccessibilityNode(String),
    #[error("unknown region could not be normalized")]
    InvalidUnknownRegion,
    #[error("unknown region identity must not be empty")]
    InvalidUnknownIdentity,
    #[error("pixel frame does not match the primary frozen frame")]
    PixelFrameMismatch,
    #[error("RGBA pixel buffer is invalid")]
    InvalidPixelBuffer,
    #[error("mask/crop asset could not be encoded")]
    AssetEncoding,
    #[error("frozen frame has no parseable native window id")]
    MissingNativeWindowId,
    #[error("native window is no longer available")]
    MissingNativeWindow,
    #[error("native window geometry changed after evidence freeze")]
    AccessibilityWindowChanged,
    #[error("accessibility permission is not granted")]
    AccessibilityPermissionDenied,
    #[error("accessibility data is unavailable: {0}")]
    AccessibilityUnavailable(&'static str),
    #[error("temporal identity is not an accessibility node: {0}")]
    InvalidTemporalIdentity(String),
    #[error(transparent)]
    Structure(#[from] StructureError),
}

mod assets;
pub mod evaluation;
mod pixel_fallback;

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot};

    fn evidence() -> EvidenceSnapshot {
        let pixels = vec![0u8; 1000 * 500 * 4];
        EvidenceSnapshot::freeze(
            FrameId::new("frame-1").unwrap(),
            vec![EvidenceFrame {
                frame_id: FrameId::new("frame-1").unwrap(),
                captured_at_ms: 10,
                width: 1000,
                height: 500,
                scale: 1.0,
                display_id: "display-1".into(),
                source_window: None,
                frame_hash: frame_hash(1000, 500, &pixels),
                asset_ref: "frames/frame-1.rgba".into(),
            }],
            20,
            "privacy/v1",
        )
        .unwrap()
    }

    fn snapshot(
        evidence: &EvidenceSnapshot,
        nodes: Vec<AccessibilityNode>,
    ) -> AccessibilitySnapshot {
        AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id: evidence.primary_frame_id().clone(),
            captured_at_ms: 10,
            provider_version: "fixture-ax/v1".into(),
            nodes,
            inaccessible_regions: Vec::new(),
        }
    }

    fn node(id: &str, x: f64, y: f64, w: f64, h: f64, z: i64) -> AccessibilityNode {
        AccessibilityNode {
            stable_id: id.into(),
            parent_id: None,
            role: "button".into(),
            label: Some("Save".into()),
            state: Some("enabled".into()),
            pixel_bbox: PixelRect {
                x,
                y,
                width: w,
                height: h,
            },
            z_index: z,
            visible: true,
        }
    }

    #[test]
    fn empty_accessibility_is_explicit_unknown_not_success_empty_tree() {
        let evidence = evidence();
        let structure = ObservedStructureEngine
            .build(&evidence, &snapshot(&evidence, Vec::new()))
            .unwrap();
        assert!(structure.nodes.is_empty());
        assert_eq!(structure.unknowns.len(), 1);
        assert_eq!(
            structure.unknowns.values().next().unwrap().reason,
            UnknownReason::NoSemanticSignal
        );
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn explicitly_inaccessible_region_becomes_unknown_before_residue_fill() {
        let evidence = evidence();
        let mut input = snapshot(&evidence, Vec::new());
        input.inaccessible_regions.push(InaccessibleRegion {
            region_id: "canvas".into(),
            pixel_bbox: PixelRect {
                x: 0.1,
                y: 0.1,
                width: 0.2,
                height: 0.2,
            },
            reason: UnknownReason::Inaccessible,
        });
        let structure = ObservedStructureEngine.build(&evidence, &input).unwrap();
        let region = structure.unknowns.get("unknown:explicit:canvas").unwrap();
        assert_eq!(region.reason, UnknownReason::Inaccessible);
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn overlap_produces_visibility_and_occluder_evidence() {
        let evidence = evidence();
        let structure = ObservedStructureEngine
            .build(
                &evidence,
                &snapshot(
                    &evidence,
                    vec![
                        node("under", 0.0, 0.0, 500.0, 300.0, 0),
                        node("over", 250.0, 0.0, 500.0, 300.0, 5),
                    ],
                ),
            )
            .unwrap();
        let under = structure.nodes.get("ax:under").unwrap();
        assert_eq!(under.visibility, Visibility::PartiallyOccluded);
        assert_eq!(under.occluded_by, vec!["ax:over"]);
        assert_eq!(under.provenance, Provenance::Observed);
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn parent_container_is_not_occluded_by_its_own_child() {
        let evidence = evidence();
        let mut parent = node("panel", 0.0, 0.0, 500.0, 400.0, 0);
        parent.parent_id = None;
        let mut child = node("button", 10.0, 10.0, 100.0, 40.0, 5);
        child.parent_id = Some("panel".into());
        let structure = ObservedStructureEngine
            .build(&evidence, &snapshot(&evidence, vec![parent, child]))
            .unwrap();
        assert_eq!(
            structure.nodes.get("ax:panel").unwrap().visibility,
            Visibility::Visible
        );
        assert!(
            structure
                .nodes
                .get("ax:panel")
                .unwrap()
                .occluded_by
                .is_empty()
        );
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn window_container_does_not_hide_unknown_interior() {
        let evidence = evidence();
        let mut window = node("window", 0.0, 0.0, 1000.0, 500.0, 0);
        window.role = "window".into();
        let structure = ObservedStructureEngine
            .build(&evidence, &snapshot(&evidence, vec![window]))
            .unwrap();
        assert!(!structure.unknowns.is_empty());
        assert!(structure.unknowns.values().any(|unknown| {
            unknown
                .bbox
                .intersects(structure.nodes.get("ax:window").unwrap().bbox)
        }));
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn overlapping_occluders_use_union_area_not_double_counting() {
        let evidence = evidence();
        let structure = ObservedStructureEngine
            .build(
                &evidence,
                &snapshot(
                    &evidence,
                    vec![
                        node("under", 0.0, 0.0, 100.0, 100.0, 0),
                        node("over-1", 0.0, 0.0, 60.0, 60.0, 1),
                        node("over-2", 0.0, 0.0, 60.0, 60.0, 2),
                        node("over-3", 0.0, 0.0, 60.0, 60.0, 3),
                    ],
                ),
            )
            .unwrap();
        let under = structure.nodes.get("ax:under").unwrap();
        assert_eq!(under.visibility, Visibility::PartiallyOccluded);
        assert!((under.visible_ratio - 0.64).abs() < 0.0001);
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn missing_z_order_marks_overlaps_unknown_instead_of_visible() {
        let evidence = evidence();
        let mut first = node("first", 0.0, 0.0, 50.0, 30.0, -1);
        first.z_index = Z_INDEX_UNKNOWN;
        let second = node("second", 25.0, 0.0, 50.0, 30.0, 5);
        let structure = ObservedStructureEngine
            .build(&evidence, &snapshot(&evidence, vec![first, second]))
            .unwrap();
        assert_eq!(
            structure.nodes.get("ax:first").unwrap().visibility,
            Visibility::Unknown
        );
        assert_eq!(
            structure.nodes.get("ax:second").unwrap().visibility,
            Visibility::Unknown
        );
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn invisible_accessibility_node_is_unknown_not_fake_observed_visibility() {
        let evidence = evidence();
        let mut invisible = node("hidden", 0.0, 0.0, 100.0, 100.0, 0);
        invisible.visible = false;
        let structure = ObservedStructureEngine
            .build(&evidence, &snapshot(&evidence, vec![invisible]))
            .unwrap();
        let node = structure.nodes.get("ax:hidden").unwrap();
        assert_eq!(node.visibility, Visibility::Unknown);
        assert_eq!(node.visible_ratio, 0.0);
        structure.validate_base_tree().unwrap();
    }

    #[test]
    fn rejects_cross_evidence_and_post_freeze_snapshots() {
        let evidence = evidence();
        let mut wrong = snapshot(&evidence, Vec::new());
        wrong.captured_at_ms = 9;
        assert!(matches!(
            ObservedStructureEngine.build(&evidence, &wrong),
            Err(InferenceError::SnapshotOutsideFrozenWindow)
        ));
        wrong.captured_at_ms = 21;
        assert!(matches!(
            ObservedStructureEngine.build(&evidence, &wrong),
            Err(InferenceError::SnapshotAfterFreeze)
        ));
        wrong.captured_at_ms = 10;
        wrong.frame_id = FrameId::new("other").unwrap();
        assert!(matches!(
            ObservedStructureEngine.build(&evidence, &wrong),
            Err(InferenceError::PrimaryFrameMismatch)
        ));
    }

    #[test]
    fn rejects_invalid_accessibility_nodes_instead_of_silently_dropping_them() {
        let evidence = evidence();
        let mut invalid = node("broken", 10.0, 10.0, 0.0, 20.0, 1);
        invalid.role = "button".into();
        let result = ObservedStructureEngine.build(&evidence, &snapshot(&evidence, vec![invalid]));
        assert!(matches!(
            result,
            Err(InferenceError::InvalidAccessibilityNode(id)) if id == "broken"
        ));
    }

    #[test]
    fn raw_accessibility_requires_a_source_window_to_bind_to_evidence() {
        let evidence = evidence();
        let raw = CapturedAccessibilitySnapshot {
            target: AccessibilityTarget {
                window_id: "window-1".into(),
                width: 1000,
                height: 500,
            },
            captured_at_ms: 10,
            provider_version: "fixture/v1".into(),
            nodes: Vec::new(),
            inaccessible_regions: Vec::new(),
        };
        assert!(matches!(
            raw.bind(&evidence, evidence.primary_frame_id().clone()),
            Err(InferenceError::AccessibilityWindowChanged)
        ));
    }

    #[test]
    fn deterministic_input_gives_identical_output_and_lossy_legacy_projection() {
        let evidence = evidence();
        let input = snapshot(
            &evidence,
            vec![
                node("a", 0.0, 0.0, 300.0, 200.0, 1),
                node("b", 400.0, 100.0, 200.0, 100.0, 2),
            ],
        );
        let first = ObservedStructureEngine.build(&evidence, &input).unwrap();
        let second = ObservedStructureEngine.build(&evidence, &input).unwrap();
        assert_eq!(first, second);
        assert!(first.unknowns.len() >= 2);
        let expected_legacy_nodes = first.nodes.len() + first.unknowns.len();
        let legacy = first.into_structure_tree().unwrap();
        assert_eq!(legacy.len(), expected_legacy_nodes);
    }

    #[test]
    fn generates_bound_crop_and_mask_png_assets() {
        let evidence = evidence();
        let input = snapshot(&evidence, vec![node("save", 100.0, 50.0, 200.0, 100.0, 1)]);
        let pixels = ObservedFrame::from_rgba(
            evidence.primary_frame_id().clone(),
            1000,
            500,
            vec![0u8; 1000 * 500 * 4],
        )
        .unwrap();
        let artifacts = ObservedStructureEngine
            .build_with_assets(&evidence, &input, &pixels)
            .unwrap();
        let save = artifacts.structure.nodes.get("ax:save").unwrap();
        assert!(save.crop_ref.starts_with("assets/crops/"));
        assert!(save.mask_ref.starts_with("assets/masks/"));
        assert!(artifacts.assets[&save.crop_ref].starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(artifacts.assets[&save.mask_ref].starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            artifacts
                .structure
                .unknowns
                .values()
                .all(|unknown| artifacts.assets.contains_key(&unknown.mask_ref))
        );
    }

    #[test]
    fn pixel_fallback_adds_uncovered_visual_region_without_overlapping_unknowns() {
        let width = 1000;
        let height = 500;
        let mut pixels = vec![0u8; width * height * 4];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        for y in 200..232 {
            for x in 200..232 {
                let offset = (y * width + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&[240, 240, 240, 255]);
            }
        }
        let frame_id = FrameId::new("frame-pixel-fallback").unwrap();
        let evidence = EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id: frame_id.clone(),
                captured_at_ms: 1,
                width: width as u32,
                height: height as u32,
                scale: 1.0,
                display_id: "display".into(),
                source_window: None,
                frame_hash: frame_hash(width as u32, height as u32, &pixels),
                asset_ref: "frames/fallback.rgba".into(),
            }],
            2,
            "privacy/v1",
        )
        .unwrap();
        let snapshot = AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id: frame_id.clone(),
            captured_at_ms: 1,
            provider_version: "empty-ax/v1".into(),
            nodes: Vec::new(),
            inaccessible_regions: Vec::new(),
        };
        let observed_pixels =
            ObservedFrame::from_rgba(frame_id, width as u32, height as u32, pixels).unwrap();
        let artifacts = ObservedStructureEngine
            .build_with_assets(&evidence, &snapshot, &observed_pixels)
            .unwrap();
        let fallback = artifacts
            .structure
            .nodes
            .values()
            .find(|node| node.role == "visual_region")
            .expect("uncovered bright block should become an observed visual region");
        assert_eq!(fallback.provenance, Provenance::Observed);
        assert!(fallback.bbox.x_min <= 0.20 && fallback.bbox.x_max >= 0.23);
        assert!(
            artifacts
                .structure
                .unknowns
                .values()
                .all(|unknown| !unknown.bbox.intersects(fallback.bbox))
        );
        assert!(artifacts.assets.contains_key(&fallback.crop_ref));
        assert!(artifacts.assets.contains_key(&fallback.mask_ref));
    }

    #[test]
    fn temporal_enhancement_records_state_identity_and_appearance_without_overwriting_primary() {
        let frame_one = FrameId::new("frame-1").unwrap();
        let frame_two = FrameId::new("frame-2").unwrap();
        let evidence = EvidenceSnapshot::freeze(
            frame_two.clone(),
            vec![
                EvidenceFrame {
                    frame_id: frame_one.clone(),
                    captured_at_ms: 10,
                    width: 100,
                    height: 100,
                    scale: 1.0,
                    display_id: "display".into(),
                    source_window: None,
                    frame_hash: "hash-1".into(),
                    asset_ref: "frames/frame-1.rgba".into(),
                },
                EvidenceFrame {
                    frame_id: frame_two.clone(),
                    captured_at_ms: 20,
                    width: 100,
                    height: 100,
                    scale: 1.0,
                    display_id: "display".into(),
                    source_window: None,
                    frame_hash: "hash-2".into(),
                    asset_ref: "frames/frame-2.rgba".into(),
                },
            ],
            30,
            "privacy/v1",
        )
        .unwrap();
        let primary = AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id: frame_two,
            captured_at_ms: 20,
            provider_version: "fixture/v1".into(),
            nodes: vec![node("save", 10.0, 10.0, 40.0, 20.0, 1)],
            inaccessible_regions: Vec::new(),
        };
        let mut earlier = node("save", 9.0, 10.0, 40.0, 20.0, 1);
        earlier.state = Some("disabled".into());
        let earlier = AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id: frame_one,
            captured_at_ms: 10,
            provider_version: "fixture/v1".into(),
            nodes: vec![earlier, node("appeared", 60.0, 10.0, 20.0, 20.0, 2)],
            inaccessible_regions: Vec::new(),
        };
        let structure = ObservedStructureEngine
            .build_temporal(&evidence, &primary, &[earlier])
            .unwrap();
        let primary_node = structure.nodes.get("ax:save").unwrap();
        assert_eq!(primary_node.state.as_deref(), Some("enabled"));
        let summary = structure.temporal.nodes.get("ax:save").unwrap();
        assert_eq!(summary.observations.len(), 2);
        assert_eq!(summary.observations[1].state.as_deref(), Some("disabled"));
        assert!(summary.identity_min_iou < 1.0);
        assert!(summary.identity_min_iou > 0.8);
        assert!(
            structure
                .temporal
                .appeared_outside_primary
                .contains("appeared")
        );
        structure.validate_base_tree().unwrap();
    }
}
