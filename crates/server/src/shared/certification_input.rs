//! Revision-pinned input reads. The client selects cells and walks dependencies.
use super::*;
use axum::http::header;
use ergo_world::{
    BlockCoord,
    certification::{
        AssemblyRules, CELL_BATCH, Cell, ExternalJoint, FrozenModel, InputPage, MAX_DRAFT_BODIES,
        MAX_DRAFT_BYTES, MEMBER_BATCH, Member, Pose,
    },
    groups::Group,
};
use futures::{StreamExt, TryStreamExt};
use serde::de::DeserializeOwned;

#[derive(Deserialize)]
pub(super) struct InputQuery {
    revision: ContentId,
    cells: Option<String>,
    shards: Option<String>,
    members: Option<String>,
    births: Option<String>,
    rules: Option<ContentId>,
}

#[derive(Serialize)]
struct ShardSelection<'a> {
    coord: BlockCoord,
    shards: &'a [u8],
    poses: Vec<Pose>,
    partial: bool,
}

pub(super) async fn read(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<InputQuery>,
) -> SharedResult<Response> {
    let selected = [
        q.cells.is_some(),
        q.members.is_some(),
        q.births.is_some(),
        q.rules.is_some(),
    ];
    ensure!(
        selected.into_iter().filter(|value| *value).count() <= 1,
        "Choose one certification input selector"
    );
    ensure!(
        q.shards.is_none() || q.cells.is_some(),
        "Shards require one selected cell"
    );
    let snapshot = snapshot(&s, &id, &h, Some(&q.revision)).await?;
    let result = async {
        if let Some(cells) = q.cells {
            let coords: Vec<BlockCoord> = parse_batch(&cells, CELL_BATCH)?;
            ensure!(
                coords
                    .iter()
                    .flat_map(|coord| <[i64; 3]>::from(*coord))
                    .all(|n| n.unsigned_abs()
                        <= (ergo_world::MAX_WORLD_COORD / ergo_world::BLOCK_SIZE) as u64 + 1),
                "Invalid certification cell"
            );
            if let Some(shards) = q.shards {
                ensure!(coords.len() == 1, "Shards require one selected cell");
                let shards: Vec<u8> = parse_batch(&shards, 256)?;
                let coord = coords[0];
                let mut poses = Vec::new();
                bulk::read_shards(&snapshot, coord, &shards, |page| {
                    extend_poses(&mut poses, page, MAX_DRAFT_BODIES)
                })
                .await?;
                return response(
                    &q.revision,
                    ShardSelection {
                        coord,
                        shards: &shards,
                        poses,
                        partial: true,
                    },
                );
            }
            let mut result = Vec::with_capacity(coords.len());
            let mut remaining = MAX_DRAFT_BODIES;
            for coord in coords {
                let cell = read_cell(&snapshot, coord, remaining).await?;
                remaining -= cell.poses.len();
                result.push(cell);
            }
            response(&q.revision, result)
        } else if let Some(members) = q.members {
            let members: Vec<Member> = parse_batch(&members, MEMBER_BATCH)?;
            let pieces = futures::stream::iter(members)
                .map(|member| read_member(&snapshot, member))
                .buffered(MEMBER_BATCH)
                .try_collect::<Vec<_>>()
                .await?;
            response(&q.revision, pieces)
        } else if let Some(births) = q.births {
            let births: Vec<ContentId> = parse_batch(&births, MEMBER_BATCH)?;
            let pieces = futures::stream::iter(births)
                .map(|birth| read_birth(&snapshot, birth))
                .buffered(MEMBER_BATCH)
                .try_collect::<Vec<_>>()
                .await?;
            response(&q.revision, pieces)
        } else if let Some(assembly) = q.rules {
            response(&q.revision, read_rules(&snapshot, &assembly).await?)
        } else {
            response(&q.revision, read_model(&snapshot).await?)
        }
    }
    .await;
    let closed = snapshot.close().await;
    let result = result?;
    closed?;
    Ok(result)
}

pub(super) fn parse_batch<T: DeserializeOwned + Ord>(
    input: &str,
    max: usize,
) -> SharedResult<Vec<T>> {
    ensure!(input.len() <= 16 * 1024, "Index selector is too large");
    let batch: Vec<T> = serde_json::from_str(input).map_err(anyhow::Error::from)?;
    ensure!(
        (1..=max).contains(&batch.len())
            && batch.iter().collect::<BTreeSet<_>>().len() == batch.len(),
        "Index batch must contain 1–{max} distinct entries"
    );
    Ok(batch)
}

fn response(revision: &ContentId, data: impl Serialize) -> SharedResult<Response> {
    let bytes = serde_json::to_vec(&InputPage {
        revision: revision.to_string(),
        data,
    })
    .map_err(anyhow::Error::from)?;
    if bytes.len() > MAX_DRAFT_BYTES {
        return Err(SharedError::working_limit("indexed certification response"));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "private, no-cache"),
        ],
        bytes,
    )
        .into_response())
}

fn pose(piece: Piece) -> Pose {
    let Geometry {
        part,
        color,
        rgb,
        position,
        transform,
        step,
    } = piece.geometry;
    Pose {
        birth: piece.id.to_string(),
        member: Member {
            assembly: piece.assembly.to_string(),
            local_id: piece.local_id,
        },
        part,
        color,
        rgb,
        position,
        transform,
        step,
    }
}

async fn read_birth(snapshot: &Snapshot, birth: ContentId) -> SharedResult<Pose> {
    Ok(pose(read_piece(snapshot, birth).await?))
}

async fn read_piece(snapshot: &Snapshot, birth: ContentId) -> SharedResult<Piece> {
    let piece: Piece = snapshot
        .get_limited(&entity_path(3, &birth), 8192)
        .await?
        .ok_or_else(SharedError::missing)?;
    ensure!(piece.id == birth, "Certification piece identity mismatch");
    Ok(piece)
}

async fn read_member(snapshot: &Snapshot, member: Member) -> SharedResult<Pose> {
    let assembly: ContentId = member.assembly.parse()?;
    ensure!(member.local_id > 0, "Invalid certification member ID");
    let row: paged::MemberRow = snapshot
        .get_limited(&paged::row(&assembly, 1, u64::from(member.local_id)), 4096)
        .await?
        .ok_or_else(SharedError::missing)?;
    let piece = read_birth(snapshot, row.piece).await?;
    ensure!(
        piece.member == member && row.local_id == member.local_id,
        "Certification member mismatch"
    );
    Ok(piece)
}

async fn read_cell(snapshot: &Snapshot, coord: BlockCoord, limit: usize) -> SharedResult<Cell> {
    let mut poses = Vec::new();
    if !bulk::read_block(snapshot, coord, |page| {
        extend_poses(&mut poses, page, limit)
    })
    .await?
    {
        let prefix = block_path(coord);
        let mut after = None;
        loop {
            let page = snapshot
                .scan_page_prefetched(&prefix, after.as_ref(), 256)
                .await?;
            if page.leaves.len() > limit.saturating_sub(poses.len()) {
                return Err(SharedError::working_limit("certification cell batch"));
            }
            let mut pieces = futures::stream::iter(page.leaves)
                .map(|(path, _)| async move {
                    let id = spatial::reference_piece(&path, coord)?;
                    let piece = read_piece(snapshot, id).await?;
                    ensure!(
                        piece.replicas.contains(&coord),
                        "Certification spatial membership mismatch"
                    );
                    Ok::<_, SharedError>(pose(piece))
                })
                .buffered(READ_CONCURRENCY);
            while let Some(piece) = pieces.try_next().await? {
                poses.push(piece);
            }
            after = page.next;
            if after.is_none() {
                break;
            }
        }
    }
    Ok(Cell { coord, poses })
}

fn extend_poses(poses: &mut Vec<Pose>, page: bulk::Page, limit: usize) -> SharedResult<()> {
    if page.pieces.len() > limit.saturating_sub(poses.len()) {
        return Err(SharedError::working_limit("certification cell batch"));
    }
    poses.extend(page.pieces.into_values().map(pose));
    Ok(())
}

async fn rows<T: DeserializeOwned + Serialize>(
    snapshot: &Snapshot,
    prefix: &OctreePath,
    limit: usize,
) -> SharedResult<Vec<(OctreePath, T)>> {
    let mut result = Vec::new();
    let mut after = None;
    let mut remaining = MAX_DRAFT_BYTES;
    loop {
        let page = snapshot
            .scan_page_prefetched(prefix, after.as_ref(), 256)
            .await?;
        if page.leaves.len() > limit.saturating_sub(result.len()) {
            return Err(SharedError::working_limit("certification index rows"));
        }
        let batch = futures::stream::iter(page.leaves)
            .map(|(path, cid)| async move {
                Ok::<_, ergo_transactions::Error>((path, snapshot.blob_limited(&cid, 8192).await?))
            })
            .buffered(READ_CONCURRENCY)
            .try_collect::<Vec<_>>()
            .await?;
        for (path, value) in batch {
            let bytes = canonical_cbor(&value)?.len();
            remaining = remaining
                .checked_sub(bytes)
                .ok_or_else(|| SharedError::working_limit("certification index bytes"))?;
            result.push((path, value));
        }
        after = page.next;
        if after.is_none() {
            return Ok(result);
        }
    }
}

async fn read_rules(snapshot: &Snapshot, assembly: &ContentId) -> SharedResult<AssemblyRules> {
    let header: paged::RulesHeader = snapshot
        .get_limited(&paged::rule_path(assembly, 0), MAX_DRAFT_BYTES)
        .await?
        .ok_or_else(SharedError::missing)?;
    ensure!(
        &header.id == assembly,
        "Certification assembly identity mismatch"
    );
    let joints = rows(snapshot, &paged::rule_path(assembly, 6), MAX_DRAFT_BODIES)
        .await?
        .into_iter()
        .map(|(_, joint)| joint)
        .collect();
    let mut anchors = Vec::new();
    for (path, fixed) in
        rows::<bool>(snapshot, &paged::rule_path(assembly, 4), MAX_DRAFT_BODIES).await?
    {
        let local = path
            .octants()
            .iter()
            .rev()
            .take(11)
            .rev()
            .fold(0u64, |n, q| (n << 3) | u64::from(*q));
        ensure!(fixed && local > 0, "Invalid certification anchor");
        anchors.push(u32::try_from(local).context("Invalid certification anchor ID")?);
    }
    let mut groups = BTreeMap::new();
    let prefix = paged::rule_path(assembly, 5);
    for (path, value) in rows::<serde_json::Value>(snapshot, &prefix, MAX_DRAFT_BODIES).await? {
        let suffix = &path.octants()[prefix.octants().len()..];
        ensure!(suffix.len() >= 12, "Invalid certification group key");
        let id = suffix[..11]
            .iter()
            .fold(0u64, |n, q| (n << 3) | u64::from(*q));
        let id = u32::try_from(id).context("Invalid certification group ID")?;
        match suffix[11] {
            0 => {
                let header: paged::GroupHeader =
                    serde_json::from_value(value).map_err(anyhow::Error::from)?;
                ensure!(
                    header.id == id && !groups.contains_key(&id),
                    "Invalid certification group header"
                );
                groups.insert(
                    id,
                    Group {
                        id,
                        name: header.name,
                        members: Vec::new(),
                        pivot_world: header.pivot_world,
                    },
                );
            }
            1 => {
                let group = groups
                    .get_mut(&id)
                    .context("Missing certification group header")?;
                group
                    .members
                    .push(serde_json::from_value(value).map_err(anyhow::Error::from)?);
            }
            _ => return Err(anyhow::anyhow!("Invalid certification group row").into()),
        }
    }
    Ok(AssemblyRules {
        joints,
        anchors,
        groups: groups.into_values().collect(),
    })
}

async fn read_model(snapshot: &Snapshot) -> SharedResult<FrozenModel> {
    let metadata: Metadata = snapshot
        .get_limited(&root(2), 8192)
        .await?
        .context("Missing world metadata")?;
    let model: PhysicalModel = snapshot
        .blob_limited(&metadata.model, MAX_DRAFT_BYTES)
        .await?;
    let external_joints = rows::<joints::GlobalJoint>(snapshot, &root(6), MAX_DRAFT_BODIES)
        .await?
        .into_iter()
        .map(|(_, joint)| ExternalJoint {
            a: joint.a.to_string(),
            b: joint.b.to_string(),
            spec: joint.spec,
        })
        .collect();
    Ok(FrozenModel {
        tolerances: model.tolerances,
        measurements: model.measurements,
        external_joints,
    })
}
