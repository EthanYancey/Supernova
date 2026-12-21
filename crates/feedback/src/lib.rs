use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Deserializer, Serialize};
use supernova_evidence::EvidenceId;
use supernova_versioning::{UserFeedback, VersionId, VersionStatus};
use thiserror::Error;

pub const FEEDBACK_SCHEMA_VERSION: &str = "supernova.feedback/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegenerationReason {
    TooCoarse,
    TooFine,
    WrongHierarchy,
    WrongRoleOrState,
    MissingElement,
    TooNoisy,
    Other,
}

impl RegenerationReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooCoarse => "too_coarse",
            Self::TooFine => "too_fine",
            Self::WrongHierarchy => "wrong_hierarchy",
            Self::WrongRoleOrState => "wrong_role_or_state",
            Self::MissingElement => "missing_element",
            Self::TooNoisy => "too_noisy",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "RegenerationFeedbackWire",
    into = "RegenerationFeedbackWire"
)]
pub struct RegenerationFeedback {
    pub reasons: Vec<RegenerationReason>,
    pub free_text: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RegenerationFeedbackWire {
    reasons: Vec<RegenerationReason>,
    free_text: Option<String>,
}

impl RegenerationFeedback {
    pub fn new(
        reasons: impl IntoIterator<Item = RegenerationReason>,
        free_text: Option<impl Into<String>>,
    ) -> Result<Self, FeedbackError> {
        let feedback = Self {
            reasons: reasons.into_iter().collect(),
            free_text: free_text
                .map(Into::into)
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty()),
        };
        feedback.validate()?;
        Ok(feedback)
    }

    pub fn to_user_feedback(&self) -> Result<UserFeedback, FeedbackError> {
        self.validate()?;
        let summary = if self.reasons.is_empty() {
            "free_text".to_owned()
        } else {
            self.reasons
                .iter()
                .map(|reason| reason.code())
                .collect::<Vec<_>>()
                .join(",")
        };
        UserFeedback::new(summary, self.free_text.clone()).map_err(|_| FeedbackError::Empty)
    }

    fn validate(&self) -> Result<(), FeedbackError> {
        if self.reasons.is_empty() && self.free_text.is_none() {
            return Err(FeedbackError::Empty);
        }
        let unique: BTreeSet<_> = self.reasons.iter().copied().collect();
        if unique.len() != self.reasons.len() {
            return Err(FeedbackError::DuplicateReason);
        }
        if let Some(text) = &self.free_text
            && text.trim().is_empty()
        {
            return Err(FeedbackError::EmptyFreeText);
        }
        if self.reasons.contains(&RegenerationReason::Other) && self.free_text.is_none() {
            return Err(FeedbackError::OtherRequiresDetail);
        }
        Ok(())
    }
}

impl TryFrom<RegenerationFeedbackWire> for RegenerationFeedback {
    type Error = FeedbackError;

    fn try_from(wire: RegenerationFeedbackWire) -> Result<Self, Self::Error> {
        let feedback = Self {
            reasons: wire.reasons,
            free_text: wire.free_text,
        };
        feedback.validate()?;
        Ok(feedback)
    }
}

impl From<RegenerationFeedback> for RegenerationFeedbackWire {
    fn from(feedback: RegenerationFeedback) -> Self {
        Self {
            reasons: feedback.reasons,
            free_text: feedback.free_text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct FeedbackSampleId(String);

impl<'de> Deserialize<'de> for FeedbackSampleId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl FeedbackSampleId {
    pub fn new(value: impl Into<String>) -> Result<Self, FeedbackError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(FeedbackError::EmptySampleId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for FeedbackSampleId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "CalibrationSampleWire", into = "CalibrationSampleWire")]
pub struct CalibrationSample {
    pub schema_version: String,
    pub sample_id: FeedbackSampleId,
    pub evidence_id: EvidenceId,
    pub parent_version_id: VersionId,
    pub submitted_at_ms: i64,
    pub feedback: RegenerationFeedback,
}

#[derive(Serialize, Deserialize)]
struct CalibrationSampleWire {
    schema_version: String,
    sample_id: FeedbackSampleId,
    evidence_id: EvidenceId,
    parent_version_id: VersionId,
    submitted_at_ms: i64,
    feedback: RegenerationFeedback,
}

impl CalibrationSample {
    pub fn new(
        sample_id: FeedbackSampleId,
        evidence_id: EvidenceId,
        parent_version_id: VersionId,
        submitted_at_ms: i64,
        feedback: RegenerationFeedback,
    ) -> Self {
        Self {
            schema_version: FEEDBACK_SCHEMA_VERSION.into(),
            sample_id,
            evidence_id,
            parent_version_id,
            submitted_at_ms,
            feedback,
        }
    }

    fn validate(&self) -> Result<(), FeedbackError> {
        if self.schema_version != FEEDBACK_SCHEMA_VERSION {
            return Err(FeedbackError::UnsupportedSampleSchema(
                self.schema_version.clone(),
            ));
        }
        self.feedback.validate()
    }
}

impl TryFrom<CalibrationSampleWire> for CalibrationSample {
    type Error = FeedbackError;

    fn try_from(wire: CalibrationSampleWire) -> Result<Self, Self::Error> {
        let sample = Self {
            schema_version: wire.schema_version,
            sample_id: wire.sample_id,
            evidence_id: wire.evidence_id,
            parent_version_id: wire.parent_version_id,
            submitted_at_ms: wire.submitted_at_ms,
            feedback: wire.feedback,
        };
        sample.validate()?;
        Ok(sample)
    }
}

impl From<CalibrationSample> for CalibrationSampleWire {
    fn from(sample: CalibrationSample) -> Self {
        Self {
            schema_version: sample.schema_version,
            sample_id: sample.sample_id,
            evidence_id: sample.evidence_id,
            parent_version_id: sample.parent_version_id,
            submitted_at_ms: sample.submitted_at_ms,
            feedback: sample.feedback,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FeedbackLedgerWire", into = "FeedbackLedgerWire")]
pub struct FeedbackLedger {
    samples: BTreeMap<FeedbackSampleId, CalibrationSample>,
}

#[derive(Serialize, Deserialize)]
struct FeedbackLedgerWire {
    samples: BTreeMap<FeedbackSampleId, CalibrationSample>,
}

impl FeedbackLedger {
    pub fn record(&mut self, sample: CalibrationSample) -> Result<(), FeedbackError> {
        sample.validate()?;
        if self.samples.contains_key(&sample.sample_id) {
            return Err(FeedbackError::DuplicateSample(sample.sample_id));
        }
        self.samples.insert(sample.sample_id.clone(), sample);
        Ok(())
    }

    pub fn get(&self, sample_id: &FeedbackSampleId) -> Option<&CalibrationSample> {
        self.samples.get(sample_id)
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn samples(&self) -> impl Iterator<Item = &CalibrationSample> {
        self.samples.values()
    }
}

impl TryFrom<FeedbackLedgerWire> for FeedbackLedger {
    type Error = FeedbackError;

    fn try_from(wire: FeedbackLedgerWire) -> Result<Self, Self::Error> {
        for (key, sample) in &wire.samples {
            sample.validate()?;
            if key != &sample.sample_id {
                return Err(FeedbackError::LedgerKeyMismatch(key.clone()));
            }
        }
        Ok(Self {
            samples: wire.samples,
        })
    }
}

impl From<FeedbackLedger> for FeedbackLedgerWire {
    fn from(ledger: FeedbackLedger) -> Self {
        Self {
            samples: ledger.samples,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum OperationEvent {
    FeedbackSubmitted {
        sample_id: FeedbackSampleId,
        evidence_id: EvidenceId,
        parent_version_id: VersionId,
        reasons: Vec<RegenerationReason>,
        free_text: Option<String>,
    },
    VersionGenerated {
        evidence_id: EvidenceId,
        version_id: VersionId,
        parent_version_id: VersionId,
        sample_id: FeedbackSampleId,
    },
    VersionStatusChanged {
        evidence_id: EvidenceId,
        version_id: VersionId,
        status: VersionStatus,
    },
    VersionSwitched {
        evidence_id: EvidenceId,
        from_version_id: VersionId,
        to_version_id: VersionId,
        rollback: bool,
    },
    ConflictDismissed {
        evidence_id: EvidenceId,
        version_id: VersionId,
        operation_id: String,
    },
    RegenerationCancelled {
        evidence_id: EvidenceId,
        parent_version_id: VersionId,
        sample_id: Option<FeedbackSampleId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationLogEntry {
    pub sequence: u64,
    pub recorded_at_ms: i64,
    pub event: OperationEvent,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "OperationLogWire", into = "OperationLogWire")]
pub struct OperationLog {
    entries: Vec<OperationLogEntry>,
}

#[derive(Serialize, Deserialize)]
struct OperationLogWire {
    entries: Vec<OperationLogEntry>,
}

impl OperationLog {
    pub fn append(
        &mut self,
        recorded_at_ms: i64,
        event: OperationEvent,
    ) -> Result<&OperationLogEntry, FeedbackError> {
        validate_event(&event)?;
        let sequence = u64::try_from(self.entries.len())
            .map_err(|_| FeedbackError::LogSequenceOverflow)?
            .checked_add(1)
            .ok_or(FeedbackError::LogSequenceOverflow)?;
        self.entries.push(OperationLogEntry {
            sequence,
            recorded_at_ms,
            event,
        });
        Ok(self.entries.last().expect("just appended"))
    }

    pub fn entries(&self) -> &[OperationLogEntry] {
        &self.entries
    }
}

impl TryFrom<OperationLogWire> for OperationLog {
    type Error = FeedbackError;

    fn try_from(wire: OperationLogWire) -> Result<Self, Self::Error> {
        for (index, entry) in wire.entries.iter().enumerate() {
            let expected = u64::try_from(index)
                .map_err(|_| FeedbackError::LogSequenceOverflow)?
                .checked_add(1)
                .ok_or(FeedbackError::LogSequenceOverflow)?;
            if entry.sequence != expected {
                return Err(FeedbackError::InvalidLogSequence {
                    expected,
                    actual: entry.sequence,
                });
            }
            validate_event(&entry.event)?;
        }
        Ok(Self {
            entries: wire.entries,
        })
    }
}

impl From<OperationLog> for OperationLogWire {
    fn from(log: OperationLog) -> Self {
        Self {
            entries: log.entries,
        }
    }
}

fn validate_event(event: &OperationEvent) -> Result<(), FeedbackError> {
    match event {
        OperationEvent::FeedbackSubmitted {
            sample_id,
            reasons,
            free_text,
            ..
        } => {
            RegenerationFeedback {
                reasons: reasons.clone(),
                free_text: free_text.clone(),
            }
            .validate()?;
            if sample_id.as_str().trim().is_empty() {
                return Err(FeedbackError::EmptySampleId);
            }
        }
        OperationEvent::VersionGenerated { sample_id, .. } => {
            if sample_id.as_str().trim().is_empty() {
                return Err(FeedbackError::EmptySampleId);
            }
        }
        OperationEvent::ConflictDismissed { operation_id, .. }
            if operation_id.trim().is_empty() =>
        {
            return Err(FeedbackError::EmptyOperationId);
        }
        OperationEvent::VersionStatusChanged { .. }
        | OperationEvent::VersionSwitched { .. }
        | OperationEvent::ConflictDismissed { .. }
        | OperationEvent::RegenerationCancelled { .. } => {}
    }
    Ok(())
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FeedbackError {
    #[error("regeneration feedback must include a reason or free text")]
    Empty,
    #[error("regeneration reasons must not contain duplicates")]
    DuplicateReason,
    #[error("free text must not be empty")]
    EmptyFreeText,
    #[error("reason `other` requires free text detail")]
    OtherRequiresDetail,
    #[error("feedback sample id must not be empty")]
    EmptySampleId,
    #[error("feedback sample schema is unsupported: {0}")]
    UnsupportedSampleSchema(String),
    #[error("duplicate feedback sample: {0}")]
    DuplicateSample(FeedbackSampleId),
    #[error("feedback ledger key does not match sample id: {0}")]
    LedgerKeyMismatch(FeedbackSampleId),
    #[error("operation log sequence overflow")]
    LogSequenceOverflow,
    #[error("operation log sequence is invalid: expected {expected}, got {actual}")]
    InvalidLogSequence { expected: u64, actual: u64 },
    #[error("conflict operation id must not be empty")]
    EmptyOperationId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};

    fn evidence_id() -> EvidenceId {
        let frame_id = FrameId::new("frame-1").unwrap();
        EvidenceSnapshot::freeze(
            frame_id.clone(),
            vec![EvidenceFrame {
                frame_id,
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
        .unwrap()
        .evidence_id()
        .clone()
    }

    #[test]
    fn rejects_empty_duplicate_and_incomplete_feedback() {
        assert_eq!(
            RegenerationFeedback::new(Vec::new(), None::<String>),
            Err(FeedbackError::Empty)
        );
        assert_eq!(
            RegenerationFeedback::new([RegenerationReason::Other], None::<String>),
            Err(FeedbackError::OtherRequiresDetail)
        );
        assert_eq!(
            RegenerationFeedback::new(
                [RegenerationReason::TooCoarse, RegenerationReason::TooCoarse],
                None::<String>,
            ),
            Err(FeedbackError::DuplicateReason)
        );
    }

    #[test]
    fn stores_validated_samples_and_records_ordered_local_events() {
        let feedback = RegenerationFeedback::new(
            [RegenerationReason::WrongHierarchy],
            Some("group the button under its card"),
        )
        .unwrap();
        let parent = VersionId::new("v1").unwrap();
        let evidence_id = evidence_id();
        let sample = CalibrationSample::new(
            FeedbackSampleId::new("sample-1").unwrap(),
            evidence_id.clone(),
            parent.clone(),
            10,
            feedback.clone(),
        );
        let mut ledger = FeedbackLedger::default();
        ledger.record(sample.clone()).unwrap();
        assert_eq!(ledger.get(&sample.sample_id), Some(&sample));
        assert_eq!(
            ledger.record(sample),
            Err(FeedbackError::DuplicateSample(
                FeedbackSampleId::new("sample-1").unwrap()
            ))
        );

        let mut log = OperationLog::default();
        log.append(
            11,
            OperationEvent::FeedbackSubmitted {
                sample_id: FeedbackSampleId::new("sample-1").unwrap(),
                evidence_id,
                parent_version_id: parent,
                reasons: feedback.reasons,
                free_text: feedback.free_text,
            },
        )
        .unwrap();
        let json = serde_json::to_string(&log).unwrap();
        let decoded: OperationLog = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.entries()[0].sequence, 1);
        assert!(!json.contains("screen_base64"));
        assert!(!json.contains("upload"));
    }
}
