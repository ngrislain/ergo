//! Transactional block-read projection. Canonical pieces and mechanical spatial
//! predicates remain authoritative; these bounded pages avoid per-brick view GETs.
use super::read_cache::ViewKey;
use super::*;
use ergo_world::BlockCoord;
use futures::{StreamExt, TryStreamExt};
use std::io::Write;

pub(super) const PAGE_BYTES: usize = 1024 * 1024;
pub(super) const PAGE_PIECES: usize = 1024;
const UPDATE_BYTES: usize = 64 * 1024 * 1024;
pub(super) const FORMAT: &str = "ergo-spatial-page-1";

pub(super) fn block_path(coord: BlockCoord) -> OctreePath {
    // Entity CID addresses use only children 0/1 after their kind octant.
    // Child 2 is disjoint from all canonical /3 piece addresses.
    let mut path = vec![3, 2];
    path.extend(OctreePath::for_block(coord.into()).octants());
    OctreePath::new(path).unwrap()
}
fn shard(id: &ContentId) -> u8 {
    u8::from_str_radix(&id.as_str()[..2], 16).unwrap()
}
fn page_path(coord: BlockCoord, shard: u8) -> OctreePath {
    paged::append(
        &block_path(coord),
        &[shard >> 6, (shard >> 3) & 7, shard & 7],
    )
}

/// List the immutable value IDs under one packed cell without opening geometry.
pub(super) async fn page_versions(
    snapshot: &Snapshot,
    coord: BlockCoord,
) -> SharedResult<BTreeMap<u8, ContentId>> {
    let path = block_path(coord);
    let page = snapshot.scan_page_prefetched(&path, None, 256).await?;
    ensure!(page.next.is_none(), "Packed cell has too many pages");
    let mut versions = BTreeMap::new();
    for (key, version) in page.leaves {
        let [a, b, c] = key.octants()[path.octants().len()..] else {
            return Err(anyhow::anyhow!("Invalid packed page address").into());
        };
        ensure!(a < 4, "Invalid packed page shard");
        versions.insert((a << 6) | (b << 3) | c, version);
    }
    Ok(versions)
}

/// Read only explicitly requested pages from a packed cell at this snapshot.
pub(super) async fn read_shards(
    snapshot: &Snapshot,
    coord: BlockCoord,
    shards: &[u8],
    mut consume: impl FnMut(Page) -> SharedResult<()>,
) -> SharedResult<()> {
    ensure!(
        block_header(snapshot, coord)
            .await?
            .is_some_and(|header| header.packed),
        "Selected cell has no packed geometry at this revision"
    );
    let mut pages = futures::stream::iter(shards.iter().copied())
        .map(|shard| async move {
            let page: Page = snapshot
                .get_limited(&page_path(coord, shard), PAGE_BYTES)
                .await?
                .ok_or_else(SharedError::missing)?;
            page.check(coord)?;
            ensure!(page.shard == shard, "Spatial page path mismatch");
            Ok::<_, SharedError>(page)
        })
        .buffered(8);
    while let Some(page) = pages.try_next().await? {
        consume(page)?;
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Page {
    format: String,
    coord: BlockCoord,
    shard: u8,
    pub pieces: BTreeMap<ContentId, Piece>,
}
impl Page {
    fn empty(coord: BlockCoord, shard: u8) -> Self {
        Self {
            format: FORMAT.into(),
            coord,
            shard,
            pieces: BTreeMap::new(),
        }
    }
    fn check(&self, coord: BlockCoord) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.format == FORMAT && self.coord == coord && self.pieces.len() <= PAGE_PIECES,
            "Invalid spatial page header"
        );
        for (id, piece) in &self.pieces {
            anyhow::ensure!(
                *id == piece.id && shard(id) == self.shard && piece.replicas.contains(&coord),
                "Spatial page membership mismatch"
            );
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Updates {
    pages: BTreeMap<(BlockCoord, u8), Page>,
    disabled: BTreeSet<BlockCoord>,
    loaded_bytes: usize,
}
impl Updates {
    async fn disable(
        &mut self,
        tx: &mut ergo_transactions::Transaction,
        coord: BlockCoord,
    ) -> SharedResult<()> {
        self.disabled.insert(coord);
        self.pages.retain(|(cell, _), _| *cell != coord);
        if let Some(mut header) = tx
            .get::<spatial::BlockHeader>(&spatial::directory(coord))
            .await?
        {
            header.packed = false;
            tx.put(&spatial::directory(coord), &header).await?;
        }
        tx.remove(&block_path(coord)).await?;
        Ok(())
    }
    pub async fn replace(
        &mut self,
        tx: &mut ergo_transactions::Transaction,
        old: Option<&Piece>,
        new: Option<&Piece>,
    ) -> SharedResult<()> {
        let id = &new.or(old).context("Empty spatial projection edit")?.id;
        let shard = shard(id);
        let cells: BTreeSet<_> = old
            .into_iter()
            .chain(new)
            .flat_map(|piece| piece.replicas.iter().copied())
            .collect();
        for coord in cells {
            if self.disabled.contains(&coord) {
                continue;
            }
            let header = tx
                .get::<spatial::BlockHeader>(&spatial::directory(coord))
                .await?
                .context("Missing block directory")?;
            if !header.packed {
                continue;
            }
            let key = (coord, shard);
            if !self.pages.contains_key(&key) {
                let loaded = tx
                    .get_limited::<Page>(&page_path(coord, shard), PAGE_BYTES)
                    .await;
                let page = match loaded {
                    Ok(Some(page)) if page.check(coord).is_ok() && page.shard == shard => page,
                    Ok(None) => Page::empty(coord, shard),
                    _ => {
                        self.disable(tx, coord).await?;
                        continue;
                    }
                };
                self.loaded_bytes += canonical_cbor(&page)?.len();
                if self.loaded_bytes > UPDATE_BYTES {
                    self.disable(tx, coord).await?;
                    continue;
                }
                self.pages.insert(key, page);
            }
            if let Some(piece) = new.filter(|piece| piece.replicas.contains(&coord)) {
                self.loaded_bytes += canonical_cbor(piece)?.len();
                if self.loaded_bytes > UPDATE_BYTES {
                    self.disable(tx, coord).await?;
                    continue;
                }
            }
            let page = self.pages.get_mut(&key).unwrap();
            page.pieces.remove(id);
            if let Some(piece) = new.filter(|piece| piece.replicas.contains(&coord)) {
                page.pieces.insert(id.clone(), piece.clone());
            }
            if page.pieces.len() > PAGE_PIECES {
                self.disable(tx, coord).await?;
            }
        }
        Ok(())
    }
    pub async fn flush(&mut self, tx: &mut ergo_transactions::Transaction) -> SharedResult<()> {
        let pages = std::mem::take(&mut self.pages);
        for ((coord, shard), page) in pages {
            if self.disabled.contains(&coord) {
                continue;
            }
            if canonical_cbor(&page)?.len() > PAGE_BYTES {
                self.disable(tx, coord).await?;
            } else if page.pieces.is_empty() {
                tx.remove(&page_path(coord, shard)).await?;
            } else {
                tx.put(&page_path(coord, shard), &page).await?;
            }
        }
        Ok(())
    }
}

/// One callback per bounded page; callers deduplicate block replicas and enforce
/// their existing operation budgets before constructing a scene.
pub(super) async fn read_block(
    snapshot: &Snapshot,
    coord: BlockCoord,
    consume: impl FnMut(Page) -> SharedResult<()>,
) -> SharedResult<bool> {
    if !block_header(snapshot, coord)
        .await?
        .is_some_and(|header| header.packed)
    {
        return Ok(false);
    }
    read_pages(snapshot, coord, READ_CONCURRENCY, consume).await?;
    Ok(true)
}

pub(super) async fn block_header(
    snapshot: &Snapshot,
    coord: BlockCoord,
) -> SharedResult<Option<spatial::BlockHeader>> {
    let header = snapshot
        .get_limited::<spatial::BlockHeader>(&spatial::directory(coord), 4096)
        .await?;
    ensure!(
        header.as_ref().is_none_or(|header| header.coord == coord),
        "Block directory mismatch"
    );
    Ok(header)
}

async fn read_pages(
    snapshot: &Snapshot,
    coord: BlockCoord,
    concurrency: usize,
    mut consume: impl FnMut(Page) -> SharedResult<()>,
) -> SharedResult<()> {
    let mut after = None;
    loop {
        let page = snapshot
            .scan_page_prefetched(&block_path(coord), after.as_ref(), 64)
            .await?;
        let mut values = futures::stream::iter(page.leaves)
            .map(|(path, cid)| async move {
                let value: Page = snapshot.blob_limited(&cid, PAGE_BYTES).await?;
                value.check(coord)?;
                ensure!(
                    page_path(coord, value.shard) == path,
                    "Spatial page path mismatch"
                );
                Ok::<_, SharedError>(value)
            })
            .buffered(concurrency);
        while let Some(value) = values.try_next().await? {
            consume(value)?;
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(())
}

/// Read complete packed geometry through the editor's transaction. In
/// particular, a concurrent insertion into an empty cell must conflict.
pub(super) async fn working_block(
    tx: &mut ergo_transactions::Transaction,
    coord: BlockCoord,
    piece_limit: usize,
    byte_limit: usize,
) -> SharedResult<Option<Vec<Piece>>> {
    let header = tx
        .get_limited::<spatial::BlockHeader>(&spatial::directory(coord), 4096)
        .await?;
    let Some(header) = header else {
        return Ok(Some(Vec::new()));
    };
    ensure!(header.coord == coord, "Block directory mismatch");
    if !header.packed {
        return Ok(None);
    }
    let mut pieces = Vec::new();
    let mut bytes = 0usize;
    let mut after = None;
    loop {
        let page = tx
            .scan_page_prefetched(&block_path(coord), after.as_ref(), 64)
            .await?;
        let read = &*tx;
        let mut pages = futures::stream::iter(page.leaves)
            .map(|(path, cid)| async move {
                let page: Page = read.blob_limited(&cid, PAGE_BYTES).await?;
                page.check(coord)?;
                ensure!(
                    page_path(coord, page.shard) == path,
                    "Spatial page path mismatch"
                );
                Ok::<_, SharedError>(page)
            })
            .buffered(8);
        while let Some(page) = pages.try_next().await? {
            bytes = bytes.saturating_add(canonical_cbor(&page)?.len());
            if pieces.len().saturating_add(page.pieces.len()) > piece_limit || bytes > byte_limit {
                return Ok(None);
            }
            pieces.extend(page.pieces.into_values());
        }
        after = page.next;
        if after.is_none() {
            return Ok(Some(pieces));
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StreamRecord<'a> {
    Header {
        format: &'static str,
        world: &'a str,
        revision: &'a ContentId,
        physical_model: &'a ContentId,
        cells: &'a [BlockCoord],
    },
    Page {
        coord: BlockCoord,
        shard: u8,
        pieces: Vec<Piece>,
    },
    CellComplete {
        coord: BlockCoord,
        allocated: bool,
        pages: usize,
        pieces: usize,
    },
    Complete,
}

fn write_record(output: &mut impl Write, record: StreamRecord<'_>) -> SharedResult<()> {
    serde_json::to_writer(&mut *output, &record).context("Encode packed cell stream")?;
    output
        .write_all(b"\n")
        .context("Write packed cell stream")?;
    output.flush().context("Flush packed cell stream")?;
    Ok(())
}

impl SharedWorlds {
    /// Stream packed piece metadata for explicitly selected cells at an accepted
    /// revision. This is a read-only operator tool, not a mechanical certificate.
    pub async fn stream_packed_cells(
        &self,
        id: &str,
        revision: &ContentId,
        cells: &[[i64; 3]],
        mut output: impl Write,
    ) -> SharedResult<()> {
        ensure!(
            (1..=32).contains(&cells.len())
                && cells
                    .iter()
                    .flatten()
                    .all(|n| n.unsigned_abs() < 1_000_000_000)
                && cells.iter().collect::<BTreeSet<_>>().len() == cells.len(),
            "Specify 1–32 distinct valid cells"
        );
        let cells: Vec<BlockCoord> = cells.iter().copied().map(Into::into).collect();
        let snapshot = self.repo(id)?.accepted_snapshot("main", revision).await?;
        let result = async {
            let meta: Metadata = snapshot
                .get_limited(&root(2), self.limits.bytes)
                .await?
                .context("Missing shared metadata")?;
            meta.require_current_cells()?;
            write_record(
                &mut output,
                StreamRecord::Header {
                    format: "ergo-packed-cells-1",
                    world: id,
                    revision: snapshot.id(),
                    physical_model: &meta.model,
                    cells: &cells,
                },
            )?;
            for &coord in &cells {
                let header = block_header(&snapshot, coord).await?;
                ensure!(
                    header.as_ref().is_none_or(|header| header.packed),
                    "Cell {:?} has no packed projection at this revision",
                    <[i64; 3]>::from(coord)
                );
                let mut pages = 0;
                let mut pieces = 0;
                if header.is_some() {
                    // Limit decoded pages waiting for a slow consumer. This
                    // small window still overlaps independent store requests.
                    read_pages(&snapshot, coord, 8, |page| {
                        pages += 1;
                        pieces += page.pieces.len();
                        write_record(
                            &mut output,
                            StreamRecord::Page {
                                coord,
                                shard: page.shard,
                                pieces: page.pieces.into_values().collect(),
                            },
                        )
                    })
                    .await?;
                }
                write_record(
                    &mut output,
                    StreamRecord::CellComplete {
                        coord,
                        allocated: header.is_some(),
                        pages,
                        pieces,
                    },
                )?;
            }
            Ok::<_, SharedError>(())
        }
        .await;
        let closed = snapshot.close().await;
        result?;
        closed?;
        write_record(&mut output, StreamRecord::Complete)
    }

    /// One-block storage projection backfill. Geometry, births and physics are
    /// untouched; an optimistic whole-root watch rejects concurrent changes.
    pub async fn pack_block(&self, id: &str, coord: [i64; 3]) -> anyhow::Result<serde_json::Value> {
        self.pack_block_checked(id, coord, None).await
    }

    pub(super) async fn pack_block_checked(
        &self,
        id: &str,
        coord: [i64; 3],
        expected: Option<&ContentId>,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(
            coord.iter().all(|n| n.unsigned_abs() < 1_000_000_000),
            "Block coordinate out of range"
        );
        let coord: BlockCoord = coord.into();
        let repo = self.repo(id)?;
        let mut tx = repo.begin("main").await?;
        if expected.is_some_and(|expected| expected != tx.base_id()) {
            tx.close().await?;
            anyhow::bail!("World changed between packed cells; inspect progress before resuming");
        }
        tx.watch(&OctreePath::new(Vec::new())?).await?;
        let base = tx.base_id().clone();
        let snapshot = repo.accepted_snapshot("main", &base).await?;
        let metadata: Metadata = snapshot
            .get(&root(2))
            .await?
            .context("Missing world metadata")?;
        metadata.require_current_cells()?;
        let mut header: spatial::BlockHeader = snapshot
            .get(&spatial::directory(coord))
            .await?
            .context("Block is not allocated")?;
        anyhow::ensure!(header.coord == coord, "Block directory mismatch");
        if header.packed {
            anyhow::ensure!(
                metadata.layout >= 3,
                "Packed block requires spatial layout 3"
            );
            snapshot.close().await?;
            tx.close().await?;
            return Ok(serde_json::json!({"already_packed":true,"revision":base}));
        }
        let mut pages = BTreeMap::<u8, Page>::new();
        let mut ids = BTreeSet::new();
        let mut after = None;
        let mut bytes = 0usize;
        loop {
            let page = snapshot
                .scan_page_prefetched(&super::block_path(coord), after.as_ref(), 512)
                .await?;
            let mut records = futures::stream::iter(page.leaves)
                .map(|(path, _)| {
                    let snapshot = &snapshot;
                    async move {
                        let id = spatial::reference_piece(&path, coord)?;
                        let piece: Piece = snapshot
                            .get_limited(&entity_path(3, &id), PAGE_BYTES)
                            .await?
                            .context("Missing spatial piece")?;
                        ensure!(piece.id == id, "Spatial piece identity mismatch");
                        Ok::<_, SharedError>(piece)
                    }
                })
                .buffered(READ_CONCURRENCY);
            while let Some(piece) = records.try_next().await? {
                anyhow::ensure!(
                    piece.replicas.contains(&coord) && ids.insert(piece.id.clone()),
                    "Invalid or duplicate spatial membership"
                );
                bytes += canonical_cbor(&piece)?.len();
                anyhow::ensure!(
                    ids.len() <= self.view_limits.pieces && bytes <= self.view_limits.bytes,
                    "Block packing exceeds configured read budgets"
                );
                pages
                    .entry(shard(&piece.id))
                    .or_insert_with(|| Page::empty(coord, shard(&piece.id)))
                    .pieces
                    .insert(piece.id.clone(), piece);
            }
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        for page in pages.values() {
            page.check(coord)?;
            anyhow::ensure!(
                canonical_cbor(page)?.len() <= PAGE_BYTES,
                "Spatial shard too large to pack"
            );
        }
        tx.remove(&block_path(coord)).await?;
        for (&shard, page) in &pages {
            tx.put(&page_path(coord, shard), page).await?;
        }
        header.packed = true;
        tx.put(&spatial::directory(coord), &header).await?;
        let policy_hash = snapshot
            .value_id(&root(0))
            .await?
            .context("Missing world policy")?;
        tx.set_metadata(&Audit {
            actor: "storage-operator".into(),
            actor_name: None,
            base: base.clone(),
            policy_hash,
            model: metadata.model,
            changed_pieces: BTreeSet::new(),
            affected_pieces: BTreeSet::new(),
            watched_regions: BTreeSet::new(),
            validation: None,
            loaded_pieces: 0,
            loaded_cbor_bytes: bytes,
        })?;
        snapshot.close().await?;
        let accepted = tx
            .commit(
                "storage-operator",
                "Pack spatial block read projection",
                CommitOptions::default(),
            )
            .await?;
        let report = serde_json::json!({"revision":accepted.snapshot.id(),"base_revision":base,"block":<[i64;3]>::from(coord),"pieces":ids.len(),"pages":pages.len(),"logical_bytes":bytes,"geometry_changed":false});
        accepted.snapshot.close().await?;
        Ok(report)
    }

    /// Region-wide storage projection backfill: packs every allocated cell in
    /// the bounded cube, one explicit storage-only commit per cell. Geometry,
    /// births, ownership, geographic reference and frozen physics are
    /// untouched; a whole-root watch rejects concurrent external changes.
    pub async fn pack_region(
        &self,
        id: &str,
        coord: [i64; 3],
        radius: u8,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(
            coord.iter().all(|n| n.unsigned_abs() < 1_000_000_000),
            "Block coordinate out of range"
        );
        anyhow::ensure!(
            (1..=32).contains(&radius),
            "View radius must be 1..32 storage cells"
        );
        let started = std::time::Instant::now();
        let repo = self.repo(id)?;
        let snapshot = repo.checkout("main").await?;
        let metadata: Metadata = snapshot
            .get_limited(&root(2), self.view_limits.bytes)
            .await?
            .context("Missing world metadata")?;
        metadata.require_current_cells()?;
        anyhow::ensure!(
            metadata.id.as_deref().is_none_or(|stored| stored == id),
            "Configured sandbox ID does not match the stored namespace"
        );
        anyhow::ensure!(
            metadata.layout == 4,
            "Only current paged shared records are supported"
        );
        let key = ViewKey {
            world: id.into(),
            revision: snapshot.id().clone(),
            coord,
            radius,
            pieces: self.view_limits.pieces,
            read_bytes: self.view_limits.bytes,
        };
        let mut remaining = self.view_limits.bytes;
        let mut cells = super::view::view_cells(&snapshot, &key, &mut remaining).await?;
        // A radius-1 cube enumerates all 27 neighbours; keep only allocated
        // cells so the backfill reports skips instead of failing.
        let mut allocated = Vec::new();
        for cell in cells.drain(..) {
            if snapshot
                .get::<spatial::BlockHeader>(&spatial::directory(cell))
                .await?
                .is_some()
            {
                allocated.push(cell);
            }
        }
        snapshot.close().await?;
        let mut packed = 0usize;
        let mut already = 0usize;
        let mut blocks = Vec::new();
        let total = allocated.len();
        for (index, cell) in allocated.into_iter().enumerate() {
            let cell_started = std::time::Instant::now();
            let value = self.pack_block(id, cell.into()).await?;
            if value["already_packed"].as_bool() == Some(true) {
                already += 1;
            } else {
                packed += 1;
            }
            // Operator progress: one line per cell so a long backfill is
            // observable in a detached run's log.
            eprintln!(
                "pack-region {}/{} {} {} in {:.1}s ({} newly packed)",
                index + 1,
                total,
                match value["already_packed"].as_bool() {
                    Some(true) => "already",
                    _ => "packed",
                },
                <[i64; 3]>::from(cell)
                    .map(|value| value.to_string())
                    .join(" "),
                cell_started.elapsed().as_secs_f64(),
                packed
            );
            blocks.push(value);
        }
        Ok(serde_json::json!({
            "packed": packed,
            "already_packed": already,
            "elapsed_s": started.elapsed().as_secs_f64(),
            "blocks": blocks,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn repaint_changes_only_its_packed_page_and_can_be_read_separately() {
        let repo = Repository::new(
            Arc::new(object_store::memory::InMemory::new()),
            "branch-versions",
        )
        .unwrap();
        repo.create("main").await.unwrap();
        let mut tx = repo.begin("main").await.unwrap();
        let coord = [0, 0, 0].into();
        tx.put(
            &spatial::directory(coord),
            &spatial::BlockHeader {
                coord,
                paged: true,
                packed: true,
            },
        )
        .await
        .unwrap();
        let mut demo = ergo_world::demo::Demo::new();
        demo.add("3003", 4, 0., 0., 0.);
        let piece = |shard| Piece {
            id: format!("{shard:02x}{:062x}", 0).parse().unwrap(),
            assembly: ContentId::of(b"assembly"),
            local_id: u32::from(shard) + 1,
            geometry: Geometry::of(&demo.bricks[0]),
            mesh: ContentId::of(b"mesh"),
            replicas: BTreeSet::from([coord]),
        };
        let left = piece(1u8);
        let right = piece(2u8);
        let mut updates = Updates::default();
        updates.replace(&mut tx, None, Some(&left)).await.unwrap();
        updates.replace(&mut tx, None, Some(&right)).await.unwrap();
        updates.flush(&mut tx).await.unwrap();
        let first = tx
            .commit("test", "Two branches", Default::default())
            .await
            .unwrap();
        let before = page_versions(&first.snapshot, coord).await.unwrap();

        let mut tx = repo.begin("main").await.unwrap();
        let mut repainted = left.clone();
        repainted.geometry.color = 14;
        updates
            .replace(&mut tx, Some(&left), Some(&repainted))
            .await
            .unwrap();
        updates.flush(&mut tx).await.unwrap();
        let second = tx
            .commit("test", "Repaint one branch", Default::default())
            .await
            .unwrap();
        let after = page_versions(&second.snapshot, coord).await.unwrap();
        assert_eq!(before[&2], after[&2]);
        assert_ne!(before[&1], after[&1]);
        let mut refreshed = Vec::new();
        read_shards(&second.snapshot, coord, &[1], |page| {
            refreshed.extend(page.pieces.into_values());
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(refreshed.len(), 1);
        assert_eq!(refreshed[0].id, left.id);
        assert_eq!(refreshed[0].geometry.color, 14);
    }

    #[tokio::test]
    async fn projection_overflow_falls_back_without_rejecting_canonical_edits() {
        let repo =
            Repository::new(Arc::new(object_store::memory::InMemory::new()), "overflow").unwrap();
        repo.create("main").await.unwrap();
        let mut tx = repo.begin("main").await.unwrap();
        let coord: BlockCoord = [0, 0, 0].into();
        tx.put(
            &spatial::directory(coord),
            &spatial::BlockHeader {
                coord,
                paged: true,
                packed: true,
            },
        )
        .await
        .unwrap();
        let mut d = ergo_world::demo::Demo::new();
        d.add("3003", 4, 0., 0., 0.);
        let mut updates = Updates::default();
        for index in 0..=PAGE_PIECES {
            let piece = Piece {
                id: format!("00{index:062x}").parse().unwrap(),
                assembly: ContentId::of(b"assembly fixture"),
                local_id: index as u32 + 1,
                geometry: Geometry::of(&d.bricks[0]),
                mesh: ContentId::of(b"mesh fixture"),
                replicas: BTreeSet::from([coord]),
            };
            updates.replace(&mut tx, None, Some(&piece)).await.unwrap();
        }
        updates.flush(&mut tx).await.unwrap();
        assert!(
            !tx.get::<spatial::BlockHeader>(&spatial::directory(coord))
                .await
                .unwrap()
                .unwrap()
                .packed
        );
        assert!(
            tx.scan_page(&block_path(coord), None, 128)
                .await
                .unwrap()
                .leaves
                .is_empty()
        );
    }
}
