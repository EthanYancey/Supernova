use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_model::validate_fixed_bbox;
pub use supernova_model::{GeneratedReview, Provenance, StructureTree, TargetView};
use supernova_versioning::VersionId;
use thiserror::Error;

pub type InheritanceContext = StructureTree;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct PatchId(String);

impl<'de> Deserialize<'de> for PatchId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl PatchId {
    pub fn new(value: impl Into<String>) -> Result<Self, CorrectionError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(CorrectionError::EmptyPatchId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for PatchId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionSource {
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CorrectionOperation {
    Merge {
        target_ids: Vec<String>,
        resulting_id: String,
        resulting_label: Option<String>,
    },
    Split {
        target_id: String,
        resulting_ids: Vec<String>,
    },
    Rename {
        target_id: String,
        before_label: Option<String>,
        after_label: String,
    },
    SetRole {
        target_id: String,
        before_role: Option<String>,
        after_role: String,
    },
    SetState {
        target_id: String,
        before_state: Option<String>,
        after_state: Option<String>,
    },
    Reparent {
        target_id: String,
        before_parent_id: Option<String>,
        after_parent_id: Option<String>,
    },
    ReorderZ {
        target_id: String,
        before_z_index: Option<i64>,
        after_z_index: i64,
    },
    SetGeometry {
        target_id: String,
        before_bbox: Option<[u32; 4]>,
        after_bbox: [u32; 4],
    },
    AddNote {
        target_id: String,
        note: String,
    },
    Exclude {
        target_id: String,
        excluded: bool,
    },
    AcceptGenerated {
        target_id: String,
    },
    RejectGenerated {
        target_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionRecord {
    pub operation_id: String,
    pub operation: CorrectionOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "CorrectionLayerWire", into = "CorrectionLayerWire")]
pub struct CorrectionLayer {
    pub patch_id: PatchId,
    pub version_id: VersionId,
    pub operations: Vec<CorrectionRecord>,
    pub source: CorrectionSource,
    pub created_at_ms: i64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CorrectionLayerWire {
    patch_id: PatchId,
    version_id: VersionId,
    operations: Vec<CorrectionRecord>,
    source: CorrectionSource,
    created_at_ms: i64,
    reason: Option<String>,
}

impl TryFrom<CorrectionLayerWire> for CorrectionLayer {
    type Error = CorrectionError;

    fn try_from(wire: CorrectionLayerWire) -> Result<Self, Self::Error> {
        let layer = Self {
            patch_id: wire.patch_id,
            version_id: wire.version_id,
            operations: wire.operations,
            source: wire.source,
            created_at_ms: wire.created_at_ms,
            reason: wire.reason,
        };
        layer.validate()?;
        Ok(layer)
    }
}

impl From<CorrectionLayer> for CorrectionLayerWire {
    fn from(layer: CorrectionLayer) -> Self {
        Self {
            patch_id: layer.patch_id,
            version_id: layer.version_id,
            operations: layer.operations,
            source: layer.source,
            created_at_ms: layer.created_at_ms,
            reason: layer.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CorrectionConflictReason {
    UnknownTargets { target_ids: Vec<String> },
    BaselineMismatch { expected: String, actual: String },
    InvalidOperation { message: String },
    InvalidProvenance { target_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionConflict {
    pub operation_id: String,
    pub reason: CorrectionConflictReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritanceResult {
    pub layer: CorrectionLayer,
    pub conflicts: Vec<CorrectionConflict>,
    pub effective_tree: StructureTree,
}

impl CorrectionLayer {
    pub fn new(
        patch_id: PatchId,
        version_id: VersionId,
        operations: Vec<CorrectionRecord>,
        source: CorrectionSource,
        created_at_ms: i64,
        reason: Option<String>,
    ) -> Result<Self, CorrectionError> {
        let layer = Self {
            patch_id,
            version_id,
            operations,
            source,
            created_at_ms,
            reason,
        };
        layer.validate()?;
        Ok(layer)
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn validate(&self) -> Result<(), CorrectionError> {
        let mut operation_ids = BTreeSet::new();
        for record in &self.operations {
            if record.operation_id.trim().is_empty() {
                return Err(CorrectionError::EmptyOperationId);
            }
            if !operation_ids.insert(&record.operation_id) {
                return Err(CorrectionError::DuplicateOperationId(
                    record.operation_id.clone(),
                ));
            }
        }
        Ok(())
    }
}

/// Re-applies as much of an earlier correction layer as the new base tree can
/// still support. Conflicts are returned separately and never silently added.
pub fn inherit_corrections(
    source: &CorrectionLayer,
    new_version_id: VersionId,
    new_patch_id: PatchId,
    created_at_ms: i64,
    context: &InheritanceContext,
) -> Result<InheritanceResult, CorrectionError> {
    source.validate()?;
    let mut targets = context.targets.clone();
    let mut operations = Vec::new();
    let mut conflicts = Vec::new();

    for record in &source.operations {
        match validate_and_apply(&record.operation, &mut targets) {
            Ok(()) => operations.push(record.clone()),
            Err(reason) => conflicts.push(CorrectionConflict {
                operation_id: record.operation_id.clone(),
                reason,
            }),
        }
    }

    let layer = CorrectionLayer {
        patch_id: new_patch_id,
        version_id: new_version_id,
        operations,
        source: source.source,
        created_at_ms,
        reason: source.reason.clone(),
    };
    Ok(InheritanceResult {
        layer,
        conflicts,
        effective_tree: StructureTree { targets },
    })
}

fn validate_and_apply(
    operation: &CorrectionOperation,
    targets: &mut BTreeMap<String, TargetView>,
) -> Result<(), CorrectionConflictReason> {
    match operation {
        CorrectionOperation::Merge {
            target_ids,
            resulting_id,
            resulting_label,
        } => {
            if target_ids.len() < 2 || resulting_id.trim().is_empty() {
                return Err(invalid(
                    "merge requires at least two targets and a result id",
                ));
            }
            let unique: BTreeSet<_> = target_ids.iter().collect();
            if unique.len() != target_ids.len() {
                return Err(invalid("merge target ids must be unique"));
            }
            require_targets(targets, target_ids)?;
            if targets.contains_key(resulting_id) && !target_ids.contains(resulting_id) {
                return Err(invalid(
                    "merge result id collides with an unrelated existing target",
                ));
            }
            let first = targets
                .get(&target_ids[0])
                .cloned()
                .expect("validated target exists");
            for target_id in target_ids {
                targets.remove(target_id);
            }
            targets.insert(
                resulting_id.clone(),
                TargetView {
                    target_id: resulting_id.clone(),
                    label: resulting_label.clone().or(first.label),
                    role: Some("group".into()),
                    state: None,
                    parent_id: first.parent_id,
                    z_index: first.z_index,
                    provenance: Provenance::UserProvided,
                    notes: Vec::new(),
                    excluded: false,
                    generated_review: None,
                    bbox: None,
                },
            );
            Ok(())
        }
        CorrectionOperation::Split {
            target_id,
            resulting_ids,
        } => {
            if resulting_ids.len() < 2 || resulting_ids.iter().any(|id| id.trim().is_empty()) {
                return Err(invalid("split requires at least two non-empty result ids"));
            }
            let unique: BTreeSet<_> = resulting_ids.iter().collect();
            if unique.len() != resulting_ids.len() {
                return Err(invalid("split result ids must be unique"));
            }
            if resulting_ids
                .iter()
                .any(|id| id != target_id && targets.contains_key(id))
            {
                return Err(invalid(
                    "split result id collides with an unrelated existing target",
                ));
            }
            let original = targets.get(target_id).cloned().ok_or_else(|| {
                CorrectionConflictReason::UnknownTargets {
                    target_ids: vec![target_id.clone()],
                }
            })?;
            targets.remove(target_id);
            for id in resulting_ids {
                targets.insert(
                    id.clone(),
                    TargetView {
                        target_id: id.clone(),
                        label: original.label.clone(),
                        role: original.role.clone(),
                        state: original.state.clone(),
                        parent_id: original.parent_id.clone(),
                        z_index: original.z_index,
                        provenance: Provenance::UserProvided,
                        notes: Vec::new(),
                        excluded: false,
                        generated_review: None,
                        bbox: None,
                    },
                );
            }
            Ok(())
        }
        CorrectionOperation::Rename {
            target_id,
            before_label,
            after_label,
        } => {
            if after_label.trim().is_empty() {
                return Err(invalid("renamed label must not be empty"));
            }
            let target = require_target_mut(targets, target_id)?;
            if let Some(expected) = before_label
                && target.label.as_ref() != Some(expected)
            {
                return Err(mismatch(
                    expected,
                    target.label.as_deref().unwrap_or("<none>"),
                ));
            }
            target.label = Some(after_label.clone());
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::SetRole {
            target_id,
            before_role,
            after_role,
        } => {
            if after_role.trim().is_empty() {
                return Err(invalid("role must not be empty"));
            }
            let target = require_target_mut(targets, target_id)?;
            if let Some(expected) = before_role
                && target.role.as_ref() != Some(expected)
            {
                return Err(mismatch(
                    expected,
                    target.role.as_deref().unwrap_or("<none>"),
                ));
            }
            target.role = Some(after_role.clone());
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::SetState {
            target_id,
            before_state,
            after_state,
        } => {
            let target = require_target_mut(targets, target_id)?;
            if let Some(expected) = before_state
                && target.state.as_ref() != Some(expected)
            {
                return Err(mismatch(
                    expected,
                    target.state.as_deref().unwrap_or("<none>"),
                ));
            }
            target.state = after_state.clone();
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::Reparent {
            target_id,
            before_parent_id,
            after_parent_id,
        } => {
            let current_parent = targets
                .get(target_id)
                .ok_or_else(|| CorrectionConflictReason::UnknownTargets {
                    target_ids: vec![target_id.clone()],
                })?
                .parent_id
                .clone();
            if let Some(expected) = before_parent_id
                && current_parent.as_ref() != Some(expected)
            {
                return Err(mismatch(
                    expected,
                    current_parent.as_deref().unwrap_or("<root>"),
                ));
            }
            if let Some(parent_id) = after_parent_id {
                require_target(targets, parent_id)?;
                if parent_id == target_id {
                    return Err(invalid("target cannot become its own parent"));
                }
                let mut cursor = Some(parent_id.clone());
                let mut seen = BTreeSet::new();
                while let Some(current_id) = cursor {
                    if current_id == *target_id {
                        return Err(invalid("reparenting would create a parent-child cycle"));
                    }
                    if !seen.insert(current_id.clone()) {
                        return Err(invalid("existing target hierarchy contains a cycle"));
                    }
                    cursor = targets
                        .get(&current_id)
                        .and_then(|target| target.parent_id.clone());
                }
            }
            let target = require_target_mut(targets, target_id)?;
            target.parent_id = after_parent_id.clone();
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::ReorderZ {
            target_id,
            before_z_index,
            after_z_index,
        } => {
            if *after_z_index < 0 {
                return Err(invalid("z index must not be negative"));
            }
            let target = require_target_mut(targets, target_id)?;
            if let Some(expected) = before_z_index
                && target.z_index.as_ref() != Some(expected)
            {
                return Err(mismatch(expected, target.z_index.unwrap_or(-1).to_string()));
            }
            target.z_index = Some(*after_z_index);
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::SetGeometry {
            target_id,
            before_bbox,
            after_bbox,
        } => {
            if !validate_fixed_bbox(*after_bbox) {
                return Err(invalid(
                    "geometry bounds must be normalized with x_min<x_max and y_min<y_max at 1e-6 precision",
                ));
            }
            let target = require_target_mut(targets, target_id)?;
            if target.bbox != *before_bbox {
                let expected = before_bbox
                    .map(|bbox| format!("{bbox:?}"))
                    .unwrap_or_else(|| "<none>".into());
                let actual = target
                    .bbox
                    .map(|bbox| format!("{bbox:?}"))
                    .unwrap_or_else(|| "<none>".into());
                return Err(mismatch(expected, actual));
            }
            target.bbox = Some(*after_bbox);
            target.provenance = Provenance::UserProvided;
            Ok(())
        }
        CorrectionOperation::AddNote { target_id, note } => {
            if note.trim().is_empty() {
                return Err(invalid("note must not be empty"));
            }
            require_target_mut(targets, target_id)?
                .notes
                .push(note.clone());
            Ok(())
        }
        CorrectionOperation::Exclude {
            target_id,
            excluded,
        } => {
            require_target_mut(targets, target_id)?.excluded = *excluded;
            Ok(())
        }
        CorrectionOperation::AcceptGenerated { target_id } => {
            review_generated_target(targets, target_id, GeneratedReview::Accepted)
        }
        CorrectionOperation::RejectGenerated { target_id } => {
            review_generated_target(targets, target_id, GeneratedReview::Rejected)
        }
    }
}

fn require_target<'a>(
    targets: &'a BTreeMap<String, TargetView>,
    target_id: &str,
) -> Result<&'a TargetView, CorrectionConflictReason> {
    targets
        .get(target_id)
        .ok_or_else(|| CorrectionConflictReason::UnknownTargets {
            target_ids: vec![target_id.to_owned()],
        })
}

fn require_target_mut<'a>(
    targets: &'a mut BTreeMap<String, TargetView>,
    target_id: &str,
) -> Result<&'a mut TargetView, CorrectionConflictReason> {
    targets
        .get_mut(target_id)
        .ok_or_else(|| CorrectionConflictReason::UnknownTargets {
            target_ids: vec![target_id.to_owned()],
        })
}

fn review_generated_target(
    targets: &mut BTreeMap<String, TargetView>,
    target_id: &str,
    review: GeneratedReview,
) -> Result<(), CorrectionConflictReason> {
    let target = require_target_mut(targets, target_id)?;
    if !matches!(
        target.provenance,
        Provenance::Generated | Provenance::Inferred
    ) {
        return Err(CorrectionConflictReason::InvalidProvenance {
            target_id: target_id.to_owned(),
        });
    }
    target.generated_review = Some(review);
    Ok(())
}

fn require_targets(
    targets: &BTreeMap<String, TargetView>,
    target_ids: &[String],
) -> Result<(), CorrectionConflictReason> {
    let missing: Vec<_> = target_ids
        .iter()
        .filter(|id| !targets.contains_key(*id))
        .cloned()
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(CorrectionConflictReason::UnknownTargets {
            target_ids: missing,
        })
    }
}

fn invalid(message: impl Into<String>) -> CorrectionConflictReason {
    CorrectionConflictReason::InvalidOperation {
        message: message.into(),
    }
}

fn mismatch(expected: impl Display, actual: impl Display) -> CorrectionConflictReason {
    CorrectionConflictReason::BaselineMismatch {
        expected: expected.to_string(),
        actual: actual.to_string(),
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CorrectionError {
    #[error("patch id must not be empty")]
    EmptyPatchId,
    #[error("operation id must not be empty")]
    EmptyOperationId,
    #[error("duplicate operation id: {0}")]
    DuplicateOperationId(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(
        id: &str,
        label: Option<&str>,
        parent_id: Option<&str>,
        provenance: Provenance,
    ) -> TargetView {
        TargetView {
            target_id: id.into(),
            label: label.map(str::to_owned),
            role: Some("control".into()),
            state: Some("enabled".into()),
            parent_id: parent_id.map(str::to_owned),
            z_index: Some(1),
            provenance,
            notes: Vec::new(),
            excluded: false,
            generated_review: None,
            bbox: None,
        }
    }

    fn record(id: &str, operation: CorrectionOperation) -> CorrectionRecord {
        CorrectionRecord {
            operation_id: id.into(),
            operation,
        }
    }

    #[test]
    fn geometry_override_is_baseline_checked_and_marks_user_provided() {
        let mut button = target("button", Some("Save"), None, Provenance::Observed);
        button.bbox = Some([0, 0, 500_000, 1_000_000]);
        let context = InheritanceContext::new(vec![button]);
        let source = CorrectionLayer::new(
            PatchId::new("geometry-patch").unwrap(),
            VersionId::new("v1").unwrap(),
            vec![
                record(
                    "geometry-ok",
                    CorrectionOperation::SetGeometry {
                        target_id: "button".into(),
                        before_bbox: Some([0, 0, 500_000, 1_000_000]),
                        after_bbox: [100_000, 200_000, 700_000, 900_000],
                    },
                ),
                record(
                    "geometry-mismatch",
                    CorrectionOperation::SetGeometry {
                        target_id: "button".into(),
                        before_bbox: Some([1, 2, 3, 4]),
                        after_bbox: [100_000, 200_000, 700_000, 900_000],
                    },
                ),
                record(
                    "geometry-invalid",
                    CorrectionOperation::SetGeometry {
                        target_id: "button".into(),
                        before_bbox: Some([0, 0, 500_000, 1_000_000]),
                        after_bbox: [800_000, 200_000, 300_000, 900_000],
                    },
                ),
            ],
            CorrectionSource::User,
            2,
            None,
        )
        .unwrap();
        let result = inherit_corrections(
            &source,
            VersionId::new("v2").unwrap(),
            PatchId::new("geometry-patch-v2").unwrap(),
            3,
            &context,
        )
        .unwrap();
        assert_eq!(result.layer.operations.len(), 1);
        assert_eq!(result.layer.operations[0].operation_id, "geometry-ok");
        assert_eq!(result.conflicts.len(), 2);
        let effective = result.effective_tree.target("button").unwrap();
        assert_eq!(effective.bbox, Some([100_000, 200_000, 700_000, 900_000]));
        assert_eq!(effective.provenance, Provenance::UserProvided);
    }

    #[test]
    fn inheritance_keeps_compatible_edits_and_reports_conflicts() {
        let patch_id = PatchId::new("patch-1").unwrap();
        let old_version = VersionId::new("v1").unwrap();
        let source = CorrectionLayer::new(
            patch_id.clone(),
            old_version,
            vec![
                record(
                    "op-rename",
                    CorrectionOperation::Rename {
                        target_id: "button".into(),
                        before_label: Some("Save".into()),
                        after_label: "Submit order".into(),
                    },
                ),
                record(
                    "op-note",
                    CorrectionOperation::AddNote {
                        target_id: "dialog".into(),
                        note: "only current order".into(),
                    },
                ),
                record(
                    "op-reparent",
                    CorrectionOperation::Reparent {
                        target_id: "button".into(),
                        before_parent_id: Some("old-parent".into()),
                        after_parent_id: Some("dialog".into()),
                    },
                ),
                record(
                    "op-accept-observed",
                    CorrectionOperation::AcceptGenerated {
                        target_id: "button".into(),
                    },
                ),
            ],
            CorrectionSource::User,
            1,
            Some("make target clear".into()),
        )
        .unwrap();
        let context = InheritanceContext::new(vec![
            target(
                "button",
                Some("Save"),
                Some("new-parent"),
                Provenance::Observed,
            ),
            target("dialog", Some("Checkout"), None, Provenance::Observed),
        ]);

        let result = inherit_corrections(
            &source,
            VersionId::new("v2").unwrap(),
            PatchId::new("patch-2").unwrap(),
            2,
            &context,
        )
        .unwrap();

        assert_eq!(result.layer.operations.len(), 2);
        assert_eq!(result.layer.operations[0].operation_id, "op-rename");
        assert_eq!(result.layer.operations[1].operation_id, "op-note");
        assert_eq!(
            result
                .effective_tree
                .target("button")
                .unwrap()
                .label
                .as_deref(),
            Some("Submit order")
        );
        assert_eq!(
            result.effective_tree.target("button").unwrap().notes.len(),
            0
        );
        assert_eq!(
            result.effective_tree.target("dialog").unwrap().notes[0],
            "only current order"
        );
        assert!(result.conflicts.iter().any(|conflict| {
            conflict.operation_id == "op-reparent"
                && matches!(
                    conflict.reason,
                    CorrectionConflictReason::BaselineMismatch { .. }
                )
        }));
        assert!(result.conflicts.iter().any(|conflict| {
            conflict.operation_id == "op-accept-observed"
                && matches!(
                    conflict.reason,
                    CorrectionConflictReason::InvalidProvenance { .. }
                )
        }));
    }

    #[test]
    fn later_operations_can_depend_on_an_earlier_merge() {
        let source = CorrectionLayer::new(
            PatchId::new("patch-1").unwrap(),
            VersionId::new("v1").unwrap(),
            vec![
                record(
                    "op-merge",
                    CorrectionOperation::Merge {
                        target_ids: vec!["icon".into(), "label".into()],
                        resulting_id: "button".into(),
                        resulting_label: Some("Button".into()),
                    },
                ),
                record(
                    "op-rename",
                    CorrectionOperation::Rename {
                        target_id: "button".into(),
                        before_label: Some("Button".into()),
                        after_label: "Enable order".into(),
                    },
                ),
            ],
            CorrectionSource::User,
            1,
            None,
        )
        .unwrap();
        let context = InheritanceContext::new(vec![
            target("icon", None, Some("row"), Provenance::Observed),
            target("label", Some("Enable"), Some("row"), Provenance::Observed),
        ]);

        let result = inherit_corrections(
            &source,
            VersionId::new("v2").unwrap(),
            PatchId::new("patch-2").unwrap(),
            2,
            &context,
        )
        .unwrap();

        assert!(result.conflicts.is_empty());
        assert_eq!(result.layer.operations.len(), 2);
        assert_eq!(
            result
                .effective_tree
                .target("button")
                .unwrap()
                .label
                .as_deref(),
            Some("Enable order")
        );
        assert!(result.effective_tree.target("icon").is_none());
    }

    #[test]
    fn generated_candidate_can_be_accepted_or_rejected() {
        let mut targets = BTreeMap::from([
            (
                "hidden-button".into(),
                target("hidden-button", None, None, Provenance::Generated),
            ),
            (
                "observed-button".into(),
                target("observed-button", None, None, Provenance::Observed),
            ),
        ]);

        assert!(
            validate_and_apply(
                &CorrectionOperation::AcceptGenerated {
                    target_id: "hidden-button".into()
                },
                &mut targets,
            )
            .is_ok()
        );
        assert_eq!(
            targets["hidden-button"].generated_review,
            Some(GeneratedReview::Accepted)
        );
        assert!(matches!(
            validate_and_apply(
                &CorrectionOperation::RejectGenerated {
                    target_id: "observed-button".into()
                },
                &mut targets,
            ),
            Err(CorrectionConflictReason::InvalidProvenance { .. })
        ));
    }

    #[test]
    fn rejects_id_collisions_empty_roles_and_reparent_cycles() {
        let mut targets = BTreeMap::from([
            (
                "a".into(),
                target("a", Some("A"), Some("b"), Provenance::Observed),
            ),
            (
                "b".into(),
                target("b", Some("B"), None, Provenance::Observed),
            ),
            (
                "c".into(),
                target("c", Some("C"), None, Provenance::Observed),
            ),
            (
                "d".into(),
                target("d", Some("D"), None, Provenance::Observed),
            ),
        ]);

        assert!(matches!(
            validate_and_apply(
                &CorrectionOperation::Merge {
                    target_ids: vec!["c".into(), "d".into()],
                    resulting_id: "a".into(),
                    resulting_label: None,
                },
                &mut targets,
            ),
            Err(CorrectionConflictReason::InvalidOperation { .. })
        ));
        assert!(matches!(
            validate_and_apply(
                &CorrectionOperation::Split {
                    target_id: "c".into(),
                    resulting_ids: vec!["c".into(), "a".into()],
                },
                &mut targets,
            ),
            Err(CorrectionConflictReason::InvalidOperation { .. })
        ));
        assert!(matches!(
            validate_and_apply(
                &CorrectionOperation::Reparent {
                    target_id: "b".into(),
                    before_parent_id: None,
                    after_parent_id: Some("a".into()),
                },
                &mut targets,
            ),
            Err(CorrectionConflictReason::InvalidOperation { .. })
        ));
        assert!(matches!(
            validate_and_apply(
                &CorrectionOperation::SetRole {
                    target_id: "c".into(),
                    before_role: Some("control".into()),
                    after_role: " ".into(),
                },
                &mut targets,
            ),
            Err(CorrectionConflictReason::InvalidOperation { .. })
        ));
    }

    #[test]
    fn layer_serializes_roundtrip() {
        let layer = CorrectionLayer::new(
            PatchId::new("patch-1").unwrap(),
            VersionId::new("v1").unwrap(),
            vec![record(
                "op-exclude",
                CorrectionOperation::Exclude {
                    target_id: "noise".into(),
                    excluded: true,
                },
            )],
            CorrectionSource::User,
            10,
            Some("decorative".into()),
        )
        .unwrap();
        let json = serde_json::to_string(&layer).unwrap();
        let decoded: CorrectionLayer = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, layer);
    }

    #[test]
    fn rejects_empty_patch_ids_and_duplicate_operation_ids_on_load() {
        assert!(serde_json::from_str::<PatchId>("\"\"").is_err());

        let invalid = CorrectionLayer {
            patch_id: PatchId::new("patch-1").unwrap(),
            version_id: VersionId::new("v1").unwrap(),
            operations: vec![
                record(
                    "duplicate",
                    CorrectionOperation::AddNote {
                        target_id: "target".into(),
                        note: "one".into(),
                    },
                ),
                record(
                    "duplicate",
                    CorrectionOperation::Exclude {
                        target_id: "target".into(),
                        excluded: true,
                    },
                ),
            ],
            source: CorrectionSource::User,
            created_at_ms: 1,
            reason: None,
        };
        let json = serde_json::to_string(&invalid).unwrap();
        assert!(serde_json::from_str::<CorrectionLayer>(&json).is_err());
    }
}
