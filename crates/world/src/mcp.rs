//! Shared MCP schema only. Implementations execute in the minimal WASM client.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
pub const BUILDING_GUIDANCE: &str = concat!(
    "Build at minifigure scale by default, with appropriately sized doors, windows, stairs, furniture and landscaping. ",
    "Before building, call get_building_techniques for the requested structure and propose applicable sourced wall bonds, junctions, openings, floors and roof techniques. ",
    "Before designing a new model, call get_lego_models with the requested subject/style, retrieve and inspect the closest official or custom reference by model_id, and reuse or adapt its demonstrated part choices and construction patterns. Expand the search when necessary; if no suitable reference exists, report that and build an original sourced design. Retain source URL, author and license attribution. Catalogue inventories alone do not supply model poses. ",
    "Prefer common standard bricks with studs over plates. Normally place bricks upright with their studs facing up (+Z). Reserve sideways or inverted orientations for rare, clearly justified cases supported by established library building techniques. ",
    "Use the Ergo part library and versioned common constructs listed by get_catalog. Reference standard parts and repeated minifigures/cars instead of copying geometry or expanding every repeated definition. Resolve official source geometry before placement; box proxies are never library parts. ",
    "Use nine standard brick courses for each house or palace storey: 27 plate-height units, equivalent to 9 native vertical units in the current coordinate system. Convert this physical height using the active coordinate scale. ",
    "Prefer purpose-made catalogue parts for roofs/slopes, windows, door frames and doors, fences, trees, flowers and other architectural or landscape details. Resolve actual part IDs and geometry with get_catalog and follow library examples; source the physical data needed for validation. ",
    "Use plates more sparingly, where thinner layers or the intended geometry need them. Prefer studded parts over stud-less tiles; reserve smooth tiles for deliberate finishing surfaces. ",
    "Place cars and minifigures directly on the existing ground or authored surface without adding display plates, pedestals or support tiles underneath. Use the newest catalogued plate-free constructs and their real wheel/hand interfaces. Publication validates claimed attachments, canonical anchors and bearing axes independently of strength. ",
    "Stagger bricks between adjacent wall courses, typically by half a brick, and interlock corners where geometry permits rather than aligning vertical seams. Use suitable half/end bricks to preserve the footprint, openings and support instead of shifting entire walls outward. ",
    "Verify support and measured connections; staggered joints alone do not prove solidity. For a given shape, minimize brick count using the largest suitable preferred standard parts while preserving shape, colors, support, connectivity and physical validation. ",
    "Prefer growing the same existing construction in small self-supporting published edits, preserving its assembly identity. Use an atomic batch where intermediate pieces would be unsupported. ",
    "Publication performs authoritative validation: do not run a separate pre-publication validation or expensive dynamics routine by default. Inspect the accepted receipt or rejection and repair the specific problem. Run additional diagnostics when requested or useful for a diagnosed issue, and disclose unqualified results. ",
    "Use genuine catalogue roof slopes, window frames, fences and round parts when appropriate; never substitute invented part IDs or scaled bricks. Distinguish buildings from paths, bridges, street furniture and other decorations when following a requested building count. ",
    "Use an inspect-act-review-adjust harness: read placement/commit feedback, call get_build_feedback at meaningful milestones, inspect actual rendered views against the user's brief, then make targeted improvements. Acceptance is not an aesthetic pass. Do not endlessly rerun validation or dynamics after a successful edit. Incorporate user feedback into subsequent edits, retaining suggestions that have worked and revising rejected ones."
);
fn tool(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    read_only: bool,
) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":false}})
}
pub fn tools() -> Value {
    let catalog_description = format!(
        "{BUILDING_GUIDANCE} The catalogue lists common starting pieces; every piece of the part library is supported and buildable (BrickLink numbers accepted as aliases). Use search (with optional category and the returned cursor) to find any piece; list=bricklink searches the separate BrickLink items that have no official geometry and cannot be built. Each piece states its mass source. Set include_extended for all colors, or part to resolve geometry. Publication applies server-owned static checks; measured connector data is required when the certificate consumes joint strength."
    );
    let int = json!({"type":"integer","minimum":1,"maximum":4294967295_u64});
    let vec = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let matrix = json!({"type":"array","minItems":4,"maxItems":4,"items":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number"}}});
    let views = json!({"type":"array","items":{"type":"string","enum":["isometric","north","south","east","west","top"]},"minItems":1,"maxItems":4});
    let width = json!({"type":"integer","minimum":160,"maximum":1024});
    let height = json!({"type":"integer","minimum":120,"maximum":768});
    let lighting = json!({"type":"string","enum":["world","studio"]});
    let mut publish = tool(
        "publish_construction",
        "Publish the local working copy through the configured authenticated shared-world API. Omit world_id to create a world, or import a new assembly into an existing world. Return confirmed revision/assembly metadata URL; preserve validation, permission, conflict, and unknown-outcome errors. This is not an update of a previously published assembly.",
        json!({"world_id":{"type":"string"},"base_revision":{"type":"string"},"name":{"type":"string"},"expected_local_revision":{"type":"integer","minimum":0,"maximum":4294967295_u64},"authenticated_editing":{"type":"boolean"}}),
        &[],
        false,
    );
    publish["annotations"]["openWorldHint"] = json!(true);
    let mut allowance = tool(
        "get_edit_allowance",
        "Read the signed-in actor's shared-world brick-change allowance, refill period and authoring piece limit. God mode reports unlimited:true, god_mode:true and authoring_piece_limit:null; permissions and physical validation still apply.",
        json!({}),
        &[],
        true,
    );
    allowance["annotations"]["openWorldHint"] = json!(true);
    json!({"tools":[
        tool("get_catalog",&catalog_description,json!({"include_extended":{"type":"boolean"},"part":{"type":"string"},"search":{"type":"string"},"category":{"type":"string"},"list":{"type":"string","enum":["pieces","bricklink"]},"cursor":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":128}}),&[],true),
        tool("get_lego_models","Navigate existing sets for inspiration by query or feature, or retrieve a reference by model_id. Feature searches return candidates, not verified mechanisms: inspect the retrieved model/submodels before adapting its genuine parts and techniques with attribution. Custom feature labels are maintainer metadata. Rebrickable requires ERGO_REBRICKABLE_API_KEY; BrickLink returns catalogue links, not model geometry. Optional submodel selects a reusable MPD section.",json!({"query":{"type":"string"},"feature":{"type":"string","enum":["arches","pitched_roofs","modular_buildings","steering","suspension","gears","trees"]},"model_id":{"type":"string"},"submodel":{"type":"string"},"source":{"type":"string","enum":["all","ldraw","custom","rebrickable","bricklink"]},"limit":{"type":"integer","minimum":1,"maximum":10}}),&[],true),
        tool("get_building_techniques","Propose sourced LEGO building techniques before construction. Curated guidance starts with Brick Builder's Handbook: running/English bonds, L/T junctions, lintels, staggered slabs, stepped roofs, slope roofs and dormers. Filter by keywords such as chalet, category or exact technique_id. Results distinguish starter parts from techniques needing additional catalogue geometry/physics; no technique is an automatic stability certificate.",json!({"query":{"type":"string"},"category":{"type":"string","enum":["walls","junctions","openings","floors","roofs"]},"technique_id":{"type":"string"}}),&[],true),
        tool("get_user_position","Read the authenticated user's last private S3-backed camera position, view target and ground-level model transform. For a new standing construction, pass model_transform to place_submodel as transform. This does not move existing constructions.",json!({}),&[],true),
        tool("open_shared_construction","Open a revision-pinned shared assembly manifest without downloading its geometry. Use read_construction_page to load a bounded working view before inspection/editing. Subsequent accepted sparse edits preserve unloaded members and the same assembly identity. Local files are caches, not shared commits.",json!({"assembly_id":{"type":"string"},"position_world":vec}),&[],true),
        tool("read_construction_page","Load a bounded authoring page at the opened revision. Choose optional ids or bounds [minimum,maximum] in public east/north/up units; bounds uses the spatial octree. cursor continues exactly that revision/query; empty pages may still have a next cursor. append retains loaded pages up to the resident limit; otherwise replace the view. Partial views never prove whole-construction stability; server commits validate the complete affected domain.",json!({"ids":{"type":"array","items":int,"minItems":1,"maxItems":128},"bounds":{"type":"array","minItems":2,"maxItems":2,"items":vec},"cursor":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":512},"append":{"type":"boolean"}}),&[],true),
        tool("list_bricks","List IDs, poses, bounds, and sourced masses.",json!({"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}),&[],true),
        tool("inspect_brick","Inspect a brick, metric dimensions, mass provenance, contacts, and constraints.",json!({"id":int}),&["id"],true),
        tool("place_brick","Place a supported part by minimum corner [east,north,height]. Reject overlap atomically; return client stability feedback.",json!({"part":{"type":"string"},"color":{"type":"integer"},"min_corner":vec,"quarter_turns":{"type":"integer"}}),&["part","color","min_corner"],false),
        tool("place_submodel","Place a native Ergo model or inline imported document. For a new design, first retrieve similar references with get_lego_models. Supply exactly one of model/document; optional replace_ids atomically removes those existing pieces and adds the model in one accepted edit, preserving other identities and using exact supplied positions. Ordinary additions snap coherently. The optional row-major 4x4 transform uses public east/north/up construction units. Resolve nonstandard parts with get_catalog first. Floor/overlap/metric checks remain enforced.",json!({"model":{"type":"object"},"document":{"type":"string"},"replace_ids":{"type":"array","items":int,"minItems":1,"maxItems":10000},"transform":matrix,"color":{"type":"integer","minimum":0}}),&[],false),
        tool("move_brick","Move the selected fixed-connected group with collision checks.",json!({"id":int,"delta":vec}),&["id","delta"],false),
        tool("remove_bricks","Remove parts/incident joints and report lost support.",json!({"ids":{"type":"array","items":int,"minItems":1}}),&["ids"],false),
        tool("connect_bricks","Add/replace a fixed or revolute constraint. Coordinates/axis use X east, Y north, Z up; limits are radians.",json!({"a":int,"b":int,"anchor":vec,"kind":{"type":"string","enum":["fixed","revolute"]},"axis":vec,"limits":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}}),&["a","b","anchor"],false),
        tool("list_groups","List authoring groups. Shared mode pages authoritative group headers at the opened revision, without loading geometry; use read_construction_group for complete descendant definitions and pieces. Local mode lists resident groups. Grouping does not weld pieces.",json!({"cursor":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":128}}),&[],true),
        tool("read_construction_group","Load one complete nested authoring-group closure at the opened shared revision, replacing the resident view. Includes descendant pieces/groups, internal explicit constraints and anchors within resident limits. Outside constraints are disclosed and fence group transforms. This is not a complete physical-domain certificate.",json!({"group_id":int}),&["group_id"],true),
        tool("create_group","Create a group from pieces and/or existing groups. A member has one direct parent. Transform poses remain world-space.",json!({"name":{"type":"string"},"piece_ids":{"type":"array","items":int},"group_ids":{"type":"array","items":int,"maxItems":10000},"pivot_world":vec}),&["name"],false),
        tool("set_group_members","Replace group members. reparent=true explicitly moves them from prior parents; cycles are rejected.",json!({"group_id":int,"piece_ids":{"type":"array","items":int},"group_ids":{"type":"array","items":int,"maxItems":10000},"reparent":{"type":"boolean"}}),&["group_id"],false),
        tool("transform_group","Rigidly translate/rotate every nested member once. Axis is an orthonormal ENU direction; angle is radians. Check destination body boxes, floor, anchors, and external constraints. This is a CAD edit, not a continuous rotational sweep.",json!({"group_id":int,"translation":vec,"rotation_axis":vec,"rotation_radians":{"type":"number","minimum":(-std::f64::consts::TAU),"maximum":std::f64::consts::TAU},"pivot_world":vec}),&["group_id"],false),
        tool("ungroup","Dissolve a group while preserving pieces, nested groups, and world poses; splice its children into its parent.",json!({"group_id":int}),&["group_id"],false),
        tool("validate_construction","Check local geometry and fixed-pose stability under gravity and the seeded horizontal load profile. Results cover only the supplied construction; disclose missing calibration. No global publication.",json!({}),&[],true),
        tool("get_build_feedback","Review the construction as a building harness, not only pass/fail validation: return measured part/palette observations, structural/calibration findings, actionable review suggestions and next tools. Optional actual WebGL images support vision review against goal. Suggestions are heuristics, not aesthetic verdicts or a replacement for authoritative publication. Does not edit, simulate or publish.",json!({"goal":{"type":"string"},"include_images":{"type":"boolean"},"views":views,"width":width,"height":height,"lighting":lighting}),&[],true),
        tool("test_stability_by_gravity","Run a non-destructive short gravity equilibrium probe in local WASM: one step by default, settable step count and floating-point/solver tolerances. Return motion, static-certificate feedback, and calibration status.",json!({"steps":{"type":"integer","minimum":1,"maximum":120},"position_tolerance":{"type":"number","minimum":1e-12,"maximum":0.1},"rotation_tolerance_radians":{"type":"number","minimum":1e-12,"maximum":0.1}}),&[],true),
        tool("test_small_earthquake_stability","Compare gravity with a small seeded random horizontal acceleration plus gravity. Default bound 0.01 g, 3 seconds shaking and 2 seconds settling, seed 42. Return moving piece IDs/parts, translation/rotation peaks, first-motion time and nearby IDs. Optional image highlights unstable pieces. connection_model=contacts_only excludes joints; estimated explicitly uses the ballpark ergo-stud-ballpark-v2 profile (2 N/engaged stud; torque=force times one quarter of the narrower engagement span in meters). Estimates are assumptions, not measured calibration; stable_under_declared_estimates is distinct from calibrated_stability_verified. The default measured mode discloses missing measurements. Results apply only to the stated model, intensity, duration and tolerances. Does not mutate or publish the working copy.",json!({"peak_acceleration_g":{"type":"number","minimum":0.0001,"maximum":0.05},"duration_s":{"type":"number","minimum":0.1,"maximum":5},"interval_s":{"type":"number","minimum":0.02,"maximum":1},"seed":{"type":"integer","minimum":0,"maximum":4294967295_u64},"position_tolerance":{"type":"number","minimum":1e-6,"maximum":0.1},"rotation_tolerance_radians":{"type":"number","minimum":1e-6,"maximum":0.1},"include_images":{"type":"boolean"},"connection_model":{"type":"string","enum":["measured","contacts_only","estimated"]}}),&[],true),
        tool("test_stability_by_earthquake","Run local WASM X/Y horizontal shake tests at the given PGA bound in g, not source earthquake magnitude. Default 4 Hz, 3 s shake plus 2 s settling.",json!({"peak_ground_acceleration_g":{"type":"number","minimum":0.001,"maximum":2},"frequency_hz":{"type":"number","minimum":0.1,"maximum":20},"duration_s":{"type":"number","minimum":0.1,"maximum":4},"include_images":{"type":"boolean"}}),&["peak_ground_acceleration_g"],true),
        tool("test_visual_appearance","Return actual local WASM/WebGL2 PNGs from a supplied camera or presets for vision feedback. Optional studio lighting is independent of UTC. No automatic aesthetic pass.",json!({"camera":{"type":"object","properties":{"position_world":vec,"target_world":vec,"vertical_fov_degrees":{"type":"number","minimum":10,"maximum":110}},"required":["position_world","target_world"],"additionalProperties":false},"views":views,"width":width,"height":height,"lighting":lighting}),&[],true),
        tool("test_moderate_earthquake_stability","Local WASM moderate-shake preset: independent X/Y, 4 Hz, 3 s plus 2 s settling, 0.15 g acceleration bound. Optional WebGL images. Not a seismic-code rating.",json!({"include_images":{"type":"boolean"}}),&[],true),
        tool("test_solidity","Non-destructive earthquake or dropped-box test in the local WASM client, with optional post-test image.",json!({"load_case":{"oneOf":[{"type":"object","properties":{"kind":{"const":"earthquake"},"displacement_amplitude_m":{"type":"number","minimum":0,"maximum":0.05},"frequency_hz":{"type":"number","minimum":0.1,"maximum":20},"duration_s":{"type":"number","minimum":0.1,"maximum":4},"direction":vec},"required":["kind","displacement_amplitude_m","frequency_hz","duration_s","direction"],"additionalProperties":false},{"type":"object","properties":{"kind":{"const":"falling_object"},"mass_kg":{"type":"number","minimum":0.0001,"maximum":10},"dimensions_m":vec,"target_world":vec,"release_height_m":{"type":"number","minimum":0.01,"maximum":2}},"required":["kind","mass_kg","dimensions_m","target_world","release_height_m"],"additionalProperties":false}]},"include_image":{"type":"boolean"}}),&["load_case"],true),
        tool("simulate_gravity","Let gravity settle the construction (stopping once it is at rest), keep the settled pose with every pin, axle and clip projected back exactly onto its registered connector, and return publication feedback. Free pins and axles turn; friction pins, minifigure shoulders, wrists and hand clips hold up to their friction torque. Use it to hang chains, settle articulated parts or check a mechanism.",json!({"seconds":{"type":"number","minimum":0,"maximum":8}}),&[],false),
        tool("rotate_about_pivot","Turn a piece, and everything joined to it on its side, by any angle about a legitimate pivot: its registered revolute connection to pivot_id (Technic axle or pin in a round hole, wheel bearing, minifigure shoulder, wrist or hand grip). inspect_brick lists a piece's pivots. The right-hand rule applies about the connector axis; positive turns follow it. Rejected if the piece is also held another way (a closed loop), anchored, or the turn would collide or cross the floor.",json!({"id":int,"pivot_id":int,"angle_radians":{"type":"number","minimum":(-std::f64::consts::TAU),"maximum":std::f64::consts::TAU}}),&["id","pivot_id","angle_radians"],false),
        tool("view_construction","Return actual local WebGL2 images from 1–4 preset viewpoints, with optional studio lighting.",json!({"views":views,"width":width,"height":height,"lighting":lighting}),&[],true),
        tool("undo","Restore the preceding local working copy.",json!({}),&[],false),
        tool("export_construction","Flush and identify the configured local JSON working copy. No global publication.",json!({}),&[],true),
        publish,
        allowance
    ]})
}
pub fn validate_input(value: &Value, schema: &Value, path: &str) -> Result<()> {
    if let Some(alternatives) = schema.get("oneOf").and_then(Value::as_array) {
        ensure!(
            alternatives
                .iter()
                .filter(|s| validate_input(value, s, path).is_ok())
                .count()
                == 1,
            "{path} must match one supported load case"
        );
        return Ok(());
    }
    if let Some(v) = schema.get("const") {
        ensure!(value == v, "Unexpected value at {path}");
    }
    if let Some(v) = schema.get("enum").and_then(Value::as_array) {
        ensure!(v.contains(value), "Unsupported value at {path}");
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let object = value
                .as_object()
                .with_context(|| format!("{path} must be an object"))?;
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(keys) = schema.get("required").and_then(Value::as_array) {
                for key in keys {
                    ensure!(
                        object.contains_key(key.as_str().unwrap()),
                        "Missing {path}.{key}"
                    );
                }
            }
            for (key, v) in object {
                if let Some(s) = properties.and_then(|p| p.get(key)) {
                    validate_input(v, s, &format!("{path}.{key}"))?;
                } else {
                    match schema.get("additionalProperties") {
                        Some(Value::Bool(false)) => {
                            anyhow::bail!("Unsupported argument {path}.{key}")
                        }
                        Some(s) if s.is_object() => validate_input(v, s, &format!("{path}.{key}"))?,
                        _ => {}
                    }
                }
            }
        }
        Some("array") => {
            let values = value
                .as_array()
                .with_context(|| format!("{path} must be an array"))?;
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                ensure!(values.len() >= min as usize, "Too few {path} items");
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                ensure!(values.len() <= max as usize, "Too many {path} items");
            }
            if let Some(item) = schema.get("items") {
                for v in values {
                    validate_input(v, item, path)?;
                }
            }
        }
        Some("number") | Some("integer") => {
            let n = value
                .as_f64()
                .with_context(|| format!("{path} must be numeric"))?;
            ensure!(n.is_finite(), "{path} must be finite");
            if schema["type"] == "integer" {
                ensure!(n.fract() == 0.0, "{path} must be integer");
            }
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                ensure!(n >= min, "{path} is below {min}");
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                ensure!(n <= max, "{path} exceeds {max}");
            }
        }
        Some("string") => ensure!(value.is_string(), "{path} must be text"),
        Some("boolean") => ensure!(value.is_boolean(), "{path} must be boolean"),
        _ => {}
    }
    Ok(())
}
