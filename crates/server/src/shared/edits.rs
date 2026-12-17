//! One sparse authoring mutation pipeline. Unloaded members are never inferred
//! to be deletions. The ordinary old/new closure and publication gate remain.
use super::*;
use axum::{body::Body, http::header};
use ergo_world::{
    WorldExport,
    authoring::Delta,
    certification::{self, DraftHeader, DraftRecord, StabilityProof},
    validation::ValidationInput,
};
use std::time::Instant;
use tracing::Instrument;
use working::ValidationDraft;

struct EditProgress {
    stage: &'static str,
    started: Instant,
    stage_started: Instant,
    finished: bool,
}

impl EditProgress {
    fn new() -> Self {
        let started = Instant::now();
        let stage = "preconditions";
        tracing::info!(stage, "Sparse edit stage started");
        Self {
            stage,
            started,
            stage_started: started,
            finished: false,
        }
    }

    fn advance(&mut self, stage: &'static str) {
        tracing::info!(
            stage = self.stage,
            elapsed_ms = self.stage_started.elapsed().as_millis() as u64,
            "Sparse edit stage completed"
        );
        self.stage = stage;
        self.stage_started = Instant::now();
        tracing::info!(stage, "Sparse edit stage started");
    }

    fn finish(&mut self, outcome: &'static str) {
        tracing::info!(
            stage = self.stage,
            stage_ms = self.stage_started.elapsed().as_millis() as u64,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            outcome,
            "Sparse edit finished"
        );
        self.finished = true;
    }
}

impl Drop for EditProgress {
    fn drop(&mut self) {
        if !self.finished {
            self.finish("interrupted");
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditRequest {
    pub base: ContentId,
    pub delta: Delta,
}
impl EditRequest {
    fn into_batch(self, assembly: &ContentId) -> BatchEditRequest {
        BatchEditRequest {
            base: self.base,
            assemblies: vec![AssemblyEdit {
                assembly_id: assembly.clone(),
                delta: self.delta,
            }],
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CertifiedEditRequest {
    edit: EditRequest,
    draft: ContentId,
    proof: StabilityProof,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssemblyEdit {
    pub assembly_id: ContentId,
    pub delta: Delta,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchEditRequest {
    pub base: ContentId,
    pub assemblies: Vec<AssemblyEdit>,
}

struct StagedEdit {
    ws: Working,
    graph: neighbors::Discovery,
    base: ContentId,
    changed: BTreeSet<ContentId>,
    affected: BTreeSet<ContentId>,
    assemblies: Vec<authoring::ReplacedAssembly>,
}

fn draft_id(
    id: &str,
    actor: &str,
    assembly: &ContentId,
    edit: &EditRequest,
) -> SharedResult<ContentId> {
    Ok(ContentId::of(&canonical_cbor(&(
        certification::FORMAT,
        id,
        actor,
        assembly,
        edit,
    ))?))
}

fn one_receipt(result: authoring::BatchReplaced, assembly: &ContentId) -> SharedResult<Imported> {
    Ok(Imported {
        accepted: result.accepted,
        assembly: assembly.clone(),
        client_certification: certification::FORMAT.into(),
        pieces: result
            .assemblies
            .into_iter()
            .next()
            .context("Missing edit receipt")?
            .pieces,
    })
}

impl SharedWorlds {
    pub async fn edit_assembly(
        &self,
        id: &str,
        actor: &str,
        assembly: &ContentId,
        request: EditRequest,
    ) -> SharedResult<Imported> {
        one_receipt(
            self.edit_assemblies(id, actor, request.into_batch(assembly))
                .await?,
            assembly,
        )
    }

    pub async fn edit_assemblies(
        &self,
        id: &str,
        actor: &str,
        request: BatchEditRequest,
    ) -> SharedResult<authoring::BatchReplaced> {
        self.edit_with_proof(id, actor, request, None).await
    }

    async fn edit_with_proof(
        &self,
        id: &str,
        actor: &str,
        request: BatchEditRequest,
        proof: Option<StabilityProof>,
    ) -> SharedResult<authoring::BatchReplaced> {
        let span = tracing::info_span!(
            "sparse_edit",
            request_id = %uuid::Uuid::new_v4(),
            world = id,
            base = %request.base,
            assembly_count = request.assemblies.len(),
        );
        async {
            let mut progress = EditProgress::new();
            let result = self
                .apply_sparse_edit(id, actor, request, proof, &mut progress)
                .await;
            progress.finish(if result.is_ok() { "accepted" } else { "error" });
            result
        }
        .instrument(span)
        .await
    }

    async fn apply_sparse_edit(
        &self,
        id: &str,
        actor: &str,
        request: BatchEditRequest,
        proof: Option<StabilityProof>,
        progress: &mut EditProgress,
    ) -> SharedResult<authoring::BatchReplaced> {
        let StagedEdit {
            mut ws,
            graph,
            base,
            changed,
            affected,
            assemblies,
        } = self.stage_sparse_edit(id, actor, request, progress).await?;
        progress.advance(if proof.is_some() {
            "verify_client_proof"
        } else {
            "validate"
        });
        let report = ws.validate_edit(&affected, proof).await?;
        progress.advance("prepare");
        let graph_cells = graph.save(&mut ws).await?;
        tracing::info!(graph_cells, "Verified neighbor cells staged");
        self.advertise_blocks(id, ws.metadata.geo, &ws.new_blocks)
            .await?;
        let prepared = self
            .prepared(
                id,
                actor,
                base,
                "Edit shared construction".into(),
                changed,
                affected,
                report,
                ws,
            )
            .await?;
        progress.advance("publish");
        let accepted = prepared.publish_with(self).await?;
        tracing::info!(revision = %accepted.revision, "Sparse edit revision accepted");
        Ok(authoring::BatchReplaced {
            accepted,
            assemblies,
        })
    }

    async fn stage_sparse_edit(
        &self,
        id: &str,
        actor: &str,
        request: BatchEditRequest,
        progress: &mut EditProgress,
    ) -> SharedResult<StagedEdit> {
        self.destination(id)?;
        ensure!(
            !request.assemblies.is_empty() && request.assemblies.len() <= 32,
            "Edit 1–32 assemblies"
        );
        let mut ws = self.working(id, actor, &request.base).await?;
        let mut assemblies = BTreeSet::new();
        let mut originals = Vec::new();
        let mut seeds = BTreeSet::new();
        let mut input_bytes = 0usize;
        let mut count = 0usize;
        for edit in &request.assemblies {
            ensure!(
                assemblies.insert(edit.assembly_id.clone()),
                "Duplicate assembly edit"
            );
            edit.delta.validate()?;
            input_bytes = input_bytes
                .checked_add(canonical_cbor(&edit.delta)?.len())
                .context("Edit size overflow")?;
            count += edit.delta.upsert.len() + edit.delta.remove.len();
            if input_bytes > self.limits.bytes || count > ws.piece_limit() {
                return Err(SharedError::working_limit("edit batch"));
            }
            let original = ws.rules(&edit.assembly_id).await?;
            let metadata = edit.delta.name.is_some()
                || !edit.delta.groups.is_empty()
                || !edit.delta.remove_groups.is_empty()
                || !edit.delta.joints.is_empty()
                || !edit.delta.remove_joints.is_empty()
                || !edit.delta.fixed_add.is_empty()
                || !edit.delta.fixed_remove.is_empty();
            if metadata && !ws.policy.authenticated_editing && actor != ws.policy.owner {
                if original.pieces.is_empty() {
                    return Err(SharedError::forbidden());
                }
                for global in original.pieces.values() {
                    let piece = ws.piece(global).await?.ok_or_else(SharedError::missing)?;
                    ws.permit(actor, &piece)?;
                }
            }
            for group in edit
                .delta
                .groups
                .iter()
                .map(|g| g.id)
                .chain(edit.delta.remove_groups.iter().copied())
            {
                if let Some(old) = original.groups.iter().find(|g| g.id == group) {
                    ensure!(
                        edit.delta.expected_groups.get(&group)
                            == Some(&ergo_world::authoring::group_version(old)?),
                        "Group changed or was not loaded; inspect its complete membership first"
                    );
                } else {
                    ensure!(
                        !edit.delta.remove_groups.contains(&group)
                            && !edit.delta.expected_groups.contains_key(&group),
                        "Missing group"
                    );
                }
            }
            if original
                .pieces
                .len()
                .saturating_sub(edit.delta.remove.len())
                .saturating_add(
                    edit.delta
                        .upsert
                        .iter()
                        .filter(|b| !original.pieces.contains_key(&b.id))
                        .count(),
                )
                > ws.piece_limit()
            {
                return Err(SharedError::working_limit("authoring assembly"));
            }
            for local in edit
                .delta
                .upsert
                .iter()
                .map(|b| b.id)
                .chain(edit.delta.remove.iter().copied())
            {
                if let Some(global) = original.pieces.get(&local) {
                    let piece = ws.piece(global).await?.ok_or_else(SharedError::missing)?;
                    ws.permit(actor, &piece)?;
                    let version = ergo_world::authoring::version(&piece)?;
                    ensure!(
                        edit.delta.expected.get(&local) == Some(&version),
                        "Piece changed or missing precondition; reload authoring page"
                    );
                    seeds.insert(global.clone());
                } else {
                    ensure!(
                        !edit.delta.expected.contains_key(&local)
                            && !edit.delta.remove.contains(&local),
                        "Piece precondition failed"
                    );
                }
            }
            // Rule edits can affect members outside the loaded client page.
            if !edit.delta.joints.is_empty()
                || !edit.delta.remove_joints.is_empty()
                || !edit.delta.groups.is_empty()
                || !edit.delta.remove_groups.is_empty()
                || !edit.delta.fixed_add.is_empty()
                || !edit.delta.fixed_remove.is_empty()
            {
                seeds.extend(rule_references(&original)?);
            }
            if edit.delta.name.is_some() && seeds.is_empty() {
                if let Some(global) = original.pieces.values().next() {
                    let piece = ws.piece(global).await?.ok_or_else(SharedError::missing)?;
                    ws.permit(actor, &piece)?;
                } else {
                    ensure!(
                        actor == ws.policy.owner,
                        "Empty assembly rename requires its owner"
                    );
                }
            }
            originals.push(original);
        }
        for global in &seeds {
            if let Some(piece) = ws.piece(global).await? {
                ws.permit(actor, &piece)?;
            }
        }
        progress.advance("discover_before");
        let mut graph = super::neighbors::Discovery::default();
        let before = ws.discover_indexed(&seeds, &mut graph).await?;
        tracing::info!(
            seeds = seeds.len(),
            affected = before.len(),
            "Old edit domain found"
        );
        progress.advance("stage_delta");
        let mut changed = BTreeSet::new();
        let mut proposed_edges = Vec::new();
        let mut results = Vec::new();
        let actor_name = self.actor_name(actor).await?;
        let mut any = false;
        for (edit, original) in request.assemblies.into_iter().zip(originals) {
            let assembly = edit.assembly_id;
            let delta = edit.delta;
            let mut rules = original.as_ref().clone();
            let mut scene = WorldExport {
                schema: ergo_world::SCHEMA_VERSION,
                name: rules.name.clone(),
                geo: ws.metadata.geo,
                bricks: delta.upsert,
                meshes: delta.meshes,
                joints: vec![],
                fixed_bricks: vec![],
                ground: vec![],
                groups: vec![],
                model: None,
            };
            for brick in &scene.bricks {
                if !scene.meshes.contains_key(&brick.part) {
                    let cid = rules.meshes.get(&brick.part).context("Missing part mesh")?;
                    scene
                        .meshes
                        .insert(brick.part.clone(), ws.mesh(cid).await?.as_ref().clone());
                }
            }
            if !scene.bricks.is_empty() {
                crate::import::validate_export(&mut scene)?;
                ws.model.measurements.normalize_scene(&mut scene)?;
            }
            for (name, mesh) in &scene.meshes {
                rules.meshes.insert(name.clone(), ws.tx.stage_blob(mesh)?);
            }
            let mut receipt = BTreeMap::new();
            for brick in &scene.bricks {
                let mesh = rules
                    .meshes
                    .get(&brick.part)
                    .context("Missing part mesh")?
                    .clone();
                let old = if let Some(global) = original.pieces.get(&brick.id) {
                    Some(ws.piece(global).await?.ok_or_else(SharedError::missing)?)
                } else {
                    None
                };
                let mut piece = if let Some(old) = &old {
                    old.clone()
                } else {
                    let birth = Birth {
                        nonce: uuid::Uuid::new_v4().to_string(),
                        created_by: actor.into(),
                        created_by_name: actor_name.clone(),
                        assembly: assembly.clone(),
                        initial: Geometry::of(brick),
                        mesh: mesh.clone(),
                    };
                    Piece {
                        id: ws.tx.stage_blob(&birth)?,
                        assembly: assembly.clone(),
                        local_id: brick.id,
                        geometry: Geometry::of(brick),
                        mesh: mesh.clone(),
                        replicas: BTreeSet::new(),
                    }
                };
                piece.geometry = Geometry::of(brick);
                piece.mesh = mesh;
                piece.replicas = ws.cells(&piece).await?;
                ws.permit(actor, &piece)?;
                if let Some(old) = &old {
                    ws.swept(old, &piece).await?;
                }
                rules.pieces.insert(brick.id, piece.id.clone());
                receipt.insert(brick.id, piece.id.clone());
                changed.insert(piece.id.clone());
                ws.replace(old.as_ref(), Some(piece)).await?;
                any = true;
            }
            for local in delta.remove {
                let global = rules
                    .pieces
                    .remove(&local)
                    .context("Missing removed member")?;
                let old = ws.piece(&global).await?.ok_or_else(SharedError::missing)?;
                ws.no_external(&global).await?;
                changed.insert(global);
                ws.replace(Some(&old), None).await?;
                rules.joints.retain(|j| j.a != local && j.b != local);
                rules.fixed_bricks.retain(|id| *id != local);
                for g in &mut rules.groups {
                    g.members.retain(
                        |m| !matches!(m,ergo_world::groups::Member::Piece{id} if *id==local),
                    );
                }
                any = true;
            }
            let pair = |j: &ergo_world::JointSpec| [j.a.min(j.b), j.a.max(j.b)];
            for key in delta.remove_joints {
                rules
                    .joints
                    .retain(|j| pair(j) != [key[0].min(key[1]), key[0].max(key[1])]);
                any = true;
            }
            for j in delta.joints {
                rules.joints.retain(|old| pair(old) != pair(&j));
                rules.joints.push(j);
                any = true;
            }
            for local in delta.fixed_remove {
                rules.fixed_bricks.retain(|id| *id != local);
                any = true;
            }
            for local in delta.fixed_add {
                if !rules.fixed_bricks.contains(&local) {
                    rules.fixed_bricks.push(local);
                }
                any = true;
            }
            for id in delta.remove_groups {
                let children = rules
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .context("Missing removed group")?
                    .members
                    .clone();
                rules.groups.retain(|g| g.id != id);
                // Dissolve authoring structure without losing an unloaded
                // ancestor: splice children in the authoritative parent too.
                for parent in &mut rules.groups {
                    let mut members = Vec::new();
                    for member in &parent.members {
                        if *member == (ergo_world::groups::Member::Group { id }) {
                            members.extend(children.iter().copied());
                        } else {
                            members.push(*member);
                        }
                    }
                    parent.members = members;
                }
                any = true;
            }
            for g in delta.groups {
                rules.groups.retain(|old| old.id != g.id);
                rules.groups.push(g);
                any = true;
            }
            if let Some(name) = delta.name {
                any |= rules.name != name;
                rules.name = name;
            }
            rules.validate()?;
            for [a, b] in delta.neighbor_hints {
                // IDs supplied by the client are assembly-local. Resolve them
                // only after staging, when newly allocated births are known.
                if let (Some(source), Some(peer)) = (rules.pieces.get(&a), rules.pieces.get(&b)) {
                    proposed_edges.push((source.clone(), peer.clone()));
                }
            }
            let referenced = rule_references(&rules)?;
            for global in &referenced {
                let piece = ws.piece(global).await?.ok_or_else(SharedError::missing)?;
                ws.permit(actor, &piece)?;
            }
            seeds.extend(referenced);
            // Live records, not an optional stale full-model hint, are the
            // authoritative geometry after a sparse edit.
            rules.source_model = None;
            ws.stage_rules(rules)?;
            results.push(authoring::ReplacedAssembly {
                assembly_id: assembly,
                pieces: receipt,
            });
        }
        ensure!(any, "No shared changes");
        ws.flush_rules(&assemblies).await?;
        ws.flush_bulk().await?;
        ws.reset_dependencies()?;
        seeds.extend(before);
        seeds.extend(changed.iter().cloned());
        progress.advance("discover_after");
        graph.apply_changes(&mut ws, &changed).await?;
        let affected = ws.discover_indexed(&seeds, &mut graph).await?;
        graph.verify_hints(&mut ws, &proposed_edges).await?;
        tracing::info!(
            changed = changed.len(),
            affected = affected.len(),
            "New edit domain found"
        );
        Ok(StagedEdit {
            ws,
            graph,
            base: request.base,
            changed,
            affected,
            assemblies: results,
        })
    }

    async fn prepare_certification(
        &self,
        id: &str,
        actor: &str,
        assembly: &ContentId,
        edit: EditRequest,
    ) -> SharedResult<(DraftHeader, ValidationDraft)> {
        let digest = draft_id(id, actor, assembly, &edit)?;
        let span = tracing::info_span!("certification_draft", world = id, base = %edit.base);
        async {
            let mut progress = EditProgress::new();
            let StagedEdit {
                mut ws,
                base,
                affected,
                ..
            } = self
                .stage_sparse_edit(id, actor, edit.into_batch(assembly), &mut progress)
                .await?;
            progress.advance("prepare_draft");
            let draft = ws.validation_draft(&affected, true, true).await?;
            let header = DraftHeader {
                format: certification::FORMAT.into(),
                draft: digest.to_string(),
                base_revision: base.to_string(),
                body_count: draft.input.len(),
                joint_count: draft.constraints.len(),
                anchor_count: draft.constraints.anchor_len(),
                tolerances: ws.model.tolerances,
                measurements: ws.model.measurements,
            };
            // All streamed rows now live in the local spill maps. End the
            // read-only transaction before sending data to a slow client.
            ws.tx.close().await?;
            progress.finish("draft");
            Ok((header, draft))
        }
        .instrument(span)
        .await
    }
}

fn draft_stream(
    header: DraftHeader,
    draft: ValidationDraft,
) -> impl futures::Stream<Item = anyhow::Result<Vec<u8>>> {
    fn line(record: DraftRecord, sent: &mut usize) -> anyhow::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&record)?;
        bytes.push(b'\n');
        *sent = sent.saturating_add(bytes.len());
        anyhow::ensure!(
            *sent <= certification::MAX_DRAFT_BYTES,
            "Validation draft exceeds 128 MiB"
        );
        Ok(bytes)
    }
    async_stream::try_stream! {
        let mut sent = 0;
        yield line(DraftRecord::Header(header), &mut sent)?;
        for i in 0..draft.input.len() {
            let brick = draft.input.body(i)?.into_owned();
            yield line(DraftRecord::Brick(brick), &mut sent)?;
        }
        for i in 0..draft.constraints.len() {
            yield line(DraftRecord::Joint(draft.constraints.joint(i)?), &mut sent)?;
        }
        for i in 0..draft.constraints.anchor_len() {
            yield line(DraftRecord::Anchor(draft.constraints.anchor(i)?), &mut sent)?;
        }
        yield line(DraftRecord::Complete, &mut sent)?;
    }
}

pub(super) async fn certification_draft(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((id, assembly)): Path<(String, ContentId)>,
    Json(edit): Json<EditRequest>,
) -> SharedResult<Response> {
    let actor = editor(&s, &h)?;
    let (header, draft) = s
        .shared
        .prepare_certification(&id, &actor, &assembly, edit)
        .await?;
    let mut response = (
        [
            (header::CONTENT_TYPE, certification::CONTENT_TYPE),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(draft_stream(header, draft)),
    )
        .into_response();
    response.headers_mut().insert(
        certification::SPARSE_EQUILIBRIUM_HEADER,
        header::HeaderValue::from_static("1"),
    );
    Ok(response)
}

pub(super) async fn certified_edit(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((id, assembly)): Path<(String, ContentId)>,
    Json(request): Json<CertifiedEditRequest>,
) -> SharedResult<Json<Imported>> {
    let actor = editor(&s, &h)?;
    ensure!(
        request.draft == draft_id(&id, &actor, &assembly, &request.edit)?,
        "Client proof is for a different edit, actor, or revision"
    );
    request
        .proof
        .check_limits(certification::MAX_DRAFT_BODIES)?;
    let result = s
        .shared
        .edit_with_proof(
            &id,
            &actor,
            request.edit.into_batch(&assembly),
            Some(request.proof),
        )
        .await?;
    Ok(Json(one_receipt(result, &assembly)?))
}

pub(super) async fn edit(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((id, assembly)): Path<(String, ContentId)>,
    Json(body): Json<EditRequest>,
) -> SharedResult<Json<Imported>> {
    Ok(Json(
        s.shared
            .edit_assembly(&id, &editor(&s, &h)?, &assembly, body)
            .await?,
    ))
}
pub(super) async fn batch(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<BatchEditRequest>,
) -> SharedResult<Json<authoring::BatchReplaced>> {
    Ok(Json(
        s.shared
            .edit_assemblies(&id, &editor(&s, &h)?, body)
            .await?,
    ))
}
