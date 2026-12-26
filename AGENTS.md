# Supernova

Supernova is a local-first desktop workbench that captures observed work, builds a trusted evidence tree, and routes optional cloud models under explicit consent.

## Verify

- `cargo fmt --all -- --check`
- `cargo test --workspace -q`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `node scripts/test_shell_ui.mjs`
- `node scripts/check-agent-docs.mjs`

## Docs

- [Engineering rules](docs/engineering-rules.md)
- [Module map](docs/module-map.yaml) · [Cloud isolation](docs/cloud-isolation.md) · [ADR index](docs/adr/README.md)
- [Product specification](SPEC.md)
- [Operations](docs/operations.md) · [Release retros](docs/releases/README.md)
