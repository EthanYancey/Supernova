use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
use supernova_model::Provenance;
use supernova_structure::{NormalizedRect, Visibility};

use crate::{
    AccessibilityNode, AccessibilitySnapshot, InaccessibleRegion, ObservedStructureEngine,
    PixelRect,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationCase {
    pub case_id: String,
    pub platform: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub snapshot_nodes: Vec<AccessibilityNode>,
    #[serde(default)]
    pub inaccessible_regions: Vec<InaccessibleRegion>,
    pub expected_nodes: Vec<ExpectedNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpectedNode {
    pub stable_id: String,
    pub role: String,
    pub state: Option<String>,
    pub parent_stable_id: Option<String>,
    pub pixel_bbox: PixelRect,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationReport {
    pub cases: usize,
    pub expected_nodes: usize,
    pub predicted_nodes: usize,
    pub matched_nodes: usize,
    pub precision: f64,
    pub recall: f64,
    pub role_accuracy: f64,
    pub state_accuracy: f64,
    pub parent_accuracy: f64,
    pub visibility_accuracy: f64,
    pub mean_bbox_iou: f64,
    pub min_bbox_iou: f64,
    pub provenance_violations: usize,
    pub empty_success_failures: usize,
    pub by_platform: BTreeMap<String, PlatformMetrics>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformMetrics {
    pub cases: usize,
    pub expected_nodes: usize,
    pub predicted_nodes: usize,
    pub matched_nodes: usize,
    pub precision: f64,
    pub recall: f64,
    pub role_accuracy: f64,
    pub state_accuracy: f64,
    pub parent_accuracy: f64,
    pub visibility_accuracy: f64,
    pub mean_bbox_iou: f64,
    pub min_bbox_iou: f64,
    pub provenance_violations: usize,
    pub empty_success_failures: usize,
}

impl From<&EvaluationReport> for PlatformMetrics {
    fn from(report: &EvaluationReport) -> Self {
        Self {
            cases: report.cases,
            expected_nodes: report.expected_nodes,
            predicted_nodes: report.predicted_nodes,
            matched_nodes: report.matched_nodes,
            precision: report.precision,
            recall: report.recall,
            role_accuracy: report.role_accuracy,
            state_accuracy: report.state_accuracy,
            parent_accuracy: report.parent_accuracy,
            visibility_accuracy: report.visibility_accuracy,
            mean_bbox_iou: report.mean_bbox_iou,
            min_bbox_iou: report.min_bbox_iou,
            provenance_violations: report.provenance_violations,
            empty_success_failures: report.empty_success_failures,
        }
    }
}

#[derive(Default)]
struct Totals {
    expected: usize,
    predicted: usize,
    matched: usize,
    role: usize,
    state: usize,
    parent: usize,
    visibility: usize,
    mean_iou_sum: f64,
    min_iou: Option<f64>,
    provenance_violations: usize,
    empty_failures: usize,
}

pub fn evaluate_cases(
    engine: &ObservedStructureEngine,
    cases: &[EvaluationCase],
) -> Result<EvaluationReport, EvaluationError> {
    let mut report = evaluate_cases_flat(engine, cases)?;
    let platforms: std::collections::BTreeSet<String> =
        cases.iter().map(|case| case.platform.clone()).collect();
    for platform in platforms {
        let subset: Vec<EvaluationCase> = cases
            .iter()
            .filter(|case| case.platform == platform)
            .cloned()
            .collect();
        let group = evaluate_cases_flat(engine, &subset)?;
        report
            .by_platform
            .insert(platform, PlatformMetrics::from(&group));
    }
    Ok(report)
}

fn evaluate_cases_flat(
    engine: &ObservedStructureEngine,
    cases: &[EvaluationCase],
) -> Result<EvaluationReport, EvaluationError> {
    let mut totals = Totals::default();
    for case in cases {
        if case.width == 0
            || case.height == 0
            || case.case_id.trim().is_empty()
            || case.platform.trim().is_empty()
        {
            return Err(EvaluationError::InvalidCase(case.case_id.clone()));
        }
        let frame_id = FrameId::new(format!("eval:{}", case.case_id))
            .map_err(|_| EvaluationError::InvalidCase(case.case_id.clone()))?;
        let frame = EvidenceFrame {
            frame_id: frame_id.clone(),
            captured_at_ms: 1,
            width: case.width,
            height: case.height,
            scale: 1.0,
            display_id: "evaluation".into(),
            source_window: None,
            frame_hash: format!("evaluation:{}", case.case_id),
            asset_ref: format!("evaluation/{}.rgba", case.case_id),
        };
        let evidence = EvidenceSnapshot::freeze(frame_id.clone(), vec![frame], 2, "evaluation/v1")?;
        let snapshot = AccessibilitySnapshot {
            evidence_id: evidence.evidence_id().clone(),
            frame_id,
            captured_at_ms: 1,
            provider_version: "evaluation-fixture/v1".into(),
            nodes: case.snapshot_nodes.clone(),
            inaccessible_regions: case.inaccessible_regions.clone(),
        };
        let structure = engine.build(&evidence, &snapshot)?;
        totals.expected += case.expected_nodes.len();
        totals.predicted += structure.nodes.len();
        totals.provenance_violations += structure
            .nodes
            .values()
            .filter(|node| !matches!(node.provenance, Provenance::Observed | Provenance::Unknown))
            .count();
        if !case.expected_nodes.is_empty()
            && structure.nodes.is_empty()
            && structure.unknowns.is_empty()
        {
            totals.empty_failures += 1;
        }

        for expected in &case.expected_nodes {
            let target_id = format!("ax:{}", expected.stable_id);
            let Some(predicted) = structure.nodes.get(&target_id) else {
                continue;
            };
            totals.matched += 1;
            if predicted.role == expected.role {
                totals.role += 1;
            }
            if predicted.state == expected.state {
                totals.state += 1;
            }
            if predicted.parent_id.as_deref().map(strip_ax) == expected.parent_stable_id.as_deref()
            {
                totals.parent += 1;
            }
            if predicted.visibility == expected.visibility {
                totals.visibility += 1;
            }
            let iou = pixel_iou(predicted.bbox, case.width, case.height, expected.pixel_bbox);
            totals.mean_iou_sum += iou;
            totals.min_iou = Some(totals.min_iou.map_or(iou, |current| current.min(iou)));
        }
    }

    let matched = totals.matched.max(1) as f64;
    Ok(EvaluationReport {
        cases: cases.len(),
        expected_nodes: totals.expected,
        predicted_nodes: totals.predicted,
        matched_nodes: totals.matched,
        precision: if totals.predicted == 0 {
            if totals.expected == 0 { 1.0 } else { 0.0 }
        } else {
            totals.matched as f64 / totals.predicted as f64
        },
        recall: if totals.expected == 0 {
            1.0
        } else {
            totals.matched as f64 / totals.expected as f64
        },
        role_accuracy: accuracy(totals.role, totals.matched),
        state_accuracy: accuracy(totals.state, totals.matched),
        parent_accuracy: accuracy(totals.parent, totals.matched),
        visibility_accuracy: accuracy(totals.visibility, totals.matched),
        mean_bbox_iou: totals.mean_iou_sum / matched,
        min_bbox_iou: totals.min_iou.unwrap_or(0.0),
        provenance_violations: totals.provenance_violations,
        empty_success_failures: totals.empty_failures,
        by_platform: BTreeMap::new(),
    })
}

fn strip_ax(value: &str) -> &str {
    value.strip_prefix("ax:").unwrap_or(value)
}

fn accuracy(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

fn pixel_iou(predicted: NormalizedRect, width: u32, height: u32, expected: PixelRect) -> f64 {
    let predicted = PixelRect {
        x: predicted.x_min * width as f64,
        y: predicted.y_min * height as f64,
        width: (predicted.x_max - predicted.x_min) * width as f64,
        height: (predicted.y_max - predicted.y_min) * height as f64,
    };
    let left = predicted.x.max(expected.x);
    let top = predicted.y.max(expected.y);
    let right = (predicted.x + predicted.width).min(expected.x + expected.width);
    let bottom = (predicted.y + predicted.height).min(expected.y + expected.height);
    let intersection = (right - left).max(0.0) * (bottom - top).max(0.0);
    let union =
        predicted.width * predicted.height + expected.width * expected.height - intersection;
    if union <= 0.0 {
        0.0
    } else {
        (intersection / union).clamp(0.0, 1.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EvaluationError {
    #[error("evaluation case is invalid: {0}")]
    InvalidCase(String),
    #[error(transparent)]
    Evidence(#[from] supernova_evidence::EvidenceError),
    #[error(transparent)]
    Inference(#[from] crate::InferenceError),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> EvaluationCase {
        EvaluationCase {
            case_id: "one".into(),
            platform: "synthetic".into(),
            width: 100,
            height: 100,
            snapshot_nodes: vec![AccessibilityNode {
                stable_id: "save".into(),
                parent_id: None,
                role: "button".into(),
                label: Some("Save".into()),
                state: Some("enabled".into()),
                pixel_bbox: PixelRect {
                    x: 10.0,
                    y: 20.0,
                    width: 30.0,
                    height: 10.0,
                },
                z_index: 1,
                visible: true,
            }],
            inaccessible_regions: Vec::new(),
            expected_nodes: vec![ExpectedNode {
                stable_id: "save".into(),
                role: "button".into(),
                state: Some("enabled".into()),
                parent_stable_id: None,
                pixel_bbox: PixelRect {
                    x: 10.0,
                    y: 20.0,
                    width: 30.0,
                    height: 10.0,
                },
                visibility: Visibility::Visible,
            }],
        }
    }

    #[test]
    fn reports_perfect_metrics_for_exact_fixture() {
        let report = evaluate_cases(&ObservedStructureEngine, &[case()]).unwrap();
        assert_eq!(report.matched_nodes, 1);
        assert_eq!(report.precision, 1.0);
        assert_eq!(report.recall, 1.0);
        assert_eq!(report.role_accuracy, 1.0);
        assert_eq!(report.visibility_accuracy, 1.0);
        assert_eq!(report.mean_bbox_iou, 1.0);
        assert_eq!(report.provenance_violations, 0);
        assert_eq!(report.empty_success_failures, 0);
        assert_eq!(report.by_platform["synthetic"].matched_nodes, 1);
    }

    #[test]
    fn zero_matches_do_not_report_perfect_accuracy() {
        let mut missing = case();
        missing.snapshot_nodes.clear();
        let report = evaluate_cases(&ObservedStructureEngine, &[missing]).unwrap();
        assert_eq!(report.matched_nodes, 0);
        assert_eq!(report.recall, 0.0);
        assert_eq!(report.role_accuracy, 0.0);
        assert_eq!(report.state_accuracy, 0.0);
        assert_eq!(report.parent_accuracy, 0.0);
        assert_eq!(report.visibility_accuracy, 0.0);
    }
}
