use std::collections::{BTreeMap, HashSet};
use std::fmt::{Display, Formatter};
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EvidenceId(String);

impl EvidenceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for EvidenceId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct FrameId(String);

impl<'de> Deserialize<'de> for FrameId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl FrameId {
    pub fn new(value: impl Into<String>) -> Result<Self, EvidenceError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(EvidenceError::EmptyFrameId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for FrameId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRef {
    pub application_id: String,
    pub window_id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceFrame {
    pub frame_id: FrameId,
    pub captured_at_ms: i64,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub display_id: String,
    pub source_window: Option<WindowRef>,
    pub frame_hash: String,
    pub asset_ref: String,
}

impl EvidenceFrame {
    fn validate(&self) -> Result<(), EvidenceError> {
        if self.width == 0 || self.height == 0 {
            return Err(EvidenceError::InvalidDimensions);
        }
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(EvidenceError::InvalidScale);
        }
        if self.frame_hash.trim().is_empty() {
            return Err(EvidenceError::EmptyHash);
        }
        if self.asset_ref.trim().is_empty() {
            return Err(EvidenceError::EmptyAssetRef);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct EvidenceSnapshotWire {
    evidence_id: EvidenceId,
    primary_frame_id: FrameId,
    frames: Vec<EvidenceFrame>,
    created_at_ms: i64,
    privacy_policy_version: String,
    content_hash: String,
}

/// An immutable, content-addressed evidence set.
///
/// Fields are intentionally private: callers cannot change sampled pixels,
/// timing or provenance after the snapshot has been frozen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "EvidenceSnapshotWire", into = "EvidenceSnapshotWire")]
pub struct EvidenceSnapshot {
    evidence_id: EvidenceId,
    primary_frame_id: FrameId,
    frames: Vec<EvidenceFrame>,
    created_at_ms: i64,
    privacy_policy_version: String,
    content_hash: String,
}

impl EvidenceSnapshot {
    pub fn freeze(
        primary_frame_id: FrameId,
        frames: Vec<EvidenceFrame>,
        created_at_ms: i64,
        privacy_policy_version: impl Into<String>,
    ) -> Result<Self, EvidenceError> {
        let privacy_policy_version = privacy_policy_version.into();
        validate_snapshot_parts(&primary_frame_id, &frames, &privacy_policy_version)?;

        let content_hash = content_hash(
            &primary_frame_id,
            &frames,
            created_at_ms,
            &privacy_policy_version,
        )?;
        let evidence_id = EvidenceId(format!("ev_{content_hash}"));

        Ok(Self {
            evidence_id,
            primary_frame_id,
            frames,
            created_at_ms,
            privacy_policy_version,
            content_hash,
        })
    }

    pub fn evidence_id(&self) -> &EvidenceId {
        &self.evidence_id
    }

    pub fn primary_frame_id(&self) -> &FrameId {
        &self.primary_frame_id
    }

    pub fn frames(&self) -> &[EvidenceFrame] {
        &self.frames
    }

    pub fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }

    pub fn privacy_policy_version(&self) -> &str {
        &self.privacy_policy_version
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }
}

impl TryFrom<EvidenceSnapshotWire> for EvidenceSnapshot {
    type Error = EvidenceError;

    fn try_from(wire: EvidenceSnapshotWire) -> Result<Self, Self::Error> {
        validate_snapshot_parts(
            &wire.primary_frame_id,
            &wire.frames,
            &wire.privacy_policy_version,
        )?;

        let expected_hash = content_hash(
            &wire.primary_frame_id,
            &wire.frames,
            wire.created_at_ms,
            &wire.privacy_policy_version,
        )?;
        if wire.content_hash != expected_hash {
            return Err(EvidenceError::ContentHashMismatch);
        }
        if wire.evidence_id.0 != format!("ev_{expected_hash}") {
            return Err(EvidenceError::EvidenceIdMismatch);
        }

        Ok(Self {
            evidence_id: wire.evidence_id,
            primary_frame_id: wire.primary_frame_id,
            frames: wire.frames,
            created_at_ms: wire.created_at_ms,
            privacy_policy_version: wire.privacy_policy_version,
            content_hash: wire.content_hash,
        })
    }
}

impl From<EvidenceSnapshot> for EvidenceSnapshotWire {
    fn from(snapshot: EvidenceSnapshot) -> Self {
        Self {
            evidence_id: snapshot.evidence_id,
            primary_frame_id: snapshot.primary_frame_id,
            frames: snapshot.frames,
            created_at_ms: snapshot.created_at_ms,
            privacy_policy_version: snapshot.privacy_policy_version,
            content_hash: snapshot.content_hash,
        }
    }
}

fn content_hash(
    primary_frame_id: &FrameId,
    frames: &[EvidenceFrame],
    created_at_ms: i64,
    privacy_policy_version: &str,
) -> Result<String, EvidenceError> {
    let digest_input = serde_json::json!({
        "primary_frame_id": primary_frame_id,
        "frames": frames,
        "created_at_ms": created_at_ms,
        "privacy_policy_version": privacy_policy_version,
    });
    let canonical = serde_json::to_vec(&digest_input)
        .map_err(|error| EvidenceError::Serialization(error.to_string()))?;
    Ok(hex::encode(Sha256::digest(canonical)))
}

fn validate_snapshot_parts(
    primary_frame_id: &FrameId,
    frames: &[EvidenceFrame],
    privacy_policy_version: &str,
) -> Result<(), EvidenceError> {
    if frames.is_empty() {
        return Err(EvidenceError::EmptyFrames);
    }
    if privacy_policy_version.trim().is_empty() {
        return Err(EvidenceError::EmptyPrivacyPolicyVersion);
    }

    let mut ids = HashSet::new();
    let mut primary_exists = false;
    for frame in frames {
        frame.validate()?;
        if !ids.insert(frame.frame_id.clone()) {
            return Err(EvidenceError::DuplicateFrameId(frame.frame_id.clone()));
        }
        primary_exists |= &frame.frame_id == primary_frame_id;
    }
    if !primary_exists {
        return Err(EvidenceError::PrimaryFrameMissing(primary_frame_id.clone()));
    }
    Ok(())
}

#[derive(Debug, Error, PartialEq)]
pub enum EvidenceError {
    #[error("evidence must contain at least one frame")]
    EmptyFrames,
    #[error("frame id must not be empty")]
    EmptyFrameId,
    #[error("duplicate frame id: {0}")]
    DuplicateFrameId(FrameId),
    #[error("primary frame is missing: {0}")]
    PrimaryFrameMissing(FrameId),
    #[error("frame width and height must be positive")]
    InvalidDimensions,
    #[error("frame scale must be finite and positive")]
    InvalidScale,
    #[error("frame hash must not be empty")]
    EmptyHash,
    #[error("asset reference must not be empty")]
    EmptyAssetRef,
    #[error("privacy policy version must not be empty")]
    EmptyPrivacyPolicyVersion,
    #[error("snapshot content hash does not match its content")]
    ContentHashMismatch,
    #[error("snapshot evidence id does not match its content hash")]
    EvidenceIdMismatch,
    #[error("snapshot serialization failed: {0}")]
    Serialization(String),
}

#[derive(Debug, Default)]
pub struct EvidenceStore {
    snapshots: BTreeMap<EvidenceId, Arc<EvidenceSnapshot>>,
}

impl EvidenceStore {
    pub fn insert(
        &mut self,
        snapshot: EvidenceSnapshot,
    ) -> Result<Arc<EvidenceSnapshot>, EvidenceError> {
        if let Some(existing) = self.snapshots.get(snapshot.evidence_id()) {
            if existing.as_ref() != &snapshot {
                return Err(EvidenceError::ContentHashMismatch);
            }
            return Ok(Arc::clone(existing));
        }

        let arc = Arc::new(snapshot);
        self.snapshots
            .insert(arc.evidence_id().clone(), Arc::clone(&arc));
        Ok(arc)
    }

    pub fn get(&self, evidence_id: &EvidenceId) -> Option<Arc<EvidenceSnapshot>> {
        self.snapshots.get(evidence_id).cloned()
    }

    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: &str, at_ms: i64) -> EvidenceFrame {
        EvidenceFrame {
            frame_id: FrameId::new(id).expect("valid frame id"),
            captured_at_ms: at_ms,
            width: 1440,
            height: 900,
            scale: 2.0,
            display_id: "main".into(),
            source_window: Some(WindowRef {
                application_id: "com.example.editor".into(),
                window_id: "window-1".into(),
                title: Some("Example".into()),
            }),
            frame_hash: format!("hash-{id}"),
            asset_ref: format!("assets/{id}.png"),
        }
    }

    #[test]
    fn freezes_and_deserializes_immutable_snapshot() {
        let snapshot = EvidenceSnapshot::freeze(
            FrameId::new("frame-primary").unwrap(),
            vec![frame("frame-primary", 10), frame("frame-previous", 0)],
            20_000,
            "privacy-v1",
        )
        .unwrap();

        let encoded = serde_json::to_string(&snapshot).unwrap();
        let decoded: EvidenceSnapshot = serde_json::from_str(&encoded).unwrap();
        assert_eq!(snapshot, decoded);
        assert!(snapshot.evidence_id().as_str().starts_with("ev_"));
    }

    #[test]
    fn rejects_missing_primary_and_duplicate_frame_ids() {
        let missing_primary = EvidenceSnapshot::freeze(
            FrameId::new("missing").unwrap(),
            vec![frame("frame-1", 0)],
            1,
            "privacy-v1",
        );
        assert!(matches!(
            missing_primary,
            Err(EvidenceError::PrimaryFrameMissing(_))
        ));

        let duplicate = EvidenceSnapshot::freeze(
            FrameId::new("frame-1").unwrap(),
            vec![frame("frame-1", 0), frame("frame-1", 1)],
            1,
            "privacy-v1",
        );
        assert!(matches!(duplicate, Err(EvidenceError::DuplicateFrameId(_))));
    }

    #[test]
    fn store_returns_shared_immutable_snapshot() {
        let snapshot = EvidenceSnapshot::freeze(
            FrameId::new("frame-primary").unwrap(),
            vec![frame("frame-primary", 0)],
            1,
            "privacy-v1",
        )
        .unwrap();
        let id = snapshot.evidence_id().clone();
        let mut store = EvidenceStore::default();
        let first = store.insert(snapshot.clone()).unwrap();
        let second = store.insert(snapshot).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(store.get(&id).unwrap(), first);
    }
}
