//! Adaptive block-local octrees. Own references live under 0; child cells under
//! 1/q. One reference per piece/block avoids replicating a large mesh into every
//! fine cell. A separate allocated-block directory changes only on first use.
use super::*;
use ergo_transactions::{ScanPage, Transaction, spill::SpillMap};
use ergo_world::{Aabb, BLOCK_SIZE, BlockCoord};

// Spatial index records contain only fixed-size identities, coordinates and bounds.
pub(super) const MAX_INDEX_RECORD_BYTES: usize = 4096;

#[derive(Clone, Serialize, Deserialize)]
pub struct SpatialRef {
    pub coord: BlockCoord,
    pub piece: ContentId,
    pub bounds: Aabb,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct BlockHeader {
    pub coord: BlockCoord,
    #[serde(deserialize_with = "super::paged::current_paged")]
    pub paged: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub packed: bool,
}
pub fn directory(coord: BlockCoord) -> OctreePath {
    let mut p = block_path(coord).octants().to_vec();
    p[0] = 5;
    OctreePath::new(p).unwrap()
}
pub fn coordinate(path: &OctreePath) -> SharedResult<BlockCoord> {
    ensure!(path.octants().len() == 65, "Invalid block directory path");
    let mut p = [0u64; 3];
    for q in &path.octants()[1..] {
        for (a, v) in p.iter_mut().enumerate() {
            *v = (*v << 1) | u64::from((q >> a) & 1);
        }
    }
    Ok(p.map(|v| (v ^ (1 << 63)) as i64).into())
}
fn public(bounds: Aabb) -> ([f64; 3], [f64; 3]) {
    let a = ergo_world::coordinates::public(bounds.min);
    let b = ergo_world::coordinates::public(bounds.max);
    (a.min(b).to_array(), a.max(b).to_array())
}

fn reference(piece: &ContentId, coord: BlockCoord, bounds: Aabb) -> OctreePath {
    let (lo, hi) = public(bounds);
    let c: [i64; 3] = coord.into();
    let mut origin = c.map(|v| v as f64 * BLOCK_SIZE);
    let mut size = BLOCK_SIZE;
    let mut path = block_path(coord);
    let lo = std::array::from_fn::<_, 3, _>(|a| lo[a].max(origin[a]));
    let hi = std::array::from_fn::<_, 3, _>(|a| (hi[a] - 1e-8).min(origin[a] + BLOCK_SIZE));
    for _ in 0..10 {
        let half = size / 2.;
        let mut q = 0u8;
        let mut split = false;
        for a in 0..3 {
            let mid = origin[a] + half;
            if lo[a] >= mid {
                q |= 1 << a;
            } else if hi[a] >= mid {
                split = true;
                break;
            }
        }
        if split {
            break;
        }
        path = path.child(1).unwrap().child(q).unwrap();
        for (a, v) in origin.iter_mut().enumerate() {
            if q & (1 << a) != 0 {
                *v += half;
            }
        }
        size = half;
    }
    paged::append(
        &path.child(0).unwrap(),
        &entity_path(0, piece).octants()[1..],
    )
}
pub fn record(piece: &Piece, coord: BlockCoord, bounds: Aabb) -> (OctreePath, SpatialRef) {
    (
        reference(&piece.id, coord, bounds),
        SpatialRef {
            coord,
            piece: piece.id.clone(),
            bounds,
        },
    )
}

/// Current unpacked spatial keys contain the full birth ID. A bounded visual
/// enumeration needs that ID, not the separate bounding-box payload.
pub(super) fn reference_piece(path: &OctreePath, coord: BlockCoord) -> SharedResult<ContentId> {
    let block = block_path(coord);
    let suffix = path
        .octants()
        .strip_prefix(block.octants())
        .context("Spatial block mismatch")?;
    ensure!(suffix.len() >= 87, "Invalid spatial reference path");
    let (cell, identity) = suffix.split_at(suffix.len() - 86);
    ensure!(
        cell.len() <= 21
            && cell.len() % 2 == 1
            && cell.last() == Some(&0)
            && cell[..cell.len() - 1]
                .chunks_exact(2)
                .all(|pair| pair[0] == 1)
            && identity[0] <= 1,
        "Invalid spatial reference path"
    );
    let mut bytes = [0u8; 32];
    for bit in 0..256 {
        let offset = bit + 2;
        bytes[bit / 8] |= ((identity[offset / 3] >> (2 - offset % 3)) & 1) << (7 - bit % 8);
    }
    Ok(hex::encode(bytes).parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spatial_keys_round_trip_complete_birth_ids_at_every_depth() {
        for id in [
            "00".repeat(32),
            "ff".repeat(32),
            hex::encode((0..32).collect::<Vec<u8>>()),
        ] {
            let id: ContentId = id.parse().unwrap();
            for coord in [[0, 0, 0], [-1, 19, 0], [19, -1, -1]] {
                let coord: BlockCoord = coord.into();
                let block = block_path(coord);
                let mut cell = block.clone();
                for depth in 0..=10 {
                    let key =
                        paged::append(&cell.child(0).unwrap(), &entity_path(0, &id).octants()[1..]);
                    assert_eq!(reference_piece(&key, coord).unwrap(), id);
                    if depth < 10 {
                        cell = cell.child(1).unwrap().child((depth % 8) as u8).unwrap();
                    }
                }
                assert!(reference_piece(&block, coord).is_err());
                let invalid = paged::append(
                    &block.child(2).unwrap(),
                    &entity_path(0, &id).octants()[1..],
                );
                assert!(reference_piece(&invalid, coord).is_err());
            }
        }
    }
}

impl Working {
    pub async fn replace_spatial(
        &mut self,
        old: Option<&Piece>,
        new: Option<&Piece>,
    ) -> SharedResult<()> {
        let old_box = if let Some(p) = old {
            Some(self.brick(p, 1).await?.render_bounds)
        } else {
            None
        };
        let new_box = if let Some(p) = new {
            Some(self.brick(p, 1).await?.render_bounds)
        } else {
            None
        };
        if let Some(p) = old {
            for &coord in &p.replicas {
                let path = reference(&p.id, coord, old_box.unwrap());
                if new.is_none_or(|n| {
                    !n.replicas.contains(&coord)
                        || reference(&n.id, coord, new_box.unwrap()) != path
                }) {
                    self.tx.remove(&path).await?;
                }
            }
        }
        if let Some(p) = new {
            for &coord in &p.replicas {
                if self
                    .tx
                    .get::<BlockHeader>(&directory(coord))
                    .await?
                    .is_none()
                {
                    self.new_blocks.insert(coord);
                    self.tx
                        .put(
                            &directory(coord),
                            &BlockHeader {
                                coord,
                                paged: true,
                                packed: true,
                            },
                        )
                        .await?;
                }
                let (path, row) = record(p, coord, new_box.unwrap());
                let unchanged = old.is_some_and(|o| {
                    o.replicas.contains(&coord)
                        && reference(&o.id, coord, old_box.unwrap()) == path
                        && old_box.map(|b| (b.min, b.max)) == new_box.map(|b| (b.min, b.max))
                });
                if !unchanged {
                    self.charge(&row)?;
                    self.tx.put(&path, &row).await?;
                }
            }
        }
        Ok(())
    }
    pub async fn spatial_neighbors(&mut self, bounds: Aabb) -> SharedResult<BTreeSet<ContentId>> {
        self.spatial_neighbors_excluding(bounds, &BTreeSet::new())
            .await
    }
    pub(super) async fn spatial_neighbors_excluding(
        &mut self,
        bounds: Aabb,
        excluded: &BTreeSet<ContentId>,
    ) -> SharedResult<BTreeSet<ContentId>> {
        self.query_spatial_neighbors(&[bounds], excluded, false, None)
            .await
    }
    pub(super) async fn has_spatial_neighbor_excluding(
        &mut self,
        bounds: Aabb,
        excluded: &BTreeSet<ContentId>,
    ) -> SharedResult<bool> {
        Ok(!self
            .query_spatial_neighbors(&[bounds], excluded, true, None)
            .await?
            .is_empty())
    }
    /// Find the union of a discovery wave's neighbours without scanning the
    /// gaps between its boxes. Every required scan still uses the transaction.
    pub(super) async fn spatial_wave(
        &mut self,
        bounds: &[Aabb],
        pages: &mut DiscoveryPages,
    ) -> SharedResult<BTreeSet<ContentId>> {
        self.query_spatial_neighbors(bounds, &BTreeSet::new(), false, Some(pages))
            .await
    }

    async fn query_spatial_neighbors(
        &mut self,
        bounds: &[Aabb],
        excluded: &BTreeSet<ContentId>,
        first_only: bool,
        mut pages: Option<&mut DiscoveryPages>,
    ) -> SharedResult<BTreeSet<ContentId>> {
        let mut result = BTreeSet::new();
        self.discovery_phase("spatial_cover");
        let mut regions = BTreeMap::<OctreePath, Vec<Aabb>>::new();
        for &bounds in bounds {
            for region in address::cover(bounds)? {
                regions.entry(region).or_default().push(bounds);
            }
        }
        for (region, queries) in regions {
            let mut p = region.octants().to_vec();
            p[0] = 5;
            let directory = OctreePath::new(p)?;
            self.regions.insert(region);
            let mut after = None;
            loop {
                self.discovery_phase("spatial_directory");
                let page = match pages.as_deref_mut() {
                    Some(pages) => pages.scan(&mut self.tx, &directory, after.as_ref()).await?,
                    None => self.tx.scan_page(&directory, after.as_ref(), 128).await?,
                };
                for (path, cid) in page.leaves {
                    self.discovery_phase("spatial_headers");
                    let h: BlockHeader = match pages.as_deref_mut() {
                        Some(pages) => pages.header(self, &cid).await?,
                        None => {
                            let h = self
                                .tx
                                .blob_limited(&cid, self.remaining().min(MAX_INDEX_RECORD_BYTES))
                                .await?;
                            self.charge(&h)?;
                            h
                        }
                    };
                    ensure!(coordinate(&path)? == h.coord, "Block directory mismatch");
                    let c: [i64; 3] = h.coord.into();
                    let mut stack = vec![(
                        block_path(h.coord),
                        c.map(|v| v as f64 * BLOCK_SIZE),
                        BLOCK_SIZE,
                        0,
                    )];
                    while let Some((prefix, origin, size, depth)) = stack.pop() {
                        let node = node_bounds(origin, size);
                        if !queries.iter().any(|query| query.intersects(node)) {
                            continue;
                        }
                        // A subtree scan is only allowed if an individual box
                        // would have scanned that subtree on its own.
                        let full = queries.iter().any(|query| query.contains(node));
                        let own = if full {
                            prefix.clone()
                        } else {
                            prefix.child(0)?
                        };
                        let mut cursor = None;
                        loop {
                            self.discovery_phase("spatial_index");
                            let refs = match pages.as_deref_mut() {
                                Some(pages) => {
                                    pages.scan(&mut self.tx, &own, cursor.as_ref()).await?
                                }
                                None => {
                                    self.tx
                                        .scan_page_prefetched(&own, cursor.as_ref(), 128)
                                        .await?
                                }
                            };
                            let mut ids = BTreeSet::new();
                            for (path, cid) in refs.leaves {
                                if !excluded.is_empty()
                                    && excluded.contains(&reference_piece(&path, h.coord)?)
                                {
                                    continue;
                                }
                                ids.insert(cid);
                            }
                            self.discovery_phase("spatial_references");
                            let records: Vec<_> = self
                                .load_spatial_refs(ids)
                                .await?
                                .into_iter()
                                .filter(|r| {
                                    !result.contains(&r.piece)
                                        && queries.iter().any(|query| query.intersects(r.bounds))
                                })
                                .collect();
                            if !first_only {
                                self.discovery_phase("spatial_pieces_warming");
                                self.prefetch_pieces(
                                    records.iter().map(|r| r.piece.clone()).collect(),
                                )
                                .await;
                            }
                            for r in records {
                                self.discovery_phase("spatial_pieces");
                                if let Some(piece) = self.piece(&r.piece).await? {
                                    self.discovery_phase("spatial_meshes");
                                    let body = self.brick(&piece, 1).await?.bounds;
                                    if !queries.iter().any(|query| {
                                        query.intersects(r.bounds) && query.intersects(body)
                                    }) {
                                        continue;
                                    }
                                    result.insert(r.piece.clone());
                                    // Read-only guards need one external witness,
                                    // not every building inside street bounds.
                                    if first_only {
                                        return Ok(result);
                                    }
                                }
                            }
                            cursor = refs.next;
                            if cursor.is_none() {
                                break;
                            }
                        }
                        if !full && depth < 10 {
                            let half = size / 2.;
                            for q in 0..8u8 {
                                let origin = std::array::from_fn(|a| {
                                    origin[a] + if q & (1 << a) != 0 { half } else { 0. }
                                });
                                let box_at_child = node_bounds(origin, half);
                                if !queries.iter().any(|query| query.intersects(box_at_child)) {
                                    continue;
                                }
                                let child = prefix.child(1)?.child(q)?;
                                self.discovery_phase("spatial_presence");
                                let present = match pages.as_deref_mut() {
                                    Some(pages) => pages.exists(&mut self.tx, &child).await?,
                                    None => self.tx.directory_exists(&child).await?,
                                };
                                if present {
                                    stack.push((child, origin, half, depth + 1));
                                }
                            }
                        }
                    }
                }
                after = page.next;
                if after.is_none() {
                    break;
                }
            }
        }
        Ok(result)
    }
}

fn node_bounds(origin: [f64; 3], size: f64) -> Aabb {
    use ergo_world::coordinates::internal;
    let origin = glam::DVec3::from_array(origin);
    let a = internal(origin);
    let b = internal(origin + glam::DVec3::splat(size));
    Aabb::new(a.min(b), a.max(b))
}

/// Disposable pages for one closure pass over a fixed transaction working root.
/// The first read registers the normal conflict predicate. Dropping this cache
/// frees its scratch rows and leaves those predicates with the transaction.
pub(super) struct DiscoveryPages {
    pages: SpillMap<Vec<u8>, ScanPage>,
    presence: SpillMap<OctreePath, bool>,
    headers: SpillMap<ContentId, BlockHeader>,
    reads: usize,
    hits: usize,
}

impl DiscoveryPages {
    pub(super) fn new(tx: &Transaction) -> SharedResult<Self> {
        Ok(Self {
            pages: tx.local_map()?,
            presence: tx.local_map()?,
            headers: tx.local_map()?,
            reads: 0,
            hits: 0,
        })
    }

    async fn scan(
        &mut self,
        tx: &mut Transaction,
        prefix: &OctreePath,
        after: Option<&OctreePath>,
    ) -> SharedResult<ScanPage> {
        let mut key = prefix.octants().to_vec();
        if let Some(after) = after {
            key.push(8); // separates two paths; octants are limited to 0..=7
            key.extend_from_slice(after.octants());
        }
        if let Some(page) = self.pages.get(&key)? {
            self.hits += 1;
            return Ok(page);
        }
        let page = if prefix.octants().first() == Some(&1) {
            tx.scan_page_prefetched(prefix, after, 128).await?
        } else {
            tx.scan_page(prefix, after, 128).await?
        };
        self.pages.insert(key, page.clone())?;
        self.reads += 1;
        Ok(page)
    }

    async fn exists(&mut self, tx: &mut Transaction, path: &OctreePath) -> SharedResult<bool> {
        if let Some(present) = self.presence.get(path)? {
            return Ok(present);
        }
        let present = tx.directory_exists(path).await?;
        self.presence.insert(path.clone(), present)?;
        Ok(present)
    }

    async fn header(&mut self, ws: &mut Working, cid: &ContentId) -> SharedResult<BlockHeader> {
        if let Some(header) = self.headers.get(cid)? {
            return Ok(header);
        }
        let header: BlockHeader = ws
            .tx
            .blob_limited(cid, ws.remaining().min(MAX_INDEX_RECORD_BYTES))
            .await?;
        ws.charge(&header)?;
        self.headers.insert(cid.clone(), header.clone())?;
        Ok(header)
    }

    pub(super) fn page_reads(&self) -> usize {
        self.reads
    }

    pub(super) fn page_hits(&self) -> usize {
        self.hits
    }
}
