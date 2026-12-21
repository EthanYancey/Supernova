use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};
use supernova_evidence::{EvidenceId, FrameId};
use supernova_model::Provenance;
use supernova_structure::ObservedStructure;
use thiserror::Error;

pub const TASK_SCHEMA_VERSION: &str = "supernova.task/v1";
const REQUIRED_PROVENANCE_FIELDS: [&str; 7] = [
    "goal",
    "targets",
    "operation",
    "scope",
    "forbidden",
    "completion_criteria",
    "evidence",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TaskId(String);

fn is_windows_reserved_name(value: &str) -> bool {
    let upper = value.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|number| number.len() == 1 && matches!(number.as_bytes()[0], b'1'..=b'9'))
}

impl TaskId {
    pub fn new(value: impl Into<String>) -> Result<Self, ContractError> {
        let value = value.into();
        if value.is_empty()
            || !value.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
            || is_windows_reserved_name(&value)
        {
            return Err(ContractError::InvalidTaskId(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for TaskId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl Display for TaskId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextValue {
    pub text: String,
    pub provenance: Provenance,
}

impl TextValue {
    pub fn new(text: impl Into<String>, provenance: Provenance) -> Result<Self, ContractError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(ContractError::EmptyTextValue);
        }
        Ok(Self { text, provenance })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractStatus {
    Draft,
    RequiresClarification,
    Approved,
}

impl ContractStatus {
    pub fn is_searchable(self) -> bool {
        self == Self::Approved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateSpace {
    NormalizedTopLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub fn new(width: u32, height: u32) -> Result<Self, ContractError> {
        if width == 0 || height == 0 {
            return Err(ContractError::InvalidSize);
        }
        Ok(Self { width, height })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x_min: f64,
    pub y_min: f64,
    pub x_max: f64,
    pub y_max: f64,
}

impl NormalizedRect {
    pub fn new(x_min: f64, y_min: f64, x_max: f64, y_max: f64) -> Result<Self, ContractError> {
        let rect = Self {
            x_min,
            y_min,
            x_max,
            y_max,
        };
        validate_rect(rect)?;
        Ok(rect)
    }
}

fn validate_size(size: Size) -> Result<(), ContractError> {
    Size::new(size.width, size.height).map(|_| ())
}

fn validate_rect(rect: NormalizedRect) -> Result<(), ContractError> {
    let values = [rect.x_min, rect.y_min, rect.x_max, rect.y_max];
    if values.iter().any(|value| !value.is_finite())
        || values.iter().any(|value| !(0.0..=1.0).contains(value))
        || rect.x_min >= rect.x_max
        || rect.y_min >= rect.y_max
    {
        return Err(ContractError::InvalidRect);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetCitation {
    pub target_id: String,
    pub frame_id: FrameId,
    pub bbox: NormalizedRect,
    pub mask_ref: String,
    pub crop_ref: String,
    pub evidence_hash: String,
    pub provenance: Provenance,
    pub confidence: Option<f64>,
}

impl TargetCitation {
    fn validate(&self) -> Result<(), ContractError> {
        if self.target_id.trim().is_empty() {
            return Err(ContractError::EmptyTargetId);
        }
        if self.evidence_hash.trim().is_empty() {
            return Err(ContractError::EmptyEvidenceHash);
        }
        if self.mask_ref.trim().is_empty() || self.crop_ref.trim().is_empty() {
            return Err(ContractError::EmptyTargetAssetReference);
        }
        validate_rect(self.bbox)?;
        if let Some(confidence) = self.confidence
            && (!confidence.is_finite() || !(0.0..=1.0).contains(&confidence))
        {
            return Err(ContractError::InvalidConfidence);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OperationKind {
    Inspect,
    Locate,
    Activate,
    Toggle,
    SetValue,
    Select,
    Scroll,
    Drag,
    Annotate,
    Extension { namespace: String, name: String },
}

impl OperationKind {
    fn validate(&self) -> Result<(), ContractError> {
        if let Self::Extension { namespace, name } = self
            && (namespace.trim().is_empty() || name.trim().is_empty())
        {
            return Err(ContractError::InvalidExtensionOperation);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub kind: OperationKind,
    pub target_ids: Vec<String>,
    pub description: Option<TextValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub include_target_ids: Vec<String>,
    pub exclude_target_ids: Vec<String>,
    pub description: Option<TextValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForbiddenConstraint {
    pub constraint_id: String,
    pub description: TextValue,
    pub target_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompletionCriterion {
    ObjectExists {
        target_id: String,
        provenance: Provenance,
    },
    ObjectDisappeared {
        target_id: String,
        provenance: Provenance,
    },
    TextMatches {
        target_id: String,
        expected: String,
        provenance: Provenance,
    },
    StateEquals {
        target_id: String,
        expected: String,
        provenance: Provenance,
    },
    ValueEquals {
        target_id: String,
        expected: String,
        provenance: Provenance,
    },
    ScreenshotDelta {
        region_id: String,
        expectation: String,
        provenance: Provenance,
    },
    #[serde(rename = "manual_confirmation_required")]
    ManualConfirmation {
        description: String,
        provenance: Provenance,
    },
}

impl CompletionCriterion {
    pub fn provenance(&self) -> Provenance {
        match self {
            Self::ObjectExists { provenance, .. }
            | Self::ObjectDisappeared { provenance, .. }
            | Self::TextMatches { provenance, .. }
            | Self::StateEquals { provenance, .. }
            | Self::ValueEquals { provenance, .. }
            | Self::ScreenshotDelta { provenance, .. }
            | Self::ManualConfirmation { provenance, .. } => *provenance,
        }
    }

    fn target_id(&self) -> Option<&str> {
        match self {
            Self::ObjectExists { target_id, .. }
            | Self::ObjectDisappeared { target_id, .. }
            | Self::TextMatches { target_id, .. }
            | Self::StateEquals { target_id, .. }
            | Self::ValueEquals { target_id, .. } => Some(target_id),
            Self::ScreenshotDelta { .. } | Self::ManualConfirmation { .. } => None,
        }
    }

    fn validate(&self) -> Result<(), ContractError> {
        let non_empty = match self {
            Self::ObjectExists { target_id, .. } | Self::ObjectDisappeared { target_id, .. } => {
                !target_id.trim().is_empty()
            }
            Self::TextMatches {
                target_id,
                expected,
                ..
            }
            | Self::StateEquals {
                target_id,
                expected,
                ..
            }
            | Self::ValueEquals {
                target_id,
                expected,
                ..
            } => !target_id.trim().is_empty() && !expected.trim().is_empty(),
            Self::ScreenshotDelta {
                region_id,
                expectation,
                ..
            } => !region_id.trim().is_empty() && !expectation.trim().is_empty(),
            Self::ManualConfirmation { description, .. } => !description.trim().is_empty(),
        };
        if !non_empty {
            return Err(ContractError::InvalidCompletionCriterion);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameCitation {
    pub frame_id: FrameId,
    pub frame_hash: String,
    pub captured_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvidence {
    pub evidence_id: EvidenceId,
    pub evidence_hash: String,
    pub primary_frame_id: FrameId,
    pub primary_size: Size,
    pub primary_asset_ref: String,
    pub primary_asset_sha256: String,
    pub coordinate_space: CoordinateSpace,
    pub frames: Vec<FrameCitation>,
}

impl TaskEvidence {
    fn validate(&self) -> Result<(), ContractError> {
        if self.evidence_id.as_str().trim().is_empty() {
            return Err(ContractError::EmptyEvidenceId);
        }
        if self.evidence_hash.trim().is_empty() {
            return Err(ContractError::EmptyEvidenceHash);
        }
        validate_size(self.primary_size)?;
        if self.primary_asset_ref.trim().is_empty() || self.primary_asset_sha256.trim().is_empty() {
            return Err(ContractError::EmptyPrimaryAssetReference);
        }
        if self.primary_asset_sha256.len() != 64
            || !self
                .primary_asset_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ContractError::InvalidEvidenceAssetHash);
        }
        if !self
            .frames
            .iter()
            .any(|frame| frame.frame_id == self.primary_frame_id)
        {
            return Err(ContractError::PrimaryFrameMissing);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownItem {
    pub unknown_id: String,
    pub description: String,
    pub required_for_approval: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarificationQuestion {
    pub question_id: String,
    pub prompt: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub approved_at_ms: i64,
    pub approved_by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TaskContractWire", into = "TaskContractWire")]
pub struct TaskContract {
    schema_version: String,
    contract_id: TaskId,
    status: ContractStatus,
    created_at_ms: i64,
    updated_at_ms: i64,
    goal: Option<TextValue>,
    targets: Vec<TargetCitation>,
    operation: Option<Operation>,
    scope: Option<Scope>,
    forbidden: Option<Vec<ForbiddenConstraint>>,
    completion_criteria: Vec<CompletionCriterion>,
    evidence: Option<TaskEvidence>,
    field_provenance: BTreeMap<String, Provenance>,
    unknowns: Vec<UnknownItem>,
    clarifications: Vec<ClarificationQuestion>,
    approval: Option<Approval>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TaskContractWire {
    schema_version: String,
    contract_id: TaskId,
    status: ContractStatus,
    created_at_ms: i64,
    updated_at_ms: i64,
    goal: Option<TextValue>,
    targets: Vec<TargetCitation>,
    operation: Option<Operation>,
    scope: Option<Scope>,
    forbidden: Option<Vec<ForbiddenConstraint>>,
    completion_criteria: Vec<CompletionCriterion>,
    evidence: Option<TaskEvidence>,
    field_provenance: BTreeMap<String, Provenance>,
    unknowns: Vec<UnknownItem>,
    clarifications: Vec<ClarificationQuestion>,
    approval: Option<Approval>,
}

impl TryFrom<TaskContractWire> for TaskContract {
    type Error = ContractError;

    fn try_from(wire: TaskContractWire) -> Result<Self, Self::Error> {
        let contract = Self {
            schema_version: wire.schema_version,
            contract_id: wire.contract_id,
            status: wire.status,
            created_at_ms: wire.created_at_ms,
            updated_at_ms: wire.updated_at_ms,
            goal: wire.goal,
            targets: wire.targets,
            operation: wire.operation,
            scope: wire.scope,
            forbidden: wire.forbidden,
            completion_criteria: wire.completion_criteria,
            evidence: wire.evidence,
            field_provenance: wire.field_provenance,
            unknowns: wire.unknowns,
            clarifications: wire.clarifications,
            approval: wire.approval,
        };
        contract.validate()?;
        Ok(contract)
    }
}

impl From<TaskContract> for TaskContractWire {
    fn from(contract: TaskContract) -> Self {
        Self {
            schema_version: contract.schema_version,
            contract_id: contract.contract_id,
            status: contract.status,
            created_at_ms: contract.created_at_ms,
            updated_at_ms: contract.updated_at_ms,
            goal: contract.goal,
            targets: contract.targets,
            operation: contract.operation,
            scope: contract.scope,
            forbidden: contract.forbidden,
            completion_criteria: contract.completion_criteria,
            evidence: contract.evidence,
            field_provenance: contract.field_provenance,
            unknowns: contract.unknowns,
            clarifications: contract.clarifications,
            approval: contract.approval,
        }
    }
}

impl TaskContract {
    pub fn draft(contract_id: TaskId, created_at_ms: i64) -> Self {
        Self {
            schema_version: TASK_SCHEMA_VERSION.to_owned(),
            contract_id,
            status: ContractStatus::Draft,
            created_at_ms,
            updated_at_ms: created_at_ms,
            goal: None,
            targets: Vec::new(),
            operation: None,
            scope: None,
            forbidden: None,
            completion_criteria: Vec::new(),
            evidence: None,
            field_provenance: BTreeMap::new(),
            unknowns: Vec::new(),
            clarifications: Vec::new(),
            approval: None,
        }
    }

    pub fn compile_draft(input: DraftInput) -> Self {
        let mut contract = Self::draft(input.contract_id, input.created_at_ms);
        contract.goal = input.goal;
        contract.targets = input.targets;
        contract.operation = input.operation;
        contract.scope = input.scope;
        contract.completion_criteria = input.completion_criteria;
        contract.evidence = Some(input.evidence);
        contract.field_provenance = input.field_provenance;
        contract.record_default_provenance();
        contract
    }

    pub fn schema_version(&self) -> &str {
        &self.schema_version
    }

    pub fn contract_id(&self) -> &TaskId {
        &self.contract_id
    }

    pub fn status(&self) -> ContractStatus {
        self.status
    }

    pub fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }

    pub fn updated_at_ms(&self) -> i64 {
        self.updated_at_ms
    }

    pub fn goal(&self) -> Option<&TextValue> {
        self.goal.as_ref()
    }

    pub fn targets(&self) -> &[TargetCitation] {
        &self.targets
    }

    pub fn operation(&self) -> Option<&Operation> {
        self.operation.as_ref()
    }

    pub fn scope(&self) -> Option<&Scope> {
        self.scope.as_ref()
    }

    pub fn forbidden(&self) -> Option<&[ForbiddenConstraint]> {
        self.forbidden.as_deref()
    }

    pub fn completion_criteria(&self) -> &[CompletionCriterion] {
        &self.completion_criteria
    }

    pub fn evidence(&self) -> Option<&TaskEvidence> {
        self.evidence.as_ref()
    }

    pub fn field_provenance(&self) -> &BTreeMap<String, Provenance> {
        &self.field_provenance
    }

    fn record_default_provenance(&mut self) {
        if let Some(goal) = &self.goal {
            self.field_provenance
                .entry("goal".into())
                .or_insert(goal.provenance);
        }
        if !self.targets.is_empty() {
            self.field_provenance
                .entry("targets".into())
                .or_insert(Provenance::UserProvided);
        }
        if self.operation.is_some() {
            self.field_provenance
                .entry("operation".into())
                .or_insert(Provenance::UserProvided);
        }
        if self.scope.is_some() {
            self.field_provenance
                .entry("scope".into())
                .or_insert(Provenance::UserProvided);
        }
        if self.forbidden.is_some() {
            self.field_provenance
                .entry("forbidden".into())
                .or_insert(Provenance::UserProvided);
        }
        if !self.completion_criteria.is_empty() {
            self.field_provenance
                .entry("completion_criteria".into())
                .or_insert(Provenance::UserProvided);
        }
        if self.evidence.is_some() {
            self.field_provenance
                .entry("evidence".into())
                .or_insert(Provenance::Observed);
        }
    }

    pub fn unknowns(&self) -> &[UnknownItem] {
        &self.unknowns
    }

    pub fn clarifications(&self) -> &[ClarificationQuestion] {
        &self.clarifications
    }

    pub fn approval(&self) -> Option<&Approval> {
        self.approval.as_ref()
    }

    pub fn set_goal(&mut self, goal: Option<TextValue>, now_ms: i64) -> Result<(), ContractError> {
        self.ensure_editable()?;
        match &goal {
            Some(goal) => {
                self.field_provenance.insert("goal".into(), goal.provenance);
            }
            None => {
                self.field_provenance.remove("goal");
            }
        }
        self.goal = goal;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn replace_targets(
        &mut self,
        targets: Vec<TargetCitation>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if targets.is_empty() {
            self.field_provenance.remove("targets");
        } else {
            self.field_provenance
                .insert("targets".into(), Provenance::UserProvided);
        }
        self.targets = targets;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn set_operation(
        &mut self,
        operation: Option<Operation>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if operation.is_some() {
            self.field_provenance
                .insert("operation".into(), Provenance::UserProvided);
        } else {
            self.field_provenance.remove("operation");
        }
        self.operation = operation;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn set_scope(&mut self, scope: Option<Scope>, now_ms: i64) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if scope.is_some() {
            self.field_provenance
                .insert("scope".into(), Provenance::UserProvided);
        } else {
            self.field_provenance.remove("scope");
        }
        self.scope = scope;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn set_forbidden(
        &mut self,
        forbidden: Option<Vec<ForbiddenConstraint>>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if forbidden.is_some() {
            self.field_provenance
                .insert("forbidden".into(), Provenance::UserProvided);
        } else {
            self.field_provenance.remove("forbidden");
        }
        self.forbidden = forbidden;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn set_completion_criteria(
        &mut self,
        completion_criteria: Vec<CompletionCriterion>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if completion_criteria.is_empty() {
            self.field_provenance.remove("completion_criteria");
        } else {
            self.field_provenance
                .insert("completion_criteria".into(), Provenance::UserProvided);
        }
        self.completion_criteria = completion_criteria;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn set_evidence(
        &mut self,
        evidence: Option<TaskEvidence>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if evidence.is_some() {
            self.field_provenance
                .insert("evidence".into(), Provenance::Observed);
        } else {
            self.field_provenance.remove("evidence");
        }
        self.evidence = evidence;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn replace_unknowns(
        &mut self,
        unknowns: Vec<UnknownItem>,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if unknowns.is_empty() {
            self.field_provenance.remove("unknowns");
        } else {
            self.field_provenance
                .insert("unknowns".into(), Provenance::Inferred);
        }
        self.unknowns = unknowns;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn add_clarification(
        &mut self,
        question: ClarificationQuestion,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        if self
            .clarifications
            .iter()
            .any(|existing| existing.question_id == question.question_id)
        {
            return Err(ContractError::DuplicateClarificationId(
                question.question_id,
            ));
        }
        self.clarifications.push(question);
        self.field_provenance
            .insert("clarifications".into(), Provenance::Inferred);
        self.mark_edited(now_ms);
        Ok(())
    }

    fn ensure_editable(&self) -> Result<(), ContractError> {
        if self.status == ContractStatus::Approved {
            return Err(ContractError::ApprovedContractImmutable);
        }
        Ok(())
    }

    fn mark_edited(&mut self, now_ms: i64) {
        self.updated_at_ms = now_ms;
        self.approval = None;
        self.status = ContractStatus::Draft;
    }

    pub fn issues_for_approval(&self) -> Vec<ContractIssue> {
        let mut issues = Vec::new();
        if self.goal.is_none() {
            issues.push(ContractIssue::MissingGoal);
        }
        if self.targets.is_empty() {
            issues.push(ContractIssue::MissingTargets);
        }
        if self.operation.is_none() {
            issues.push(ContractIssue::MissingOperation);
        }
        if self.scope.is_none() {
            issues.push(ContractIssue::MissingScope);
        }
        if self.forbidden.is_none() {
            issues.push(ContractIssue::MissingForbiddenDeclaration);
        }
        if self.completion_criteria.is_empty() {
            issues.push(ContractIssue::MissingCompletionCriteria);
        }
        if self.evidence.is_none() {
            issues.push(ContractIssue::MissingEvidence);
        }
        for field in REQUIRED_PROVENANCE_FIELDS {
            if !self
                .field_provenance
                .get(field)
                .is_some_and(|provenance| *provenance != Provenance::Unknown)
            {
                issues.push(ContractIssue::MissingFieldProvenance(field.into()));
            }
        }
        if self
            .completion_criteria
            .iter()
            .any(|criterion| criterion.provenance() == Provenance::Unknown)
        {
            issues.push(ContractIssue::UnknownCompletionProvenance);
        }
        for (field, present) in [
            ("unknowns", !self.unknowns.is_empty()),
            ("clarifications", !self.clarifications.is_empty()),
        ] {
            if present
                && !self
                    .field_provenance
                    .get(field)
                    .is_some_and(|provenance| *provenance != Provenance::Unknown)
            {
                issues.push(ContractIssue::MissingFieldProvenance(field.into()));
            }
        }
        if self
            .unknowns
            .iter()
            .any(|unknown| unknown.required_for_approval)
        {
            issues.push(ContractIssue::UnknownRequiresApproval);
        }
        if self
            .clarifications
            .iter()
            .any(|question| !question.resolved)
        {
            issues.push(ContractIssue::UnresolvedClarifications);
        }
        if let Some(issue) = self.reference_issue() {
            issues.push(issue);
        }
        issues
    }

    pub fn review(&mut self, now_ms: i64) -> ContractStatus {
        if self.status == ContractStatus::Approved {
            return ContractStatus::Approved;
        }
        self.approval = None;
        self.updated_at_ms = now_ms;
        self.status = if self.issues_for_approval().is_empty() && self.validate_content().is_ok() {
            ContractStatus::Draft
        } else {
            ContractStatus::RequiresClarification
        };
        self.status
    }

    pub fn approve(
        &mut self,
        approved_by: impl Into<String>,
        approved_at_ms: i64,
    ) -> Result<(), ContractError> {
        let approved_by = approved_by.into();
        if approved_by.trim().is_empty() {
            return Err(ContractError::EmptyApprover);
        }
        let issues = self.issues_for_approval();
        if !issues.is_empty() {
            self.status = ContractStatus::RequiresClarification;
            self.updated_at_ms = approved_at_ms;
            return Err(ContractError::UnresolvedRequirements(issues));
        }
        if let Err(error) = self.validate_content() {
            self.status = ContractStatus::RequiresClarification;
            self.updated_at_ms = approved_at_ms;
            return Err(error);
        }
        self.status = ContractStatus::Approved;
        self.approval = Some(Approval {
            approved_at_ms,
            approved_by,
        });
        self.updated_at_ms = approved_at_ms;
        Ok(())
    }

    pub fn resolve_clarification(
        &mut self,
        question_id: &str,
        now_ms: i64,
    ) -> Result<(), ContractError> {
        self.ensure_editable()?;
        let question = self
            .clarifications
            .iter_mut()
            .find(|question| question.question_id == question_id)
            .ok_or_else(|| ContractError::UnknownClarification(question_id.to_owned()))?;
        question.resolved = true;
        self.mark_edited(now_ms);
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        self.validate_content()?;
        match self.status {
            ContractStatus::Approved => {
                if self.approval.is_none() {
                    return Err(ContractError::ApprovedWithoutApproval);
                }
                let issues = self.issues_for_approval();
                if !issues.is_empty() {
                    return Err(ContractError::UnresolvedRequirements(issues));
                }
            }
            ContractStatus::Draft | ContractStatus::RequiresClarification => {
                if self.approval.is_some() {
                    return Err(ContractError::UnexpectedApprovalMetadata);
                }
            }
        }
        Ok(())
    }

    fn validate_content(&self) -> Result<(), ContractError> {
        if self.schema_version != TASK_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion(
                self.schema_version.clone(),
            ));
        }
        if let Some(goal) = &self.goal
            && goal.text.trim().is_empty()
        {
            return Err(ContractError::EmptyTextValue);
        }
        let mut target_ids = BTreeSet::new();
        for target in &self.targets {
            target.validate()?;
            if !target_ids.insert(target.target_id.as_str()) {
                return Err(ContractError::DuplicateTargetId(target.target_id.clone()));
            }
        }
        if let Some(operation) = &self.operation {
            operation.kind.validate()?;
            if operation.target_ids.is_empty() {
                return Err(ContractError::EmptyOperationTargets);
            }
            require_targets(&target_ids, &operation.target_ids)?;
        }
        if let Some(scope) = &self.scope {
            require_targets(&target_ids, &scope.include_target_ids)?;
            require_targets(&target_ids, &scope.exclude_target_ids)?;
        }
        if let Some(forbidden) = &self.forbidden {
            let mut constraint_ids = BTreeSet::new();
            for constraint in forbidden {
                if constraint.constraint_id.trim().is_empty()
                    || constraint.description.text.trim().is_empty()
                {
                    return Err(ContractError::InvalidForbiddenConstraint);
                }
                if !constraint_ids.insert(constraint.constraint_id.as_str()) {
                    return Err(ContractError::DuplicateConstraintId(
                        constraint.constraint_id.clone(),
                    ));
                }
                require_targets(&target_ids, &constraint.target_ids)?;
            }
        }
        for criterion in &self.completion_criteria {
            criterion.validate()?;
            if let Some(target_id) = criterion.target_id() {
                require_targets(&target_ids, &[target_id.to_owned()])?;
            }
        }
        if let Some(evidence) = &self.evidence {
            evidence.validate()?;
            for target in &self.targets {
                if target.evidence_hash != evidence.evidence_hash {
                    return Err(ContractError::EvidenceHashMismatch);
                }
                if !evidence
                    .frames
                    .iter()
                    .any(|frame| frame.frame_id == target.frame_id)
                {
                    return Err(ContractError::TargetFrameMissing(target.frame_id.clone()));
                }
            }
        }
        for unknown in &self.unknowns {
            if unknown.unknown_id.trim().is_empty() || unknown.description.trim().is_empty() {
                return Err(ContractError::InvalidUnknown);
            }
        }
        for question in &self.clarifications {
            if question.question_id.trim().is_empty() || question.prompt.trim().is_empty() {
                return Err(ContractError::InvalidClarification);
            }
        }
        Ok(())
    }

    fn reference_issue(&self) -> Option<ContractIssue> {
        let target_ids: BTreeSet<_> = self
            .targets
            .iter()
            .map(|target| target.target_id.as_str())
            .collect();
        if let Some(operation) = &self.operation
            && !operation
                .target_ids
                .iter()
                .all(|target_id| target_ids.contains(target_id.as_str()))
        {
            return Some(ContractIssue::UnknownTargetReference);
        }
        if let Some(scope) = &self.scope
            && (!scope
                .include_target_ids
                .iter()
                .all(|target_id| target_ids.contains(target_id.as_str()))
                || !scope
                    .exclude_target_ids
                    .iter()
                    .all(|target_id| target_ids.contains(target_id.as_str())))
        {
            return Some(ContractIssue::UnknownTargetReference);
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftInput {
    pub contract_id: TaskId,
    pub created_at_ms: i64,
    pub goal: Option<TextValue>,
    pub targets: Vec<TargetCitation>,
    pub operation: Option<Operation>,
    pub scope: Option<Scope>,
    pub completion_criteria: Vec<CompletionCriterion>,
    pub evidence: TaskEvidence,
    pub field_provenance: BTreeMap<String, Provenance>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftContextInput {
    pub contract_id: TaskId,
    pub created_at_ms: i64,
    pub user_note: Option<String>,
    pub selected_target_ids: Vec<String>,
    pub structure: ObservedStructure,
    pub evidence: TaskEvidence,
}

/// Builds a conservative system draft from visual structure and a user note.
/// It never invents forbidden actions or completion criteria; missing pieces
/// become explicit unknowns and clarification questions.
pub fn draft_from_context(input: DraftContextInput) -> TaskContract {
    let selected: BTreeSet<_> = input.selected_target_ids.iter().cloned().collect();
    let mut targets = Vec::new();
    let mut unknowns = Vec::new();
    let mut clarifications = Vec::new();
    let structure_matches_evidence = input.structure.evidence_id == input.evidence.evidence_id
        && input.structure.validate_base_tree().is_ok();

    for target_id in selected {
        let target = structure_matches_evidence
            .then(|| input.structure.nodes.get(&target_id))
            .flatten();
        let bbox = target.and_then(|node| {
            NormalizedRect::new(
                node.bbox.x_min,
                node.bbox.y_min,
                node.bbox.x_max,
                node.bbox.y_max,
            )
            .ok()
        });
        let frame_cited = target.is_some_and(|node| {
            input
                .evidence
                .frames
                .iter()
                .any(|frame| frame.frame_id == node.frame_id)
        });
        match (target, bbox, frame_cited) {
            (Some(target), Some(bbox), true) => targets.push(TargetCitation {
                target_id: target_id.clone(),
                frame_id: target.frame_id.clone(),
                bbox,
                mask_ref: target.mask_ref.clone(),
                crop_ref: target.crop_ref.clone(),
                evidence_hash: input.evidence.evidence_hash.clone(),
                provenance: target.provenance,
                confidence: Some(target.confidence),
            }),
            _ => unknowns.push(UnknownItem {
                unknown_id: format!("target:{target_id}"),
                description: format!("Target `{target_id}` has no complete visual geometry"),
                required_for_approval: true,
            }),
        }
    }
    if targets.is_empty() {
        clarifications.push(ClarificationQuestion {
            question_id: "q_targets".into(),
            prompt: "Which visible target should the task operate on?".into(),
            resolved: false,
        });
    }

    let goal = input.user_note.as_deref().and_then(|note| {
        let trimmed = note.trim();
        (!trimmed.is_empty()).then(|| TextValue {
            text: trimmed.to_owned(),
            provenance: Provenance::UserProvided,
        })
    });
    if goal.is_none() {
        clarifications.push(ClarificationQuestion {
            question_id: "q_goal".into(),
            prompt: "What outcome should the task accomplish?".into(),
            resolved: false,
        });
    }

    let target_ids: Vec<_> = targets
        .iter()
        .map(|target| target.target_id.clone())
        .collect();
    let inferred_operation = if target_ids.is_empty() {
        None
    } else {
        goal.as_ref()
            .and_then(|goal| infer_operation_kind(&goal.text))
            .map(|kind| Operation {
                kind,
                target_ids: target_ids.clone(),
                description: None,
            })
    };
    if inferred_operation.is_none() {
        clarifications.push(ClarificationQuestion {
            question_id: "q_operation".into(),
            prompt: "Which operation should be performed on the selected target?".into(),
            resolved: false,
        });
    }

    clarifications.push(ClarificationQuestion {
        question_id: "q_forbidden".into(),
        prompt: "Which actions are forbidden? Explicitly confirm `none` if none apply.".into(),
        resolved: false,
    });
    clarifications.push(ClarificationQuestion {
        question_id: "q_completion".into(),
        prompt: "What observable state proves the task is complete?".into(),
        resolved: false,
    });

    let mut contract = TaskContract::draft(input.contract_id, input.created_at_ms);
    contract.goal = goal;
    contract.targets = targets;
    contract.operation = inferred_operation;
    contract.scope = (!target_ids.is_empty()).then(|| Scope {
        include_target_ids: target_ids,
        exclude_target_ids: Vec::new(),
        description: None,
    });
    contract.evidence = Some(input.evidence);
    contract.unknowns = unknowns;
    contract.clarifications = clarifications;
    if let Some(goal) = &contract.goal {
        contract
            .field_provenance
            .insert("goal".into(), goal.provenance);
    }
    if !contract.targets.is_empty() {
        contract
            .field_provenance
            .insert("targets".into(), Provenance::UserProvided);
    }
    if contract.operation.is_some() {
        contract
            .field_provenance
            .insert("operation".into(), Provenance::Inferred);
    }
    if contract.scope.is_some() {
        contract
            .field_provenance
            .insert("scope".into(), Provenance::UserProvided);
    }
    if !contract.unknowns.is_empty() {
        contract
            .field_provenance
            .insert("unknowns".into(), Provenance::Inferred);
    }
    if !contract.clarifications.is_empty() {
        contract
            .field_provenance
            .insert("clarifications".into(), Provenance::Inferred);
    }
    contract
        .field_provenance
        .insert("evidence".into(), Provenance::Observed);
    contract.review(input.created_at_ms);
    contract
}

fn infer_operation_kind(note: &str) -> Option<OperationKind> {
    let lower = note.to_lowercase();
    let matches_any = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if matches_any(&["查看", "解释", "读取", "inspect", "explain", "read"]) {
        Some(OperationKind::Inspect)
    } else if matches_any(&["定位", "标出", "locate", "highlight"]) {
        Some(OperationKind::Locate)
    } else if matches_any(&["切换", "开关", "toggle", "switch"]) {
        Some(OperationKind::Toggle)
    } else if matches_any(&["输入", "填写", "改成", "type", "set ", "enter "]) {
        Some(OperationKind::SetValue)
    } else if matches_any(&["选择", "挑选", "choose", "select"]) {
        Some(OperationKind::Select)
    } else if matches_any(&["滚动", "scroll"]) {
        Some(OperationKind::Scroll)
    } else if matches_any(&["拖", "移动", "drag", "move"]) {
        Some(OperationKind::Drag)
    } else if matches_any(&["批注", "备注", "annotate", "comment"]) {
        Some(OperationKind::Annotate)
    } else if matches_any(&[
        "点击", "启用", "打开", "activate", "click", "enable", "open",
    ]) {
        Some(OperationKind::Activate)
    } else {
        None
    }
}

fn require_targets(
    target_ids: &BTreeSet<&str>,
    referenced: &[String],
) -> Result<(), ContractError> {
    if referenced
        .iter()
        .all(|target_id| target_ids.contains(target_id.as_str()))
    {
        Ok(())
    } else {
        Err(ContractError::UnknownTargetReference)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractIssue {
    MissingGoal,
    MissingTargets,
    MissingOperation,
    MissingScope,
    MissingForbiddenDeclaration,
    MissingCompletionCriteria,
    MissingEvidence,
    UnknownRequiresApproval,
    UnresolvedClarifications,
    UnknownTargetReference,
    MissingFieldProvenance(String),
    UnknownCompletionProvenance,
}

#[derive(Debug, Error, PartialEq)]
pub enum ContractError {
    #[error("invalid task id: {0}")]
    InvalidTaskId(String),
    #[error("text value must not be empty")]
    EmptyTextValue,
    #[error("size must be positive")]
    InvalidSize,
    #[error("normalized rectangle is invalid")]
    InvalidRect,
    #[error("target id must not be empty")]
    EmptyTargetId,
    #[error("target mask and crop asset references must not be empty")]
    EmptyTargetAssetReference,
    #[error("evidence hash must not be empty")]
    EmptyEvidenceHash,
    #[error("evidence id must not be empty")]
    EmptyEvidenceId,
    #[error("target evidence hash does not match contract evidence")]
    EvidenceHashMismatch,
    #[error("confidence must be between 0 and 1")]
    InvalidConfidence,
    #[error("extension operation requires namespace and name")]
    InvalidExtensionOperation,
    #[error("completion criterion is invalid")]
    InvalidCompletionCriterion,
    #[error("primary frame is not present in evidence frames")]
    PrimaryFrameMissing,
    #[error("primary asset reference and sha256 must not be empty")]
    EmptyPrimaryAssetReference,
    #[error("primary asset sha256 must be 64 lowercase hexadecimal characters")]
    InvalidEvidenceAssetHash,
    #[error("task schema version is unsupported: {0}")]
    UnsupportedSchemaVersion(String),
    #[error("duplicate target id: {0}")]
    DuplicateTargetId(String),
    #[error("operation must reference at least one target")]
    EmptyOperationTargets,
    #[error("target id is not present in contract targets: {0}")]
    TargetFrameMissing(FrameId),
    #[error("forbidden constraint is invalid")]
    InvalidForbiddenConstraint,
    #[error("duplicate constraint id: {0}")]
    DuplicateConstraintId(String),
    #[error("unknown item is invalid")]
    InvalidUnknown,
    #[error("clarification is invalid")]
    InvalidClarification,
    #[error("duplicate clarification id: {0}")]
    DuplicateClarificationId(String),
    #[error("unknown clarification id: {0}")]
    UnknownClarification(String),
    #[error("approved contract is immutable; reopen it before editing")]
    ApprovedContractImmutable,
    #[error("approved contract must contain approval metadata")]
    ApprovedWithoutApproval,
    #[error("unapproved contract must not contain approval metadata")]
    UnexpectedApprovalMetadata,
    #[error("approver must not be empty")]
    EmptyApprover,
    #[error("contract cannot be approved: {0:?}")]
    UnresolvedRequirements(Vec<ContractIssue>),
    #[error("contract references an unknown target")]
    UnknownTargetReference,
}

impl FromStr for TaskId {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::EvidenceSnapshot;
    use supernova_model::Provenance;
    use supernova_structure::{NormalizedRect as StructureRect, ObservedNode, Visibility};

    fn observed_structure(evidence: &TaskEvidence, node_ids: &[&str]) -> ObservedStructure {
        let mut structure = ObservedStructure::new(
            evidence.evidence_id.clone(),
            evidence.primary_frame_id.clone(),
            "test-engine",
        );
        for (index, id) in node_ids.iter().enumerate() {
            structure
                .insert_node(ObservedNode {
                    target_id: (*id).into(),
                    frame_id: evidence.primary_frame_id.clone(),
                    parent_id: None,
                    z_index: 0,
                    role: "button".into(),
                    label: (index == 0).then(|| "Enable".into()),
                    state: None,
                    bbox: StructureRect::full(),
                    mask_ref: "assets/mask.png".into(),
                    crop_ref: "assets/crop.png".into(),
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

    fn evidence() -> (TaskEvidence, String) {
        let primary = FrameId::new("frame-1").unwrap();
        let snapshot = EvidenceSnapshot::freeze(
            primary.clone(),
            vec![supernova_evidence::EvidenceFrame {
                frame_id: primary.clone(),
                captured_at_ms: 10,
                width: 1440,
                height: 900,
                scale: 2.0,
                display_id: "main".into(),
                source_window: None,
                frame_hash: "frame-hash".into(),
                asset_ref: "assets/frame-1.png".into(),
            }],
            20,
            "privacy-v1",
        )
        .unwrap();
        let evidence = TaskEvidence {
            evidence_id: snapshot.evidence_id().clone(),
            evidence_hash: snapshot.content_hash().into(),
            primary_frame_id: primary.clone(),
            primary_size: Size::new(1440, 900).unwrap(),
            primary_asset_ref: "evidence.png".into(),
            primary_asset_sha256: "a".repeat(64),
            coordinate_space: CoordinateSpace::NormalizedTopLeft,
            frames: vec![FrameCitation {
                frame_id: primary,
                frame_hash: "frame-hash".into(),
                captured_at_ms: 10,
            }],
        };
        (evidence, snapshot.evidence_id().to_string())
    }

    fn target(evidence_hash: &str) -> TargetCitation {
        TargetCitation {
            target_id: "enable-1048".into(),
            frame_id: FrameId::new("frame-1").unwrap(),
            bbox: NormalizedRect::new(0.8, 0.4, 0.9, 0.45).unwrap(),
            mask_ref: "assets/enable-1048.mask.png".into(),
            crop_ref: "assets/enable-1048.crop.png".into(),
            evidence_hash: evidence_hash.into(),
            provenance: Provenance::UserProvided,
            confidence: Some(0.98),
        }
    }

    fn complete_contract() -> TaskContract {
        let (evidence, _) = evidence();
        let evidence_hash = evidence.evidence_hash.clone();
        let mut contract = TaskContract::draft(TaskId::new("snv_001").unwrap(), 1);
        contract.goal =
            Some(TextValue::new("Enable order 1048", Provenance::UserProvided).unwrap());
        contract.targets = vec![target(&evidence_hash)];
        contract.operation = Some(Operation {
            kind: OperationKind::Activate,
            target_ids: vec!["enable-1048".into()],
            description: None,
        });
        contract.scope = Some(Scope {
            include_target_ids: vec!["enable-1048".into()],
            exclude_target_ids: vec![],
            description: None,
        });
        contract.forbidden = Some(vec![ForbiddenConstraint {
            constraint_id: "no-submit".into(),
            description: TextValue::new("Do not submit the order", Provenance::UserProvided)
                .unwrap(),
            target_ids: vec![],
        }]);
        contract.completion_criteria = vec![CompletionCriterion::StateEquals {
            target_id: "enable-1048".into(),
            expected: "enabled".into(),
            provenance: Provenance::UserProvided,
        }];
        contract.evidence = Some(evidence);
        contract.field_provenance = BTreeMap::from([
            ("goal".into(), Provenance::UserProvided),
            ("targets".into(), Provenance::UserProvided),
            ("operation".into(), Provenance::UserProvided),
            ("scope".into(), Provenance::UserProvided),
            ("forbidden".into(), Provenance::UserProvided),
            ("completion_criteria".into(), Provenance::UserProvided),
            ("evidence".into(), Provenance::Observed),
        ]);
        contract
    }

    #[test]
    fn draft_is_not_searchable_and_missing_fields_require_clarification() {
        let mut contract = TaskContract::draft(TaskId::new("snv_001").unwrap(), 1);
        assert_eq!(contract.review(2), ContractStatus::RequiresClarification);
        assert!(!contract.status.is_searchable());
        assert!(
            contract
                .issues_for_approval()
                .contains(&ContractIssue::MissingGoal)
        );
        assert!(contract.approve("user", 3).is_err());
    }

    #[test]
    fn user_can_remove_requirement_then_approve_complete_contract() {
        let mut contract = complete_contract();
        contract.goal = None;
        assert!(contract.approve("user", 2).is_err());
        assert_eq!(contract.status, ContractStatus::RequiresClarification);

        contract.goal =
            Some(TextValue::new("Enable order 1048", Provenance::UserProvided).unwrap());
        contract.approve("user", 3).unwrap();
        assert_eq!(contract.status, ContractStatus::Approved);
        assert!(contract.status.is_searchable());
        assert_eq!(contract.approval.as_ref().unwrap().approved_by, "user");
    }

    #[test]
    fn approval_rejects_dangling_references_and_open_questions() {
        let mut contract = complete_contract();
        contract.operation.as_mut().unwrap().target_ids = vec!["wrong-target".into()];
        let error = contract.approve("user", 2).unwrap_err();
        assert!(matches!(error, ContractError::UnresolvedRequirements(_)));

        let mut contract = complete_contract();
        contract
            .add_clarification(
                ClarificationQuestion {
                    question_id: "q1".into(),
                    prompt: "Confirm scope".into(),
                    resolved: false,
                },
                2,
            )
            .unwrap();
        assert!(contract.approve("user", 2).is_err());
        contract.resolve_clarification("q1", 3).unwrap();
        contract.approve("user", 4).unwrap();
    }

    #[test]
    fn structured_completion_and_extension_operation_validate() {
        let mut contract = complete_contract();
        contract.operation = Some(Operation {
            kind: OperationKind::Extension {
                namespace: "acme.payments".into(),
                name: "refund".into(),
            },
            target_ids: vec!["enable-1048".into()],
            description: None,
        });
        contract.completion_criteria = vec![CompletionCriterion::ManualConfirmation {
            description: "Finance confirms the refund".into(),
            provenance: Provenance::UserProvided,
        }];
        contract.approve("user", 2).unwrap();
        assert!(matches!(
            contract.completion_criteria[0],
            CompletionCriterion::ManualConfirmation { .. }
        ));
    }

    #[test]
    fn serialization_roundtrip_and_invalid_patch_rejected() {
        let mut contract = complete_contract();
        contract.approve("user", 2).unwrap();
        let json = serde_json::to_string(&contract).unwrap();
        let decoded: TaskContract = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, contract);

        let mut invalid = serde_json::to_value(&contract).unwrap();
        invalid["schema_version"] = serde_json::json!("supernova.task/v999");
        assert!(serde_json::from_value::<TaskContract>(invalid).is_err());
        assert!(serde_json::from_str::<TaskId>("\"../escape\"").is_err());
        assert!(TaskId::new("CON").is_err());
        assert!(TaskId::new("com1").is_err());
    }

    #[test]
    fn approved_contract_cannot_be_mutated_without_approval() {
        let mut contract = complete_contract();
        contract.approve("user", 2).unwrap();
        assert_eq!(
            contract.set_goal(
                Some(TextValue::new("Changed", Provenance::UserProvided).unwrap()),
                3,
            ),
            Err(ContractError::ApprovedContractImmutable)
        );
        assert_eq!(contract.goal().unwrap().text, "Enable order 1048");
        assert_eq!(contract.status(), ContractStatus::Approved);
    }

    #[test]
    fn approval_rejects_dangling_forbidden_and_completion_targets() {
        let mut contract = complete_contract();
        contract.forbidden.as_mut().unwrap()[0].target_ids = vec!["missing".into()];
        assert!(contract.approve("user", 2).is_err());

        let mut contract = complete_contract();
        contract.completion_criteria = vec![CompletionCriterion::ObjectExists {
            target_id: "missing".into(),
            provenance: Provenance::UserProvided,
        }];
        assert!(contract.approve("user", 2).is_err());
    }

    #[test]
    fn public_schema_accepts_serialized_contracts_and_rejects_drift() {
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../schemas/task-contract/v1/task-contract.schema.json"
        ))
        .unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();

        let draft = TaskContract::draft(TaskId::new("snv_draft").unwrap(), 1);
        assert!(validator.is_valid(&serde_json::to_value(&draft).unwrap()));

        let mut approved = complete_contract();
        approved.approve("user", 2).unwrap();
        let instance = serde_json::to_value(&approved).unwrap();
        assert!(
            validator.is_valid(&instance),
            "{:?}",
            validator
                .validate(&instance)
                .expect_err("approved contract must validate")
        );

        let mut invalid = instance.clone();
        invalid["schema_version"] = serde_json::json!("supernova.task/v999");
        assert!(!validator.is_valid(&invalid));
    }

    #[test]
    fn corrupt_geometry_and_size_are_rejected_during_load() {
        let mut contract = complete_contract();
        contract.approve("user", 2).unwrap();
        let mut encoded = serde_json::to_value(&contract).unwrap();
        encoded["targets"][0]["bbox"]["x_min"] = serde_json::json!(2.0);
        assert!(serde_json::from_value::<TaskContract>(encoded).is_err());

        let mut encoded = serde_json::to_value(&contract).unwrap();
        encoded["evidence"]["primary_size"]["width"] = serde_json::json!(0);
        assert!(serde_json::from_value::<TaskContract>(encoded).is_err());
    }

    #[test]
    fn system_drafts_from_structure_and_note_without_inventing_constraints() {
        let (evidence, _) = evidence();
        let evidence_hash = evidence.evidence_hash.clone();
        let structure = observed_structure(&evidence, &["enable-1048"]);
        let draft = draft_from_context(DraftContextInput {
            contract_id: TaskId::new("snv_001").unwrap(),
            created_at_ms: 10,
            user_note: Some("Enable order 1048".into()),
            selected_target_ids: vec!["enable-1048".into()],
            structure,
            evidence,
        });

        assert_eq!(draft.status(), ContractStatus::RequiresClarification);
        assert_eq!(draft.operation().unwrap().kind, OperationKind::Activate);
        assert_eq!(
            draft.field_provenance().get("operation"),
            Some(&Provenance::Inferred)
        );
        assert!(draft.forbidden().is_none());
        assert!(draft.completion_criteria().is_empty());
        assert_eq!(draft.targets()[0].evidence_hash, evidence_hash);
        assert_eq!(draft.targets()[0].bbox.x_min, 0.0);
        assert_eq!(draft.targets()[0].bbox.y_min, 0.0);
        assert_eq!(draft.targets()[0].bbox.x_max, 1.0);
        assert_eq!(draft.targets()[0].bbox.y_max, 1.0);
        assert_eq!(draft.targets()[0].mask_ref, "assets/mask.png");
        assert_eq!(draft.targets()[0].crop_ref, "assets/crop.png");
        assert_eq!(draft.targets()[0].confidence, Some(1.0));
        assert_eq!(draft.clarifications().len(), 2);

        let mut draft = draft;
        draft.resolve_clarification("q_forbidden", 11).unwrap();
        draft.resolve_clarification("q_completion", 12).unwrap();
        draft.set_forbidden(Some(vec![]), 13).unwrap();
        draft
            .set_completion_criteria(
                vec![CompletionCriterion::StateEquals {
                    target_id: "enable-1048".into(),
                    expected: "enabled".into(),
                    provenance: Provenance::UserProvided,
                }],
                14,
            )
            .unwrap();
        draft.approve("user", 15).unwrap();
    }

    #[test]
    fn incomplete_draft_stays_schema_valid_and_rejects_unknown_completion_source() {
        let (evidence, _) = evidence();
        let draft = draft_from_context(DraftContextInput {
            contract_id: TaskId::new("snv_empty").unwrap(),
            created_at_ms: 10,
            user_note: Some("Enable this".into()),
            selected_target_ids: vec![],
            structure: observed_structure(&evidence, &["other"]),
            evidence: evidence.clone(),
        });
        assert!(draft.operation().is_none());
        assert_eq!(draft.status(), ContractStatus::RequiresClarification);
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../schemas/task-contract/v1/task-contract.schema.json"
        ))
        .unwrap();
        assert!(
            jsonschema::validator_for(&schema)
                .unwrap()
                .is_valid(&serde_json::to_value(&draft).unwrap())
        );

        let mut contract = complete_contract();
        contract.completion_criteria = vec![CompletionCriterion::ObjectExists {
            target_id: "enable-1048".into(),
            provenance: Provenance::Unknown,
        }];
        assert!(contract.approve("user", 2).is_err());

        let mut contract = complete_contract();
        let uppercase = contract
            .evidence
            .as_ref()
            .unwrap()
            .primary_asset_sha256
            .to_ascii_uppercase();
        contract.evidence.as_mut().unwrap().primary_asset_sha256 = uppercase;
        assert!(contract.approve("user", 2).is_err());
    }
}
