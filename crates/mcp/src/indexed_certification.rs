//! Discover and solve a proposal using indexed reads from its accepted base.
use super::*;
use ergo_world::{
    BlockCoord, Brick, JointSpec, WorldExport,
    authoring::{Delta, neighbor_cells, neighbor_envelope},
    certification::{
        AssemblyRules, CELL_BATCH, Cell, FrozenModel, InputPage, MAX_DRAFT_BODIES, MEMBER_BATCH,
        Member, Pose, StabilityProof,
    },
    groups::{self, Member as GroupMember},
    spatial::Octree,
};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CELLS: usize = 512;

#[derive(Serialize)]
struct IndexedEdit<'a> {
    edit: Edit<'a>,
    domain: Vec<Member>,
    proof: StabilityProof,
}

#[derive(Serialize)]
struct Edit<'a> {
    base: &'a str,
    delta: Delta,
}

struct Inputs<'a> {
    publisher: &'a Publisher,
    world: &'a str,
    base: &'a str,
}

impl Inputs<'_> {
    async fn read<T: DeserializeOwned>(&self, selector: Option<(&str, &str)>) -> Result<T> {
        let mut url = self.publisher.url(&format!(
            "/api/shared-worlds/{}/certification-input",
            self.world
        ))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("revision", self.base);
            if let Some((name, value)) = selector {
                query.append_pair(name, value);
            }
        }
        let endpoint = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        let value = self.publisher.request(Method::GET, &endpoint, None).await?;
        let page: InputPage<T> = serde_json::from_value(value)?;
        ensure!(
            page.revision == self.base,
            "Certification input revision mismatch"
        );
        Ok(page.data)
    }
}

struct CellIndex {
    members: Vec<Member>,
    spatial: Octree,
}

struct RuleIndex {
    rules: AssemblyRules,
    peers: BTreeMap<u32, BTreeSet<u32>>,
}

impl RuleIndex {
    fn new(rules: AssemblyRules) -> Result<Self> {
        let mut peers = BTreeMap::<u32, BTreeSet<u32>>::new();
        let mut link = |a, b| {
            peers.entry(a).or_default().insert(b);
            peers.entry(b).or_default().insert(a);
        };
        for j in &rules.joints {
            link(j.a, j.b);
        }
        for group in &rules.groups {
            let (descendants, _) = groups::descendants(&rules.groups, group.id)?;
            if let Some(first) = descendants.iter().min().copied() {
                for id in descendants {
                    link(first, id);
                }
            }
        }
        Ok(Self { rules, peers })
    }
}

fn references(rules: &AssemblyRules) -> impl Iterator<Item = u32> {
    rules
        .joints
        .iter()
        .flat_map(|j| [j.a, j.b])
        .chain(rules.anchors.iter().copied())
        .chain(rules.groups.iter().flat_map(|g| {
            g.members.iter().filter_map(|m| match m {
                GroupMember::Piece { id } => Some(*id),
                GroupMember::Group { .. } => None,
            })
        }))
}

fn apply_rules(mut rules: AssemblyRules, delta: &Delta) -> Result<AssemblyRules> {
    let removed: BTreeSet<_> = delta.remove.iter().copied().collect();
    let pair = |j: &JointSpec| [j.a.min(j.b), j.a.max(j.b)];
    let replaced: BTreeSet<_> = delta
        .joints
        .iter()
        .map(pair)
        .chain(
            delta
                .remove_joints
                .iter()
                .map(|[a, b]| [*a.min(b), *a.max(b)]),
        )
        .collect();
    rules.joints.retain(|j| {
        !removed.contains(&j.a) && !removed.contains(&j.b) && !replaced.contains(&pair(j))
    });
    rules.joints.extend(delta.joints.iter().cloned());
    rules
        .anchors
        .retain(|id| !removed.contains(id) && !delta.fixed_remove.contains(id));
    for &id in &delta.fixed_add {
        if !rules.anchors.contains(&id) {
            rules.anchors.push(id);
        }
    }
    for group in &mut rules.groups {
        group
            .members
            .retain(|m| !matches!(m, GroupMember::Piece { id } if removed.contains(id)));
    }
    for &id in &delta.remove_groups {
        let index = rules
            .groups
            .iter()
            .position(|g| g.id == id)
            .context("Missing removed group")?;
        let children = rules.groups.remove(index).members;
        for parent in &mut rules.groups {
            if let Some(index) = parent
                .members
                .iter()
                .position(|m| *m == (GroupMember::Group { id }))
            {
                parent
                    .members
                    .splice(index..=index, children.iter().copied());
            }
        }
    }
    rules
        .groups
        .retain(|group| !delta.groups.iter().any(|g| g.id == group.id));
    rules.groups.extend(delta.groups.iter().cloned());
    Ok(rules)
}

struct Discovery<'a> {
    inputs: Inputs<'a>,
    model: FrozenModel,
    bodies: BTreeMap<Member, Brick>,
    births: BTreeMap<String, Member>,
    member_births: BTreeMap<Member, String>,
    cells: BTreeMap<BlockCoord, CellIndex>,
    rules: BTreeMap<String, RuleIndex>,
    external_peers: BTreeMap<String, BTreeSet<String>>,
    target: &'a str,
    revised_rules: RuleIndex,
    changes: BTreeMap<Member, Option<Brick>>,
    new_bodies: CellIndex,
}

impl<'a> Discovery<'a> {
    async fn new(inputs: Inputs<'a>, target: &'a str, delta: &Delta) -> Result<Self> {
        let model: FrozenModel = inputs.read(None).await?;
        model.measurements.validate()?;
        model.tolerances.validate()?;
        let accepted_rules: AssemblyRules = inputs.read(Some(("rules", target))).await?;
        let revised_rules = RuleIndex::new(apply_rules(accepted_rules.clone(), delta)?)?;
        let rules = BTreeMap::from([(target.to_owned(), RuleIndex::new(accepted_rules)?)]);
        let member = |local_id| Member {
            assembly: target.to_owned(),
            local_id,
        };
        let mut changes: BTreeMap<_, _> =
            delta.remove.iter().map(|id| (member(*id), None)).collect();
        let mut inserted = Vec::with_capacity(delta.upsert.len());
        for mut brick in delta.upsert.iter().cloned() {
            model.measurements.normalize_brick(&mut brick)?;
            let key = member(brick.id);
            inserted.push(key.clone());
            changes.insert(key, Some(brick));
        }
        let new_bodies = CellIndex {
            spatial: Octree::new(
                inserted
                    .iter()
                    .map(|key| changes[key].as_ref().unwrap().bounds)
                    .collect(),
            ),
            members: inserted,
        };
        let mut external_peers = BTreeMap::<String, BTreeSet<String>>::new();
        for joint in &model.external_joints {
            external_peers
                .entry(joint.a.clone())
                .or_default()
                .insert(joint.b.clone());
            external_peers
                .entry(joint.b.clone())
                .or_default()
                .insert(joint.a.clone());
        }
        Ok(Self {
            inputs,
            model,
            bodies: BTreeMap::new(),
            births: BTreeMap::new(),
            member_births: BTreeMap::new(),
            cells: BTreeMap::new(),
            rules,
            external_peers,
            target,
            revised_rules,
            changes,
            new_bodies,
        })
    }

    fn insert(&mut self, pose: Pose) -> Result<Member> {
        let key = pose.member.clone();
        if let Some(old) = self.member_births.get(&key) {
            let body = &self.bodies[&key];
            ensure!(
                old == &pose.birth
                    && body.part == pose.part
                    && body.color == pose.color
                    && body.rgb
                        == pose
                            .rgb
                            .unwrap_or_else(|| ergo_world::color_rgb(pose.color))
                    && body.position == pose.position
                    && body.transform == pose.transform
                    && body.step == pose.step,
                "Inconsistent certification cell replicas"
            );
        } else {
            ensure!(
                self.bodies.len() < MAX_DRAFT_BODIES,
                "Indexed certification exceeds its loaded body budget"
            );
            let birth = pose.birth.clone();
            ensure!(
                !self.births.contains_key(&birth),
                "Duplicate certification birth"
            );
            self.bodies
                .insert(key.clone(), pose.into_body(&self.model.measurements)?);
            self.births.insert(birth.clone(), key.clone());
            self.member_births.insert(key.clone(), birth);
        }
        Ok(key)
    }

    async fn load_cells(&mut self, cells: BTreeSet<BlockCoord>) -> Result<()> {
        let missing: Vec<_> = cells
            .into_iter()
            .filter(|cell| !self.cells.contains_key(cell))
            .collect();
        ensure!(
            self.cells.len() + missing.len() <= MAX_CELLS,
            "Indexed certification exceeds its cell budget"
        );
        for batch in missing.chunks(CELL_BATCH) {
            let query = serde_json::to_string(batch)?;
            let cells: Vec<Cell> = self.inputs.read(Some(("cells", &query))).await?;
            ensure!(
                cells
                    .iter()
                    .map(|cell| cell.coord)
                    .eq(batch.iter().copied()),
                "Incomplete certification cell response"
            );
            for cell in cells {
                let members = cell
                    .poses
                    .into_iter()
                    .map(|pose| self.insert(pose))
                    .collect::<Result<Vec<_>>>()?;
                let spatial =
                    Octree::new(members.iter().map(|key| self.bodies[key].bounds).collect());
                self.cells
                    .insert(cell.coord, CellIndex { members, spatial });
            }
        }
        Ok(())
    }

    async fn load_members(&mut self, missing: &[Member]) -> Result<()> {
        for batch in missing.chunks(MEMBER_BATCH) {
            let query = serde_json::to_string(batch)?;
            let poses: Vec<Pose> = self.inputs.read(Some(("members", &query))).await?;
            ensure!(
                poses.iter().map(|pose| &pose.member).eq(batch),
                "Incomplete certification member response"
            );
            for pose in poses {
                self.insert(pose)?;
            }
        }
        Ok(())
    }

    async fn load_births(&mut self, births: &BTreeSet<String>) -> Result<()> {
        let missing: Vec<_> = births
            .iter()
            .filter(|birth| !self.births.contains_key(*birth))
            .cloned()
            .collect();
        for batch in missing.chunks(MEMBER_BATCH) {
            let query = serde_json::to_string(batch)?;
            let poses: Vec<Pose> = self.inputs.read(Some(("births", &query))).await?;
            ensure!(
                poses.iter().map(|pose| &pose.birth).eq(batch),
                "Incomplete certification birth response"
            );
            for pose in poses {
                self.insert(pose)?;
            }
        }
        Ok(())
    }

    fn body(&self, key: &Member, revised: bool) -> Option<&Brick> {
        if revised && let Some(body) = self.changes.get(key) {
            return body.as_ref();
        }
        self.bodies.get(key)
    }

    fn rules(&self, assembly: &str, revised: bool) -> &RuleIndex {
        if revised && assembly == self.target {
            &self.revised_rules
        } else {
            &self.rules[assembly]
        }
    }

    async fn walk(
        &mut self,
        mut frontier: BTreeSet<Member>,
        revised: bool,
    ) -> Result<BTreeSet<Member>> {
        let mut visited = BTreeSet::new();
        while !frontier.is_empty() {
            ensure!(
                frontier.len() + visited.len() <= MAX_DRAFT_BODIES,
                "Indexed certification domain exceeds its body budget"
            );
            let wave = std::mem::take(&mut frontier);
            let missing: Vec<_> = wave
                .iter()
                .filter(|key| {
                    !self.bodies.contains_key(*key) && !(revised && self.changes.contains_key(*key))
                })
                .cloned()
                .collect();
            self.load_members(&missing).await?;
            let assemblies: BTreeSet<_> = wave
                .iter()
                .filter(|key| self.body(key, revised).is_some())
                .filter(|key| !self.rules.contains_key(&key.assembly))
                .map(|key| key.assembly.clone())
                .collect();
            for assembly in assemblies {
                let rules = self.inputs.read(Some(("rules", &assembly))).await?;
                self.rules.insert(assembly, RuleIndex::new(rules)?);
            }

            let mut queries = Vec::new();
            let mut cells = BTreeSet::new();
            let mut births = BTreeSet::new();
            for key in &wave {
                let Some(body) = self.body(key, revised) else {
                    continue;
                };
                let envelope = neighbor_envelope(body, self.model.tolerances.position_brick_units);
                let covered = neighbor_cells(envelope, MAX_CELLS)
                    .context("Certification search exceeds its cell budget")?;
                cells.extend(covered.iter().copied());
                queries.push((envelope, covered));
                let rules = self.rules(&key.assembly, revised);
                if let Some(peers) = rules.peers.get(&key.local_id) {
                    frontier.extend(peers.iter().map(|id| Member {
                        assembly: key.assembly.clone(),
                        local_id: *id,
                    }));
                }
                if let Some(peers) = self
                    .member_births
                    .get(key)
                    .and_then(|birth| self.external_peers.get(birth))
                {
                    births.extend(peers.iter().cloned());
                }
            }
            self.load_cells(cells).await?;
            self.load_births(&births).await?;
            for birth in births {
                frontier.insert(self.births[&birth].clone());
            }
            for (envelope, covered) in queries {
                for coord in covered {
                    let cell = &self.cells[&coord];
                    frontier.extend(
                        cell.spatial
                            .query(envelope)
                            .into_iter()
                            .map(|i| &cell.members[i])
                            .filter(|key| !(revised && self.changes.contains_key(*key)))
                            .cloned(),
                    );
                }
                if revised {
                    frontier.extend(
                        self.new_bodies
                            .spatial
                            .query(envelope)
                            .into_iter()
                            .map(|i| self.new_bodies.members[i].clone()),
                    );
                }
            }
            visited.extend(wave);
            frontier.retain(|key| !visited.contains(key));
        }
        Ok(visited)
    }

    async fn draft(mut self, delta: &Delta, before: &WorldExport) -> Result<LocalDraft> {
        let target = self.target;
        let member = |local_id| Member {
            assembly: target.to_owned(),
            local_id,
        };
        let mut cells = BTreeSet::new();
        for brick in before
            .bricks
            .iter()
            .filter(|b| delta.expected.contains_key(&b.id))
            .chain(&delta.upsert)
        {
            let envelope = neighbor_envelope(brick, self.model.tolerances.position_brick_units);
            cells.extend(
                neighbor_cells(envelope, MAX_CELLS)
                    .context("Certification search exceeds its cell budget")?,
            );
        }
        self.load_cells(cells).await?;
        let mut seeds: BTreeSet<_> = delta.expected.keys().map(|id| member(*id)).collect();
        if !delta.joints.is_empty()
            || !delta.remove_joints.is_empty()
            || !delta.groups.is_empty()
            || !delta.remove_groups.is_empty()
            || !delta.fixed_add.is_empty()
            || !delta.fixed_remove.is_empty()
        {
            seeds.extend(references(&self.rules[self.target].rules).map(member));
        }
        let mut seeds = self.walk(seeds, false).await?;
        seeds.extend(self.changes.keys().cloned());
        seeds.extend(references(&self.revised_rules.rules).map(member));
        let visited = self.walk(seeds, true).await?;
        let mut keys = Vec::new();
        let mut bricks = Vec::new();
        let mut order = BTreeMap::new();
        for key in visited {
            if let Some(brick) = self.body(&key, true) {
                let id = u32::try_from(bricks.len() + 1)?;
                let mut brick = brick.clone();
                brick.id = id;
                order.insert(key.clone(), id);
                keys.push(key);
                bricks.push(brick);
            }
        }
        let (joints, anchors) = self.constraints(&order)?;
        Ok(LocalDraft {
            keys,
            bricks,
            joints,
            anchors,
            model: self.model,
        })
    }

    fn constraints(&self, order: &BTreeMap<Member, u32>) -> Result<(Vec<JointSpec>, Vec<u32>)> {
        let mut pairs = BTreeMap::new();
        let mut anchors = BTreeSet::new();
        let mut joint = |spec: &JointSpec, a: Option<u32>, b: Option<u32>| -> Result<()> {
            if let (Some(a), Some(b)) = (a, b) {
                let mut spec = spec.clone();
                spec.a = a;
                spec.b = b;
                ensure!(
                    pairs.insert([a.min(b), a.max(b)], spec).is_none(),
                    "Duplicate certification joint"
                );
            } else {
                ensure!(a.is_none() && b.is_none(), "Incomplete certification joint");
            }
            Ok(())
        };
        for assembly in order
            .keys()
            .map(|key| &key.assembly)
            .collect::<BTreeSet<_>>()
        {
            let resolve = |local_id| {
                order
                    .get(&Member {
                        assembly: assembly.clone(),
                        local_id,
                    })
                    .copied()
            };
            let rules = &self.rules(assembly, true).rules;
            for spec in &rules.joints {
                joint(spec, resolve(spec.a), resolve(spec.b))?;
            }
            anchors.extend(rules.anchors.iter().filter_map(|id| resolve(*id)));
        }
        let resolve = |birth: &str| {
            self.births
                .get(birth)
                .and_then(|key| order.get(key))
                .copied()
        };
        for edge in &self.model.external_joints {
            joint(&edge.spec, resolve(&edge.a), resolve(&edge.b))?;
        }
        Ok((pairs.into_values().collect(), anchors.into_iter().collect()))
    }
}

struct LocalDraft {
    keys: Vec<Member>,
    bricks: Vec<Brick>,
    joints: Vec<JointSpec>,
    anchors: Vec<u32>,
    model: FrozenModel,
}

impl Publisher {
    pub(crate) async fn indexed_edit(
        &self,
        world: &str,
        assembly: &str,
        base: &str,
        before: &WorldExport,
        delta: Delta,
    ) -> Result<Vec<u8>> {
        let started = Instant::now();
        let draft = Discovery::new(
            Inputs {
                publisher: self,
                world,
                base,
            },
            assembly,
            &delta,
        )
        .await?
        .draft(&delta, before)
        .await?;
        debug(format_args!(
            "client.indexed_validation.start bodies={} input_ms={}",
            draft.bricks.len(),
            started.elapsed().as_millis()
        ));
        let (domain, proof) = tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let proof = ergo_world::validation::prove_publication_with_encoding(
                &draft.bricks,
                draft.joints,
                &draft.anchors,
                draft.model.tolerances,
                &draft.model.measurements,
                true,
            );
            debug(format_args!(
                "client.indexed_validation.finish ok={} elapsed_ms={}",
                proof.is_ok(),
                started.elapsed().as_millis()
            ));
            Ok::<_, anyhow::Error>((
                draft.keys,
                proof
                    .context("Local validation did not certify this edit; it was not submitted")?,
            ))
        })
        .await??;
        encode_request(&IndexedEdit {
            edit: Edit { base, delta },
            domain,
            proof,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use ergo_world::{SCHEMA_VERSION, demo::Demo, physical::ConnectionMeasurements};

    #[tokio::test]
    async fn indexed_edit_includes_old_supports_and_new_neighbours_without_a_server_draft() {
        let base = "a".repeat(64);
        let assembly = "b".repeat(64);
        let neighbour_assembly = "c".repeat(64);
        let mut scene = Demo::new();
        scene.add("3003", 4, 127., 0., 100.);
        scene.add("3003", 1, 129., 0., 100.);
        scene.add("3003", 2, 259., 0., 100.);
        let poses = scene
            .bricks
            .iter()
            .enumerate()
            .map(|(i, brick)| {
                let member = if i == 0 {
                    Member {
                        assembly: assembly.clone(),
                        local_id: 1,
                    }
                } else {
                    Member {
                        assembly: neighbour_assembly.clone(),
                        local_id: i as u32,
                    }
                };
                serde_json::to_value(Pose {
                    birth: format!("{i:064x}"),
                    member,
                    part: brick.part.clone(),
                    color: brick.color,
                    rgb: Some(brick.rgb),
                    position: brick.position,
                    transform: brick.transform,
                    step: 0,
                })
                .unwrap()
            })
            .collect::<Vec<_>>();
        let packed = ergo_world::partition(&scene.bricks).unwrap();
        let cells = packed
            .into_iter()
            .map(|(coord, cell)| {
                let poses = cell
                    .bricks
                    .iter()
                    .map(|brick| poses[brick.id as usize - 1].clone())
                    .collect::<Vec<_>>();
                (coord, json!({"coord":coord,"poses":poses}))
            })
            .collect::<BTreeMap<_, _>>();
        let returned_revision = base.clone();
        let endpoint = move |Query(query): Query<BTreeMap<String, String>>| {
            let cells = cells.clone();
            let revision = returned_revision.clone();
            async move {
                assert_eq!(query["revision"], revision);
                let data = if let Some(coords) = query.get("cells") {
                    let coords: Vec<BlockCoord> = serde_json::from_str(coords).unwrap();
                    json!(
                        coords
                            .into_iter()
                            .map(|coord| cells
                                .get(&coord)
                                .cloned()
                                .unwrap_or_else(|| json!({"coord":coord,"poses":[]})))
                            .collect::<Vec<_>>()
                    )
                } else if query.contains_key("rules") {
                    json!(AssemblyRules::default())
                } else {
                    assert_eq!(
                        query.len(),
                        1,
                        "Only the cell index and rules should be needed"
                    );
                    json!(FrozenModel {
                        tolerances: Default::default(),
                        measurements: ConnectionMeasurements::default(),
                        external_joints: vec![],
                    })
                };
                Json(InputPage { revision, data })
            }
        };
        let app = Router::new().route("/api/shared-worlds/test/certification-input", get(endpoint));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let publisher =
            Publisher::new(&format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let before = WorldExport {
            schema: SCHEMA_VERSION,
            name: "Indexed fixture".into(),
            geo: Default::default(),
            bricks: vec![scene.bricks[0].clone()],
            meshes: scene.meshes,
            joints: vec![],
            fixed_bricks: vec![],
            ground: vec![],
            groups: vec![],
            model: None,
        };
        let mut after = before.clone();
        after.bricks[0].translated(glam::DVec3::X * 134.);
        let delta =
            Delta::between(&before, &after, &BTreeMap::from([(1, "d".repeat(64))])).unwrap();
        let encoded = publisher
            .indexed_edit("test", &assembly, &base, &before, delta)
            .await
            .unwrap();
        let request: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            request["domain"],
            json!([
                {"assembly":assembly,"local_id":1},
                {"assembly":neighbour_assembly,"local_id":1},
                {"assembly":neighbour_assembly,"local_id":2},
            ])
        );
        server.abort();
    }
}
