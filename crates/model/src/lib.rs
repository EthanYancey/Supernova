use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
