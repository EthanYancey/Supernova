use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const NORMALIZED_BBOX_SCALE: u32 = 1_000_000;

pub fn normalized_bbox_to_fixed(bounds: [f64; 4]) -> Option<[u32; 4]> {
    let [x_min, y_min, x_max, y_max] = bounds;
    if [x_min, y_min, x_max, y_max]
        .iter()
        .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
        || x_min >= x_max
        || y_min >= y_max
    {
        return None;
    }
    let scale = f64::from(NORMALIZED_BBOX_SCALE);
    let fixed = [
        (x_min * scale).round() as u32,
        (y_min * scale).round() as u32,
        (x_max * scale).round() as u32,
        (y_max * scale).round() as u32,
    ];
    validate_fixed_bbox(fixed).then_some(fixed)
}

pub fn validate_fixed_bbox(bounds: [u32; 4]) -> bool {
    bounds.iter().all(|value| *value <= NORMALIZED_BBOX_SCALE)
        && bounds[0] < bounds[2]
        && bounds[1] < bounds[3]
}

pub fn normalized_bbox_from_fixed(bounds: [u32; 4]) -> Option<[f64; 4]> {
    if !validate_fixed_bbox(bounds) {
        return None;
    }
    let scale = f64::from(NORMALIZED_BBOX_SCALE);
    Some([
        f64::from(bounds[0]) / scale,
        f64::from(bounds[1]) / scale,
        f64::from(bounds[2]) / scale,
        f64::from(bounds[3]) / scale,
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    Observed,
    UserProvided,
    Inferred,
    Generated,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneratedReview {
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetView {
    pub target_id: String,
    pub label: Option<String>,
    pub role: Option<String>,
    pub state: Option<String>,
    pub parent_id: Option<String>,
    pub z_index: Option<i64>,
    pub provenance: Provenance,
    pub notes: Vec<String>,
    pub excluded: bool,
    pub generated_review: Option<GeneratedReview>,
    #[serde(default)]
    pub bbox: Option<[u32; 4]>,
}

impl TargetView {
    pub fn observed(target_id: impl Into<String>) -> Self {
        Self {
            target_id: target_id.into(),
            label: None,
            role: None,
            state: None,
            parent_id: None,
            z_index: None,
            provenance: Provenance::Observed,
            notes: Vec::new(),
            excluded: false,
            generated_review: None,
            bbox: None,
        }
    }
}

/// The replayable effective tree used by versions and user patch layers.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureTree {
    pub targets: BTreeMap<String, TargetView>,
}

impl StructureTree {
    pub fn new(targets: impl IntoIterator<Item = TargetView>) -> Self {
        Self {
            targets: targets
                .into_iter()
                .map(|target| (target.target_id.clone(), target))
                .collect(),
        }
    }

    pub fn target(&self, target_id: &str) -> Option<&TargetView> {
        self.targets.get(target_id)
    }

    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_bbox_roundtrips_and_rejects_degenerate_or_out_of_range_bounds() {
        let fixed = normalized_bbox_to_fixed([0.1, 0.2, 0.8, 0.9]).unwrap();
        assert_eq!(fixed, [100_000, 200_000, 800_000, 900_000]);
        assert_eq!(
            normalized_bbox_from_fixed(fixed),
            Some([0.1, 0.2, 0.8, 0.9])
        );
        assert_eq!(normalized_bbox_to_fixed([0.5, 0.2, 0.5, 0.9]), None);
        assert_eq!(normalized_bbox_to_fixed([-0.1, 0.2, 0.8, 0.9]), None);
        assert_eq!(normalized_bbox_from_fixed([0, 0, 0, 10]), None);
        assert_eq!(normalized_bbox_from_fixed([0, 0, 1_000_001, 10]), None);
    }
}
