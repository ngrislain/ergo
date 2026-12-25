# Architecture and execution boundaries

Ergo has one hosted public Sandbox. Authenticated accepted edits share the same
S3-backed world. The browser list visits constructions at their real positions;
it does not open alternate worlds.

![Execution and persistence architecture](figures/architecture.svg)

## Storage, verification, and computation

- **S3** is the authoritative durable store and handles bulk reads and writes of
  world data. Use packed objects to trade some extra storage and transfer for
  fewer dependent remote requests.
- **The server** streams large inputs from S3 in bounded pages where practical.
  It owns authoritative indexes, validation, structural checks, and publication.
  Delegate the expensive part of those operations when the result can be checked
  independently.
- **Clients** do the heavy computation, including stability solving, geometry
  analysis, and building or updating derived indexes. Treat every client result
  as untrusted. Before accepting an edit, the server verifies the result and its
  completeness against the pinned world revision and, for structural claims,
  the frozen physical model. A result the server cannot verify cannot authorize
  publication.

This is a design principle. The sections below describe the current
implementation, including structural solves that still run on the server.

Keep world reads behind the same-origin API. It resolves the accepted snapshot
and checks current access before handing out metadata or geometry. Raw bucket
keys and content hashes do not encode those checks. If bulk bandwidth becomes
the bottleneck, consider a CDN for explicitly public immutable bundles; first
measure cold S3 request counts and time to first byte.

## Client engine

Three entry points use the same Rust/WASM WebGL2 implementation:

- The Leptos browser workbench streams bounded shared regions, supports orbit/fly/
  walk navigation, displays live GPS and maintains private placement context.
- A minimal HTML/WASM MCP client performs local editing, simulation and actual
  image capture. It mounts no full workbench and stays idle between jobs.
- The public homepage supplies a small illustration/input adapter with explicit
  full-detail and cursor-light parameters.

`crates/client/src/scene.rs` and `scene/{view,ground}.rs` plan native cell instances,
camera/light visibility, projected detail and ground. `renderer/batches.rs` shares
prototype buffers between separate color/depth lists and skips unchanged uploads.
Lighting, sky, shadows and material code are shared. See the
[display pipeline](3d-display-indexing.md) and [lighting](lighting.md).

Rapier integration and all time-stepped probes run in the local WASM client.
Physics uses a complete mechanical working set; turning the camera cannot remove
a support from the simulation. Render LOD is not a physics-body model.

## Native model and asset boundary

Construction files are `ergo-construction-1`; reusable definitions are
`ergo-model-1`, with typed targets and public native transforms. Import adapters
convert external documents before these descriptions are stored. Parts are
entries of the synthesized `ergo-part-library-2` document plus Ergo geometry
objects. Native readers accept the current versions only. See [formats](construction-format.md) and [parts](part-catalog.md).

## Thin native MCP bridge

`crates/mcp/src/main.rs` owns stdio/schema handling, a capability-protected loopback
job API, private cache files, part I/O and authenticated remote requests. A single
continuously driven Tokio runtime serves browser jobs while stdio waits.

Native remote handlers open shared constructions, read allowance/last-position
context and publish validated edits. The browser returns the tool result and
any proposed workspace snapshot in one short loopback request. The stdio
worker owns the rest of the edit, so certification and publication do not
require that browser connection. For indexed sparse edits, the native bridge
reads revision-pinned packed cells and rules, indexes the bodies, finds the
affected domain and computes the stability proof before sending the write.
The bridge does not render or run rigid-body dynamics.
Browser jobs return actual WebGL PNGs, not generated concept illustrations.
Publication credentials remain in the native process, outside local WASM.

## Server

The Axum service performs I/O, authentication, normalization, bounded dependency
discovery, static acceptance and conditional publication. It runs no dynamic
simulation or rendering. Important routes include:

- `/api/config`, `/api/catalog`, `/api/catalog/parts`, `/api/parts/{part}`,
  `/api/part-objects/{mesh_hash}`, `/api/library/{revision}/{library,reviewed}.json`,
  `/api/ground/{x}/{y}`.
- `/api/import`: convert an uploaded model to an Ergo preview.
- `/api/shared-worlds` and `/api/shared-worlds/{id}`: the one hosted world/head.
- Assembly lists, the [spatial index](persistence-indexing.md#construction-lookup-and-cell-freshness),
  bounded `/location`, metadata-only `/workspace`, authoring `/workspace/pages`,
  shared mesh, rules and piece APIs.
- `/view`, cell pages, accepted history, events, grants and retention controls.
- `/api/user-position`: private own-user last camera/target context.
- `/api/auth/me`, `/api/auth/mcp-token`, `/api/auth/logout` and Google callbacks.

Private account records, native caches and the authoritative world have separate
[S3 namespaces](object-store-layout.md). The reusable transaction library owns
immutable CBOR, read/predicate validation, durable maintenance pins and head CAS.
The service supplies authenticated authors and schema-linked retention tracing.
Shared-region loading uses typed CBOR/gzip and discardable revision-keyed encoded
read packets. Current authorization is checked before cached responses or 304s;
authoritative validation never consumes these packets. See
[loading and caching](loading-and-cache.md).
Native transactions spill staged bytes, predicate/edit journals and upload
frontiers to [disposable local working stores](native-working-state.md).
Authoring dependency indexes, traversal state and rule-diff rows share that store;
they are not another source of accepted geometry or publication authority.
Native commit histories use verified private files and fallible ordered record
lists. Snapshot/file caches keep bounded headers, not decoded edit vectors.
Conditional immutable upload still needs one capped encoded buffer; canonical
commit bytes and the head CAS are unchanged. See [commit records](commit-history.md#bounded-native-commit-records).

## Acceptance

The server normalizes client geometry claims with its frozen physical data,
rejects overlap/floor crossings, and validates the complete affected old/new
contact/constraint/group domain. Loose bodies use nonnegative compression load
flow; constrained bodies require a valid wrench assignment and measured joint
capacities. Oversized domains are rejected, never silently truncated.
Stability checks discover complete independent contact/joint islands and certify
them sequentially; loops stay together and a shared physical support is not cut.
Compression retains a pending-load frontier, while general solver matrices are
built only for bounded local partitions, with explicit coupled interfaces and
bounded matrix-free balance correction. One independent assembled witness must
pass. Shared-native solver plan/interface records and scalar reaction state use
the [paged workspace](partitioned-stability.md#paged-coordinator-state). Shared-native
geometry checks read normalized bodies and conservative candidates from disk through
the same physical gate as resident local/WASM slices. Complete mechanical
components are discovered through disk-backed membership; compression streams
height-ordered load records and general equilibrium reads canonical problem rows.
Constraint, component and independent planner/verifier indexes spill as well;
only bounded local kernels and capped numeric correction metadata materialize;
no partial island result is published. Shared validation infers joints once, after
frozen-model normalization, through this same gate rather than a preliminary copy.

For [client-certified sparse edits](paged-authoring.md#client-certified-sparse-edits),
the server checks the proposed domain against the complete affected domain
during the write and verifies canonical geometry. The native client computes
the contact and joint reactions for the complete load profile. The server
independently verifies gravity and three randomly selected lateral cases in
each component and records the selection in the audit. Imports, direct commit
requests and ordinary workspace PATCHes continue to use the server solver on
the complete profile.

Audit and model/policy links publish with the accepted head. An uncertain write is
fenced and not blindly retried. See [validation](validation-gates.md),
[shared protocol](concurrent-global-editing.md) and [transactions](transactional-storage.md).

## Build boundaries

`cargo xtask build-web` separately compiles the workbench and minimal MCP WASM
entry points and generates bindings. `cargo xtask build-site` compiles the same
engine for the public guide. Ordinary native server builds need no WASM toolchain;
prebuilt MCP consumers need no Rust. Release packaging combines native binaries
and matching WASM assets with version/checksum guards.
