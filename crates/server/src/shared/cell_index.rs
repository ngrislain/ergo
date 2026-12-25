//! Packed construction occupancy, keyed by the same cells as packed geometry.
//! Names live in the construction directory so renaming never rewrites cells.
use super::*;
use ergo_transactions::{
    Transaction,
    spill::{SpillLimits, SpillMap, SpillStore},
};
use ergo_world::BlockCoord;
use futures::{StreamExt, TryStreamExt};

const FORMAT: &str = "ergo-assembly-cells-1";
const CELL_BYTES: usize = 4 * 1024 * 1024;
const MAX_REQUEST_CELLS: usize = 32;
const MAX_REQUEST_MEMBERSHIPS: usize = 4096;
const PAGE_SIZE: usize = 128;
const CELL_PATH_DEPTH: usize = 67;

type Counts = BTreeMap<ContentId, u32>;

fn marker() -> OctreePath {
    root(3).child(4).unwrap().child(2).unwrap()
}

fn entries() -> OctreePath {
    root(3).child(4).unwrap().child(3).unwrap()
}

fn path(coord: BlockCoord) -> OctreePath {
    paged::append(&entries(), &block_path(coord).octants()[1..])
}

pub(super) async fn initialize(tx: &mut Transaction) -> SharedResult<()> {
    tx.put(&marker(), &FORMAT).await?;
    Ok(())
}

pub(super) async fn invalidate(tx: &mut Transaction) -> SharedResult<()> {
    tx.remove(&marker()).await?;
    tx.remove(&entries()).await?;
    Ok(())
}

fn require_format(format: Option<String>) -> SharedResult<()> {
    if format.as_deref() != Some(FORMAT) {
        return Err(SharedError::status(
            StatusCode::SERVICE_UNAVAILABLE,
            "Spatial construction index is unavailable; run shared-index-assemblies before serving this world",
        ));
    }
    Ok(())
}

async fn write_counts(
    tx: &mut Transaction,
    path: &OctreePath,
    counts: &Counts,
) -> SharedResult<()> {
    if counts.is_empty() {
        tx.remove(path).await?;
    } else {
        if canonical_cbor(counts)?.len() > CELL_BYTES {
            return Err(SharedError::working_limit(
                "construction occupancy in one cell",
            ));
        }
        tx.put(path, counts).await?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Changes(BTreeMap<BlockCoord, BTreeMap<ContentId, i64>>);

impl Changes {
    pub(super) fn replace(&mut self, old: Option<&Piece>, new: Option<&Piece>) -> SharedResult<()> {
        if let (Some(old), Some(new)) = (old, new) {
            ensure!(
                old.assembly == new.assembly,
                "A piece cannot change assembly"
            );
        }
        for (piece, other, change) in [(old, new, -1), (new, old, 1)] {
            if let Some(piece) = piece {
                for &coord in &piece.replicas {
                    if other.is_none_or(|other| !other.replicas.contains(&coord)) {
                        *self
                            .0
                            .entry(coord)
                            .or_default()
                            .entry(piece.assembly.clone())
                            .or_default() += change;
                    }
                }
            }
        }
        Ok(())
    }

    /// Publish only net occupancy changes, using observed packed cell rows.
    pub(super) async fn flush(&mut self, tx: &mut Transaction) -> SharedResult<()> {
        self.0.retain(|_, changes| {
            changes.retain(|_, change| *change != 0);
            !changes.is_empty()
        });
        if self.0.is_empty() {
            return Ok(());
        }
        require_format(tx.get_limited(&marker(), 128).await?)?;
        for (coord, changes) in std::mem::take(&mut self.0) {
            let path = path(coord);
            let mut counts: Counts = tx.get_limited(&path, CELL_BYTES).await?.unwrap_or_default();
            for (assembly, change) in changes {
                let previous = i64::from(counts.get(&assembly).copied().unwrap_or(0));
                let next = u32::try_from(previous + change)
                    .context("Invalid construction occupancy count")?;
                if next == 0 {
                    counts.remove(&assembly);
                } else {
                    counts.insert(assembly, next);
                }
            }
            write_counts(tx, &path, &counts).await?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(super) struct Inventory {
    occupied_cells: usize,
    missing: usize,
    stale: usize,
    extra: usize,
    pub(super) complete: bool,
}

impl Inventory {
    async fn compare_cell(
        &mut self,
        snapshot: &Snapshot,
        tx: Option<&mut Transaction>,
        path: &OctreePath,
        counts: &Counts,
    ) -> SharedResult<bool> {
        self.occupied_cells += 1;
        let stored: Option<Counts> = snapshot.get_limited(path, CELL_BYTES).await?;
        let directory = paged::append(&root(5), &path.octants()[entries().octants().len()..]);
        ensure!(
            snapshot.value_id(&directory).await?.is_some(),
            "Canonical piece replicas point to an unallocated cell"
        );
        if stored.as_ref() != Some(counts) {
            if stored.is_some() {
                self.stale += 1;
            } else {
                self.missing += 1;
            }
            if let Some(tx) = tx {
                write_counts(tx, path, counts).await?;
            }
        }
        Ok(stored.is_some())
    }
}

/// Scan canonical Piece leaves once and aggregate their cell replicas in an
/// ordered scratch index. No per-replica S3 lookup or mesh download is needed.
async fn canonical_counts(
    snapshot: &Snapshot,
    spill_limits: SpillLimits,
) -> SharedResult<SpillMap<OctreePath, (ContentId, u32)>> {
    let mut counts = SpillStore::new(spill_limits).map()?;
    for branch in [0, 1] {
        let prefix = root(3).child(branch)?;
        let mut after = None;
        loop {
            let page = snapshot
                .scan_page_prefetched(&prefix, after.as_ref(), PAGE_SIZE)
                .await?;
            let mut pieces = futures::stream::iter(page.leaves)
                .map(|(key, cid)| async move {
                    let piece: Piece = snapshot.blob_limited(&cid, 8192).await?;
                    ensure!(
                        key == entity_path(3, &piece.id) && !piece.replicas.is_empty(),
                        "Invalid canonical piece record"
                    );
                    Ok::<_, SharedError>(piece)
                })
                .buffered(READ_CONCURRENCY);
            while let Some(piece) = pieces.try_next().await? {
                let assembly_path = entity_path(4, &piece.assembly);
                for coord in piece.replicas {
                    let key = paged::append(&path(coord), &assembly_path.octants()[1..]);
                    let count = counts.get(&key)?.map_or(0u32, |(_, count)| count);
                    let next = count
                        .checked_add(1)
                        .context("Construction occupancy count overflow")?;
                    counts.insert(key, (piece.assembly.clone(), next))?;
                }
            }
            after = page.next;
            if after.is_none() {
                break;
            }
        }
    }
    Ok(counts)
}

/// Inventory against all canonical piece metadata. A second, index-only pass
/// detects and removes extra entries, including cells with no live bricks.
pub(super) async fn inventory(
    snapshot: &Snapshot,
    mut tx: Option<&mut Transaction>,
    spill_limits: SpillLimits,
) -> SharedResult<Inventory> {
    let current: Option<String> = snapshot.get_limited(&marker(), 128).await?;
    let mut report = Inventory {
        occupied_cells: 0,
        missing: 0,
        stale: 0,
        extra: 0,
        complete: false,
    };
    let expected = canonical_counts(snapshot, spill_limits).await?;
    let mut cell: Option<(OctreePath, Counts)> = None;
    let mut present = 0usize;
    for entry in expected.iter() {
        let (key, (assembly, count)) = entry?;
        let prefix = OctreePath::new(key.octants()[..CELL_PATH_DEPTH].to_vec())?;
        if cell.as_ref().is_some_and(|(path, _)| *path != prefix)
            && let Some((path, counts)) = cell.take()
        {
            present += usize::from(
                report
                    .compare_cell(snapshot, tx.as_deref_mut(), &path, &counts)
                    .await?,
            );
        }
        let (_, counts) = cell.get_or_insert_with(|| (prefix, Counts::new()));
        counts.insert(assembly, count);
    }
    if let Some((path, counts)) = cell {
        present += usize::from(
            report
                .compare_cell(snapshot, tx.as_deref_mut(), &path, &counts)
                .await?,
        );
    }

    let mut indexed_cells = 0usize;
    let mut after = None;
    let prefix = entries();
    loop {
        let page = snapshot
            .scan_page_prefetched(&prefix, after.as_ref(), PAGE_SIZE)
            .await?;
        for (path, _) in page.leaves {
            // During a check, only the exact number of excess rows is needed.
            // During apply, locate and remove each one as well.
            if let Some(tx) = tx.as_deref_mut()
                && (path.octants().len() != CELL_PATH_DEPTH
                    || expected.page(path.octants(), None, 1)?.is_empty())
            {
                tx.remove(&path).await?;
            }
            indexed_cells += 1;
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    report.extra = indexed_cells
        .checked_sub(present)
        .context("Construction occupancy directory is inconsistent")?;
    report.complete = current.as_deref() == Some(FORMAT)
        && report.missing == 0
        && report.stale == 0
        && report.extra == 0;
    Ok(report)
}

#[derive(Deserialize)]
pub(super) struct QueryCells {
    cells: String,
    revision: Option<ContentId>,
    #[serde(default)]
    versions_only: bool,
    #[serde(default)]
    pages: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum GeometrySource {
    Empty,
    Packed,
    Unpacked,
}

#[derive(Serialize)]
struct Cell {
    coord: BlockCoord,
    geometry_source: GeometrySource,
    geometry_version: ContentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_versions: Option<BTreeMap<u8, ContentId>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assemblies: Option<Vec<ContentId>>,
}

async fn read_cell(
    snapshot: &Snapshot,
    coord: BlockCoord,
    versions_only: bool,
    pages: bool,
) -> SharedResult<Cell> {
    let (geometry_source, geometry_version) = match bulk::block_header(snapshot, coord).await? {
        None => (GeometrySource::Empty, ContentId::of(b"ergo-empty-cell-1")),
        Some(header) if header.packed => (
            GeometrySource::Packed,
            snapshot.subtree_version(&bulk::block_path(coord)).await?,
        ),
        Some(_) => (GeometrySource::Unpacked, snapshot.id().clone()),
    };
    let assemblies = if versions_only {
        None
    } else {
        let counts: Counts = snapshot
            .get_limited(&path(coord), CELL_BYTES)
            .await?
            .unwrap_or_default();
        ensure!(
            counts.values().all(|count| *count > 0)
                && (!matches!(geometry_source, GeometrySource::Empty) || counts.is_empty()),
            "Invalid construction occupancy row"
        );
        Some(counts.into_keys().collect())
    };
    Ok(Cell {
        coord,
        page_versions: if pages && matches!(geometry_source, GeometrySource::Packed) {
            Some(bulk::page_versions(snapshot, coord).await?)
        } else {
            None
        },
        geometry_source,
        geometry_version,
        assemblies,
    })
}

/// Resolve a batch of cells without opening their brick or mesh payloads.
pub(super) async fn read(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<QueryCells>,
) -> SharedResult<Response> {
    let coords: Vec<BlockCoord> =
        certification_input::parse_batch(&query.cells, MAX_REQUEST_CELLS)?;
    ensure!(
        coords
            .iter()
            .flat_map(|coord| <[i64; 3]>::from(*coord))
            .all(|n| n.unsigned_abs()
                <= (ergo_world::MAX_WORLD_COORD / ergo_world::BLOCK_SIZE) as u64 + 1),
        "Invalid spatial index cell"
    );
    let snapshot = snapshot(&s, &id, &headers, query.revision.as_ref()).await?;
    let result = async {
        let metadata: Metadata = snapshot
            .get_limited(&root(2), 8192)
            .await?
            .context("Missing world metadata")?;
        metadata.require_current_cells()?;
        if !query.versions_only {
            require_format(snapshot.get_limited(&marker(), 128).await?)?;
            assembly_index::require_ready(&snapshot).await?;
        }
        let mut batch = futures::stream::iter(coords)
            .map(|coord| read_cell(&snapshot, coord, query.versions_only, query.pages))
            .buffered(8);
        let mut cells = Vec::new();
        let mut assembly_ids = BTreeSet::new();
        let mut memberships = 0;
        while let Some(cell) = batch.try_next().await? {
            if let Some(ids) = &cell.assemblies {
                memberships += ids.len();
                if memberships > MAX_REQUEST_MEMBERSHIPS {
                    return Err(SharedError::working_limit(
                        "spatial index response; request fewer cells",
                    ));
                }
                assembly_ids.extend(ids.iter().cloned());
            }
            cells.push(cell);
        }
        let items = assembly_index::labels(&snapshot, assembly_ids, s.shared.limits.bytes).await?;
        Ok((
            [("cache-control", "private, no-store")],
            Json(serde_json::json!({"revision": snapshot.id(), "cells": cells, "items": items})),
        )
            .into_response())
    }
    .await;
    let closed = snapshot.close().await;
    let response = result?;
    closed?;
    Ok(response)
}

#[derive(Deserialize)]
pub(super) struct NearbyQuery {
    x: i64,
    y: i64,
    z: i64,
    revision: Option<ContentId>,
    after: Option<String>,
}

// Bounds in sign-biased cell coordinates. A prefix's nearest point is a lower
// bound for all its leaves; no distant cell payload is read to rank it.
fn distance_bounds(path: &OctreePath, center: [i64; 3], depth: usize) -> (u128, u128) {
    let suffix = &path.octants()[depth..];
    let mut origin = [0u128; 3];
    for &octant in suffix {
        for (axis, coordinate) in origin.iter_mut().enumerate() {
            *coordinate = (*coordinate << 1) | u128::from((octant >> axis) & 1);
        }
    }
    let bits = 64 - suffix.len();
    let mut nearest = 0;
    let mut farthest = 0;
    for (axis, center) in center.into_iter().enumerate() {
        let value = u128::from((center as u64) ^ (1 << 63));
        let low = origin[axis] << bits;
        let high = low + (1u128 << bits) - 1;
        let near = value.abs_diff(value.clamp(low, high));
        let far = value.abs_diff(low).max(value.abs_diff(high));
        nearest += near * near;
        farthest += far * far;
    }
    (nearest, farthest)
}

/// Load the next batch of occupied cells in increasing distance from a fixed
/// centre. Clients deduplicate constructions spanning several batches.
pub(super) async fn nearby(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<NearbyQuery>,
) -> SharedResult<Response> {
    let center = [query.x, query.y, query.z];
    ensure!(
        center.iter().all(|n| n.unsigned_abs() < 1_000_000_000),
        "Invalid list centre"
    );
    let prefix = entries();
    let after = query
        .after
        .as_deref()
        .map(str::parse::<OctreePath>)
        .transpose()?;
    if let Some(after) = &after {
        ensure!(
            query.revision.is_some()
                && after.octants().len() == CELL_PATH_DEPTH
                && prefix.is_prefix_of(after),
            "A nearby continuation needs the original revision and a cell cursor"
        );
    }
    let snapshot = snapshot(&s, &id, &headers, query.revision.as_ref()).await?;
    let result =
        async {
            require_format(snapshot.get_limited(&marker(), 128).await?)?;
            assembly_index::require_ready(&snapshot).await?;
            let etag = format!(
                "W/\"nearby-{}\"",
                ContentId::of(&canonical_cbor(&(&id, snapshot.id(), &center, &after,))?)
            );
            if metadata_cache::unchanged(&headers, &etag) {
                return Ok(metadata_cache::response(None, &etag, "revalidated"));
            }
            if let Some(bytes) = s.shared.read_cache.metadata.lock().unwrap().get(&etag) {
                return Ok(metadata_cache::response(Some(bytes), &etag, "memory"));
            }
            let depth = prefix.octants().len();
            let page = snapshot
                .scan_ranked(&prefix, after.as_ref(), 16, |path| {
                    distance_bounds(path, center, depth)
                })
                .await?;
            let mut cells = futures::stream::iter(page.leaves)
                .map(|(path, cid)| {
                    let snapshot = &snapshot;
                    async move {
                        let directory = paged::append(&root(5), &path.octants()[depth..]);
                        let coord = spatial::coordinate(&directory)?;
                        let counts: Counts = snapshot.blob_limited(&cid, CELL_BYTES).await?;
                        Ok::<_, SharedError>((coord, counts))
                    }
                })
                .buffered(8);
            let mut ordered = Vec::new();
            let mut seen = BTreeSet::new();
            while let Some((coord, counts)) = cells.try_next().await? {
                for id in counts.into_keys() {
                    if seen.insert(id.clone()) {
                        if ordered.len() == MAX_REQUEST_MEMBERSHIPS {
                            return Err(SharedError::working_limit("nearby construction page"));
                        }
                        ordered.push((id, coord));
                    }
                }
            }
            let (ids, coords): (Vec<_>, Vec<_>) = ordered.into_iter().unzip();
            let mut items = assembly_index::labels(&snapshot, ids, s.shared.limits.bytes).await?;
            for (item, coord) in items.iter_mut().zip(coords) {
                item["cell"] = serde_json::json!(coord);
            }
            let body = bytes::Bytes::from(serde_json::to_vec(&serde_json::json!({
            "revision": snapshot.id(), "items": items, "next": page.next.map(|p| p.to_string())
        })).context("Cannot encode nearby constructions")?);
            s.shared
                .read_cache
                .metadata
                .lock()
                .unwrap()
                .insert(etag.clone(), body.clone());
            Ok(metadata_cache::response(Some(body), &etag, "miss"))
        }
        .await;
    let closed = snapshot.close().await;
    let response = result?;
    closed?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nearby_pages_order_signed_cells_by_distance_and_resume_ties() {
        let repo = Repository::new(
            std::sync::Arc::new(object_store::memory::InMemory::new()),
            "nearby-rank",
        )
        .unwrap();
        repo.create("main").await.unwrap();
        let mut tx = repo.begin("main").await.unwrap();
        let coords = [[4, 0, 1], [-2, 0, 0], [0, 0, 0], [0, -2, 0], [1, 0, 0]];
        let counts = BTreeMap::from([(ContentId::of(b"test assembly"), 1)]);
        for coord in coords {
            write_counts(&mut tx, &path(coord.into()), &counts)
                .await
                .unwrap();
        }
        let accepted = tx
            .commit("test", "Populate signed cells", Default::default())
            .await
            .unwrap();
        let root = entries();
        let rank = |path: &OctreePath| distance_bounds(path, [0, 0, 0], root.octants().len());
        let mut expected: Vec<_> = coords.into_iter().map(|coord| path(coord.into())).collect();
        expected.sort_by_key(|path| (rank(path).0, path.clone()));
        let mut actual = Vec::new();
        let mut after = None;
        loop {
            let page = accepted
                .snapshot
                .scan_ranked(&root, after.as_ref(), 2, rank)
                .await
                .unwrap();
            actual.extend(page.leaves.into_iter().map(|(path, _)| path));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(actual, expected);
    }
}
