//! Transactional S3 directory of live construction summaries. The per-assembly
//! rules and member trie remain the authority for authoring and geometry.
use super::*;
use ergo_transactions::{Error, Transaction};
use futures::{StreamExt, TryStreamExt};

const FORMAT: &str = "ergo-assembly-index-2";
const PREVIOUS_FORMAT: &str = "ergo-assembly-index-1";
const DIRECTORY_DEPTH: usize = 87;
const INVENTORY_PAGE: usize = 128;
const PAGE_ITEMS: usize = 128;
const PACK_TARGET_BYTES: usize = 512 * 1024;

type Page = BTreeMap<ContentId, Summary>;

#[derive(Default, Serialize, Deserialize)]
struct StoredPage {
    assembly_summaries: Page,
}

fn marker() -> OctreePath {
    root(3).child(4).unwrap().child(0).unwrap()
}

fn entries() -> OctreePath {
    root(3).child(4).unwrap().child(1).unwrap()
}

fn index_path(assembly_path: &OctreePath) -> OctreePath {
    paged::append(&entries(), &assembly_path.octants()[1..])
}

pub(super) fn cursor(path: OctreePath) -> SharedResult<OctreePath> {
    if path.octants().len() != DIRECTORY_DEPTH || !root(4).is_prefix_of(&path) {
        return Err(ergo_transactions::Error::InvalidCursor.into());
    }
    Ok(index_path(&path))
}

// A small directory fits in one leaf. Larger directories split by the next
// identity octant, so an edit rewrites only the page containing that assembly.
async fn snapshot_page(
    snapshot: &Snapshot,
    address: &OctreePath,
    bytes: usize,
) -> SharedResult<(OctreePath, Page)> {
    let bytes = bytes.max(PACK_TARGET_BYTES);
    let mut path = entries();
    for &octant in &address.octants()[path.octants().len()..] {
        match snapshot.get_limited::<StoredPage>(&path, bytes).await {
            Ok(page) => return Ok((path, page.unwrap_or_default().assembly_summaries)),
            Err(Error::NotLeaf(_)) => path = path.child(octant)?,
            Err(error) => return Err(error.into()),
        }
    }
    let page: Option<StoredPage> = snapshot.get_limited(&path, bytes).await?;
    Ok((path, page.unwrap_or_default().assembly_summaries))
}

async fn working_page(
    tx: &mut Transaction,
    id: &ContentId,
    bytes: usize,
) -> SharedResult<(OctreePath, Page)> {
    let address = index_path(&entity_path(4, id));
    let (path, page) = tx
        .get_packed::<StoredPage>(&entries(), &address, bytes.max(PACK_TARGET_BYTES))
        .await?;
    Ok((path, page.unwrap_or_default().assembly_summaries))
}

async fn save_page(tx: &mut Transaction, path: OctreePath, page: Page) -> SharedResult<()> {
    if page.is_empty() {
        tx.remove(&path).await?;
        return Ok(());
    }
    let mut pending = vec![(path, page)];
    while let Some((path, page)) = pending.pop() {
        let stored = StoredPage {
            assembly_summaries: page,
        };
        let count = stored.assembly_summaries.len();
        if count == 1
            || (count <= PAGE_ITEMS && canonical_cbor(&stored)?.len() <= PACK_TARGET_BYTES)
        {
            tx.put(&path, &stored).await?;
            continue;
        }
        let mut children = BTreeMap::<OctreePath, Page>::new();
        for (id, summary) in stored.assembly_summaries {
            let address = index_path(&entity_path(4, &id));
            let octant = *address
                .octants()
                .get(path.octants().len())
                .context("Cannot split construction page past the full assembly ID")?;
            children
                .entry(path.child(octant)?)
                .or_default()
                .insert(id, summary);
        }
        tx.remove(&path).await?;
        pending.extend(children);
    }
    Ok(())
}

#[derive(Deserialize, Serialize, PartialEq)]
pub(super) struct Summary {
    id: ContentId,
    name: String,
    piece_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    creation: Option<Creation>,
    meshes: BTreeMap<String, ContentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_model: Option<ContentId>,
}

impl Summary {
    pub(super) fn label(&self) -> serde_json::Value {
        let creation = self.creation.as_ref();
        serde_json::json!({
            "id": self.id, "name": self.name, "piece_count": self.piece_count,
            "created_by": creation.map(|c| &c.created_by),
            "created_by_name": creation.and_then(|c| c.created_by_name.as_deref()),
            "created_at": creation.and_then(|c| c.created_at)
        })
    }

    pub(super) fn json(self) -> serde_json::Value {
        let mut item = self.label();
        item["meshes"] = serde_json::json!(self.meshes);
        item["paged"] = serde_json::json!(true);
        if let Some(creation) = self.creation {
            item["creation"] = serde_json::json!(creation);
        }
        if let Some(model) = self.source_model {
            item["source_model"] = serde_json::json!(model);
        }
        item
    }
}

fn require_format(format: Option<String>) -> SharedResult<()> {
    if format.as_deref() != Some(FORMAT) {
        return Err(SharedError::status(
            StatusCode::SERVICE_UNAVAILABLE,
            "Construction index is unavailable; run shared-index-assemblies before serving this world",
        ));
    }
    Ok(())
}

pub(super) async fn initialize(tx: &mut Transaction) -> SharedResult<()> {
    tx.put(&marker(), &FORMAT).await?;
    cell_index::initialize(tx).await?;
    Ok(())
}

pub(super) async fn require_ready(snapshot: &Snapshot) -> SharedResult<()> {
    require_format(snapshot.get_limited(&marker(), 128).await?)
}

/// Resolve a list of labels in order while opening each packed page only once.
pub(super) async fn labels(
    snapshot: &Snapshot,
    ids: impl IntoIterator<Item = ContentId>,
    bytes: usize,
) -> SharedResult<Vec<serde_json::Value>> {
    let mut pages = BTreeMap::<OctreePath, Page>::new();
    let mut result = Vec::new();
    for id in ids {
        let address = index_path(&entity_path(4, &id));
        let page_path = if let Some(path) = pages
            .range(..=&address)
            .next_back()
            .map(|(path, _)| path)
            .filter(|path| path.is_prefix_of(&address))
            .cloned()
        {
            path
        } else {
            let (path, page) = snapshot_page(snapshot, &address, bytes).await?;
            pages.insert(path.clone(), page);
            path
        };
        let summary = pages[&page_path]
            .get(&id)
            .context("Missing construction index row")?;
        ensure!(
            summary.id == id && summary.piece_count > 0,
            "Invalid construction index row"
        );
        result.push(summary.label());
    }
    Ok(result)
}

/// Update the directory in the authoring transaction. Pose/group-only changes
/// leave its Merkle subtree alone and do not conflict on a summary row.
pub(super) async fn update(
    service: &SharedWorlds,
    tx: &mut Transaction,
    previous: Option<&Rules>,
    rules: &Rules,
) -> SharedResult<()> {
    if previous.is_some_and(|old| {
        old.name == rules.name
            && old.pieces.len() == rules.pieces.len()
            && old.creation == rules.creation
            && old.meshes == rules.meshes
            && old.source_model == rules.source_model
    }) {
        return Ok(());
    }
    require_format(tx.get_limited(&marker(), 128).await?)?;
    let (path, mut page) = working_page(tx, &rules.id, service.limits.bytes).await?;
    if rules.pieces.is_empty() {
        if page.remove(&rules.id).is_none() {
            return Ok(());
        }
    } else {
        let creation = match &rules.creation {
            Some(creation) => Some(creation.clone()),
            None => match page.get(&rules.id) {
                Some(summary) => summary.creation.clone(),
                None => {
                    service
                        .legacy_creation(tx.blob_limited(&rules.id, 64 * 1024).await?, None)
                        .await?
                }
            },
        };
        page.insert(
            rules.id.clone(),
            Summary {
                id: rules.id.clone(),
                name: rules.name.clone(),
                piece_count: rules.pieces.len(),
                creation,
                meshes: rules.meshes.clone(),
                source_model: rules.source_model.clone(),
            },
        );
    }
    save_page(tx, path, page).await
}

/// The lower-level piece-delete API need not reconstruct the assembly's rules
/// to keep an exact count or unlist the last member.
pub(super) async fn remove_members(
    tx: &mut Transaction,
    assembly: &ContentId,
    removed: usize,
    bytes: usize,
) -> SharedResult<()> {
    require_format(tx.get_limited(&marker(), 128).await?)?;
    let (path, mut page) = working_page(tx, assembly, bytes).await?;
    let summary = page
        .get_mut(assembly)
        .context("Missing construction index row")?;
    summary.piece_count = summary
        .piece_count
        .checked_sub(removed)
        .context("Construction index count is inconsistent")?;
    if summary.piece_count == 0 {
        page.remove(assembly);
    }
    save_page(tx, path, page).await
}

pub(super) async fn list(
    snapshot: &Snapshot,
    after: Option<&OctreePath>,
    limit: usize,
    bytes: usize,
) -> SharedResult<(Vec<Summary>, Option<String>)> {
    let bytes = bytes.max(PACK_TARGET_BYTES);
    let mut items = Vec::with_capacity(limit + 1);
    let mut after_page = None;
    if let Some(address) = after {
        let (path, page) = snapshot_page(snapshot, address, bytes).await?;
        collect_page(&path, page, Some(address), &mut items, limit + 1)?;
        after_page = Some(path);
    }
    while items.len() <= limit {
        let scanned = snapshot
            .scan_page_prefetched(&entries(), after_page.as_ref(), 8)
            .await?;
        for (path, cid) in scanned.leaves {
            let page: StoredPage = snapshot.blob_limited(&cid, bytes).await?;
            collect_page(&path, page.assembly_summaries, None, &mut items, limit + 1)?;
            if items.len() > limit {
                break;
            }
        }
        after_page = scanned.next;
        if after_page.is_none() {
            break;
        }
    }
    let next = if items.len() > limit {
        items.pop();
        items
            .last()
            .map(|item| entity_path(4, &item.id).to_string())
    } else {
        None
    };
    Ok((items, next))
}

fn collect_page(
    path: &OctreePath,
    page: Page,
    after: Option<&OctreePath>,
    items: &mut Vec<Summary>,
    cap: usize,
) -> SharedResult<()> {
    for (id, item) in page {
        let address = index_path(&entity_path(4, &id));
        ensure!(
            item.id == id && item.piece_count > 0 && path.is_prefix_of(&address),
            "Invalid construction index row"
        );
        if after.is_none_or(|after| address > *after) {
            items.push(item);
        }
        if items.len() == cap {
            break;
        }
    }
    Ok(())
}

/// Count index records without opening their piece/geometry payloads.
async fn count_rows(snapshot: &Snapshot, path: &OctreePath) -> SharedResult<usize> {
    let mut after = None;
    let mut count = 0;
    loop {
        let page = snapshot
            .scan_page_prefetched(path, after.as_ref(), 1024)
            .await?;
        count += page.leaves.len();
        after = page.next;
        if after.is_none() {
            return Ok(count);
        }
    }
}

impl SharedWorlds {
    async fn inventory_summary(
        &self,
        snapshot: &Snapshot,
        path: &OctreePath,
        format: Option<&str>,
    ) -> SharedResult<Option<(Summary, Option<Summary>)>> {
        let header: paged::RulesHeader = snapshot
            .get_limited(&path.child(0)?, self.limits.bytes)
            .await?
            .context("Missing canonical assembly header")?;
        ensure!(
            entity_path(4, &header.id) == *path,
            "Invalid canonical assembly id"
        );
        // Historical lower-level deletes did not update the header count.
        let piece_count = count_rows(snapshot, &path.child(1)?).await?;
        if piece_count == 0 {
            return Ok(None);
        }
        let indexed = match format {
            Some(FORMAT) => snapshot_page(snapshot, &index_path(path), self.limits.bytes)
                .await?
                .1
                .remove(&header.id),
            // Used only by the eager migration to retain legacy display names.
            Some(PREVIOUS_FORMAT) => {
                snapshot
                    .get_limited(&index_path(path), self.limits.bytes)
                    .await?
            }
            _ => None,
        };
        let creation = match header.creation {
            Some(creation) => Some(creation),
            None => {
                self.legacy_creation(
                    snapshot.blob_limited(&header.id, 64 * 1024).await?,
                    indexed.as_ref(),
                )
                .await?
            }
        };
        Ok(Some((
            Summary {
                id: header.id,
                name: header.name,
                piece_count,
                creation,
                meshes: header.meshes,
                source_model: header.source_model,
            },
            indexed,
        )))
    }

    async fn legacy_creation(
        &self,
        birth: Vec<serde_json::Value>,
        indexed: Option<&Summary>,
    ) -> SharedResult<Option<Creation>> {
        match birth.first().and_then(|v| v.as_str()) {
            Some("assembly-birth-v1") => {
                let actor = birth
                    .get(2)
                    .and_then(|v| v.as_str())
                    .context("Invalid assembly birth")?;
                let name = match indexed.and_then(|row| row.creation.as_ref()) {
                    Some(creation) if creation.created_by == actor => {
                        creation.created_by_name.clone()
                    }
                    _ => self.actor_name(actor).await?,
                };
                Ok(Some(Creation {
                    created_by: actor.into(),
                    created_by_name: name,
                    created_at: None,
                }))
            }
            Some("assembly-birth-v2") => Ok(Some(
                serde_json::from_value(birth.get(4).context("Invalid assembly birth")?.clone())
                    .context("Invalid creation metadata")?,
            )),
            _ => Ok(None),
        }
    }

    /// Check or atomically backfill the construction index for one accepted
    /// head. Inventory uses canonical member keys and piece metadata, without meshes.
    pub async fn index_assemblies(&self, id: &str, apply: bool) -> Result<serde_json::Value> {
        let repo = self.repo(id)?;
        let snapshot = repo.checkout("main").await?;
        let result = async {
            let metadata: Metadata = snapshot
                .get_limited(&root(2), self.limits.bytes)
                .await?
                .context("Missing world metadata")?;
            metadata.require_current_cells()?;
            let basis = world_pack::canonical_basis(&snapshot).await?;
            let format: Option<String> = snapshot.get_limited(&marker(), 128).await?;
            let mut tx = if apply {
                let mut tx = repo.begin_at("main", snapshot.id()).await?;
                // Refuse concurrent writes even if they hit another assembly.
                tx.watch(&OctreePath::new(Vec::new())?).await?;
                tx.remove(&entries()).await?;
                Some(tx)
            } else {
                None
            };
            let indexed_rows = if format.as_deref() == Some(FORMAT) {
                let mut count = 0;
                let mut after = None;
                loop {
                    let page = snapshot
                        .scan_page_prefetched(&entries(), after.as_ref(), INVENTORY_PAGE)
                        .await?;
                    for (_, cid) in page.leaves {
                        let stored: StoredPage = snapshot
                            .blob_limited(&cid, self.limits.bytes.max(PACK_TARGET_BYTES))
                            .await?;
                        count += stored.assembly_summaries.len();
                    }
                    after = page.next;
                    if after.is_none() {
                        break count;
                    }
                }
            } else {
                count_rows(&snapshot, &entries()).await?
            };
            let (mut live, mut present, mut matched) = (0, 0, 0);
            let mut after = None;
            loop {
                let page = snapshot
                    .scan_level_prefetched(
                        &root(4),
                        DIRECTORY_DEPTH,
                        after.as_ref(),
                        INVENTORY_PAGE,
                    )
                    .await?;
                let summaries = futures::stream::iter(page.leaves)
                    .map(|(path, _)| {
                        let snapshot = &snapshot;
                        let format = format.as_deref();
                        async move { self.inventory_summary(snapshot, &path, format).await }
                    })
                    .buffered(8);
                futures::pin_mut!(summaries);
                while let Some(row) = summaries.try_next().await? {
                    let Some((summary, indexed)) = row else {
                        continue;
                    };
                    live += 1;
                    present += usize::from(indexed.is_some());
                    matched += usize::from(indexed.as_ref() == Some(&summary));
                    if let Some(tx) = &mut tx {
                        let (path, mut page) =
                            working_page(tx, &summary.id, self.limits.bytes).await?;
                        page.insert(summary.id.clone(), summary);
                        save_page(tx, path, page).await?;
                    }
                }
                after = page.next;
                if after.is_none() {
                    break;
                }
            }
            let spatial =
                cell_index::inventory(&snapshot, tx.as_mut(), repo.spill_limits()).await?;
            let current = format.as_deref() == Some(FORMAT)
                && matched == live
                && indexed_rows == live
                && spatial.complete;
            let revision = match tx {
                Some(mut tx) if !current => {
                    initialize(&mut tx).await?;
                    tx.set_metadata(&Audit {
                        actor: "storage-operator".into(),
                        actor_name: None,
                        base: snapshot.id().clone(),
                        policy_hash: snapshot
                            .value_id(&root(0))
                            .await?
                            .context("Missing world policy")?,
                        model: metadata.model,
                        changed_pieces: BTreeSet::new(),
                        affected_pieces: BTreeSet::new(),
                        watched_regions: BTreeSet::new(),
                        validation: None,
                        loaded_pieces: 0,
                        loaded_cbor_bytes: 0,
                    })?;
                    let accepted = tx
                        .commit(
                            "storage-operator",
                            "Backfill construction index",
                            Default::default(),
                        )
                        .await?;
                    let revision = accepted.snapshot.id().clone();
                    let canonical_after = world_pack::canonical_basis(&accepted.snapshot).await;
                    accepted.snapshot.close().await?;
                    anyhow::ensure!(canonical_after? == basis, "Canonical world data changed");
                    revision
                }
                other => {
                    if let Some(tx) = other {
                        tx.close().await?;
                    }
                    snapshot.id().clone()
                }
            };
            Ok(serde_json::json!({
                "world": id, "base_revision": snapshot.id(), "revision": revision,
                "live": live, "missing_before": live - present, "stale_before": present - matched,
                "extra_before": indexed_rows - present, "fully_indexed": apply || current,
                "spatial_before": spatial,
                "canonical_basis": basis
            }))
        }
        .await;
        snapshot.close().await?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn packed_catalogue_pages_keep_identity_order_and_independent_write_scopes() {
        let repo = Repository::new(
            std::sync::Arc::new(object_store::memory::InMemory::new()),
            "packed-catalogue",
        )
        .unwrap();
        repo.create("main").await.unwrap();
        let mut tx = repo.begin("main").await.unwrap();
        let summaries: Page = (0..PAGE_ITEMS + 7)
            .map(|i| {
                let id = ContentId::of(&i.to_be_bytes());
                (
                    id.clone(),
                    Summary {
                        id,
                        name: format!("Construction {i}"),
                        piece_count: 1,
                        creation: None,
                        meshes: BTreeMap::new(),
                        source_model: None,
                    },
                )
            })
            .collect();
        let expected: Vec<_> = summaries.keys().cloned().collect();
        save_page(&mut tx, entries(), summaries).await.unwrap();
        let accepted = tx
            .commit("test", "Pack catalogue", Default::default())
            .await
            .unwrap();
        let snapshot = &accepted.snapshot;
        let page_count = snapshot
            .scan_page(&entries(), None, 256)
            .await
            .unwrap()
            .leaves
            .len();
        assert!(page_count > 1 && page_count < expected.len());
        let mut after = None;
        let mut listed = Vec::new();
        loop {
            let (items, next) = list(snapshot, after.as_ref(), 17, PACK_TARGET_BYTES)
                .await
                .unwrap();
            listed.extend(items.into_iter().map(|item| item.id));
            let Some(next) = next else { break };
            after = Some(cursor(next.parse().unwrap()).unwrap());
        }
        assert_eq!(listed, expected);
        let first = expected.first().unwrap();
        let last = expected.last().unwrap();
        let mut left = repo.begin_at("main", snapshot.id()).await.unwrap();
        let mut right = repo.begin_at("main", snapshot.id()).await.unwrap();
        let (left_path, mut left_page) = working_page(&mut left, first, PACK_TARGET_BYTES)
            .await
            .unwrap();
        let (right_path, mut right_page) = working_page(&mut right, last, PACK_TARGET_BYTES)
            .await
            .unwrap();
        assert_ne!(left_path, right_path);
        left_page.get_mut(first).unwrap().name = "Left".into();
        right_page.get_mut(last).unwrap().name = "Right".into();
        save_page(&mut left, left_path, left_page).await.unwrap();
        save_page(&mut right, right_path, right_page).await.unwrap();
        left.commit("test", "Left edit", Default::default())
            .await
            .unwrap();
        let accepted = right
            .commit("test", "Right edit", Default::default())
            .await
            .unwrap();
        assert!(accepted.rebases > 0);
        for (id, name) in [(first, "Left"), (last, "Right")] {
            let found = labels(&accepted.snapshot, [id.clone()], PACK_TARGET_BYTES)
                .await
                .unwrap();
            assert_eq!(found[0]["name"], name);
        }
    }
}
