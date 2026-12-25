# Changelog

## [Unreleased]

## [v0.12.0] — 2026-12-25

### Added

- Browse constructions nearest first or search the packed catalogue by name or
  ID. Clients can compare Merkle versions and fetch only changed packed geometry
  pages at the accepted revision.
- The compact workbench puts GPS, movement modes, wall pass-through, search
  and downloads in the left panel, with a one-click full-screen control.

### Changed

- MCP builds sparse-edit stability proofs locally from revision-pinned indexed
  cells. Upgrade the server and the native bridge together.
- The construction list reads packed summaries directly from the accepted S3
  index instead of caching catalogue responses in S3. Existing worlds need a
  verified `shared-index-assemblies` backfill before rollout.
- The server checks gravity and three randomly selected lateral load cases per
  component of a submitted sparse-edit proof and records the selection in the
  audit. The client still computes a proof for the complete load profile.
- Walking adds camera sway from actual steps, and jumps and falls use
  Earth gravity at avatar scale. Arrow, A and Z controls use outlined keycaps.

### Fixed

- Native MCP certification can solve a bounded contact-only balance when the
  fast constructive bearing check cannot distribute the load. The result
  still requires independent verification.
- The native client can calculate joint loads for unsupported limbs and
  accessories before solving for bearings, then verify the full equilibrium.
- Certified edits can omit zero reactions from general equilibrium proofs when
  the server advertises support. Existing dense proofs remain supported.
- Large certified edits can configure the overall native MCP wait separately
  from the HTTP deadlines for draft retrieval and submission.

## [v0.11.0] — 2026-12-14

### Added

- Native MCP clients compute stability proofs for sparse edits from streamed
  drafts. The server independently verifies the reactions before accepting an
  edit, without running the solver on the certified path.

### Fixed

- Retry an interrupted immutable object response body once, without retrying
  publication requests or caching partial bytes.

## [v0.10.0] — 2026-12-12

### Added

- Persist verified spatial neighbor edges under the existing cell octree. MCP
  and browser edits and imports send bounded neighbor hints. Add a resumable
  whole-world neighbor backfill and coverage check.

## [v0.9.0] — 2026-12-10

### Added

- Add a read-only operator command to stream packed cell geometry at a pinned
  revision for client-side dependency experiments.

## [v0.8.1] — 2026-12-10

### Changed

- Batch shared-edit dependency scans by spatial prefix, spill reusable pages and
  references to local scratch, and retain only verified mesh bounds during
  geometry checks. Dependency logs and the single-seed operator profile report
  spatial page reuse and scratch usage.

## [v0.8.0] — 2026-12-09

### Added

- Add opt-in MCP bridge diagnostics on stderr or in a file, with request,
  startup, browser job, and publication timings.

## [v0.7.0] — 2026-12-09

### Changed

- Answer MCP `ping` requests during tool calls while the request queue has room.
- Use the standard five-minute HTTP deadline for workspace manifest and page reads.
- Require fixed-pose equilibrium under gravity and the seeded 0.01 g lateral
  profile before publication. Local preflight uses the same load profile.
- Reuse the native validation workspace across load cases and avoid redundant
  spatial reads in sparse neighbourhoods.

## [v0.6.0] — 2026-12-03

### Changed

- Keep each MCP working copy and lock in user state, and share the user asset
  cache across projects using the same origin. MCP discovery does not create
  files or open a browser. Use `ergo-mcp --print-workspace-path` and the
  [migration guide](docs/local-construction-mcp.md#user-storage-and-migration)
  to keep older project-local working copies; `--workspace` still overrides the
  default.
- Launch Claude Code's packaged MCP bridge with the runtime resolved from the
  plugin cache.

### Removed

- Remove superseded one-off model demos and point users to the
  [supported script entry points](scripts/README.md).

## v0.5.42 — 2026-11-23

- Log request IDs and stage timings for shared construction edits, including
  the accepted revision, to distinguish server stalls from MCP read-back timeouts.

## v0.5.41 — 2026-11-18

- Resolve MCP positions from packed cells and reuse a bounded server-disk
  index of physical bounds. Unchanged cells retain their cache entries across
  revisions; low disk space falls back to an uncached lookup.

## v0.5.40 — 2026-11-18

- Speed up MCP construction lookup by map position. Search close to the target
  first and widen only as needed, keeping the same nearest-match rule and
  maximum search area.

## v0.5.39 — 2026-11-17

- Fix the HTTP 403 Chrome could show after MCP approval. The HTTPS sign-in
  page now preserves the origin on the local handoff without exposing the
  approval URL or relaxing callback validation.
- Give MCP sign-in and approval a dedicated screen, separate from manual token
  setup. The local callback shows a confirmation or explains how to retry.

## v0.5.38

- Answer the MCP handshake before browser sign-in: `ergo-mcp` reads the
  public server configuration, replies to `initialize`/`tools/list`, and runs
  sign-in, shared-world loading, library mirroring and the WASM client in the
  background. Tool calls made during approval return the sign-in link; hosts
  with short connection deadlines (Claude Code's 30 s) no longer time out.

## v0.5.37

- Distribute OpenCode and Pi plugins through npm with the matching prebuilt MCP
  bridge, repository metadata and GitHub trusted publication. Preserve the
  authenticated v0.5.36 bootstrap artifacts; publish this new immutable version
  through the existing provenance-enabled release workflow.
- Replace checkout-first website setup with npm installation for OpenCode/Pi
  and remote marketplace setup for Claude Code/Codex. Keep the human browser
  approval flow, local stdio transport and client-specific build skills; no
  remote MCP endpoint or new data migration is introduced.
- Synchronize the website's machine-readable guide, clipboard/mobile/no-JS
  checks and operator documentation with the no-manual-clone installation paths.

## v0.5.36

- Package the build/inspiration skill and stdio MCP bridge as source plugins for
  the remaining agent hosts, alongside the existing Claude Code/Codex portable
  package: OpenAI presentation metadata under `extensions.com.openai` in
  `plugins/ergo/plugin.json`, an OpenCode server plugin
  (`plugins/opencode-ergo`) registering the `ergo` MCP server with the
  documented timeouts plus the `ergo-build` skill, and a Pi package
  (`plugins/ergo-pi`) registering the same server, a 3,900-second per-request
  timeout and the build skill. The OpenCode and Pi packages declare the
  matching `@ngrislain/ergo-mcp` bridge as a pinned npm dependency and launch
  it from the plugin's own `node_modules`, falling back to a globally
  installed PATH bridge for checkout-local loads.
- Add `plugins/ergo/package.json` and a deterministic `npm-shrinkwrap.json`
  (generated by `python3 scripts/package-mcp.py plugin-lock`) so Claude Code
  installs the version-matched bridge into the plugin cache on marketplace
  installs; the lock pins an exact version with an https registry URL and no
  integrity, which npm and Claude Code record on first install. The OpenAI
  desktop hosts keep requiring the documented global bridge install.
- Publish `@ngrislain/opencode-ergo` and `@ngrislain/ergo-pi` from the release
  workflow after the verified bridge reaches npm:
  `scripts/publish-plugins.py` validates the version/pin/contents of each
  packed plugin, reconciles immutable npm versions by exact integrity and
  never repeats an accepted publication. `scripts/test-plugin-packages.py`
  exercises those publication boundaries offline, and the version job also
  packs the real plugin directories and validates their contents.

## v0.5.35

## v0.5.35

- Complete shared-native physical working-state streaming: spill joint/anchor
  collections and pair indexes, component union-find/membership records,
  compression order/load markers, canonical equilibrium inputs, Morton planner
  incidence/owners and the independently derived witness-checker incidence.
  Materialize only bounded local SOCP inputs and optional numeric correction
  metadata within the existing 32 MiB estimate. Missing/corrupt records or work
  limits remain inconclusive; no spatial cut becomes an artificial support.
- Include reviewed stepped/compound bearing patches in canonical general-solver
  contacts as well as compression/component discovery. Keep all capacities and
  exact frozen-model body/connector predicates authoritative.
- Bound decoded validation-record caches to 256 records / 256 KiB accounted
  payload per store and encoded records to 64 KiB. Use optimized binaries for
  browser CI startup without raising solver or server-memory budgets.
- Keep container scratch on owned `/var/lib/ergo-tmp` through `TMPDIR` and
  `SQLITE_TMPDIR`: Scaleway sandbox v2 `/tmp` is RAM-backed. Provision approximately
  4 GiB of ephemeral disk while preserving the existing 2 GiB RAM allocation;
  verify non-root disk-backed writes in the actual container smoke test.

- Stream shared-native geometry validation through normalized, checksummed body
  records and conservative SQLite RTree candidate pages in transaction-local
  scratch. Use one physical gate with resident/WASM slices; preserve complete
  mechanical-component discovery and atomic publication. Bound decoded body
  caching; refuse missing/corrupt index data and storage exhaustion as inconclusive.
  Global joint/component and complete-component input records also spill.
- Page shared-native coupled-equilibrium plan/interface records and global
  reaction state into transaction-local storage. Use bounded, checksummed scalar
  pages and the same independent body-wise verifier/correction through fallible
  reaction accessors; storage errors remain inconclusive with no RAM fallback.
  Keep local/WASM storage adapters on the same coordinator and expose spill-work
  diagnostics. Canonical inputs and planner/verifier indexes now use fallible stores.
- Spill per-operation piece-cache entries without changing unique loading charges
  or cached absence semantics. Infer shared-native joints once after frozen-model
  normalization instead of building a preliminary duplicate inference list.

- Construct and load native format-3 commit histories through verified private
  files and fallible ordered edit/blob iterators, preserving canonical bytes and
  IDs. Migrate batching, GC and maintenance to the same path; bound CBOR length
  hints before decoding and retain immutable create-if-absent/head-CAS guarantees.
  Cap grouped commit-file totals, avoid caching their encoded bodies, and stream
  uncached immutable-upload proofs. The SDK still needs one capped conditional
  upload buffer; this is not a fixed whole-process RSS guarantee.

- Spill native staged objects, transaction predicates, ordered edit journals,
  attachments and upload frontiers to bounded disposable SQLite working stores.
  Share immutable snapshot commit metadata, bound decoded-node caches and staged
  upload batches, retain complete retry reachability after partial uploads, and
  refuse scratch failures without RAM fallback or partial publication.
- Externalize authoring dependency edges, incident constraints, traversal queues
  and rule-diff records to the same transaction-local store. Configure scratch
  disk/cache budgets separately from authoring CBOR limits; report scratch
  exhaustion as inconclusive. Physical component records spill; commit records
  now use verified file-backed lists. Accepted formats and the atomic head CAS
  are unchanged.

- Couple bounded local equilibrium SOCPs with explicit joint/contact interface
  consensus, without cut anchors. Refine oversized partitions under KKT dimension
  limits and independently verify a single force witness body-by-body with
  compensated summation. Report solver-work diagnostics; numerical/budget limits
  are explicitly inconclusive, never a physical instability claim or publication.
  Nondimensionalize force/torque solves, use workload-aware Morton-ordered cores
  and bounded matrix-free balance correction; independently check every corrected
  candidate against the original capacities and contact signs.
- Add authoritative paged group headers and complete descendant-group loading
  through MCP/API, including internal joints/anchors and outside/global transform
  fences. Use manifest group-ID floors and order-independent group preconditions;
  ungrouping preserves unloaded parents. Private assembly-metadata edits retain
  full permission checks. Physical input/index handling uses bounded disk-backed access.
  Tombstoned empty groups no longer break full export or paged group discovery;
  missing headers with live orphan membership still fail closed.

- Replace full-workspace authoring transport with revision-pinned manifests and
  bounded posed-piece pages, using the existing canonical spatial octree for
  region selection. MCP opens metadata first and loads geometry explicitly with
  `read_construction_page`; residency is limited to 2,048 pieces / 32 MiB.
- Submit sparse `ergo-edit-1` PATCH deltas with posed-record version preconditions;
  preserve unloaded members and stable IDs. Remove the full-scene PUT handlers;
  migrate native/browser callers, tests and recipe export paths. Full exports are
  explicit and separate from the page cache.
- Provide a locked, dry-run-by-default operator migration for old accepted MCP
  caches. World geometry and native proposal formats are unchanged. Shared-native
  physical working state streams; explicit local scenes and authoring metadata
  can remain resident.

## v0.5.34

- Certify independent mechanical islands sequentially, retaining all joint and
  nominal/reviewed bearing contacts, including castle-panel wings. Try compression
  per island and build general-equilibrium matrices only when that island needs
  them. Compression load propagation retains only pending loads and releases each
  processed body. Reports expose island count and largest general solve; the
  affected scene/spatial index still materialize, and publication stays atomic.

- Reduce shared-save memory: encode canonical CBOR arrays incrementally instead
  of constructing a whole generic value tree; cap each tree's decoded immutable
  read-node cache at an accounted 8 MiB, separate from staged writes. Keep existing
  canonical bytes/content IDs, validation and publication semantics.
- Share accepted replacement rules and avoid a duplicate decoded old-piece map
  and redundant member-by-member spatial warming. The read-only dependency profile
  now uses the same combined-bounds closure as assembly replacement. Uploads and
  the affected physical scene still materialize; this is not end-to-end streaming.

## v0.5.33

- Saving an edit to a very large shared assembly (Saint-Sulpice, the castle) no
  longer times out. A replacement finds the assembly's outside neighbours with
  one spatial query instead of one store round trip per piece, reuses the old
  dependency closure for the new state, and writes only the rule records that
  changed. A one-brick edit of a 75,000-piece assembly took about 36 s locally
  instead of 830 s. The MCP allows a workspace commit the same 3,600 s as a
  complete construction download.
- The equilibrium certificate accepts a solution that passes its independent
  check even when the solver stops short of its own tolerance; a server test
  that failed one run in three now passes consistently.

## v0.5.32

- Re-release of v0.5.31, whose npm package and GitHub release were not
  published: two release checks still expected the old capacity rule. Cars,
  guards and archers are now expected to be publication-ready, and the isolated
  web-test server gets a minute to start (a debug build validates its fixture
  examples with the unoptimized equilibrium solver).
- `validate_native` also reads materialized exports and shared workspace
  responses.

## v0.5.31

- Replace the spanning-tree static certificate with one general static
  equilibrium per scene (a sparse second-order cone program, Clarabel, also in
  WASM). Load loops now share their loads, so chains hung between two supports,
  pinned trusses and two-handed holds can be admitted. Reports give
  `max_joint_utilisation`; failures name the joints that would need more
  capacity.
- Resolve joint capacities as measured book, then reviewed connector estimates
  (`connector-estimates.json`, `estimate:ergo-connector-review-v1`), then none
  (the joint carries no load). Technic pins and axles, wheel bearings, tyres and
  minifigure shoulders, wrists and hand grips have reviewed estimates; studs
  still need measurements.
- Friction pins (2780 and every pin except 3673) and minifigure shoulder, wrist
  and hand-grip clips are now revolute joints that hold up to their friction
  torque, in admission and in physics. Free bearings keep a small bearing
  friction. Guards and archers publish holding their spears, shields and bows.
- Pose pieces at any angle about a registered pivot: MCP `rotate_about_pivot`,
  `inspect_brick` `pivots`, and pivot buttons in the viewer's inspector. Group
  rotations are no longer snapped to the grid.
- `simulate_gravity` settles (damped, at most 8 s), projects every connection
  back onto its exact geometry and keeps a validated pose: a Technic chain
  settles into its hanging shape and becomes publishable.
- Beams pinned at free angles no longer collide with their own pins.
- Rework the articulated Technic Eiffel Tower (`scripts/build/eiffel_truss.py`):
  hanging central bearing bricks and full-length foot bearings; its 4,096 parts
  now pass admission locally (it is not yet published).
- `validate_native` takes the current part library (`--library`);
  `publish-landmark.py` downloads it from the target origin.
- Add `scripts/test-articulation.py` to the release checks.

## v0.5.30

- Treat every library piece alike in the catalogue, `/api/catalog/parts` and
  MCP `get_catalog`: one ID-ordered list of supported pieces, with no
  reviewed/derived labels or tiers. BrickLink items without official geometry
  are a separate list (`list=bricklink`). Each piece still states its mass
  source; estimated masses are labelled.

## v0.5.29

- Order the parts catalogue and `/api/catalog/parts` results by natural part
  ID across every tier (BrickLink-only items by BrickLink number).
- Light every catalogue preview with one camera-relative key light (upper
  left, behind the viewer) and two-sided shading, so official parts with
  inconsistent face winding shade alike.
- Add the read-only `ergo-server shared-part-inventory WORLD_ID`: alias part
  IDs, unknown parts and stored geometry that differs from the library.

## v0.5.28

- The parts catalogue opens on the whole library (reviewed parts first, then
  derived parts, then BrickLink-only items) instead of only the reviewed tier.
- Seed test stores without a server binary; fix the release container and npm
  package checks.

## v0.5.27

- Make the whole official LDraw library buildable as one synthesized part
  library (`ergo-part-library-2`), deduplicated against BrickLink numbers via
  Rebrickable.
  - 138 human-reviewed parts keep their records, now committed as
    `crates/world/library/reviews.json`.
  - About 17,700 other parts get automatically derived (`auto-v1`) nominal
    bodies, stud and socket grids and calibrated ABS volume masses, labelled as
    estimates.
  - BrickLink items without official geometry are listed but not buildable.
- Add `ergo-server parts-sync`, `parts-check` and `parts-publish`.
  - Inputs are stored content-addressed and synthesis is deterministic.
  - Objects, then the library, then the `current` pointer are published.
  - A server with an empty store runs the first synthesis before serving.
  - Objects stream to the store while baking, so memory stays bounded.
- Add the operator-only `POST`/`GET /api/admin/parts-sync` (`ERGO_OPERATOR_IDS`).
  A published revision is hot-swapped into the running server.
- Remove the compiled `sources.lock.json`, the embedded `parts.pack`, per-part
  `assets/parts/` descriptions and runtime LDraw fetching (`ERGO_ASSET_FETCH`,
  `ERGO_ASSET_SOURCE_URL`, `ERGO_ASSET_LIBRARY_DIR`).
  - Browser, MCP and static site install the verified library document.
  - The MCP mirrors it, with fetched objects, for offline use.
- Rework the unlisted parts catalogue around server-side paged search
  (`/api/catalog/parts`):
  - library tier and category filters;
  - Reviewed/Derived/BrickLink-only badges;
  - alias and BrickLink-number lookup.

  MCP `get_catalog` gains `search`, `category`, `tier` and `cursor`.
- Use the shared logo mark and wordmark on the catalogue and MCP Inspector pages.
- Record in AGENTS.md: migrate forward and do not keep legacy systems.

## v0.5.26

- Fix the shared-world editing handoff link and add explicit, human-approved
  browser delegation with private token renewal for the native MCP bridge.
- Avoid redundant full assembly scans on cold authoring reads; use bounded
  immutable member/piece lookahead, and return an explicitly conservative
  external-dependency warning for wide constructions instead of blocking on
  an unbounded read-only dependency walk. Authoritative edit validation remains
  unchanged. Add read-only operator workspace profiling and phase diagnostics.
- Package source plugins for Codex and Claude Code; search existing LEGO sets
  by feature for inspiration, and return actionable build feedback with optional
  real WebGL views rather than treating validation as aesthetic review.
- Add an unlisted local-only official MCP Inspector host page. The unlisted 3D
  pieces and colors catalogue continues to use real sourced geometry.

## v0.5.25

- Inventory/backfill packed read projections across every allocated world cell in
  bounded pages. Verify all canonical model/policy/physics Merkle subtrees remain
  identical and let changed accepted roots invalidate local view/workspace tokens.
- Close successful block-packing reader pins, including already-packed skips, and
  stop whole-world packing if an external head change intervenes between cells.
- Add `shared-pack-region WORLD_ID X Y Z [RADIUS]` storage-operator backfill: enumerate the
  allocated cells of a bounded cube through the region reader's sparse directory scan and pack
  each unpacked cell's read projection in one storage-only commit per cell, reporting
  packed/already-packed counts and per-cell revisions. Add an optional matching radius to
  `shared-warm-view` so warmed packets cover what the navigator actually requests.
- Keep the user's camera during progressive region previews: fit once when the partial preview
  begins, never re-frame later batches, and only re-fit at completion when the camera is
  untouched since that first fit.
- Report checkpointed loading progress stage-aware, so discovery shows "N cells checkpointed"
  instead of a misleading "0 bricks / N cells" while brick materialization has not started.

## v0.5.24

- Checkpoint browser read preparation in bounded, private S3 cache slots, including
  sparse-directory and spatial cursors, materialized bricks/meshes and membership
  paging. Retry/restart reauthorizes the exact accepted snapshot and resumes the
  last durable boundary, without staging a world edit or treating a preview as complete.
- Retain tiny pending-read descriptors locally across reloads, fence stale
  completions and visibly report resumed/checkpointed progress. Expired historical
  snapshots restart at the current revision without mixing geometry.
- Add lightweight Merkle-revision `HEAD`/ETag freshness checks for views and
  authoring workspaces. Check current permissions and budgets before a 304.
- Reopen a checksum-verified native workspace from its local file after an
  authorized unchanged-token check, avoiding another complete model download.
  Initial authoring-workspace downloads remain atomic, not chunk-checkpointed.

## v0.5.23

- Allow one-hour browser and MCP complete-construction reads, basic-library warming
  and queued MCP jobs. Support the same one-hour hosting deadline, with a 65-minute
  MCP host allowance; ordinary metadata and publication request defaults stay short.
- Expand the adaptive origin-local data cache to 20% of reported quota, bounded to
  128 MiB–2 GiB and 4,096 URLs. Preserve the 64 MiB per-packet cap and existing
  compatible data, active leases and authorization revalidation.
- Expose on-demand local cache counts, capacity, persistence and skipped-write
  diagnostics through `ergoCacheInfo()`, without exposing geometry or URLs.
- Document completed-cache retention versus non-resumable partial previews and
  cold server reconstruction; extending deadlines is not a speed guarantee.

## v0.5.22

- Style OSM vector ground with natural areas, water, roads, street/place names
  and selected non-commercial landmarks; exclude business POIs before rendering.
  Version derived floor caches by source and style, with bounded source/render caches.
- Use cylindrical collision proxies for reviewed circular wheel/tyre datums so
  free wheels can roll and fail a stationary-pose shake test without implicit brakes.
- Preserve canonical accepted geometry when an optional saved editing hierarchy
  is unusable; continue rejecting retired constructs in incoming models.
- Warm bounded immutable piece records during replacement/dependency discovery,
  deduplicate pending closure work and report replacement phases without changing
  transaction predicates, permissions or complete-domain validation.
- Add bounded read-only dependency-phase profiling and optional loopback serving
  with the same warmed verified cache; preserve ordinary API authentication and
  admission. Warm exact selected-member spatial paths and independent neighbour
  pages as hints, retaining precise empty predicates and same-cell independence.
- Add local recipes for flush district parking inlays, a closed-roof Saint-Sulpice
  revision, two-colour jousting-lance standards and an articulated long-beam Eiffel
  prototype. Local checks are distinct from accepted publication; the articulated
  tower still lacks a static hinge-torque certificate and measured bearing capacities.
- Recognize finite round-bearing clearance for freely rolled cross axles and the
  reviewed upright jousting-lance/flag bore, without adding connector strength.

## v0.5.21

- Allow 30-minute browser region and MCP complete-construction reads, with
  revision-pinned read-only preview batches and cancellation/error rollback.
- Cache the complete current basic library locally: 138 sourced parts and five
  constructs, with verified immutable pack/manifest identities and offline reuse.
- Intern duplicate nested definitions during native save/export while preserving
  occurrence identity/order, poses, colours and physical metadata.
- Remove obsolete construct versions, the completed `retrofit_library` migration
  tool and browser legacy-geometry fallback; discard stale asset-cache entries.
- Recognize genuine stepped wall bearing faces and compound-part feet in static
  compression without introducing connector-strength assumptions.
- Cache public floor colour fields locally with source/settings identities and
  share identical GPU floor textures through a bounded pattern cache.
- Omit fully enclosed, verified-source terrain bricks from budgeted colour passes;
  use analytic subpixel stud relief under pressure and reduce Performance-mode
  raster resolution on high-DPI screens. Preserve source/picking/physics and shadows.
- Batch adjacent transparent instances without changing their depth/material order.
- Warm requested immutable identity-index paths in bounded parallel traversals
  before large imports, retaining every collision check and transaction predicate.
- Construct centred compressive reactions on real bearing patches before the
  conservative corner-only alternative, without inventing connector capacities.
- Add verified-source, open-bore Technic display LODs and current-source
  Saint-Sulpice/Eiffel Tower recipes with distinct static, walking, visual and
  authenticated-publication evidence.

## v0.5.20

- Add genuine oval/pine tree pieces, Castle wall panels, arches, capes, helmet
  variants, factory horses and saddle with pinned source geometry and catalogue masses.
- Register disjoint receiving grids for arch feet and horse hooves instead of
  inventing solid cavities through openings; preserve existing-part datums.
- Add an unlisted HTML `/catalogue` with source previews, part features, sourced
  mass/dimensions and a LEGO/LDraw colour-preview palette.
- Load shared views by physical viewing distance plus a 384-stud prefetch margin;
  use bounded sparse-cell reads, explicit radius/fog budget fallback and verified
  packet reuse across small-cell boundaries.
- Fit sunlight shadows to resident geometry and ground receivers independently
  of camera zoom, colour LOD, selection and display clipping.
- Preserve mobile image proportions and verify responsive images and the actual
  WebGL camera projection in browser regression checks.
- Add verified genuine-tree park expansion and castle mountain/moat/arched-bridge
  recipes, including plate-free standing figures, capes, helmets and horses.
  Held weapons and archer poses remain deferred pending measured capacities.

## v0.5.19

- Schedule the app-window reload without waiting inside service-worker activation.
  Waiting for a navigation inside activation can deadlock that controlled page.
- Verify first-install and existing-worker upgrades in real Chrome, including
  incompatible-cache deletion, completed activation and exactly one app reload.
- Derive visible cell dimensions from the shared constants, displaying the stud
  span and brick/plate height; label ground colours as standard LEGO swatches.

## v0.5.18

- Resize cells to 128×128 studs and 128 bricks high (384 plates), retaining one
  arc-second per horizontal cell. Atomically migrate old block indexes and exact
  permission prefixes; run only layout 4 and delete incompatible caches.
- Enforce source geometry, mating poses, canonical anchors, joint kinds and
  bearing axes/stops on the server before any gravity-only shortcut. Reject
  forged/duplicate attachments and remote welds without advancing the head.
- Add reposed genuine arms/wrists, upright spear/shield guards and bow-equipped
  archers. Keep local castle previews explicitly separate from accepted edits.
- Select exact standard LEGO swatches per stud with rounded categorical region
  boundaries, without interpolating material RGB colours.
- Expand the offline source pack to 124 parts, including 63 additions individually
  used in more than seven catalogue sets. Expose recorded usage and source-datum
  grip, pin, axle, wheel-bearing and matching rim/tyre interfaces; add a distinct-set
  inventory coverage audit without claiming exhaustive worldwide coverage.
- Add plate-free figures, guards and cars. Register figure feet by their receiving
  datums, seat wheels on rotating bearings, and hold equipment in actual hand grips.
  Retain measured capacity requirements for load-bearing joints.
- Add six pinned genuine Castle parts, sourced catalogue masses, printed Lion
  Knights guard and supported pennant common constructs. Recognize only the
  reviewed coaxial antenna/flag bore clearance; retain support and measured
  connector-capacity requirements for unsupported accessories.
- Allow explicit reviewed source-only catalogue additions through the reproducible
  official LDraw/BrickLink updater.

## v0.5.17

- Issue MCP/API delegations for 365 days by default, independently of the browser
  session's lifetime; preserve purpose, audience and expiry checks.
- Raise the default free pacing burst/refill and normal authoring working set to
  10,000 pieces; dynamic simulation retains its separate 5,000-body limit.
- Colour virtual baseplates per stud from neighbour-blended OSM terrain colours,
  with shared cell-edge samples and bounded GPU colour fields. Preserve authored
  pieces, physics, source attribution and offline snapshot compatibility.
- Add explicit CI npm publication with OIDC and immutable-artifact integrity checks;
  poll read-only while an accepted version is in asynchronous registry processing.

## Container maintenance after v0.5.16

- Resolve uncertain immutable S3 upload acknowledgements with uncached hash-verified
  reads, and retry an identical create only after a strong NotFound proof, bounded
  to three attempts. Keep mutable publication/CAS and MCP non-retry semantics intact.

## v0.5.16

- Consolidate canonical part names, dimensions, catalogue masses and official
  identity aliases into one deterministic LDraw/BrickLink-backed library lock.
  Ship all 55 selected genuine geometries in a checksum-verified 982,682-byte
  native pack, with reproducible source/metadata update and bake verification.
- Add immutable common minifigure/car references and intern repeated model
  definitions. Resolve genuine parts before submodel placement instead of creating
  another parametric box variant; retain independent occurrence identities.
- Add the ordinary validated `retrofit_library` MCP edit for current legacy
  aliases/proxy meshes, preserving IDs and nominal world bounds, and retain frozen
  operator measurements across official identity aliases.
- Expand S3 documentation with resource/reference types, exact encodings, hash
  domains, native pack/gzip details and discardable catalogue-cache records.
- Memoize repeated ordered transaction pages per exact pending root with bounded
  storage, without weakening read predicates, pending-edit visibility or conflicts.

## v0.5.15

- Derive crease-aware, angle-weighted smooth normals per GPU prototype, including
  existing frozen source meshes, while preserving sharp corners, positions,
  colours, source hashes, picking and physical geometry.
- Render catalogue transparent colours and direct transparent LDraw colours with
  lighting, dielectric highlights, global back-to-front instance ordering and
  premultiplied alpha. Keep source geometry and approximate partial shadow
  attenuation with stable light-buffer coverage.

## v0.5.14

- Revalidate construction catalogues by accepted revision rather than invalidating
  them every minute. Legacy fallback author labels are best-effort snapshot labels.
- Persist small checksum/revision-verified catalogue packets in sixteen bounded
  discardable slots per world, so a restarted API can reuse a warmed list.
  Authorization still precedes every conditional response and cache lookup.

## v0.5.13

- Speed construction discovery with bounded directory lookahead, one legacy-name
  lookup per actor/page, and unknown legacy sizes instead of full member counts.
- Retry transient metadata GET failures once, then recover list refreshes and
  background revision polls with backoff while retaining loaded content. Keep
  authorization/version checks and mutation non-retry guarantees intact.
- Keep orbit-sized sunlight coverage and night-shadow reach when switching to
  walking or flying. Preserve the lighting footprint on walking entry, follow
  subsequent movement, and keep sunlight stable while looking around.
- Preserve the night headlamp's actual eye origin, view-ray alignment, cone and
  brightness. Verify both daylight and night mode changes through real WebGL
  shadow matrices in addition to the camera-alignment regression.

## v0.5.12

- Add bounded packed spatial read pages, verified reusable region packets and
  honest loading progress for dense shared-world views.
- Merge eligible distant brick surfaces and budget color/shadow detail without
  changing source geometry, editing, picking or walking collisions.
- Add content-addressed IndexedDB caching for authorized region packets and
  discovery metadata, with verified migration, usage-aware eviction and active
  region leases. Keep navigation cancellable and bound stalled reads.
- Cache authorized construction discovery on the server and reuse proven
  canonical region packets when navigating without a previous-center hint.
- Add the read-only `get_lego_models` MCP tool for official LDraw model search,
  attributed document/submodel retrieval, configured custom libraries and explicit
  Rebrickable/BrickLink catalogue references.
- Add atomic, ID-preserving `place_submodel` replacements and genuine catalogue
  profiles for classic vehicle parts, minifigure hair and long bridge plates.
  Keep nominal collision approximations and missing connector calibration explicit.
- Add source-attributed district revision recipes for Town-style cars, genuine
  hair and third-storey building links. Shared changes still require accepted
  publication receipts; source recipes alone do not change the public world.

## v0.5.11

- Add bounded two-level immutable-node prefetch for ordered dense-region scans,
  32-way bounded spatial/piece reads and a 256 MiB verified-object cache budget.
- Allow bounded 128 MiB MCP assembly read-back responses, fixing failed confirmation
  after an already accepted large assembly edit.
- Add source-only catalogue profiles for genuine frames, slopes, fences, round
  parts, lights, factory figures and wheel/tyre units. Retain geometry credits,
  catalogue mass provenance and explicit nominal-proxy limitations.
- Expose nominal body bounds/provenance through MCP, check registered specialty
  interfaces, and keep their unknown connector strengths uncalibrated.
- Upgrade older derived asset descriptions without changing visual vertices.
- Add journalled incremental district authoring through real MCP tools and exact
  read-only reconciliation of uncertain outcomes. District decoration remains work
  in progress; accepted receipts record the actual published stages.

## v0.5.10

- Give read-only browser regions independent budgets, defaulting to 50,000 pieces
  and 64 MiB of charged CBOR reads. Ordinary authoring and dynamic body limits
  remain separate.
- Add bounded `ERGO_SHARED_VIEW_PIECES` and `ERGO_SHARED_VIEW_BYTES` settings;
  oversized regions are rejected without truncation or oversized cache reuse.
- Verify dense rendering with a real 6,000-piece browser fixture and retain
  resident-construction focus without additional geometry requests.

## v0.4.0

- Make one public Ergo Sandbox authoritative; authenticated UI/MCP edits commit
  atomically in place with stable piece IDs, conflict detection and author names.
- Add position/selection-based agent handoff and shared authoring workspaces.
- Add LDraw-aligned reusable subparts, affine 4×4 construction storage, legacy
  readers and affine visual previews without weakening physical admission.
- Distinguish DAT geometry/primitive references from physical assembly instances.
- Add progressive stud-specific geometry/relief LOD and collision-aware flight.
- Fix navigation headlamp alignment, complete homepage shadow casters, proportional
  catalog illustrations, immediate sign-out feedback and redundant import controls.
- Add fenced, hash-verified namespace migration and operator cleanup; retain active
  part/terrain caches and private account/operations records.
- Add a reproducible 868-part Haussmann-style MCP test and document its remaining
  gravity-probe/calibration limitations rather than publishing an uncertified model.
- Publish prebuilt GitHub bundles while npm publication remains explicitly disabled.

## v0.3.1

- Add tag-driven GHCR server-image publishing, retaining Podman build/smoke tests.
- Add an npm MCP launcher/bundle with native macOS/Linux binaries and the minimal
  browser/WASM runtime; consumer installs do not need Rust or install hooks.
- Default npm browser login and authenticated publishing to `https://ergosandbox.com`,
  retaining explicit server overrides and token-free local editing.
- Add version/checksum/platform release guards, offline tarball-install/MCP tests,
  and GitHub Actions artifact assembly and npm trusted-publishing/provenance support.
- Document one-time registry authorization/public visibility and distinguish
  prepared automation from actually published packages/images.

## v0.3.0

- Add authenticated MCP publication, accepted-revision read-back, browser view
  links, edit allowance inspection, and browser-assisted sign-in/setup.
- Add landing/Google SSO pages with MCP/API instructions and short-lived token
  generation, clipboard copy, and credential-file download.
- Add collaborative shared-world access, persistent per-user edit pacing
  (5,000 changed bricks refilled per day by default), and operator-managed
  unlimited paid entitlement. Authorization and physical checks still apply.
- Add bounded shared-world navigation, full-screen exploration, and camera-relative
  nearest-construction discovery.
- Resolve Studio/LDraw parts on demand, retain standard-first recommendations,
  embed the sourced full LDraw color catalog, and accept sourced operator mass/
  nominal-bound records while rejecting unmeasured publication.
- Render studded 1024×1024 ground plates with satellite/aerial-image-derived
  standard colors, JPEG imagery decoding, bounded geometric studs, and distant LOD.
- Add Scaleway/OpenTofu definitions for one scale-to-zero API/web container,
  the existing `ergo` bucket, and `ergosandbox.com` apex DNS/managed HTTPS.
- Add Podman-compatible native cross-compilation for the Linux/AMD64 server,
  packaging, and actual-container API/browser smoke coverage on Apple Silicon.
- Correct local loopback-origin validation and handle container SIGTERM shutdown.

Shared-world browser views are read-only spatial regions; edits use MCP/REST.
Billing-provider automation, exact global nearest-neighbor search, and optical
material simulation remain future work. Live cloud deployment is separate from
the repository's mocked infrastructure and isolated application checks.

[Unreleased]: https://github.com/ngrislain/ergo/compare/v0.12.0...HEAD
[v0.12.0]: https://github.com/ngrislain/ergo/compare/v0.11.0...v0.12.0
[v0.11.0]: https://github.com/ngrislain/ergo/compare/v0.10.0...v0.11.0
[v0.10.0]: https://github.com/ngrislain/ergo/compare/v0.9.0...v0.10.0
[v0.9.0]: https://github.com/ngrislain/ergo/compare/v0.8.1...v0.9.0
[v0.8.1]: https://github.com/ngrislain/ergo/compare/v0.8.0...v0.8.1
[v0.8.0]: https://github.com/ngrislain/ergo/compare/9db1c8927de1cba128f531de1c9bf82950b4bf42...v0.8.0
[v0.7.0]: https://github.com/ngrislain/ergo/compare/v0.6.0...9db1c8927de1cba128f531de1c9bf82950b4bf42
[v0.6.0]: https://github.com/ngrislain/ergo/compare/v0.5.42...v0.6.0
