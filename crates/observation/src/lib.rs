use supernova_capture::{CaptureController, CaptureError, FrozenCapture};
use supernova_evidence::EvidenceSnapshot;
use supernova_inference::{
    AccessibilitySnapshot, AccessibilitySnapshotSource, AccessibilityTarget,
    CapturedAccessibilitySnapshot, InferenceError, ObservedFrame, ObservedStructureEngine,
    StructureArtifacts,
};
use thiserror::Error;

pub struct ObservedFreeze {
    pub capture: FrozenCapture,
    pub accessibility: AccessibilitySnapshot,
    pub artifacts: StructureArtifacts,
}

/// Captures accessibility for the current target before freezing, then binds it
/// to the frozen primary frame and builds deterministic structure assets.
pub fn freeze_and_build<S: AccessibilitySnapshotSource>(
    controller: &mut CaptureController,
    source: &S,
    engine: &ObservedStructureEngine,
    frozen_at_ms: u64,
) -> Result<ObservedFreeze, ObservationError> {
    let frozen_at_i64 =
        i64::try_from(frozen_at_ms).map_err(|_| ObservationError::InvalidTimestamp)?;
    let target = controller
        .current_frame_target()
        .ok_or(ObservationError::CaptureTargetMissing)?;
    let target = AccessibilityTarget {
        window_id: target
            .window_id
            .ok_or(ObservationError::CaptureTargetMissing)?,
        width: target.width,
        height: target.height,
    };
    let captured_accessibility = source.capture(&target, frozen_at_i64)?;
    let capture = controller.freeze(frozen_at_ms)?;
    build_frozen_observation(capture, captured_accessibility, engine)
}

/// Completes the pipeline for an already frozen capture. All outputs are
/// rejected unless they remain bound to the same evidence and primary frame.
pub fn build_frozen_observation(
    capture: FrozenCapture,
    captured_accessibility: CapturedAccessibilitySnapshot,
    engine: &ObservedStructureEngine,
) -> Result<ObservedFreeze, ObservationError> {
    let evidence = &capture.evidence;
    let primary = evidence
        .frames()
        .iter()
        .find(|frame| &frame.frame_id == evidence.primary_frame_id())
        .ok_or(ObservationError::PrimaryFrameMissing)?;
    let accessibility = captured_accessibility.bind(evidence, primary.frame_id.clone())?;
    let captured = capture
        .frames
        .iter()
        .find(|frame| {
            frame.captured_at_ms() == primary.captured_at_ms as u64
                && frame.content_hash() == primary.frame_hash
        })
        .ok_or(ObservationError::PrimaryPixelsMissing)?;
    let pixels = ObservedFrame::from_rgba(
        primary.frame_id.clone(),
        primary.width,
        primary.height,
        captured.rgba().to_vec(),
    )?;
    let artifacts = engine.build_with_assets(evidence, &accessibility, &pixels)?;
    validate_bindings(evidence, &accessibility, &artifacts)?;
    Ok(ObservedFreeze {
        capture,
        accessibility,
        artifacts,
    })
}

fn validate_bindings(
    evidence: &EvidenceSnapshot,
    accessibility: &AccessibilitySnapshot,
    artifacts: &StructureArtifacts,
) -> Result<(), ObservationError> {
    let primary = evidence.primary_frame_id();
    if &accessibility.evidence_id != evidence.evidence_id()
        || &accessibility.frame_id != primary
        || &artifacts.structure.evidence_id != evidence.evidence_id()
        || &artifacts.structure.primary_frame_id != primary
        || !artifacts.structure.analyzed_frame_ids.contains(primary)
    {
        return Err(ObservationError::BindingMismatch);
    }
    if artifacts
        .structure
        .nodes
        .values()
        .any(|node| &node.frame_id != primary)
    {
        return Err(ObservationError::BindingMismatch);
    }
    if artifacts.structure.nodes.values().any(|node| {
        !artifacts.assets.contains_key(&node.crop_ref)
            || !artifacts.assets.contains_key(&node.mask_ref)
    }) || artifacts
        .structure
        .unknowns
        .values()
        .any(|unknown| !artifacts.assets.contains_key(&unknown.mask_ref))
    {
        return Err(ObservationError::BindingMismatch);
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum ObservationError {
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error(transparent)]
    Inference(#[from] InferenceError),
    #[error("frozen evidence does not contain its primary frame")]
    PrimaryFrameMissing,
    #[error("frozen primary frame pixels are missing")]
    PrimaryPixelsMissing,
    #[error("observation outputs are bound to different evidence or frames")]
    BindingMismatch,
    #[error("freeze timestamp does not fit in i64")]
    InvalidTimestamp,
    #[error("capture has no frozen-window target")]
    CaptureTargetMissing,
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_capture::CapturedFrame;
    use supernova_evidence::{EvidenceFrame, FrameId, WindowRef};
    use supernova_inference::{
        AccessibilityNode, AccessibilityTarget, CapturedAccessibilitySnapshot, PixelRect,
    };

    struct FixtureSource;

    impl AccessibilitySnapshotSource for FixtureSource {
        fn capture(
            &self,
            target: &AccessibilityTarget,
            captured_at_ms: i64,
        ) -> Result<CapturedAccessibilitySnapshot, InferenceError> {
            Ok(CapturedAccessibilitySnapshot {
                target: target.clone(),
                captured_at_ms,
                provider_version: "fixture/v1".into(),
                nodes: vec![AccessibilityNode {
                    stable_id: "save".into(),
                    parent_id: None,
                    role: "button".into(),
                    label: Some("Save".into()),
                    state: Some("enabled".into()),
                    pixel_bbox: PixelRect {
                        x: 1.0,
                        y: 1.0,
                        width: 2.0,
                        height: 1.0,
                    },
                    z_index: 1,
                    visible: true,
                }],
                inaccessible_regions: Vec::new(),
            })
        }
    }

    #[test]
    fn binds_capture_accessibility_structure_and_assets_to_one_primary_frame() {
        let frame = CapturedFrame::from_rgba(10, 4, 3, vec![255u8; 4 * 3 * 4], None).unwrap();
        let evidence_frame = EvidenceFrame {
            frame_id: FrameId::new(format!(
                "{}-{}",
                frame.captured_at_ms(),
                frame.content_hash()
            ))
            .unwrap(),
            captured_at_ms: 10,
            width: 4,
            height: 3,
            scale: 1.0,
            display_id: "window-1".into(),
            source_window: Some(WindowRef {
                application_id: "Example".into(),
                window_id: "window-1".into(),
                title: None,
            }),
            frame_hash: frame.content_hash().into(),
            asset_ref: "frames/test.rgba".into(),
        };
        let evidence = EvidenceSnapshot::freeze(
            evidence_frame.frame_id.clone(),
            vec![evidence_frame],
            20,
            "privacy/v1",
        )
        .unwrap();
        let capture = FrozenCapture {
            evidence,
            frames: vec![frame],
        };
        let raw = FixtureSource
            .capture(
                &AccessibilityTarget {
                    window_id: "window-1".into(),
                    width: 4,
                    height: 3,
                },
                20,
            )
            .unwrap();
        let observed = build_frozen_observation(capture, raw, &ObservedStructureEngine).unwrap();
        let node = observed.artifacts.structure.nodes.get("ax:save").unwrap();
        assert!(observed.artifacts.assets.contains_key(&node.mask_ref));
        assert!(observed.artifacts.assets.contains_key(&node.crop_ref));
        assert_eq!(
            &observed.artifacts.structure.primary_frame_id,
            observed.capture.evidence.primary_frame_id()
        );
    }
}
