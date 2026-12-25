# Collaboration and scale-out plans

These items are not implemented.

- Cross-head/shard atomic commits and an explicit distributed coordination design.
- Model migrations with certified unloaded-region mechanical boundaries.
- Hierarchical leases only if a workflow needs them; the current protocol is
  optimistic validation plus conditional root publication.
- Idempotent model-creation recovery receipts and stronger multi-client workflows.
- Capacity studies against actual hot-shard workloads before enabling group
  publication broadly; paging alone is not a throughput guarantee.

## Make the normal read and write paths cheaper

- Use the [cell version index](../docs/persistence-indexing.md#construction-lookup-and-cell-freshness)
  for browser geometry refreshes. Compare cell versions before pulling changed
  payloads; retain unchanged cells and deduplicate by birth ID locally. Extend
  manifests to aligned groups where measurement shows per-cell lookups dominate.
- Benchmark an authorized batch stream of immutable packed cell data against the
  existing reconstructed view packet. Measure cold S3 GETs, time to first byte,
  transferred bytes and client decode time before replacing the view builder.
- Measure reuse of exact contact and connector rows keyed by endpoint geometry
  and frozen model. Keep cross-cell rows and verify complete candidate coverage,
  including insertions into previously empty cells. The current broad-phase
  neighbor graph does not establish an exact contact or a stable load case.
- Extend the [client proof path](../docs/paged-authoring.md#client-certified-sparse-edits)
  to initial imports and browser mutations. Include newly assigned identities
  and complete old/new dependencies, then measure proof verification and S3
  discovery separately from client solving.
