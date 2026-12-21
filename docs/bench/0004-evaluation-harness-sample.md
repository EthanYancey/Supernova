# Ticket 0004 structure evaluation harness sample

Date: 2026-12-22

This run validates the evaluation tool and JSON dataset format. The fixture is synthetic and is not a 300-task real benchmark.

## Command

```bash
cargo run -q -p supernova-inference --example structure_eval -- \
  --dataset bench/structure/sample-dataset.json
```

## Sample result

```json
{
  "cases": 2,
  "expected_nodes": 4,
  "predicted_nodes": 4,
  "matched_nodes": 4,
  "precision": 1.0,
  "recall": 1.0,
  "role_accuracy": 1.0,
  "state_accuracy": 1.0,
  "parent_accuracy": 1.0,
  "visibility_accuracy": 1.0,
  "mean_bbox_iou": 1.0,
  "min_bbox_iou": 1.0,
  "provenance_violations": 0,
  "empty_success_failures": 0,
  "by_platform": {
    "synthetic": {
      "cases": 2,
      "expected_nodes": 4,
      "predicted_nodes": 4,
      "matched_nodes": 4,
      "precision": 1.0,
      "recall": 1.0,
      "role_accuracy": 1.0,
      "state_accuracy": 1.0,
      "parent_accuracy": 1.0,
      "visibility_accuracy": 1.0,
      "mean_bbox_iou": 1.0,
      "min_bbox_iou": 1.0,
      "provenance_violations": 0,
      "empty_success_failures": 0
    }
  }
}
```

The real SPEC release metric still requires 300 recorded macOS/Windows tasks with independent ground truth.
