use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_archive::{ArchiveError, EvidenceArchive, RegenerationRequest};
use supernova_corrections::CorrectionConflictReason;
use supernova_evidence::EvidenceId;
use supernova_feedback::{
    CalibrationSample, FeedbackError, FeedbackLedger, FeedbackSampleId, OperationEvent,
    OperationLog, RegenerationFeedback, RegenerationReason,
};
use supernova_structure::ObservedStructure;
use supernova_versioning::{
    BaseTreeVersion, GenerationMetadata, MAX_VERSION_NODES, UserFeedback, VersionComparison,
    VersionError, VersionId, VersionStatus,
};
use thiserror::Error;

pub const EXPAND_EXISTING_LABEL: &str = "Expand existing level";
pub const COLLAPSE_EXISTING_LABEL: &str = "Collapse existing level";
pub const REGENERATE_TREE_LABEL: &str = "Regenerate tree";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct RegenerationRequestId(String);

impl<'de> Deserialize<'de> for RegenerationRequestId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl RegenerationRequestId {
    pub fn new(value: impl Into<String>) -> Result<Self, WorkbenchError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(WorkbenchError::EmptyRequestId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for RegenerationRequestId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum RegenerationView {
    AwaitingFeedback {
        request_id: RegenerationRequestId,
        evidence_id: EvidenceId,
        parent_version_id: VersionId,
    },
    AwaitingResult {
        request_id: RegenerationRequestId,
        evidence_id: EvidenceId,
        parent_version_id: VersionId,
        sample_id: FeedbackSampleId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegenerationPrompt {
    pub request_id: RegenerationRequestId,
    pub evidence_id: EvidenceId,
    pub parent_version_id: VersionId,
    pub old_target_count: usize,
    pub old_unknown_count: usize,
    pub reason_options: Vec<RegenerationReason>,
    pub keeps_same_frozen_evidence: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionLimitAction {
    CompareVersions,
    ExportEvidence,
    SelectExistingVersion,
    StartNewEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionLimitView {
    pub current_nodes: usize,
    pub max_nodes: usize,
    pub actions: Vec<VersionLimitAction>,
}

impl VersionLimitView {
    fn new() -> Self {
        Self {
            current_nodes: MAX_VERSION_NODES,
            max_nodes: MAX_VERSION_NODES,
            actions: vec![
                VersionLimitAction::CompareVersions,
                VersionLimitAction::ExportEvidence,
                VersionLimitAction::SelectExistingVersion,
                VersionLimitAction::StartNewEvidence,
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegenerationStart {
    FeedbackRequired(RegenerationPrompt),
    LimitReached(VersionLimitView),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegenerationReceipt {
    pub evidence_id: EvidenceId,
    pub parent_version_id: VersionId,
    pub version_id: VersionId,
    pub sample_id: FeedbackSampleId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionHistoryItem {
    pub version_id: VersionId,
    pub parent_version_id: Option<VersionId>,
    pub children: Vec<VersionId>,
    pub depth: u8,
    pub created_at_ms: i64,
    pub status: VersionStatus,
    pub is_current: bool,
    pub feedback: Option<UserFeedback>,
    pub target_count: usize,
    pub unknown_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    DismissNotApplied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictReviewItem {
    pub operation_id: String,
    pub reason: CorrectionConflictReason,
    pub choices: Vec<ConflictResolution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchControls {
    pub expand_existing: bool,
    pub collapse_existing: bool,
    pub regenerate_tree: bool,
    pub expand_label: String,
    pub collapse_label: String,
    pub regenerate_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchView {
    pub evidence_id: EvidenceId,
    pub current_version_id: VersionId,
    pub versions: Vec<VersionHistoryItem>,
    pub expanded_targets: BTreeSet<String>,
    pub regeneration: Option<RegenerationView>,
    pub conflicts: Vec<ConflictReviewItem>,
    pub version_limit: Option<VersionLimitView>,
    pub controls: WorkbenchControls,
}

#[derive(Debug, Clone)]
pub struct Workbench {
    archive: EvidenceArchive,
    evidence_id: EvidenceId,
    expanded: BTreeMap<VersionId, BTreeSet<String>>,
    regeneration: Option<RegenerationView>,
    feedback: FeedbackLedger,
    operation_log: OperationLog,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WorkbenchSnapshotWire", into = "WorkbenchSnapshotWire")]
pub struct WorkbenchSnapshot {
    pub archive: EvidenceArchive,
    pub evidence_id: EvidenceId,
    pub expanded: BTreeMap<VersionId, BTreeSet<String>>,
    pub regeneration: Option<RegenerationView>,
    pub feedback: FeedbackLedger,
    pub operation_log: OperationLog,
}

#[derive(Serialize, Deserialize)]
struct WorkbenchSnapshotWire {
    archive: EvidenceArchive,
    evidence_id: EvidenceId,
    expanded: BTreeMap<VersionId, BTreeSet<String>>,
    regeneration: Option<RegenerationView>,
    feedback: FeedbackLedger,
    operation_log: OperationLog,
}

impl Workbench {
    pub fn new(archive: EvidenceArchive, evidence_id: EvidenceId) -> Result<Self, WorkbenchError> {
        let evidence = archive
            .get(&evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(evidence_id.clone()))?;
        if evidence.versions().current().is_none() {
            return Err(WorkbenchError::NoCurrentVersion);
        }
        Ok(Self {
            archive,
            evidence_id,
            expanded: BTreeMap::new(),
            regeneration: None,
            feedback: FeedbackLedger::default(),
            operation_log: OperationLog::default(),
        })
    }

    pub fn archive(&self) -> &EvidenceArchive {
        &self.archive
    }

    pub fn feedback_ledger(&self) -> &FeedbackLedger {
        &self.feedback
    }

    pub fn operation_log(&self) -> &OperationLog {
        &self.operation_log
    }

    pub fn snapshot(&self) -> WorkbenchSnapshot {
        WorkbenchSnapshot {
            archive: self.archive.clone(),
            evidence_id: self.evidence_id.clone(),
            expanded: self.expanded.clone(),
            regeneration: self.regeneration.clone(),
            feedback: self.feedback.clone(),
            operation_log: self.operation_log.clone(),
        }
    }

    pub fn from_snapshot(snapshot: WorkbenchSnapshot) -> Result<Self, WorkbenchError> {
        snapshot.validate()?;
        Ok(Self {
            archive: snapshot.archive,
            evidence_id: snapshot.evidence_id,
            expanded: snapshot.expanded,
            regeneration: snapshot.regeneration,
            feedback: snapshot.feedback,
            operation_log: snapshot.operation_log,
        })
    }

    pub fn expand_node(&mut self, target_id: &str) -> Result<(), WorkbenchError> {
        let (version_id, current) = self.current_identity()?;
        let target = current
            .tree_payload
            .nodes
            .get(target_id)
            .ok_or_else(|| WorkbenchError::UnknownNode(target_id.to_owned()))?;
        let has_children = current
            .tree_payload
            .nodes
            .values()
            .any(|node| node.parent_id.as_deref() == Some(target_id));
        if !has_children {
            return Err(WorkbenchError::NodeHasNoChildren(target.target_id.clone()));
        }
        self.expanded
            .entry(version_id)
            .or_default()
            .insert(target_id.to_owned());
        Ok(())
    }

    pub fn collapse_node(&mut self, target_id: &str) -> Result<(), WorkbenchError> {
        let (version_id, current) = self.current_identity()?;
        if !current.tree_payload.nodes.contains_key(target_id) {
            return Err(WorkbenchError::UnknownNode(target_id.to_owned()));
        }
        let has_children = current
            .tree_payload
            .nodes
            .values()
            .any(|node| node.parent_id.as_deref() == Some(target_id));
        if !has_children {
            return Err(WorkbenchError::NodeHasNoChildren(target_id.to_owned()));
        }
        if let Some(expanded) = self.expanded.get_mut(&version_id) {
            expanded.remove(target_id);
        }
        Ok(())
    }

    pub fn begin_regeneration(
        &mut self,
        request_id: RegenerationRequestId,
        parent_version_id: VersionId,
    ) -> Result<RegenerationStart, WorkbenchError> {
        if self.regeneration.is_some() {
            return Err(WorkbenchError::RegenerationInProgress);
        }
        let evidence = self.evidence()?;
        let parent = evidence
            .versions()
            .get(&parent_version_id)
            .ok_or_else(|| VersionError::UnknownVersion(parent_version_id.clone()))?;
        if evidence.versions().len() >= MAX_VERSION_NODES {
            return Ok(RegenerationStart::LimitReached(VersionLimitView::new()));
        }
        let prompt = RegenerationPrompt {
            request_id: request_id.clone(),
            evidence_id: self.evidence_id.clone(),
            parent_version_id: parent_version_id.clone(),
            old_target_count: parent.tree_payload.nodes.len(),
            old_unknown_count: parent.tree_payload.unknowns.len(),
            reason_options: vec![
                RegenerationReason::TooCoarse,
                RegenerationReason::TooFine,
                RegenerationReason::WrongHierarchy,
                RegenerationReason::WrongRoleOrState,
                RegenerationReason::MissingElement,
                RegenerationReason::TooNoisy,
                RegenerationReason::Other,
            ],
            keeps_same_frozen_evidence: true,
        };
        self.regeneration = Some(RegenerationView::AwaitingFeedback {
            request_id,
            evidence_id: self.evidence_id.clone(),
            parent_version_id,
        });
        Ok(RegenerationStart::FeedbackRequired(prompt))
    }

    pub fn submit_regeneration_feedback(
        &mut self,
        sample_id: FeedbackSampleId,
        feedback: RegenerationFeedback,
        submitted_at_ms: i64,
    ) -> Result<CalibrationSample, WorkbenchError> {
        let (request_id, parent_version_id) = match self.regeneration.clone() {
            Some(RegenerationView::AwaitingFeedback {
                request_id,
                parent_version_id,
                ..
            }) => (request_id, parent_version_id),
            Some(RegenerationView::AwaitingResult { .. }) => {
                return Err(WorkbenchError::FeedbackAlreadySubmitted);
            }
            None => return Err(WorkbenchError::NoFeedbackPrompt),
        };
        let sample = CalibrationSample::new(
            sample_id.clone(),
            self.evidence_id.clone(),
            parent_version_id.clone(),
            submitted_at_ms,
            feedback.clone(),
        );
        self.feedback.record(sample.clone())?;
        self.operation_log.append(
            submitted_at_ms,
            OperationEvent::FeedbackSubmitted {
                sample_id: sample_id.clone(),
                evidence_id: self.evidence_id.clone(),
                parent_version_id: parent_version_id.clone(),
                reasons: feedback.reasons,
                free_text: feedback.free_text,
            },
        )?;
        self.regeneration = Some(RegenerationView::AwaitingResult {
            request_id,
            evidence_id: self.evidence_id.clone(),
            parent_version_id,
            sample_id,
        });
        Ok(sample)
    }

    pub fn complete_regeneration(
        &mut self,
        new_version_id: VersionId,
        generated_payload: ObservedStructure,
        generation: GenerationMetadata,
        completed_at_ms: i64,
    ) -> Result<RegenerationReceipt, WorkbenchError> {
        let (parent_version_id, sample_id) = match self.regeneration.clone() {
            Some(RegenerationView::AwaitingResult {
                parent_version_id,
                sample_id,
                ..
            }) => (parent_version_id, sample_id),
            Some(RegenerationView::AwaitingFeedback { .. }) => {
                return Err(WorkbenchError::FeedbackRequired);
            }
            None => return Err(WorkbenchError::NoPendingRegeneration),
        };
        let sample = self
            .feedback
            .get(&sample_id)
            .ok_or_else(|| WorkbenchError::MissingCalibrationSample(sample_id.clone()))?
            .clone();
        let version_id = {
            let version = self.archive.regenerate(RegenerationRequest {
                evidence_id: self.evidence_id.clone(),
                parent_version_id: parent_version_id.clone(),
                new_version_id,
                created_at_ms: completed_at_ms,
                feedback: sample.feedback.to_user_feedback()?,
                generation,
                tree_payload: generated_payload,
            })?;
            version.version_id.clone()
        };
        self.operation_log.append(
            completed_at_ms,
            OperationEvent::VersionGenerated {
                evidence_id: self.evidence_id.clone(),
                version_id: version_id.clone(),
                parent_version_id: parent_version_id.clone(),
                sample_id: sample_id.clone(),
            },
        )?;
        self.regeneration = None;
        Ok(RegenerationReceipt {
            evidence_id: self.evidence_id.clone(),
            parent_version_id,
            version_id,
            sample_id,
        })
    }

    pub fn cancel_regeneration(
        &mut self,
        cancelled_at_ms: i64,
    ) -> Result<Option<FeedbackSampleId>, WorkbenchError> {
        let (parent_version_id, sample_id) = match self.regeneration.clone() {
            Some(RegenerationView::AwaitingFeedback {
                parent_version_id, ..
            }) => (parent_version_id, None),
            Some(RegenerationView::AwaitingResult {
                parent_version_id,
                sample_id,
                ..
            }) => (parent_version_id, Some(sample_id)),
            None => return Err(WorkbenchError::NoPendingRegeneration),
        };
        self.operation_log.append(
            cancelled_at_ms,
            OperationEvent::RegenerationCancelled {
                evidence_id: self.evidence_id.clone(),
                parent_version_id,
                sample_id: sample_id.clone(),
            },
        )?;
        self.regeneration = None;
        Ok(sample_id)
    }

    pub fn switch_version(
        &mut self,
        version_id: &VersionId,
        switched_at_ms: i64,
    ) -> Result<(), WorkbenchError> {
        let from_version_id = self.current_identity().map(|(version_id, _)| version_id)?;
        self.archive.switch_version(&self.evidence_id, version_id)?;
        self.operation_log.append(
            switched_at_ms,
            OperationEvent::VersionSwitched {
                evidence_id: self.evidence_id.clone(),
                from_version_id,
                to_version_id: version_id.clone(),
                rollback: false,
            },
        )?;
        Ok(())
    }

    pub fn rollback_to_version(
        &mut self,
        version_id: &VersionId,
        rolled_back_at_ms: i64,
    ) -> Result<(), WorkbenchError> {
        let evidence = self.evidence()?;
        let current_id = evidence
            .versions()
            .current_version_id()
            .ok_or(WorkbenchError::NoCurrentVersion)?
            .clone();
        if version_id == &current_id || !evidence.versions().is_ancestor(version_id, &current_id) {
            return Err(WorkbenchError::RollbackTargetNotAncestor {
                current: current_id,
                target: version_id.clone(),
            });
        }
        self.archive.switch_version(&self.evidence_id, version_id)?;
        self.operation_log.append(
            rolled_back_at_ms,
            OperationEvent::VersionSwitched {
                evidence_id: self.evidence_id.clone(),
                from_version_id: current_id,
                to_version_id: version_id.clone(),
                rollback: true,
            },
        )?;
        Ok(())
    }

    pub fn compare_versions(
        &self,
        left: &VersionId,
        right: &VersionId,
    ) -> Result<VersionComparison, WorkbenchError> {
        Ok(self.evidence()?.versions().compare(left, right)?)
    }

    pub fn set_version_status(
        &mut self,
        version_id: &VersionId,
        status: VersionStatus,
        changed_at_ms: i64,
    ) -> Result<(), WorkbenchError> {
        self.archive
            .set_version_status(&self.evidence_id, version_id, status)?;
        self.operation_log.append(
            changed_at_ms,
            OperationEvent::VersionStatusChanged {
                evidence_id: self.evidence_id.clone(),
                version_id: version_id.clone(),
                status,
            },
        )?;
        Ok(())
    }

    pub fn dismiss_conflict(
        &mut self,
        operation_id: &str,
        dismissed_at_ms: i64,
    ) -> Result<(), WorkbenchError> {
        let (version_id, _) = self.current_identity()?;
        self.archive
            .dismiss_conflict(&self.evidence_id, &version_id, operation_id)?;
        self.operation_log.append(
            dismissed_at_ms,
            OperationEvent::ConflictDismissed {
                evidence_id: self.evidence_id.clone(),
                version_id,
                operation_id: operation_id.to_owned(),
            },
        )?;
        Ok(())
    }

    pub fn view(&self) -> Result<WorkbenchView, WorkbenchError> {
        let evidence = self.evidence()?;
        let current = evidence
            .versions()
            .current()
            .ok_or(WorkbenchError::NoCurrentVersion)?;
        let mut versions = Vec::new();
        for version in evidence.versions().versions() {
            versions.push(VersionHistoryItem {
                version_id: version.version_id.clone(),
                parent_version_id: version.parent_version_id.clone(),
                children: evidence
                    .versions()
                    .children(&version.version_id)
                    .into_iter()
                    .map(|child| child.version_id.clone())
                    .collect(),
                depth: version.depth,
                created_at_ms: version.created_at_ms,
                status: version.status,
                is_current: version.version_id == current.version_id,
                feedback: version.feedback.clone(),
                target_count: version.tree_payload.nodes.len(),
                unknown_count: version.tree_payload.unknowns.len(),
            });
        }
        let conflicts = evidence
            .pending_conflicts(&current.version_id)
            .iter()
            .map(|conflict| ConflictReviewItem {
                operation_id: conflict.operation_id.clone(),
                reason: conflict.reason.clone(),
                choices: vec![ConflictResolution::DismissNotApplied],
            })
            .collect();
        let version_limit =
            (evidence.versions().len() >= MAX_VERSION_NODES).then(VersionLimitView::new);
        let expanded_targets = self
            .expanded
            .get(&current.version_id)
            .cloned()
            .unwrap_or_default();
        let has_existing_hierarchy = current
            .tree_payload
            .nodes
            .values()
            .any(|node| node.parent_id.is_some());
        let controls = WorkbenchControls {
            expand_existing: has_existing_hierarchy,
            collapse_existing: !expanded_targets.is_empty(),
            regenerate_tree: self.regeneration.is_none() && version_limit.is_none(),
            expand_label: EXPAND_EXISTING_LABEL.into(),
            collapse_label: COLLAPSE_EXISTING_LABEL.into(),
            regenerate_label: REGENERATE_TREE_LABEL.into(),
        };
        Ok(WorkbenchView {
            evidence_id: self.evidence_id.clone(),
            current_version_id: current.version_id.clone(),
            versions,
            expanded_targets,
            regeneration: self.regeneration.clone(),
            conflicts,
            version_limit,
            controls,
        })
    }

    fn evidence(&self) -> Result<&supernova_archive::ArchivedEvidence, ArchiveError> {
        self.archive
            .get(&self.evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(self.evidence_id.clone()))
    }

    fn current_identity(&self) -> Result<(VersionId, &BaseTreeVersion), WorkbenchError> {
        let evidence = self.evidence()?;
        let current = evidence
            .versions()
            .current()
            .ok_or(WorkbenchError::NoCurrentVersion)?;
        Ok((current.version_id.clone(), current))
    }
}

impl WorkbenchSnapshot {
    fn validate(&self) -> Result<(), WorkbenchError> {
        let evidence = self
            .archive
            .get(&self.evidence_id)
            .ok_or_else(|| ArchiveError::UnknownEvidence(self.evidence_id.clone()))?;
        let versions = evidence.versions();
        if versions.current().is_none() {
            return Err(WorkbenchError::NoCurrentVersion);
        }
        for (version_id, targets) in &self.expanded {
            let version = versions
                .get(version_id)
                .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
            for target_id in targets {
                if !version.tree_payload.nodes.contains_key(target_id) {
                    return Err(WorkbenchError::UnknownNode(target_id.clone()));
                }
                let has_children = version
                    .tree_payload
                    .nodes
                    .values()
                    .any(|node| node.parent_id.as_deref() == Some(target_id.as_str()));
                if !has_children {
                    return Err(WorkbenchError::NodeHasNoChildren(target_id.clone()));
                }
            }
        }
        for sample in self.feedback.samples() {
            if sample.evidence_id != self.evidence_id {
                return Err(WorkbenchError::SampleEvidenceMismatch(
                    sample.sample_id.clone(),
                ));
            }
            if versions.get(&sample.parent_version_id).is_none() {
                return Err(VersionError::UnknownVersion(sample.parent_version_id.clone()).into());
            }
        }
        if let Some(regeneration) = &self.regeneration {
            let (evidence_id, parent_version_id, sample_id) = match regeneration {
                RegenerationView::AwaitingFeedback {
                    evidence_id,
                    parent_version_id,
                    ..
                } => (evidence_id, parent_version_id, None),
                RegenerationView::AwaitingResult {
                    evidence_id,
                    parent_version_id,
                    sample_id,
                    ..
                } => (evidence_id, parent_version_id, Some(sample_id)),
            };
            if evidence_id != &self.evidence_id {
                return Err(WorkbenchError::PendingEvidenceMismatch);
            }
            if versions.get(parent_version_id).is_none() {
                return Err(VersionError::UnknownVersion(parent_version_id.clone()).into());
            }
            if let Some(sample_id) = sample_id {
                let sample = self
                    .feedback
                    .get(sample_id)
                    .ok_or_else(|| WorkbenchError::MissingCalibrationSample(sample_id.clone()))?;
                if &sample.parent_version_id != parent_version_id {
                    return Err(WorkbenchError::PendingSampleMismatch(sample_id.clone()));
                }
            }
        }
        let mut last_statuses = BTreeMap::new();
        let mut last_switch = None;
        let mut feedback_log_times = BTreeMap::new();
        let mut generated_log_times = BTreeMap::new();
        for entry in self.operation_log.entries() {
            self.validate_log_event(&entry.event, versions)?;
            match &entry.event {
                OperationEvent::VersionStatusChanged {
                    version_id, status, ..
                } => {
                    last_statuses.insert(version_id.clone(), *status);
                }
                OperationEvent::VersionSwitched { to_version_id, .. } => {
                    last_switch = Some(to_version_id.clone());
                }
                OperationEvent::VersionGenerated { version_id, .. } => {
                    last_switch = Some(version_id.clone());
                    if generated_log_times
                        .insert(version_id.clone(), entry.recorded_at_ms)
                        .is_some()
                    {
                        return Err(WorkbenchError::OperationLogMismatch(format!(
                            "duplicate generation event for {version_id}"
                        )));
                    }
                }
                OperationEvent::FeedbackSubmitted { sample_id, .. }
                    if feedback_log_times.contains_key(sample_id) =>
                {
                    return Err(WorkbenchError::OperationLogMismatch(format!(
                        "duplicate feedback event for {sample_id}"
                    )));
                }
                OperationEvent::FeedbackSubmitted { sample_id, .. } => {
                    feedback_log_times.insert(sample_id.clone(), entry.recorded_at_ms);
                }
                _ => {}
            }
        }
        if feedback_log_times.len() != self.feedback.len() {
            return Err(WorkbenchError::OperationLogMismatch(
                "feedback sample/event cardinality".into(),
            ));
        }
        for sample in self.feedback.samples() {
            let logged_at = feedback_log_times.get(&sample.sample_id).ok_or_else(|| {
                WorkbenchError::OperationLogMismatch(format!(
                    "feedback event for orphan sample {}",
                    sample.sample_id
                ))
            })?;
            if *logged_at != sample.submitted_at_ms {
                return Err(WorkbenchError::OperationLogMismatch(format!(
                    "submission time for sample {}",
                    sample.sample_id
                )));
            }
        }
        for (version_id, logged_at) in generated_log_times {
            let version = versions
                .get(&version_id)
                .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
            if version.created_at_ms != logged_at {
                return Err(WorkbenchError::OperationLogMismatch(format!(
                    "generation time for version {version_id}"
                )));
            }
        }
        for (version_id, logged_status) in last_statuses {
            let version = versions
                .get(&version_id)
                .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
            if version.status != logged_status {
                return Err(WorkbenchError::OperationLogMismatch(format!(
                    "status for {version_id}"
                )));
            }
        }
        if let Some(version_id) = last_switch
            && versions.current_version_id() != Some(&version_id)
        {
            return Err(WorkbenchError::OperationLogMismatch(
                "final current version".into(),
            ));
        }
        Ok(())
    }

    fn validate_log_event(
        &self,
        event: &OperationEvent,
        versions: &supernova_versioning::VersionTree,
    ) -> Result<(), WorkbenchError> {
        match event {
            OperationEvent::FeedbackSubmitted {
                sample_id,
                evidence_id,
                parent_version_id,
                reasons,
                free_text,
            } => {
                self.require_log_evidence(evidence_id)?;
                if versions.get(parent_version_id).is_none() {
                    return Err(VersionError::UnknownVersion(parent_version_id.clone()).into());
                }
                let sample = self
                    .feedback
                    .get(sample_id)
                    .ok_or_else(|| WorkbenchError::MissingCalibrationSample(sample_id.clone()))?;
                if &sample.evidence_id != evidence_id
                    || &sample.parent_version_id != parent_version_id
                    || &sample.feedback.reasons != reasons
                    || &sample.feedback.free_text != free_text
                {
                    return Err(WorkbenchError::OperationLogMismatch(format!(
                        "feedback sample {sample_id}"
                    )));
                }
            }
            OperationEvent::VersionGenerated {
                evidence_id,
                version_id,
                parent_version_id,
                sample_id,
            } => {
                self.require_log_evidence(evidence_id)?;
                let version = versions
                    .get(version_id)
                    .ok_or_else(|| VersionError::UnknownVersion(version_id.clone()))?;
                if versions.get(parent_version_id).is_none() {
                    return Err(VersionError::UnknownVersion(parent_version_id.clone()).into());
                }
                let sample = self
                    .feedback
                    .get(sample_id)
                    .ok_or_else(|| WorkbenchError::MissingCalibrationSample(sample_id.clone()))?;
                let expected_feedback = sample.feedback.to_user_feedback()?;
                if &version.evidence_id != evidence_id
                    || version.parent_version_id.as_ref() != Some(parent_version_id)
                    || &sample.evidence_id != evidence_id
                    || &sample.parent_version_id != parent_version_id
                    || version.feedback.as_ref() != Some(&expected_feedback)
                {
                    return Err(WorkbenchError::OperationLogMismatch(format!(
                        "generated version {version_id}"
                    )));
                }
            }
            OperationEvent::VersionStatusChanged {
                evidence_id,
                version_id,
                ..
            } => {
                self.require_log_evidence(evidence_id)?;
                if versions.get(version_id).is_none() {
                    return Err(VersionError::UnknownVersion(version_id.clone()).into());
                }
            }
            OperationEvent::VersionSwitched {
                evidence_id,
                from_version_id,
                to_version_id,
                ..
            } => {
                self.require_log_evidence(evidence_id)?;
                if versions.get(from_version_id).is_none() {
                    return Err(VersionError::UnknownVersion(from_version_id.clone()).into());
                }
                if versions.get(to_version_id).is_none() {
                    return Err(VersionError::UnknownVersion(to_version_id.clone()).into());
                }
            }
            OperationEvent::ConflictDismissed {
                evidence_id,
                version_id,
                operation_id,
            } => {
                self.require_log_evidence(evidence_id)?;
                if versions.get(version_id).is_none() {
                    return Err(VersionError::UnknownVersion(version_id.clone()).into());
                }
                let evidence = self
                    .archive
                    .get(&self.evidence_id)
                    .ok_or_else(|| ArchiveError::UnknownEvidence(self.evidence_id.clone()))?;
                if evidence
                    .pending_conflicts(version_id)
                    .iter()
                    .any(|conflict| &conflict.operation_id == operation_id)
                {
                    return Err(WorkbenchError::OperationLogMismatch(format!(
                        "dismissed conflict {operation_id}"
                    )));
                }
            }
            OperationEvent::RegenerationCancelled {
                evidence_id,
                parent_version_id,
                sample_id,
            } => {
                self.require_log_evidence(evidence_id)?;
                if versions.get(parent_version_id).is_none() {
                    return Err(VersionError::UnknownVersion(parent_version_id.clone()).into());
                }
                if let Some(sample_id) = sample_id {
                    let sample = self.feedback.get(sample_id).ok_or_else(|| {
                        WorkbenchError::MissingCalibrationSample(sample_id.clone())
                    })?;
                    if &sample.parent_version_id != parent_version_id {
                        return Err(WorkbenchError::OperationLogMismatch(format!(
                            "cancelled sample {sample_id}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn require_log_evidence(&self, evidence_id: &EvidenceId) -> Result<(), WorkbenchError> {
        if evidence_id != &self.evidence_id {
            return Err(WorkbenchError::OperationLogEvidenceMismatch);
        }
        Ok(())
    }
}

impl TryFrom<WorkbenchSnapshotWire> for WorkbenchSnapshot {
    type Error = WorkbenchError;

    fn try_from(wire: WorkbenchSnapshotWire) -> Result<Self, Self::Error> {
        let snapshot = Self {
            archive: wire.archive,
            evidence_id: wire.evidence_id,
            expanded: wire.expanded,
            regeneration: wire.regeneration,
            feedback: wire.feedback,
            operation_log: wire.operation_log,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }
}

impl From<WorkbenchSnapshot> for WorkbenchSnapshotWire {
    fn from(snapshot: WorkbenchSnapshot) -> Self {
        Self {
            archive: snapshot.archive,
            evidence_id: snapshot.evidence_id,
            expanded: snapshot.expanded,
            regeneration: snapshot.regeneration,
            feedback: snapshot.feedback,
            operation_log: snapshot.operation_log,
        }
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum WorkbenchError {
    #[error("regeneration request id must not be empty")]
    EmptyRequestId,
    #[error("evidence has no current tree version")]
    NoCurrentVersion,
    #[error("node does not exist in the current tree: {0}")]
    UnknownNode(String),
    #[error("node has no existing children to expand or collapse: {0}")]
    NodeHasNoChildren(String),
    #[error("another regeneration is already waiting for feedback or a result")]
    RegenerationInProgress,
    #[error("no regeneration feedback prompt is active")]
    NoFeedbackPrompt,
    #[error("regeneration feedback was already submitted")]
    FeedbackAlreadySubmitted,
    #[error("regeneration requires user feedback before a new tree can be generated")]
    FeedbackRequired,
    #[error("no regeneration is waiting for a generated tree")]
    NoPendingRegeneration,
    #[error("calibration sample is missing: {0}")]
    MissingCalibrationSample(FeedbackSampleId),
    #[error("calibration sample belongs to different evidence: {0}")]
    SampleEvidenceMismatch(FeedbackSampleId),
    #[error("pending regeneration belongs to different evidence")]
    PendingEvidenceMismatch,
    #[error("pending regeneration does not match its calibration sample: {0}")]
    PendingSampleMismatch(FeedbackSampleId),
    #[error("operation log contains a different evidence id")]
    OperationLogEvidenceMismatch,
    #[error("operation log does not match authoritative state: {0}")]
    OperationLogMismatch(String),
    #[error("rollback target {target} is not a strict ancestor of current version {current}")]
    RollbackTargetNotAncestor {
        current: VersionId,
        target: VersionId,
    },
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error(transparent)]
    Feedback(#[from] FeedbackError),
    #[error(transparent)]
    Version(#[from] VersionError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_corrections::{
        CorrectionLayer, CorrectionOperation, CorrectionRecord, CorrectionSource, PatchId,
    };
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
    use supernova_model::Provenance;
    use supernova_structure::{NormalizedRect, ObservedNode, Visibility};

    fn snapshot() -> EvidenceSnapshot {
        let frame_id = FrameId::new("frame-1").unwrap();
        EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id,
                captured_at_ms: 1,
                width: 1000,
                height: 800,
                scale: 2.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: "hash-1".into(),
                asset_ref: "assets/frame-1.png".into(),
            }],
            1,
            "privacy-v1",
        )
        .unwrap()
    }

    fn node(
        snapshot: &EvidenceSnapshot,
        id: &str,
        parent_id: Option<&str>,
        role: &str,
        label: Option<&str>,
        bbox: NormalizedRect,
    ) -> ObservedNode {
        ObservedNode {
            target_id: id.into(),
            frame_id: snapshot.primary_frame_id().clone(),
            parent_id: parent_id.map(str::to_owned),
            z_index: 0,
            role: role.into(),
            label: label.map(str::to_owned),
            state: Some("enabled".into()),
            bbox,
            mask_ref: format!("assets/{id}.mask.png"),
            crop_ref: format!("assets/{id}.crop.png"),
            visibility: Visibility::Visible,
            visible_ratio: 1.0,
            occluded_by: Vec::new(),
            provenance: Provenance::Observed,
            confidence: 0.99,
        }
    }

    fn structure(
        snapshot: &EvidenceSnapshot,
        role: &str,
        label: &str,
        extra_target: bool,
    ) -> ObservedStructure {
        let mut structure = ObservedStructure::new(
            snapshot.evidence_id().clone(),
            snapshot.primary_frame_id().clone(),
            "test-engine",
        );
        structure
            .insert_node(node(
                snapshot,
                "root",
                None,
                "window",
                Some("Main"),
                NormalizedRect::full(),
            ))
            .unwrap();
        structure
            .insert_node(node(
                snapshot,
                "container",
                Some("root"),
                "group",
                Some("Order"),
                NormalizedRect::new(0.0, 0.0, 0.5, 0.5).unwrap(),
            ))
            .unwrap();
        structure
            .insert_node(node(
                snapshot,
                "button",
                Some("container"),
                role,
                Some(label),
                NormalizedRect::new(0.0, 0.0, 0.25, 0.25).unwrap(),
            ))
            .unwrap();
        if extra_target {
            structure
                .insert_node(node(
                    snapshot,
                    "new-detail",
                    Some("container"),
                    "text",
                    Some("Order detail"),
                    NormalizedRect::new(0.25, 0.0, 0.5, 0.25).unwrap(),
                ))
                .unwrap();
        }
        structure
    }

    fn generation(at_ms: i64) -> GenerationMetadata {
        GenerationMetadata {
            model_version: "model-1".into(),
            pipeline_version: "pipeline-1".into(),
            generated_at_ms: at_ms,
        }
    }

    fn base_archive() -> (EvidenceArchive, EvidenceSnapshot, EvidenceId) {
        let snapshot = snapshot();
        let evidence_id = snapshot.evidence_id().clone();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(snapshot.clone()).unwrap();
        archive
            .create_root(
                &evidence_id,
                VersionId::new("v1").unwrap(),
                1,
                generation(1),
                structure(&snapshot, "button", "Save", false),
            )
            .unwrap();
        (archive, snapshot, evidence_id)
    }

    fn feedback() -> RegenerationFeedback {
        RegenerationFeedback::new(
            [RegenerationReason::TooCoarse],
            Some("split the order container"),
        )
        .unwrap()
    }

    struct RegenerateCase<'a> {
        snapshot: &'a EvidenceSnapshot,
        parent: &'a str,
        version: &'a str,
        sample: &'a str,
        request: &'a str,
        at_ms: i64,
        generated: ObservedStructure,
    }

    fn regenerate(workbench: &mut Workbench, case: RegenerateCase<'_>) -> VersionId {
        assert!(matches!(
            workbench
                .begin_regeneration(
                    RegenerationRequestId::new(case.request).unwrap(),
                    VersionId::new(case.parent).unwrap(),
                )
                .unwrap(),
            RegenerationStart::FeedbackRequired(_)
        ));
        workbench
            .submit_regeneration_feedback(
                FeedbackSampleId::new(case.sample).unwrap(),
                feedback(),
                case.at_ms,
            )
            .unwrap();
        let version_id = VersionId::new(case.version).unwrap();
        workbench
            .complete_regeneration(
                version_id.clone(),
                case.generated,
                generation(case.at_ms),
                case.at_ms + 1,
            )
            .unwrap();
        assert_eq!(case.snapshot.evidence_id(), &workbench.evidence_id);
        version_id
    }

    #[test]
    fn expand_and_collapse_only_change_view_state() {
        let (archive, _, evidence_id) = base_archive();
        let baseline = archive
            .get(&evidence_id)
            .unwrap()
            .versions()
            .current()
            .unwrap()
            .clone();
        let mut workbench = Workbench::new(archive, evidence_id.clone()).unwrap();
        let initial_view = workbench.view().unwrap();
        assert!(initial_view.controls.expand_existing);
        assert!(!initial_view.controls.collapse_existing);

        workbench.expand_node("container").unwrap();
        let view = workbench.view().unwrap();
        assert!(view.expanded_targets.contains("container"));
        assert_eq!(
            workbench
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .len(),
            1
        );
        assert_eq!(
            workbench
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .current()
                .unwrap(),
            &baseline
        );
        assert!(workbench.operation_log().entries().is_empty());
        assert_eq!(view.controls.expand_label, EXPAND_EXISTING_LABEL);
        assert_eq!(view.controls.regenerate_label, REGENERATE_TREE_LABEL);
        assert!(view.controls.expand_existing);
        assert!(view.controls.collapse_existing);
        let expanded_snapshot = serde_json::to_value(workbench.snapshot()).unwrap();
        assert!(serde_json::from_value::<WorkbenchSnapshot>(expanded_snapshot).is_ok());
        let mut invalid_expansion = serde_json::to_value(workbench.snapshot()).unwrap();
        invalid_expansion["expanded"]["v1"] = serde_json::json!(["button"]);
        assert!(serde_json::from_value::<WorkbenchSnapshot>(invalid_expansion).is_err());

        assert_eq!(
            workbench.expand_node("button"),
            Err(WorkbenchError::NodeHasNoChildren("button".into()))
        );
        workbench.collapse_node("container").unwrap();
        assert!(workbench.view().unwrap().expanded_targets.is_empty());
        assert_eq!(
            workbench
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .len(),
            1
        );
    }

    #[test]
    fn regeneration_requires_feedback_and_reuses_frozen_evidence() {
        let (archive, snapshot, evidence_id) = base_archive();
        let mut workbench = Workbench::new(archive, evidence_id.clone()).unwrap();
        let before = workbench
            .archive()
            .get(&evidence_id)
            .unwrap()
            .snapshot()
            .clone();

        let start = workbench
            .begin_regeneration(
                RegenerationRequestId::new("req-1").unwrap(),
                VersionId::new("v1").unwrap(),
            )
            .unwrap();
        assert!(matches!(start, RegenerationStart::FeedbackRequired(_)));
        assert_eq!(
            workbench.complete_regeneration(
                VersionId::new("v2").unwrap(),
                structure(&snapshot, "button", "Publish", false),
                generation(2),
                2,
            ),
            Err(WorkbenchError::FeedbackRequired)
        );

        let sample = workbench
            .submit_regeneration_feedback(FeedbackSampleId::new("sample-1").unwrap(), feedback(), 3)
            .unwrap();
        assert_eq!(workbench.feedback_ledger().len(), 1);
        assert_eq!(
            workbench
                .archive()
                .get(&evidence_id)
                .unwrap()
                .versions()
                .len(),
            1
        );

        let receipt = workbench
            .complete_regeneration(
                VersionId::new("v2").unwrap(),
                structure(&snapshot, "button", "Publish", true),
                generation(4),
                4,
            )
            .unwrap();
        assert_eq!(receipt.parent_version_id, VersionId::new("v1").unwrap());
        assert_eq!(receipt.sample_id, sample.sample_id);
        let evidence = workbench.archive().get(&evidence_id).unwrap();
        assert_eq!(evidence.snapshot(), &before);
        assert_eq!(evidence.versions().len(), 2);
        let v2 = evidence
            .versions()
            .get(&VersionId::new("v2").unwrap())
            .unwrap();
        assert_eq!(v2.evidence_id, evidence_id);
        assert_eq!(v2.feedback.as_ref().unwrap().summary, "too_coarse");
        assert_eq!(workbench.operation_log().entries().len(), 2);
        assert!(matches!(
            workbench.operation_log().entries()[1].event,
            OperationEvent::VersionGenerated { .. }
        ));
        let encoded = serde_json::to_string(&workbench.snapshot()).unwrap();
        let decoded: WorkbenchSnapshot = serde_json::from_str(&encoded).unwrap();
        let restored = Workbench::from_snapshot(decoded).unwrap();
        assert_eq!(restored.feedback_ledger().len(), 1);
        assert_eq!(restored.operation_log().entries().len(), 2);
        assert_eq!(restored.view().unwrap(), workbench.view().unwrap());

        let mut tampered = serde_json::to_value(workbench.snapshot()).unwrap();
        tampered["operation_log"]["entries"][0]["event"]["free_text"] =
            serde_json::json!("different feedback");
        assert!(serde_json::from_value::<WorkbenchSnapshot>(tampered).is_err());

        let mut orphan = serde_json::to_value(workbench.snapshot()).unwrap();
        let mut orphan_sample = orphan["feedback"]["samples"]["sample-1"].clone();
        orphan_sample["sample_id"] = serde_json::json!("orphan-sample");
        orphan["feedback"]["samples"]["orphan-sample"] = orphan_sample;
        assert!(serde_json::from_value::<WorkbenchSnapshot>(orphan).is_err());

        let mut feedback_time = serde_json::to_value(workbench.snapshot()).unwrap();
        feedback_time["feedback"]["samples"]["sample-1"]["submitted_at_ms"] =
            serde_json::json!(999);
        assert!(serde_json::from_value::<WorkbenchSnapshot>(feedback_time).is_err());

        let mut generation_time = serde_json::to_value(workbench.snapshot()).unwrap();
        generation_time["archive"]["records"]
            .get_mut(evidence_id.as_str())
            .unwrap()["versions"]["nodes"]["v2"]["created_at_ms"] = serde_json::json!(999);
        assert!(serde_json::from_value::<WorkbenchSnapshot>(generation_time).is_err());

        let mut restored = restored;
        let current = VersionId::new("v2").unwrap();
        assert!(matches!(
            restored
                .begin_regeneration(
                    RegenerationRequestId::new("cancel-empty").unwrap(),
                    current.clone(),
                )
                .unwrap(),
            RegenerationStart::FeedbackRequired(_)
        ));
        assert_eq!(restored.cancel_regeneration(6).unwrap(), None);
        assert!(restored.view().unwrap().regeneration.is_none());

        assert!(matches!(
            restored
                .begin_regeneration(
                    RegenerationRequestId::new("cancel-sample").unwrap(),
                    current
                )
                .unwrap(),
            RegenerationStart::FeedbackRequired(_)
        ));
        restored
            .submit_regeneration_feedback(
                FeedbackSampleId::new("sample-cancelled").unwrap(),
                feedback(),
                7,
            )
            .unwrap();
        assert_eq!(
            restored.cancel_regeneration(8).unwrap(),
            Some(FeedbackSampleId::new("sample-cancelled").unwrap())
        );
        assert_eq!(restored.feedback_ledger().len(), 2);
        assert!(restored.view().unwrap().regeneration.is_none());
        assert!(
            restored.operation_log().entries().iter().any(|entry| {
                matches!(entry.event, OperationEvent::RegenerationCancelled { .. })
            })
        );
    }

    #[test]
    fn version_history_supports_branch_compare_rollback_and_limit_gate() {
        let (archive, snapshot, evidence_id) = base_archive();
        let mut workbench = Workbench::new(archive, evidence_id).unwrap();
        let v1 = VersionId::new("v1").unwrap();
        let v2 = regenerate(
            &mut workbench,
            RegenerateCase {
                snapshot: &snapshot,
                parent: "v1",
                version: "v2",
                sample: "sample-v2",
                request: "req-v2",
                at_ms: 10,
                generated: structure(&snapshot, "button", "Publish", false),
            },
        );
        workbench.switch_version(&v1, 12).unwrap();
        let v3 = regenerate(
            &mut workbench,
            RegenerateCase {
                snapshot: &snapshot,
                parent: "v1",
                version: "v3",
                sample: "sample-v3",
                request: "req-v3",
                at_ms: 13,
                generated: structure(&snapshot, "button", "Save", true),
            },
        );
        let branch_snapshot = serde_json::to_value(workbench.snapshot()).unwrap();
        let decoded: WorkbenchSnapshot = serde_json::from_value(branch_snapshot).unwrap();
        let restored = Workbench::from_snapshot(decoded).unwrap();
        assert_eq!(
            restored.view().unwrap().current_version_id,
            v3,
            "switch/rollback followed by regeneration must restore its new current version"
        );

        let view = workbench.view().unwrap();
        let v1_item = view
            .versions
            .iter()
            .find(|version| version.version_id == v1)
            .unwrap();
        assert_eq!(v1_item.children, vec![v2.clone(), v3.clone()]);
        let comparison = workbench.compare_versions(&v1, &v3).unwrap();
        assert!(comparison.added_targets.contains(&"new-detail".to_owned()));

        workbench.rollback_to_version(&v1, 20).unwrap();
        assert_eq!(workbench.view().unwrap().current_version_id, v1);
        assert!(
            workbench
                .archive()
                .get(&workbench.evidence_id)
                .unwrap()
                .versions()
                .get(&v3)
                .is_some()
        );
        assert_eq!(
            workbench.rollback_to_version(&v2, 21),
            Err(WorkbenchError::RollbackTargetNotAncestor {
                current: v1.clone(),
                target: v2.clone(),
            })
        );
        workbench.switch_version(&v3, 22).unwrap();
        workbench
            .set_version_status(&v3, VersionStatus::Accepted, 23)
            .unwrap();
        assert!(workbench.operation_log().entries().iter().any(|entry| {
            matches!(
                entry.event,
                OperationEvent::VersionStatusChanged {
                    status: VersionStatus::Accepted,
                    ..
                }
            )
        }));

        for index in 4..=8 {
            let version = format!("v{index}");
            let sample = format!("sample-v{index}");
            let request = format!("req-v{index}");
            regenerate(
                &mut workbench,
                RegenerateCase {
                    snapshot: &snapshot,
                    parent: "v1",
                    version: &version,
                    sample: &sample,
                    request: &request,
                    at_ms: 30 + i64::from(index),
                    generated: structure(&snapshot, "button", "Save", index % 2 == 0),
                },
            );
        }
        let limit = workbench
            .begin_regeneration(RegenerationRequestId::new("req-v9").unwrap(), v1)
            .unwrap();
        let RegenerationStart::LimitReached(limit) = limit else {
            panic!("expected version limit");
        };
        assert_eq!(limit.current_nodes, 8);
        assert!(limit.actions.contains(&VersionLimitAction::CompareVersions));
        assert!(limit.actions.contains(&VersionLimitAction::ExportEvidence));
        assert!(!format!("{limit:?}").to_ascii_lowercase().contains("delete"));
        assert_eq!(workbench.view().unwrap().versions.len(), 8);
    }

    #[test]
    fn conflict_resolution_is_explicit_per_item_and_logged() {
        let snapshot = snapshot();
        let evidence_id = snapshot.evidence_id().clone();
        let v1 = VersionId::new("v1").unwrap();
        let v2 = VersionId::new("v2").unwrap();
        let mut archive = EvidenceArchive::default();
        archive.insert_snapshot(snapshot.clone()).unwrap();
        archive
            .create_root(
                &evidence_id,
                v1.clone(),
                1,
                generation(1),
                structure(&snapshot, "button", "Save", false),
            )
            .unwrap();
        let source = CorrectionLayer::new(
            PatchId::new("patch-1").unwrap(),
            v1.clone(),
            vec![
                CorrectionRecord {
                    operation_id: "op-rename".into(),
                    operation: CorrectionOperation::Rename {
                        target_id: "button".into(),
                        before_label: Some("Save".into()),
                        after_label: "Submit".into(),
                    },
                },
                CorrectionRecord {
                    operation_id: "op-role".into(),
                    operation: CorrectionOperation::SetRole {
                        target_id: "button".into(),
                        before_role: Some("button".into()),
                        after_role: "primary-button".into(),
                    },
                },
            ],
            CorrectionSource::User,
            2,
            Some("clarify action".into()),
        )
        .unwrap();
        archive
            .add_correction_layer(&evidence_id, source.clone())
            .unwrap();
        archive
            .regenerate(RegenerationRequest {
                evidence_id: evidence_id.clone(),
                parent_version_id: v1,
                new_version_id: v2.clone(),
                created_at_ms: 3,
                feedback: UserFeedback::new("regenerate", None).unwrap(),
                generation: generation(3),
                tree_payload: structure(&snapshot, "link", "Publish", false),
            })
            .unwrap();
        archive
            .inherit_correction_layer(
                &evidence_id,
                &source,
                v2.clone(),
                PatchId::new("patch-2").unwrap(),
                4,
            )
            .unwrap();

        let mut workbench = Workbench::new(archive, evidence_id).unwrap();
        let view = workbench.view().unwrap();
        assert_eq!(view.conflicts.len(), 2);
        assert!(
            view.conflicts
                .iter()
                .all(|conflict| conflict.choices == vec![ConflictResolution::DismissNotApplied])
        );

        workbench.dismiss_conflict("op-rename", 5).unwrap();
        assert_eq!(workbench.view().unwrap().conflicts.len(), 1);
        let mut tampered = serde_json::to_value(workbench.snapshot()).unwrap();
        let record = tampered["archive"]["records"]
            .get_mut(workbench.evidence_id.as_str())
            .unwrap();
        let conflicts = record["pending_conflicts"]["v2"].as_array_mut().unwrap();
        let mut stale = conflicts[0].clone();
        stale["operation_id"] = serde_json::json!("op-rename");
        conflicts.push(stale);
        assert!(serde_json::from_value::<WorkbenchSnapshot>(tampered).is_err());
        workbench.dismiss_conflict("op-role", 6).unwrap();
        assert!(workbench.view().unwrap().conflicts.is_empty());
        assert_eq!(workbench.operation_log().entries().len(), 2);
        assert!(matches!(
            workbench.operation_log().entries()[0].event,
            OperationEvent::ConflictDismissed { .. }
        ));
    }
}
