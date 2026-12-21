# Ticket 0004 structure engine warm lower bound

Date: 2026-12-22

This is a local warm-engine lower-bound measurement for the deterministic accessibility-first engine. It is not a Windows result, a cold-start metric, a 300-task accuracy result, or release approval.

## Environment

- Host: Apple M4
- Memory: 24 GiB
- OS: macOS 27.3
- Architecture: aarch64
- Engine: `accessibility-first/deterministic-v1`
- Provider fixture: `synthetic-grid/v1`

## Command

```bash
cargo run -q -p supernova-inference --example structure_bench -- \
  --nodes 128 --iterations 30 --warmup 5
```

## Fixture

- 1440 x 900 RGBA frame
- 128 accessibility nodes in a deterministic grid
- Full structure build plus node crop PNGs, contrast masks, and unknown-region masks
- Input hash: `2ea4d99ec89c1db248e44e2155c60042d58e6465a11571d6377889836fdb208d`

## Result

| Metric | Value |
| --- | ---: |
| P50 | 538.440 ms |
| P95 | 545.186 ms |
| P99 | 550.838 ms |
| Max | 550.838 ms |
| Generated assets | 831 |
| Asset bytes | 98,253 |

The warm synthetic lower bound is below 2 seconds on this host. Real accessibility trees, real window pixels, cold model/runtime startup, and Windows validation remain required before the SPEC threshold can be claimed.
