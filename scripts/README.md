# Ergo scripts

Run these from the repository root. Start with the guide for the task rather
than calling a test helper directly.

- **Build and verify:** `cargo xtask build-web`, `cargo test --workspace --locked`,
  and `python3 scripts/check-docs.py`. See the [operations runbook](../docs/operations.md)
  for browser and MCP smoke tests.
- **Package and release:** `python3 scripts/package-mcp.py --help`. Use the
  [distribution runbook](../docs/distribution.md) for publication and the
  [storage runbook](../docs/storage-operations.md) for migration.
- **Reproduce constructions:** use the maintained entry points in
  [model recipes](../docs/model-recipes.md) and [Paris landmarks](../docs/paris-landmarks.md).
  `build/` contains their recipe implementations and helpers.
- **Profile or diagnose:** use the profiling commands in
  [display indexing](../docs/3d-display-indexing.md) and the
  [operations runbook](../docs/operations.md). `test-*` scripts are isolated
  regression checks or integration harnesses, not deployment commands.
