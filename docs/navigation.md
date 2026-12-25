# Navigation, live position and constructions

The workbench and shared-world viewer use the same camera/controller. Public
coordinates are X east, Y north, Z up; navigation has one physical-scale conversion.

## Controls

- **Orbit:** drag to orbit, Shift/right-drag to pan, wheel to change distance.
- **Fly:** arrows steer; A accelerates, Z slows to a stop; drag looks around.
  Movement follows the rendered view direction and uses continuous body-volume
  collision sweeps/sliding, without walk stepping or gravity.
- **Walk:** up/down move, left/right turn, A/Z adjust speed, Space jumps.
  Focus the canvas for keys; the outlined keycaps also work as touch controls.
  Walking steps up at most one brick height. At the default eye height,
  the navigation scale represents a 1.65 m eye: jumps rise 0.50 m and falls
  follow Earth gravity with continuous platform and ceiling checks.
  Camera sway follows actual steps and settles when you stop. It respects
  reduced-motion preferences and does not move the collision body or GPS position.
- **Full screen:** use the large button at the upper right of the view, or
  press **Shift+F** with the canvas focused. Use the same button or **Esc** to
  exit. **F** fits the view; **N** finds the nearest resident construction.

The icon controls in the left panel switch Orbit, Walk and Fly. **Go through
walls** bypasses lateral brick collisions in Walk and brick collisions in Fly;
the baseplate and unloaded-cell boundary still apply. Walking keeps gravity,
jumping and vertical support checks. The top bar offers English, French and
Spanish for map controls, sign-in and MCP installation. Render detail is at
the bottom of the left panel, next to the workspace tools for viewing distance
and walking eye height.

## Live camera GPS

The left panel displays GPS for the actual camera and a resident member of the
selected construction, to seven decimals. Camera GPS updates at roughly four
times per second; its tooltip includes cell address and height Z. **Go to GPS**
accepts latitude and longitude or the device's current position. Only the
device-position button requests browser geolocation permission.

The fixed geographic origin does not move with the camera. Signed-in position
context is saved privately in S3 at most once per three seconds while changing, with a best-effort
keepalive flush on hiding/leaving the page. Per-session sequence numbers prevent
late requests from overwriting a newer observation from that session.

The MCP `get_user_position` tool reads this user's saved camera/target and supplies
a snapped ground-level `model_transform` for new standing models. Raw saved
camera/target remain continuous. Existing edits retain
their accepted absolute coordinates. See [agent placement](agent-shared-editing.md).

## Scrolling construction list

The left list starts with the nearest occupied cells to the orbit target or,
in Fly and Walk, the camera. Scroll near the end to load more. Distance is
measured between cell coordinates, and constructions spanning multiple cells
appear once. Name and date sort the closest 100; creator and recorded UTC date
are available on hover. Historical assemblies without a recorded date sort
last by date.

Submit **Search all constructions** to find a name or full ID across the world.
The workbench filters packed catalogue pages locally. Click a result to jump to
it. The refresh icon returns to the nearby list and resets its centre.

Clicking a construction asks for one current member's bounded location hint,
opens that shared region and focuses its resident assembly bounds. The world
geometry retains neighboring constructions at their actual positions. Browsing
does not fetch an isolated authoring workspace or publish an edit. The selected
assembly is included in the agent handoff even without a separately selected brick.
When the accepted region confirms that all members of the selected assembly are
already resident, selection reuses that geometry immediately. Partial/unknown
membership still requests a server location and region. Region refreshes keep
unchanged GPU prototypes instead of clearing every mesh buffer. See
[loading and caching](loading-and-cache.md).

After selecting a construction, **Download** on the left exports its complete
accepted assembly as self-contained LDraw/MPD or native Ergo JSON. It uses a
revision-consistent authoring read, rather than downloading only the visible
region. Workspace JSON/MPD actions separately export the current local workspace.
See [interchange export](construction-format.md#standard-ldrawmpd-export).

## Shared-region boundaries

The browser loads a world-distance-derived neighborhood with a 384-stud prefetch
margin, requesting a cell radius of 5–32 (21 at the default viewing distance).
The REST default remains radius 1 for explicit small-region callers. Reads default to at most
50,000 pieces and 64 MiB of charged CBOR reads. Independent
`ERGO_SHARED_VIEW_PIECES`/`ERGO_SHARED_VIEW_BYTES` budgets support dense districts
without changing authoring or dynamics limits. Oversized views are rejected, not
silently truncated. On HTTP 413 the browser can reduce the requested read radius
and its actual fog distance together, preserving the prefetch margin; failure at
the minimum remains visible. It checks the small accepted head every five seconds and
reloads when its revision or region changes. This navigation set is not a complete
mechanical domain; direct clipped-fragment simulation is rejected.

A cell locates data. It does not weld a building to the ground and its vertical
index does not create another floor. Models rest on the Z=0 baseplate or use
explicit valid ground anchors. All accepted positions are server-validated.

Implementation: `viewer/src/location.rs`, `presence.rs`, `common.rs`, `app.rs`;
shared controls/collisions are in `client/src/navigation.rs` and `walking.rs`.

## Checking a walking route

The compass and required floor attribution occupy the lower right of the
view. In full screen, the movement controls are at the upper left and the exit
button stays at the upper right. Keyboard focus uses a thin outline without
scrolling the canvas into a different position.

`cargo run --locked -p ergo-client --example check_walk -- CONSTRUCTION ROUTE.json`
loads a complete native construction and runs `walking::Walker` at 120 Hz, with
gravity/stepping and no jumping or teleporting between checkpoints. It fails on
blocked paths, wrong floor heights or insufficient specified headroom. This is
geometry/navigation verification, not a physical acceptance or earthquake test.

The `ergo-walk-route-1`/schema2 JSON contains `origin_world`, relative `start` and
`waypoints` (`name`, `feet`, optional arrival `min_clearance`), `eye_height`,
continuous-route `min_clearance` and `speed`. Arrival overrides can verify full
room height separately from stairhead clearance. Coordinates
use the usual public east/north/up units. Use a complete cache, not a clipped
browser region or an assembly whose external collision dependencies are omitted.
The tool checks the supplied scene; it does not fetch or publish world state.
