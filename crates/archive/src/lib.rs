use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use supernova_corrections::{
    CorrectionConflict, CorrectionError, CorrectionLayer, PatchId, inherit_corrections,
};
use supernova_evidence::{EvidenceId, EvidenceSnapshot};
use supernova_structure::{ObservedStructure, StructureError};
use supernova_versioning::{
    BaseTreeVersion, GenerationMetadata, UserFeedback, VersionId, VersionStatus, VersionTree,
};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchivedEvidence {
    snapshot: EvidenceSnapshot,
    versions: VersionTree,
    corrections: BTreeMap<VersionId, Vec<CorrectionLayer>>,
    pending_conflicts: BTreeMap<VersionId, Vec<CorrectionConflict>>,
}

impl ArchivedEvidence {
    fn new(snapshot: EvidenceSnapshot) -> Self {
        let evidence_id = snapshot.evidence_id().clone();
        Self {
            snapshot,
            versions: VersionTree::new(evidence_id),
            corrections: BTreeMap::new(),
            pending_conflicts: BTreeMap::new(),
        }
    }

    pub fn snapshot(&self) -> &EvidenceSnapshot {
        &self.snapshot
    }

    pub fn versions(&self) -> &VersionTree {
        &self.versions
    }

    pub fn corrections(&self, version_id: &VersionId) -> &[CorrectionLayer] {
        self.corrections
            .get(version_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn pending_conflicts(&self, version_id: &VersionId) -> &[CorrectionConflict] {
        self.pending_conflicts
            .get(version_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn validate_structure_payload(
        &self,
        version_id: &VersionId,
        payload: &ObservedStructure,
    ) -> Result<(), ArchiveError> {
        let snapshot_frames: BTreeSet<_> = self
            .snapshot
            .frames()
            .iter()
            .map(|frame| &frame.frame_id)
            .collect();
        if &payload.primary_frame_id != self.snapshot.primary_frame_id()
            || payload
                .analyzed_frame_ids
                .iter()
                .any(|frame_id| !snapshot_frames.contains(frame_id))
        {
            return Err(ArchiveError::StructureSnapshotMismatch(version_id.clone()));
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), ArchiveError> {
        if self.snapshot.evidence_id() != &self.versions.evidence_id {
            return Err(ArchiveError::EvidenceTreeMismatch);
        }
        self.versions.validate()?;
        for version in self.versions.versions() {
            self.validate_structure_payload(&version.version_id, &version.tree_payload)?;
        }

        let version_ids: BTreeSet<_> = self.versions.versions().map(|v| &v.version_id).collect();
        let mut patch_ids = BTreeSet::new();
        for (version_id, layers) in &self.corrections {
            if !version_ids.contains(version_id) {
                return Err(ArchiveError::CorrectionForUnknownVersion(
                    version_id.clone(),
                ));
            }
            for layer in layers {
                layer.validate()?;
                if &layer.version_id != version_id {
                    return Err(ArchiveError::CorrectionVersionMismatch);
                }
                if !patch_ids.insert(layer.patch_id.clone()) {
                    return Err(ArchiveError::DuplicatePatchId(layer.patch_id.clone()));
                }
            }
        }
        for (version_id, conflicts) in &self.pending_conflicts {
            if !version_ids.contains(version_id) {
                return Err(ArchiveError::CorrectionForUnknownVersion(
                    version_id.clone(),
                ));
            }
            if conflicts
                .iter()
                .any(|conflict| conflict.operation_id.trim().is_empty())
            {
                return Err(ArchiveError::EmptyConflictOperationId);
            }
        }
        Ok(())
    }
}

/// In-memory project boundary that owns all records derived from evidence.
///
/// Deleting an evidence record removes its snapshot, version tree and every
/// correction layer as one operation. Durable file/cache adapters remain a
/// separate persistence ticket.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "EvidenceArchiveWire", into = "EvidenceArchiveWire")]
pub struct EvidenceArchive {
    records: BTreeMap<EvidenceId, ArchivedEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EvidenceArchiveWire {
    records: BTreeMap<EvidenceId, ArchivedEvidence>,
}

impl TryFrom<EvidenceArchiveWire> for EvidenceArchive {
    type Error = ArchiveError;

    fn try_from(wire: EvidenceArchiveWire) -> Result<Self, Self::Error> {
        let archive = Self {
            records: wire.records,
        };
        archive.validate()?;
        Ok(archive)
    }
}

impl From<EvidenceArchive> for EvidenceArchiveWire {
    fn from(archive: EvidenceArchive) -> Self {
        Self {
            records: archive.records,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegenerationRequest {
    pub evidence_id: EvidenceId,
    pub parent_version_id: VersionId,
    pub new_version_id: VersionId,
    pub created_at_ms: i64,
    pub feedback: UserFeedback,
    pub generation: GenerationMetadata,
    pub tree_payload: ObservedStructure,
}

impl EvidenceArchive {
    pub fn from_imported_parts(
        snapshot: EvidenceSnapshot,
        versions: VersionTree,
        corrections: BTreeMap<VersionId, Vec<CorrectionLayer>>,
        pending_conflicts: BTreeMap<VersionId, Vec<CorrectionConflict>>,
    ) -> Result<Self, ArchiveError> {
        let evidence_id = snapshot.evidence_id().clone();
        let record = ArchivedEvidence {
            snapshot,
            versions,
            corrections,
            pending_conflicts,
        };
        record.validate()?;
        let archive = Self {
            records: BTreeMap::from([(evidence_id, record)]),
        };
        archive.validate()?;
        Ok(archive)
    }

    pub fn insert_snapshot(
        &mut self,
        snapshot: EvidenceSnapshot,
    ) -> Result<&ArchivedEvidence, ArchiveError> {
        let evidence_id = snapshot.evidence_id().clone();
        let existing_matches = self
            .records
            .get(&evidence_id)
            .map(|existing| existing.snapshot == snapshot);
        match existing_matches {
            Some(true) => {
                return Ok(self.records.get(&evidence_id).expect("existing record"));
            }
            Some(false) => return Err(ArchiveError::EvidenceIdCollision(evidence_id)),
            None => {}
        }

        let record = ArchivedEvidence::new(snapshot);
        self.records.insert(evidence_id.clone(), record);
        Ok(self.records.get(&evidence_id).expect("just inserted"))
    }

    pub fn create_root(
        &mut self,
        evidence_id: &EvidenceId,
        version_id: VersionId,
        created_at_ms: i64,
        generation: GenerationMetadata,
        tree_payload: ObservedStructure,
    ) -> Result<&BaseTreeVersion, ArchiveError> {
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        record.validate_structure_payload(&version_id, &tree_payload)?;
        Ok(record
            .versions
            .create_root(version_id, created_at_ms, generation, tree_payload)?)
    }

    pub fn regenerate(
        &mut self,
        request: RegenerationRequest,
    ) -> Result<&BaseTreeVersion, ArchiveError> {
        let record = self
            .records
            .get_mut(&request.evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(request.evidence_id.clone()))?;
        record.validate_structure_payload(&request.new_version_id, &request.tree_payload)?;
        Ok(record.versions.regenerate(
            &request.parent_version_id,
            request.new_version_id,
            request.created_at_ms,
            request.feedback,
            request.generation,
            request.tree_payload,
        )?)
    }

    pub fn switch_version(
        &mut self,
        evidence_id: &EvidenceId,
        version_id: &VersionId,
    ) -> Result<&BaseTreeVersion, ArchiveError> {
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        Ok(record.versions.switch(version_id)?)
    }

    pub fn set_version_status(
        &mut self,
        evidence_id: &EvidenceId,
        version_id: &VersionId,
        status: VersionStatus,
    ) -> Result<(), ArchiveError> {
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        record.versions.set_status(version_id, status)?;
        Ok(())
    }

    pub fn dismiss_conflict(
        &mut self,
        evidence_id: &EvidenceId,
        version_id: &VersionId,
        operation_id: &str,
    ) -> Result<(), ArchiveError> {
        if operation_id.trim().is_empty() {
            return Err(ArchiveError::EmptyConflictOperationId);
        }
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        let conflicts = record
            .pending_conflicts
            .get_mut(version_id)
            .ok_or_else(|| ArchiveError::UnknownPendingConflict {
                version_id: version_id.clone(),
                operation_id: operation_id.to_owned(),
            })?;
        let index = conflicts
            .iter()
            .position(|conflict| conflict.operation_id == operation_id)
            .ok_or_else(|| ArchiveError::UnknownPendingConflict {
                version_id: version_id.clone(),
                operation_id: operation_id.to_owned(),
            })?;
        conflicts.remove(index);
        if conflicts.is_empty() {
            record.pending_conflicts.remove(version_id);
        }
        Ok(())
    }

    pub fn add_correction_layer(
        &mut self,
        evidence_id: &EvidenceId,
        layer: CorrectionLayer,
    ) -> Result<(), ArchiveError> {
        layer.validate()?;
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        if record.versions.get(&layer.version_id).is_none() {
            return Err(ArchiveError::CorrectionForUnknownVersion(
                layer.version_id.clone(),
            ));
        }
        let duplicate_patch = record
            .corrections
            .values()
            .flatten()
            .any(|existing| existing.patch_id == layer.patch_id);
        if duplicate_patch {
            return Err(ArchiveError::DuplicatePatchId(layer.patch_id.clone()));
        }
        record
            .corrections
            .entry(layer.version_id.clone())
            .or_default()
            .push(layer);
        Ok(())
    }

    pub fn inherit_correction_layer(
        &mut self,
        evidence_id: &EvidenceId,
        source: &CorrectionLayer,
        new_version_id: VersionId,
        new_patch_id: PatchId,
        created_at_ms: i64,
    ) -> Result<CorrectionLayer, ArchiveError> {
        let record = self
            .records
            .get_mut(evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        if record
            .corrections
            .values()
            .flatten()
            .any(|existing| existing.patch_id == new_patch_id)
        {
            return Err(ArchiveError::DuplicatePatchId(new_patch_id.clone()));
        }
        let base_tree = record
            .versions
            .get(&new_version_id)
            .ok_or_else(|| ArchiveError::CorrectionForUnknownVersion(new_version_id.clone()))?
            .tree_payload
            .clone();
        let base_structure = base_tree
            .to_structure_tree()
            .map_err(ArchiveError::Structure)?;
        let inherited = inherit_corrections(
            source,
            new_version_id.clone(),
            new_patch_id,
            created_at_ms,
            &base_structure,
        )?;
        record
            .corrections
            .entry(new_version_id.clone())
            .or_default()
            .push(inherited.layer.clone());
        if !inherited.conflicts.is_empty() {
            record
                .pending_conflicts
                .insert(new_version_id, inherited.conflicts);
        }
        Ok(inherited.layer)
    }

    pub fn get(&self, evidence_id: &EvidenceId) -> Option<&ArchivedEvidence> {
        self.records.get(evidence_id)
    }

    pub fn delete_evidence(&mut self, evidence_id: &EvidenceId) -> Option<ArchivedEvidence> {
        self.records.remove(evidence_id)
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn evidence_ids(&self) -> impl Iterator<Item = &EvidenceId> {
        self.records.keys()
    }

    pub fn validate(&self) -> Result<(), ArchiveError> {
        for (evidence_id, record) in &self.records {
            if evidence_id != record.snapshot.evidence_id() {
                return Err(ArchiveError::EvidenceKeyMismatch(evidence_id.clone()));
            }
            record.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum ArchiveError {
    #[error("unknown evidence id: {0}")]
    UnknownEvidence(EvidenceId),
    #[error("evidence id collision: {0}")]
    EvidenceIdCollision(EvidenceId),
    #[error("archive map key does not match snapshot evidence id: {0}")]
    EvidenceKeyMismatch(EvidenceId),
    #[error("evidence snapshot does not match its version tree")]
    EvidenceTreeMismatch,
    #[error("structure payload does not match archived evidence snapshot: {0}")]
    StructureSnapshotMismatch(VersionId),
    #[error("correction layer targets unknown version: {0}")]
    CorrectionForUnknownVersion(VersionId),
    #[error("correction layer version id does not match its index key")]
    CorrectionVersionMismatch,
    #[error("duplicate correction patch id: {0}")]
    DuplicatePatchId(PatchId),
    #[error("pending conflict has an empty operation id")]
    EmptyConflictOperationId,
    #[error("pending conflict {operation_id} does not exist for version {version_id}")]
    UnknownPendingConflict {
        version_id: VersionId,
        operation_id: String,
    },
    #[error(transparent)]
    Correction(#[from] CorrectionError),
    #[error(transparent)]
    Version(#[from] supernova_versioning::VersionError),
    #[error(transparent)]
    Structure(#[from] StructureError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_corrections::{CorrectionOperation, CorrectionRecord, CorrectionSource, PatchId};
    use supernova_evidence::{EvidenceFrame, FrameId};
    use supernova_model::Provenance;
    use supernova_structure::{NormalizedRect, ObservedNode, Visibility};

    fn snapshot() -> EvidenceSnapshot {
        let primary = FrameId::new("frame-1").unwrap();
        EvidenceSnapshot::freeze(
            primary.clone(),
            vec![EvidenceFrame {
                frame_id: primary,
                captured_at_ms: 1,
                width: 1440,
                height: 900,
                scale: 2.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: "hash".into(),
                asset_ref: "assets/frame-1.png".into(),
            }],
            2,
            "privacy-v1",
        )
        .unwrap()
    }

    fn generation(at_ms: i64) -> GenerationMetadata {
        GenerationMetadata {
            model_version: "m1".into(),
            pipeline_version: "p1".into(),
            generated_at_ms: at_ms,
        }
    }

    fn observed_structure(node_ids: &[&str]) -> ObservedStructure {
        let evidence = snapshot();
        observed_structure_for(
            evidence.evidence_id().clone(),
            evidence.primary_frame_id().clone(),
            node_ids,
        )
    }

    fn observed_structure_for(
        evidence_id: EvidenceId,
        frame_id: FrameId,
        node_ids: &[&str],
    ) -> ObservedStructure {
        let mut structure = ObservedStructure::new(evidence_id, frame_id.clone(), "test-engine");
        for (index, id) in node_ids.iter().enumerate() {
            structure
                .insert_node(ObservedNode {
                    target_id: (*id).into(),
                    frame_id: frame_id.clone(),
                    parent_id: None,
                    z_index: 0,
                    role: "button".into(),
                    label: None,
                    state: None,
                    bbox: if index == 0 {
                        NormalizedRect::full()
                    } else {
                        NormalizedRect::new(0.1, 0.1, 0.2, 0.2).unwrap()
                    },
                    mask_ref: format!("mask://{id}"),
                    crop_ref: format!("crop://{id}"),
                    visibility: Visibility::Visible,
                    visible_ratio: 1.0,
                    occluded_by: Vec::new(),
                    provenance: Provenance::Observed,
                    confidence: 1.0,
                })
                .unwrap();
        }
        structure
    }

    fn layer(version_id: VersionId, patch: &str, at_ms: i64) -> CorrectionLayer {
        CorrectionLayer::new(
            PatchId::new(patch).unwrap(),
            version_id,
            vec![],
            CorrectionSource::User,
            at_ms,
            None,
        )
        .unwrap()
    }

    #[test]
    fn deleting_evidence_removes_snapshot_versions_and_corrections() {
        let evidence = snapshot();
        let evidence_id = evidence.evidence_id().clone();
        let version_id = VersionId::new("v1").unwrap();
        let mut archive = EvidenceArchive::default();

        archive.insert_snapshot(evidence).unwrap();
        archive
            .create_root(
                &evidence_id,
                version_id.clone(),
                3,
                generation(3),
                observed_structure(&["root"]),
            )
            .unwrap();
        archive
            .add_correction_layer(&evidence_id, layer(version_id, "patch-1", 4))
            .unwrap();

        let removed = archive.delete_evidence(&evidence_id).unwrap();
        assert_eq!(removed.corrections(&VersionId::new("v1").unwrap()).len(), 1);
        assert!(archive.get(&evidence_id).is_none());
        assert!(archive.is_empty());
    }

    #[test]
    fn archive_roundtrip_preserves_and_validates_all_records() {
        let evidence = snapshot();
        let evidence_id = evidence.evidence_id().clone();
        let version_id = VersionId::new("v1").unwrap();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(evidence).unwrap();
        archive
            .create_root(
                &evidence_id,
                version_id.clone(),
                3,
                generation(3),
                observed_structure(&["root"]),
            )
            .unwrap();
        archive
            .add_correction_layer(&evidence_id, layer(version_id, "patch-1", 4))
            .unwrap();

        let json = serde_json::to_string(&archive).unwrap();
        let decoded: EvidenceArchive = serde_json::from_str(&json).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded, archive);
    }

    #[test]
    fn rejects_correction_for_unknown_version() {
        let evidence = snapshot();
        let evidence_id = evidence.evidence_id().clone();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(evidence).unwrap();
        let missing = VersionId::new("missing").unwrap();
        let error = archive
            .add_correction_layer(&evidence_id, layer(missing.clone(), "patch-1", 1))
            .unwrap_err();
        assert_eq!(error, ArchiveError::CorrectionForUnknownVersion(missing));
    }

    #[test]
    fn persists_pending_conflicts_across_archive_reload() {
        let evidence = snapshot();
        let evidence_id = evidence.evidence_id().clone();
        let v1 = VersionId::new("v1").unwrap();
        let v2 = VersionId::new("v2").unwrap();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(evidence).unwrap();
        archive
            .create_root(
                &evidence_id,
                v1.clone(),
                1,
                generation(1),
                observed_structure(&["button"]),
            )
            .unwrap();
        archive
            .regenerate(RegenerationRequest {
                evidence_id: evidence_id.clone(),
                parent_version_id: v1.clone(),
                new_version_id: v2.clone(),
                created_at_ms: 2,
                feedback: UserFeedback::new("regenerate", None).unwrap(),
                generation: generation(2),
                tree_payload: observed_structure(&["button"]),
            })
            .unwrap();
        let source = CorrectionLayer::new(
            PatchId::new("patch-1").unwrap(),
            v1,
            vec![CorrectionRecord {
                operation_id: "note-missing-target".into(),
                operation: CorrectionOperation::AddNote {
                    target_id: "removed-target".into(),
                    note: "do not lose this conflict".into(),
                },
            }],
            CorrectionSource::User,
            3,
            None,
        )
        .unwrap();

        let inherited = archive
            .inherit_correction_layer(
                &evidence_id,
                &source,
                v2.clone(),
                PatchId::new("patch-2").unwrap(),
                4,
            )
            .unwrap();
        assert!(inherited.is_empty());
        assert_eq!(
            archive
                .get(&evidence_id)
                .unwrap()
                .pending_conflicts(&v2)
                .len(),
            1
        );

        let json = serde_json::to_string(&archive).unwrap();
        let decoded: EvidenceArchive = serde_json::from_str(&json).unwrap();
        decoded.validate().unwrap();
        assert_eq!(
            decoded
                .get(&evidence_id)
                .unwrap()
                .pending_conflicts(&v2)
                .len(),
            1
        );
    }

    #[test]
    fn rejects_structure_payloads_not_bound_to_the_archived_snapshot() {
        let evidence = snapshot();
        let evidence_id = evidence.evidence_id().clone();
        let version_id = VersionId::new("v1").unwrap();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(evidence.clone()).unwrap();

        let foreign_frame = FrameId::new("foreign-frame").unwrap();
        let wrong_primary =
            observed_structure_for(evidence_id.clone(), foreign_frame.clone(), &["root"]);
        assert_eq!(
            archive
                .create_root(
                    &evidence_id,
                    version_id.clone(),
                    1,
                    generation(1),
                    wrong_primary,
                )
                .unwrap_err(),
            ArchiveError::StructureSnapshotMismatch(version_id.clone())
        );
        assert!(
            archive
                .get(&evidence_id)
                .unwrap()
                .versions()
                .versions()
                .next()
                .is_none()
        );

        let mut extra_frame = observed_structure(&["root"]);
        extra_frame.analyzed_frame_ids.push(foreign_frame.clone());
        assert_eq!(
            archive
                .create_root(
                    &evidence_id,
                    version_id.clone(),
                    1,
                    generation(1),
                    extra_frame.clone(),
                )
                .unwrap_err(),
            ArchiveError::StructureSnapshotMismatch(version_id.clone())
        );

        let mut versions = VersionTree::new(evidence_id.clone());
        versions
            .create_root(version_id.clone(), 1, generation(1), extra_frame)
            .unwrap();
        let invalid_archive = EvidenceArchive {
            records: BTreeMap::from([(
                evidence_id,
                ArchivedEvidence {
                    snapshot: evidence,
                    versions,
                    corrections: BTreeMap::new(),
                    pending_conflicts: BTreeMap::new(),
                },
            )]),
        };
        assert_eq!(
            invalid_archive.validate(),
            Err(ArchiveError::StructureSnapshotMismatch(version_id))
        );
        let wire = serde_json::to_value(&invalid_archive).unwrap();
        assert!(serde_json::from_value::<EvidenceArchive>(wire).is_err());
    }
}
