# Concurrent editing of the global shared model

## Implemented scope

`crates/server/src/shared/` integrates `ergo-transactions` with authenticated REST
requests, explicit region grants, stable content-derived identities, spatial
paging, immutable audit records, and server-owned static validation. Coordination
is **optimistic**, without region leases. Private `/api/worlds` snapshots and the
local MCP working copy are separate workflows. The browser and MCP edit the
configured common world; their working copies are caches of accepted state.

**There is no aggregate world-size, piece-count, or cell-reference limit.** A
world may grow to the capacity of its object store. No head contains a flat list
of its geometry, and no normal route exports or scans its complete geometry.
Limits apply to each request's working set, not to persistent world cardinality.

![Optimistic region dependencies and atomic publication](figures/concurrent-editing.svg)

## Object model and stable identity

Each world has a separate namespace and a `main` head. Root octants select:

- `0`: versioned owner/region-grant policy.
- `1`: adaptive spatial-reference octrees within cells, keyed by signed cell addresses.
- `2`: small immutable world metadata: name, geographic origin, frozen model CID.
- `3`: authoritative piece records indexed by full piece IDs, plus packed cell
  geometry, neighbor rows and construction lookups.
- `4`: paged authoring-assembly headers, membership, adjacency, and rule rows.
- `5`: allocated-cell directory, addressed by the signed cell octree.
- `6`: explicit global joint records; `7`: per-piece incident-joint directories.

Packed unary edges avoid allocating a storage object for each bit-group in a
64-level coordinate or 256-bit content ID. A spatial cell contains **references**
to pieces, not independent copies of their geometry. Each piece record selects
its pose, immutable mesh CID, assembly, assembly-local authoring number, and
complete set of spatial replicas. Its current content hash is its version.

The stable piece ID is SHA-256 of an immutable `Birth` record containing:

- An instance nonce and verified creating actor.
- Its authoring assembly ID.
- Initial geometry/pose values and initial mesh CID.

The creation record is an explicit immutable commit attachment. Identical assets
share mesh content; their instances retain distinct birth identities. Editing a
piece preserves its ID and replaces its content-addressed version. Deleting and
recreating a similar piece creates a new identity. IDs are full hashes, not
truncated UUIDs or a world-wide `u32` sequence.

Assemblies package a bounded import's meshes and paged local-to-global rule
references. Their local integers do not limit world cardinality. Temporary physics
IDs are allocated only after loading a validation domain. Imported rules/groups
remain assembly-scoped, while the explicit joint API connects global piece IDs
across assemblies. Incident directories join both endpoints into validation.
See [storage operations](storage-operations.md) for layouts, paging, and migrations.

## Permissions and atomic publication

Creating a world makes the authenticated creator its owner. Existing-world access
requires ownership or an explicit grant. A grant names a user and octree prefixes
relative to the signed cell-coordinate tree. A grant permits reading that world
and writing covered cells; it is not regional data secrecy.

Only the owner changes grants. Google authentication alone grants no editing
authority in another user's world. All writes use the existing signed session,
same-origin checks, and `X-Ergo-Request: 1` header. Development mode uses the
explicit development identity, rather than inventing a Google role.

Every edit reads the policy through its transaction. Before changing a piece, the
server checks all original and destination replica cells. Rule edits check the
referenced pieces' footprints. The server computes these footprints from trusted
mesh data and poses; clients do not submit authoritative bounds or replica lists.

Policy changes and geometry share the same root CAS. A concurrent revocation
invalidates a prepared transaction's policy read. There is no separate
check-policy-then-unconditional-write window. Stage uploads precede publication;
a failed validation or upload cannot publish partial geometry or references.

## On-demand complete dependency domains

The server does not load a whole world to discover an edit's dependencies:

1. Open the accepted base revision and read its policy, small metadata, and frozen
   physics model. Load the explicitly edited piece records and relevant assembly
   rule records.
2. Discover the **old** closure by following explicit constraints, authoring-group
   relationships, and spatially touching body boxes. Authoring reuses verified
   [neighbor rows](persistence-indexing.md#verified-neighbor-graph) under the
   same cell octree. Missing rows use a local octree built from complete packed
   cell records. Fine queries traverse covered spatial prefixes and reuse
   observed pages in transaction-local disk scratch. Verify meshes within the
   operation budget and retain the bounds used by geometry checks.
3. Stage piece changes and atomically maintain their authoritative records,
   original/destination cell references and construction occupancy. Update
   assembly-local mappings for deletion and validate changed rule references.
4. Observe a conservative swept footprint. Rediscover the **new** closure, starting
   with both old-domain and edited identities. Removing a support cannot omit its
   formerly supported neighbors simply because they are now disconnected.
5. Remap the complete affected set to temporary integer IDs, infer automatic
   connectors, apply the frozen server-owned measurement book, and run the static
   overlap/support/wrench certificate. The server runs no dynamics.
6. Attach an immutable audit/certificate and publish the geometry and verified
   neighbor rows by conditional root update.
   Disjoint dependencies can rebase automatically; changed dependencies produce
   HTTP 409 and require recomputation against a fresh accepted base.

The [validation source map](validation-gates.md) links each pre-commit check to
its implementation and distinguishes nominal body overlap, simplified
fixed/revolute connections, and the static gravity certificate.

The neighbor halo is the larger of the static position tolerance and the
`INFERRED_JOINT_HALO` used by connector inference. Stored render bounds include
nominal body bounds, so an intersecting body cannot hide outside its indexed
replicas. The swept sphere covers translation and rotation about the piece origin;
it registers dependencies, **not** a continuous-path collision-clearance claim.

Spatial scans protect against phantom insertions and missing neighbors. Loading
candidate piece versions protects against an existing cell member moving into
the neighborhood without changing cell membership. Cross-assembly contacts and
long support chains are followed until the closure is complete or the operation
budget is exceeded. No unloaded support is silently treated as empty space.

### Working-set limits, never world limits

Defaults are 10,000 loaded/candidate identities and 128 MiB of charged CBOR data per
edit. An operator-owned unlimited account plan removes the authoring identity-count
cap. Configure `ERGO_SHARED_WORKING_PIECES` and `ERGO_SHARED_WORKING_BYTES` to
change the ordinary count/encoded-byte budgets. Oversized closures return HTTP 413 before
publication. Imports are bounded batches; arbitrarily many separate assemblies
can coexist in a world whose total size exceeds those budgets.

The byte budget covers application CBOR, not a complete allocator RSS bound.
Index nodes, decoded structures, and serialization buffers have their own
overhead. Adaptive local spatial pages select bounding references before loading
piece geometry, and ordinary edits read per-piece rule rows. Immutable spatial
references are cached on disk by CID within the operation and charged once even when
overlapping neighbor queries revisit them. Whole-rule replacements remain subject
to the byte budget. Only current paged records are supported. There is no global
counter coupling unrelated imports.

Native staged objects, transaction predicates/journals, authoring dependency
indexes, generic discovery frontiers and rule-diff rows use
[disk-backed working state](native-working-state.md). Scratch has its own disk/cache
limits (`ERGO_SHARED_SPILL_BYTES`, `ERGO_SHARED_SPILL_CACHE_KIB`); exhaustion is
explicitly inconclusive and never publishes a partial root. Physical-body and
geometry broad-phase records spill too. Complete mechanical-component membership,
constraint collections, compression loads, canonical general-equilibrium inputs
and planner/verifier incidence use the same bounded working-state path. Assembly
rules and the final audit ID set can remain resident; this is not a whole-process
RSS bound.

### Frozen physical model

At world creation, the server captures its measurement book, tolerances, and
algorithm version in an immutable model object. That CID is in world metadata and
every audit. Edits use this frozen version, so another deployment's environment
cannot silently reinterpret unloaded regions under different assumptions.
Unloaded-region boundary certificates are not part of an implicit
whole-world revalidation. A new world can use a new configured model.

## REST workflow

The common world permits public browsing; authoring workspaces require a signed-in
identity. Writes require that identity and the same-origin request header.
Public coordinates remain X east, Y north, Z up.

MCP/API clients can use an expiring user delegation issued by `/api/auth/mcp-token`
for shared-world reads, creation, assembly imports, and geometry commits. It cannot
change grants, retention, or account plans. `publish_construction` uses the routes below and
confirms the accepted revision/assembly by read-back; it never accesses S3
directly. See [MCP setup and outcome handling](local-construction-mcp.md#publication-and-recovery).

- `POST /api/shared-worlds`: disabled when the common world is configured. In the
  general-purpose library/development workflow, `{name, geo}` creates a world and returns its
  UUID, revision, policy, and small metadata. It does not require seed geometry.
  Add `authenticated_editing: true` to allow all signed-in users to edit it;
  absent/false retains owner/region-grant access. Production MCP cannot create
  additional worlds.
- `POST /api/shared-worlds/{id}/assemblies`: `{base, scene}` imports a bounded
  `WorldExport` batch using the world's geographic origin. Returns its stable
  assembly ID, import-local → global piece mapping, accepted revision, and audit.
  Construction pieces, joints, fixed references, and groups are persisted; ground
  cache records are not authored terrain. The world uses the declared Z=0 floor.
- `GET /api/shared-worlds/{id}`: small head/metadata only, never a world export.
- `GET /api/shared-worlds/{id}/view?x=0&y=0&z=0`: bounded read-only cell
  region for browser navigation, with accepted revision and geometry. Optional
  `radius=1..32` selects a `(2r+1)³` cell region; omitted radius retains 3×3×3.
  Wider views traverse the sparse allocated-cell directory rather than every
  empty cell, bounded to 4,096 selected allocated cells and 16,384 directory rows.
  The response echoes `radius`. The navigator requests its fog distance plus a
  384-stud prefetch margin, independently of storage-cell size. It
  defaults to 50,000 pieces and 64 MiB of charged CBOR reads, using independent
  `ERGO_SHARED_VIEW_PIECES`/`ERGO_SHARED_VIEW_BYTES` budgets; oversized requests are
  rejected rather than truncated. Configured bounds are 1–100,000 pieces and
  1–67,108,864 bytes. Ordinary authoring and dynamics limits are separate;
  no complete mechanical-domain certificate or editable fragment is implied.
  Optional `format=cbor` selects compact typed CBOR; JSON remains the default.
  Responses negotiate gzip, support weak-ETag revalidation and include
  revision-safe read-cache diagnostics. `fully_resident_assemblies` identifies
  complete visual membership for cached camera focus, not mechanical completeness.
  `status=true` returns no geometry: it exposes the accepted revision, ephemeral
  phase and optional structured stage counters for the loading overlay. Polls can
  pin `revision=CID` to the same read. `from_x/from_y/from_z` are previous-centre
   cache hints; reuse requires the same revision/radius/budgets and a proof that all added
  cells are unallocated and no occupied cell was removed. They never permit partial
  or stale geometry. Responses expose applicable stage durations in `Server-Timing`.
  See [read-packet caching](loading-and-cache.md).
- `GET /api/shared-worlds/allowance`: the current actor's pacing allowance.
- `GET /api/shared-worlds/{id}/blocks?revision=CID&region=PATH&limit=64&after=PATH`:
  spatial cell-reference page. Region is a cell octree prefix (`/` by default);
  limit is 1–128. The returned `next` is passed as `after` with the same revision.
- `GET /api/shared-worlds/{id}/blocks/{x}/{y}/{z}?revision=CID`: one cell record.
- `GET /api/shared-worlds/{id}/blocks/{x}/{y}/{z}/pieces?revision=CID&limit=64&after=PATH`:
  spatial reference pages for a dense cell. Allocated headers may outlive occupancy.
- `GET /api/shared-worlds/{id}/pieces/{piece}?revision=CID`: one authoritative
  piece record, with its stable ID, geometry values, mesh CID, and replicas.
- `GET /api/shared-worlds/{id}/pieces/{piece}/mesh?revision=CID`: referenced mesh
  as immutable, hash-addressed CBOR, after world authorization. Revision-qualified
  responses are immutable-cacheable; the current-version URL requires revalidation.
- `GET /api/shared-worlds/{id}/assemblies/{assembly}?revision=CID`: small paged-rule
  header; `/pages?revision=CID&kind=1&limit=64` reads bounded membership/rule rows.
- `GET /api/shared-worlds/{id}/assemblies`: bounded pages of live summaries from
  the accepted construction index in S3. Pages include exact piece counts and
  creation attribution/time where recorded. Mesh mappings are inline; no
  membership, mesh payloads or geometry records are fetched on this path.
  Browser sorting applies to loaded pages. Existing worlds require the
  [construction-index backfill](storage-operations.md#construction-index-backfill).
- `GET /api/shared-worlds/{id}/assemblies/{assembly}/export?format=ldraw|ergo`:
  complete revision-consistent construction attachment, with normal read
  permissions. MPD embeds resolved part geometry and uses standard LDraw units;
  native JSON retains Ergo-specific metadata. Optional `revision` selects an
  accepted revision, also returned in `X-Ergo-Revision`.
- `GET /api/shared-worlds/{id}/assemblies/{assembly}/workspace?revision=CID`:
  `ergo-workspace-2` metadata-only manifest, not a full scene. `HEAD`/conditional
  `304` recheck current permissions and budgets before returning a token.
- `GET .../workspace/pages`: bounded posed-piece pages selected by membership,
  explicit `ids` or spatial-octree `bounds`, pinned to one accepted revision.
  Return shared mesh IDs separately from visual geometry, transport versions,
  `next`, and explicit partial-view scope; see [paged authoring](paged-authoring.md).
- `GET .../workspace/meshes/{mesh}?revision=CID&piece=LOCAL_ID`: separately resolve an assembly
  mesh after current permission/historical membership checks.
- `PATCH /api/shared-worlds/{id}/assemblies/{assembly}/workspace`:
  `{base,delta}` with `delta.format:"ergo-edit-1"`. Existing piece changes require
  their returned versions. Only explicit removals delete pieces; unloaded members
  remain. Unchanged identities are retained; additions receive new births.
- `PATCH /api/shared-worlds/{id}/assemblies/workspaces`:
  `{base,assemblies:[{assembly_id,delta},...]}` edits 1–32 distinct assemblies in
  one final state. Old/new complete mechanical closures, swept collision regions,
  permissions, pacing and frozen physics are checked before one publication.
  Budgets are aggregate. The receipt has one accepted revision/audit and per-assembly
  **upserted** ID mappings. The previous full-scene `PUT` protocol is removed;
   migrate all consumers and bound caches together for v0.5.35. Physical working
   state streams; authoring metadata and explicit exports retain separate budgets.
- `POST /api/shared-worlds/{id}/commits`: `{base, pieces, rules, joints, message}`. Each
  piece edit contains `{id, geometry, mesh}`; null geometry deletes the piece.
  A new geometry preserves the birth ID; optional mesh selects an uploaded,
  immutable mesh. Rule edits replace one assembly's joints/fixed/group lists.
  Dangling references and inconsistent membership are rejected.
- `GET /api/shared-worlds/{id}/joints/{joint}?revision=CID` and the paged
  `/pieces/{piece}/joints` route expose explicit cross-assembly links.
- `PUT /api/shared-worlds/{id}/grants`: `{base, grants, authenticated_editing?}`;
  owner-only grant/revoke or collaborative-access toggle.
- `GET /api/shared-worlds/{id}/history?limit=20&cursor=CID`: parent-linked commit
  and audit pages, limit 1–100. Pass `next` as the next page's cursor. Historical
  reads require current permission and an accepted branch revision.
- `PUT /api/shared-worlds/{id}/retention`: owner-configured opt-in keep-last-N.
- `GET /api/shared-worlds/{id}/events`: bounded, authorization-aware SSE notifications.
- `GET /api/shared-worlds?limit=32&cursor=...`: permission-filtered world discovery;
  `quad=...` selects the hierarchical geographic catalog.

Point routes default to the current revision. For consistent multi-object reads,
obtain the head once and use that revision for every page, piece, and mesh request.
Format-3 acceptance indexes verify historical membership without an ancestry walk.
Only the current shared storage layout is supported.
Pruned/unaccepted revisions return HTTP 410. See [operations](storage-operations.md).

Useful status codes are 401 (no identity), 403 (no grant/origin header), 409
(invalidated dependency/base), 413 (working-set budget), 422 (schema/physics), and
503 (maintenance or uncertain publication). A 503 publication response includes
the candidate commit CID; creation errors also identify the world namespace.
Do not blindly repeat non-idempotent imports after an unknown outcome; inspect
accepted history first. See [transaction failure handling](transactional-storage.md).

## Retention and maintenance

HTTP 429 reports free-user edit pacing, independently of world size. The default
capacity/refill is 10,000 brick changes per 86400 seconds, persisted per actor
across worlds and instances. Paid entitlement removes pacing, not authorization,
physical validation, or working-set limits. See [access and pacing](access-and-onboarding.md).

The service uses coordinated GC mode per world. Durable reader/writer pins block
an exclusive maintenance barrier. No pin or barrier expires by wall time. Normal
handle drops release pins asynchronously; explicit close awaits final unpinning.
Uncertain or cancelled root publications keep their pins until operator recovery.

With the same storage environment as the server:

```sh
cargo run -p ergo-server -- shared-maintenance-status WORLD_UUID
cargo run -p ergo-server -- shared-gc WORLD_UUID
cargo run -p ergo-server -- shared-compact WORLD_UUID OCTREE_REGION 10000
```

Collection streams the inventory and keeps the reachability frontier/mark set in
temporary sharded disk files, not a world-sized RAM collection. Set
`ERGO_GC_SCRATCH_DIR` to an existing directory with sufficient metadata space.
Ordinary `shared-gc` does not compact the whole index first. Regional compaction
has an explicit visited-node budget, and retained historical roots remain readable.
All history is retained by default. An owner may explicitly configure keep-last-N;
`shared-prune` advances retained acceptance indexes before `shared-gc` reclaims old
unreachable history. Current data, birth, mesh, model, and audit links are traced.

Crash/uncertain-request recovery is deliberately explicit:

```sh
cargo run -p ergo-server -- shared-recover-pin WORLD_UUID PIN_ID
cargo run -p ergo-server -- shared-recover-maintenance WORLD_UUID TOKEN
```

The holder and its remote mutation requests must already be stopped/settled.
Timeouts or age alone do not establish that. A failed/cancelled collector remains
fenced, preventing an old delete from racing a new writer that reuses the same CID.

## Publication boundaries

Each world head is one publication serialization point. The library supports
independent shard heads; a commit is atomic within one head. Derived
user/geographic catalogs and opt-in group publication are implemented. Packed paths,
LRU caching, and paging avoid world-sized loads but do not prove a live S3 commit
rate. Use the repeatable benchmark in
[transactional storage](transactional-storage.md) against the actual endpoint.

Current configuration, paging, maintenance and history installation are in
[storage operations](storage-operations.md). MCP updates complete existing
assemblies in place; browser construction entries navigate within the shared world.
