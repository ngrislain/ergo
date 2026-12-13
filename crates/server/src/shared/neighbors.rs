//! Server-verified broad-phase edges. A graph is usable only while every
//! packed cell it searched (including empty cells) has the same Merkle version.
use super::*;
use ergo_world::{Aabb, BlockCoord, spatial::Octree};

const MAX_CELLS: usize = 512;
const MAX_GRAPH_BYTES: usize = 32 * 1024 * 1024;
const MAX_EDGES: usize = 1_800_000;
const COMPACT_AT_EDGES: usize = 100_000;

pub(super) fn path(coord: BlockCoord) -> OctreePath {
    paged::append(
        &OctreePath::new(vec![3, 3]).unwrap(),
        &address::block_path(coord).octants()[1..],
    )
}

#[derive(Default, Serialize, Deserialize)]
struct Graph {
    model: Option<ContentId>,
    cells: BTreeMap<BlockCoord, [ContentId; 2]>,
    rows: BTreeMap<ContentId, Vec<ContentId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compact: Option<CompactRows>,
}

/// Dense cells share one ID dictionary so each edge stores an integer rather
/// than another copy of the global ID. The cell record and its watches stay
/// at the same octree path; small cells need no rewriting.
#[derive(Serialize, Deserialize)]
struct CompactRows {
    ids: Vec<ContentId>,
    edges: Vec<(u32, Vec<u32>)>,
}

impl Graph {
    fn edge_count(&self) -> usize {
        match &self.compact {
            Some(rows) => rows.edges.iter().map(|(_, peers)| peers.len()).sum(),
            None => self.rows.values().map(Vec::len).sum(),
        }
    }

    fn pack_rows(&mut self) {
        let ids: Vec<_> = self
            .rows
            .keys()
            .chain(self.rows.values().flatten())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let edges = self
            .rows
            .iter()
            .map(|(id, peers)| {
                let index = |id: &ContentId| ids.binary_search(id).unwrap() as u32;
                (index(id), peers.iter().map(index).collect())
            })
            .collect();
        self.rows.clear();
        self.compact = Some(CompactRows { ids, edges });
    }

    fn unpack_rows(&mut self) -> SharedResult<()> {
        if let Some(CompactRows { ids, edges }) = self.compact.take() {
            ensure!(
                self.rows.is_empty(),
                "Neighbor graph has two encodings for the same rows"
            );
            let get = |i: u32| {
                ids.get(i as usize)
                    .cloned()
                    .context("Invalid neighbor dictionary index")
            };
            for (source, peers) in edges {
                let row = peers.into_iter().map(get).collect::<Result<Vec<_>>>()?;
                ensure!(
                    self.rows.insert(get(source)?, row).is_none(),
                    "Duplicate neighbor graph row"
                );
            }
        }
        Ok(())
    }
}

fn owner(piece: &Piece) -> SharedResult<BlockCoord> {
    piece
        .replicas
        .first()
        .copied()
        .context("Piece has no home cell")
        .map_err(Into::into)
}

struct Cell {
    ids: Vec<ContentId>,
    index: Octree,
}

#[derive(Default)]
pub(super) struct Discovery {
    graphs: BTreeMap<BlockCoord, Graph>,
    cells: BTreeMap<BlockCoord, Option<Cell>>,
    versions: BTreeMap<BlockCoord, [ContentId; 2]>,
    dirty: BTreeSet<BlockCoord>,
    incomplete: BTreeSet<BlockCoord>,
    edges: usize,
    rows_reused: usize,
    rows_built: usize,
}

impl Discovery {
    async fn graph(&mut self, ws: &mut Working, coord: BlockCoord) -> SharedResult<()> {
        if self.graphs.contains_key(&coord) {
            return Ok(());
        }
        let stored: Option<Graph> = ws.tx.get_limited(&path(coord), MAX_GRAPH_BYTES).await?;
        if let Some(mut graph) = stored
            && graph.model.as_ref() == Some(&ws.metadata.model)
        {
            let mut current = true;
            for (&cell, expected) in &graph.cells {
                if (!self.versions.contains_key(&cell) && self.versions.len() >= MAX_CELLS)
                    || &self.version(ws, cell).await? != expected
                {
                    current = false;
                    break;
                }
            }
            let edges = graph.edge_count();
            if current && self.edges.saturating_add(edges) <= MAX_EDGES {
                graph.unpack_rows()?;
                self.edges += edges;
                self.graphs.insert(coord, graph);
                return Ok(());
            }
        }
        let mut graph = Graph::default();
        graph.cells.insert(coord, self.version(ws, coord).await?);
        self.graphs.insert(coord, graph);
        Ok(())
    }

    async fn version(
        &mut self,
        ws: &mut Working,
        coord: BlockCoord,
    ) -> SharedResult<[ContentId; 2]> {
        if let Some(version) = self.versions.get(&coord) {
            return Ok(version.clone());
        }
        ws.regions.insert(address::block_path(coord));
        let version = [
            ws.tx.subtree_version(&spatial::directory(coord)).await?,
            ws.tx.subtree_version(&bulk::block_path(coord)).await?,
        ];
        self.versions.insert(coord, version.clone());
        Ok(version)
    }

    async fn load_cell(&mut self, ws: &mut Working, coord: BlockCoord) -> SharedResult<()> {
        if self.cells.contains_key(&coord) {
            return Ok(());
        }
        let piece_limit = ws.piece_limit().min(100_000);
        let byte_limit = ws.remaining();
        let Some(pieces) = bulk::working_block(&mut ws.tx, coord, piece_limit, byte_limit).await?
        else {
            self.cells.insert(coord, None);
            return Ok(());
        };
        let mut missing = 0usize;
        for piece in &pieces {
            missing += usize::from(!ws.pieces.contains_key(&piece.id)?);
        }
        if missing > ws.piece_limit().saturating_sub(ws.pieces.len()) {
            self.cells.insert(coord, None);
            return Ok(());
        }
        let mut ids = Vec::with_capacity(pieces.len());
        let mut bounds = Vec::with_capacity(pieces.len());
        for piece in pieces {
            bounds.push(ws.brick(&piece, 1).await?.bounds);
            ids.push(piece.id.clone());
            ws.cache_projected_piece(piece)?;
        }
        self.cells.insert(
            coord,
            Some(Cell {
                ids,
                index: Octree::new(bounds),
            }),
        );
        Ok(())
    }

    pub async fn peers(
        &mut self,
        ws: &mut Working,
        piece: &Piece,
        bounds: Aabb,
    ) -> SharedResult<Vec<ContentId>> {
        let home = owner(piece)?;
        if !self.versions.contains_key(&home) && self.versions.len() >= MAX_CELLS {
            return Ok(ws.neighbors(bounds).await?.into_iter().collect());
        }
        self.graph(ws, home).await?;
        if let Some(row) = self.graphs[&home].rows.get(&piece.id).cloned() {
            self.load_cell(ws, home).await?;
            self.rows_reused += 1;
            return Ok(row);
        }
        let Some(cells) = ergo_world::authoring::neighbor_cells(bounds, MAX_CELLS) else {
            self.incomplete.insert(home);
            return Ok(ws.neighbors(bounds).await?.into_iter().collect());
        };
        let mut peers = BTreeSet::new();
        for coord in cells {
            if !self.graphs[&home].cells.contains_key(&coord) {
                if self.versions.len() >= MAX_CELLS && !self.versions.contains_key(&coord) {
                    self.incomplete.insert(home);
                    return Ok(ws.neighbors(bounds).await?.into_iter().collect());
                }
                let version = self.version(ws, coord).await?;
                self.graphs
                    .get_mut(&home)
                    .unwrap()
                    .cells
                    .insert(coord, version);
            }
            self.load_cell(ws, coord).await?;
            let Some(cell) = &self.cells[&coord] else {
                self.incomplete.insert(home);
                return Ok(ws.neighbors(bounds).await?.into_iter().collect());
            };
            peers.extend(
                cell.index
                    .query(bounds)
                    .into_iter()
                    .map(|i| cell.ids[i].clone()),
            );
        }
        peers.remove(&piece.id);
        let peers: Vec<_> = peers.into_iter().collect();
        self.edges += peers.len();
        if self.edges > MAX_EDGES {
            self.incomplete.insert(home);
        } else {
            self.graphs
                .get_mut(&home)
                .unwrap()
                .rows
                .insert(piece.id.clone(), peers.clone());
            self.dirty.insert(home);
            self.rows_built += 1;
        }
        Ok(peers)
    }

    pub fn profile(&self) -> serde_json::Value {
        serde_json::json!({
            "rows_reused": self.rows_reused, "rows_built": self.rows_built,
            "loaded_cells": self.cells.len(), "watched_cells": self.versions.len(),
        })
    }

    /// Edges between unchanged pieces remain valid. Update only edges incident
    /// to changed geometry; their old endpoints still seed the second walk.
    pub async fn apply_changes(
        &mut self,
        ws: &mut Working,
        changed: &BTreeSet<ContentId>,
    ) -> SharedResult<()> {
        if changed.is_empty() {
            return Ok(());
        }
        self.cells.clear();
        self.versions.clear();
        let mut bodies = Vec::new();
        let mut ids = Vec::new();
        for id in changed {
            if let Some(piece) = ws.piece(id).await? {
                bodies.push(ws.brick(&piece, 1).await?.bounds);
                ids.push(id);
            }
        }
        let index = Octree::new(bodies);
        let before = std::mem::take(&mut self.graphs);
        self.edges = 0;
        for (home, mut graph) in before {
            let mut stale = false;
            for (&coord, version) in &mut graph.cells {
                let next = self.version(ws, coord).await?;
                if *version != next {
                    stale = true;
                    *version = next;
                    if ws
                        .tx
                        .get_limited::<spatial::BlockHeader>(&spatial::directory(coord), 4096)
                        .await?
                        .is_some_and(|header| !header.packed)
                    {
                        self.incomplete.insert(home);
                    }
                }
            }
            if stale {
                self.dirty.insert(home);
                let mut rows = BTreeMap::new();
                for (id, mut peers) in graph.rows {
                    // If loading a whole cell exceeded this edit's budget, do
                    // not fetch unrelated rows just to update the index. The
                    // walk rebuilds any of these rows it actually needs.
                    if changed.contains(&id) || !ws.pieces.contains_key(&id)? {
                        continue;
                    }
                    let piece = ws.piece(&id).await?.ok_or_else(SharedError::missing)?;
                    let brick = ws.brick(&piece, 1).await?;
                    let bounds = ergo_world::authoring::neighbor_envelope(
                        &brick,
                        ws.model.tolerances.position_brick_units,
                    );
                    peers.retain(|peer| !changed.contains(peer));
                    peers.extend(index.query(bounds).into_iter().map(|i| ids[i].clone()));
                    peers.sort_unstable();
                    rows.insert(id, peers);
                }
                graph.rows = rows;
            }
            self.edges += graph.rows.values().map(Vec::len).sum::<usize>();
            if self.edges > MAX_EDGES {
                self.incomplete.insert(home);
                graph.rows.clear();
            }
            self.graphs.insert(home, graph);
        }
        Ok(())
    }

    pub fn contains_edge(&self, source: &Piece, b: &ContentId) -> SharedResult<bool> {
        Ok(self
            .graphs
            .get(&owner(source)?)
            .and_then(|graph| graph.rows.get(&source.id))
            .is_some_and(|peers| peers.binary_search(b).is_ok()))
    }

    pub async fn verify_hints(
        &self,
        ws: &mut Working,
        proposed: &[(ContentId, ContentId)],
    ) -> SharedResult<()> {
        let mut verified = 0;
        for (source, peer) in proposed {
            if let Some(piece) = ws.piece(source).await? {
                verified += usize::from(self.contains_edge(&piece, peer)?);
            }
        }
        tracing::info!(
            proposed = proposed.len(),
            verified,
            "Client neighbor hints checked"
        );
        Ok(())
    }

    pub async fn save(mut self, ws: &mut Working) -> SharedResult<usize> {
        let mut saved = 0;
        for home in self.dirty {
            if self.incomplete.contains(&home) {
                continue;
            }
            let graph = self.graphs.get_mut(&home).unwrap();
            graph.model = Some(ws.metadata.model.clone());
            if graph.edge_count() >= COMPACT_AT_EDGES {
                graph.pack_rows();
            }
            if canonical_cbor(graph)?.len() <= MAX_GRAPH_BYTES {
                ws.tx.put(&path(home), graph).await?;
                saved += 1;
            }
        }
        Ok(saved)
    }
}

impl SharedWorlds {
    /// Backfill the live world by its complete allocated-cell directory.
    /// Each commit changes only the matching spatial graph record; existing
    /// geometry and retained commits are untouched. Reruns skip current cells.
    pub async fn migrate_neighbors(
        &self,
        world: &str,
        check: bool,
        resume: Option<([i64; 3], ContentId)>,
    ) -> SharedResult<serde_json::Value> {
        self.destination(world)?;
        let repo = self.repo(world)?;
        let snapshot = repo.checkout("main").await?;
        let result = async {
            let basis = migration_basis(&snapshot).await?;
            let mut revision = snapshot.id().clone();
            let mut after = if let Some((coord, expected)) = &resume {
                ensure!(!check && expected == snapshot.id(), "Resume revision is not the current accepted head");
                let cell = spatial::directory((*coord).into());
                ensure!(
                    snapshot.value_id(&cell).await?.is_some()
                        && snapshot.value_id(&path((*coord).into())).await?.is_some(),
                    "Resume cell has no accepted neighbor record at this revision"
                );
                Some(cell)
            } else {
                None
            };
            let (mut cells, mut complete, mut rebuilt) = (0usize, 0usize, 0usize);
            loop {
                let page = snapshot.scan_page_prefetched(&root(5), after.as_ref(), 64).await?;
                for (path, _) in page.leaves {
                    let coord = spatial::coordinate(&path)?;
                    cells += 1;
                    if !check {
                        tracing::info!(cell = ?coord, base = %revision, "Inspecting neighbor migration cell");
                    }
                    let (ready, next) = self.migrate_neighbor_cell(&repo, &revision, coord, check)
                        .await.map_err(|error| {
                            tracing::error!(cell = ?coord, base = %revision, %error, "Neighbor migration cell failed");
                            error
                        })?;
                    complete += usize::from(ready);
                    if let Some(next) = next {
                        revision = next;
                        rebuilt += 1;
                        eprintln!("{}", serde_json::json!({"operation":"migrate-neighbors","cells":cells,
                            "rebuilt":rebuilt,"cell":<[i64; 3]>::from(coord),"revision":revision}));
                    }
                }
                after = page.next;
                if after.is_none() {
                    break;
                }
            }
            let head = repo.checkout("main").await?;
            let unchanged = head.id() == &revision;
            let final_basis = migration_basis(&head).await;
            head.close().await?;
            ensure!(unchanged, "World changed during neighbor inventory; rerun the migration");
            ensure!(final_basis? == basis, "Geometry or canonical world data changed during neighbor migration");
            Ok(serde_json::json!({"world":world,"check_only":check,"cells":cells,"complete_cells":complete,
                "rebuilt_cells":rebuilt,"fully_migrated":resume.is_none() && cells == complete,
                "remaining_cells_complete":cells == complete,"resumed_after":resume.map(|(cell, _)| cell),
                "revision":revision,
                "canonical_basis":basis}))
        }.await;
        snapshot.close().await?;
        result
    }

    async fn migrate_neighbor_cell(
        &self,
        repo: &Repository,
        base: &ContentId,
        coord: BlockCoord,
        check: bool,
    ) -> SharedResult<(bool, Option<ContentId>)> {
        let limits = Limits {
            pieces: 100_000,
            bytes: self.limits.bytes,
        };
        let mut ws = Working::new(repo.begin_at("main", base).await?, limits).await?;
        let mut graph = Discovery::default();
        graph.graph(&mut ws, coord).await?;
        let pieces = bulk::working_block(&mut ws.tx, coord, limits.pieces, limits.bytes).await?.context(
            "Migration needs a complete packed cell within working limits; run shared-pack-world first",
        )?;
        let mut missing = Vec::new();
        for piece in pieces {
            if owner(&piece)? == coord && !graph.graphs[&coord].rows.contains_key(&piece.id) {
                missing.push(piece);
            }
        }
        if missing.is_empty() || check {
            ws.tx.close().await?;
            return Ok((missing.is_empty(), None));
        }
        // Protect the inventory against concurrent additions and removals.
        ws.tx.watch(&OctreePath::new(Vec::new())?).await?;
        for piece in missing {
            let brick = ws.brick(&piece, 1).await?;
            let bounds = ergo_world::authoring::neighbor_envelope(
                &brick,
                ws.model.tolerances.position_brick_units,
            );
            graph.peers(&mut ws, &piece, bounds).await?;
            ensure!(
                graph.graphs[&coord].rows.contains_key(&piece.id),
                "Could not complete neighbor rows for cell {:?} ({} edges, {} cells examined, {} working bytes left)",
                <[i64; 3]>::from(coord),
                graph.edges,
                graph.versions.len(),
                ws.remaining(),
            );
        }
        ensure!(
            graph.save(&mut ws).await? == 1,
            "Could not stage a complete neighbor graph for cell {:?}",
            coord
        );
        ws.tx.set_metadata(&Audit {
            actor: "storage-operator".into(),
            actor_name: None,
            base: base.clone(),
            policy_hash: ws.policy_cid,
            model: ws.metadata.model,
            changed_pieces: BTreeSet::new(),
            affected_pieces: BTreeSet::new(),
            watched_regions: ws.regions,
            validation: None,
            loaded_pieces: ws.pieces.len(),
            loaded_cbor_bytes: ws.loaded_bytes,
        })?;
        let accepted = ws
            .tx
            .commit(
                "storage-operator",
                "Backfill verified spatial neighbors",
                CommitOptions::default(),
            )
            .await?;
        let revision = accepted.snapshot.id().clone();
        // Do not race this cell's pin release against the next cell's open.
        accepted.snapshot.close().await?;
        Ok((true, Some(revision)))
    }
}

async fn migration_basis(snapshot: &Snapshot) -> SharedResult<ContentId> {
    let canonical = super::world_pack::canonical_basis(snapshot).await?;
    let packed = OctreePath::new(vec![3, 2])?;
    let pages = snapshot.scan_level(&packed, 2, None, 1).await?;
    let directory = snapshot.scan_level(&root(5), 1, None, 1).await?;
    Ok(ContentId::of(&canonical_cbor(&(
        canonical,
        pages.leaves,
        directory.leaves,
    ))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_cell_encoding_preserves_directed_and_empty_rows() {
        let a = ContentId::of(b"source");
        let b = ContentId::of(b"peer");
        let c = ContentId::of(b"third");
        let mut peers = vec![b.clone(), c.clone()];
        peers.sort_unstable();
        let rows = BTreeMap::from([(a.clone(), peers), (b, vec![a]), (c, Vec::new())]);
        let mut graph = Graph {
            rows: rows.clone(),
            ..Graph::default()
        };
        graph.pack_rows();
        assert!(graph.rows.is_empty());
        assert_eq!(graph.edge_count(), 3);
        let bytes = canonical_cbor(&graph).unwrap();
        let mut stored: Graph = ciborium::from_reader(bytes.as_slice()).unwrap();
        stored.unpack_rows().unwrap();
        assert_eq!(stored.rows, rows);
    }
}
