use async_trait::async_trait;
use ergo_transactions::{CommitOptions, Error, Repository};
use futures::stream::BoxStream;
use object_store::{
    GetOptions, GetResult, GetResultPayload, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMode, PutMultipartOptions, PutOptions, PutPayload, PutResult, memory::InMemory, path::Path,
};
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
};

/// Inject failures at protocol boundaries, rather than duplicating the tree algorithm.
#[derive(Debug, Default)]
struct FaultStore {
    inner: InMemory,
    // 1 = persistently fail immutable upload, 2 = lose successful CAS response,
    // 3 = SDK returns 412 after a hidden successful CAS, 4 = fail CAS before write.
    fault: AtomicU8,
    head_started: tokio::sync::Notify,
    head_updates: AtomicUsize,
    object_reads: AtomicUsize,
    interrupted_bodies: AtomicUsize,
    delayed_reads: AtomicBool,
    active_reads: AtomicUsize,
    peak_reads: AtomicUsize,
    isolated_reads: AtomicUsize,
    read_objects: std::sync::Mutex<Vec<String>>,
}
impl fmt::Display for FaultStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("fault-injecting memory store")
    }
}
fn failure() -> object_store::Error {
    object_store::Error::Generic {
        store: "fault-test",
        source: std::io::Error::other("injected I/O failure").into(),
    }
}

#[async_trait]
impl ObjectStore for FaultStore {
    async fn put_opts(
        &self,
        path: &Path,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        if path.as_ref().contains("/objects/") {
            if self.fault.load(Ordering::SeqCst) == 1 {
                return Err(failure());
            }
            if self
                .fault
                .compare_exchange(8, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                self.inner.put_opts(path, payload, opts).await?;
                return Err(failure());
            }
            if self
                .fault
                .compare_exchange(9, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Err(failure());
            }
            if self
                .fault
                .compare_exchange(10, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                self.inner
                    .put_opts(
                        path,
                        bytes::Bytes::from_static(b"corrupt upload").into(),
                        opts,
                    )
                    .await?;
                return Err(failure());
            }
        }
        if matches!(opts.mode, PutMode::Update(_)) && path.as_ref().contains("/refs/") {
            self.head_updates.fetch_add(1, Ordering::SeqCst);
            let fault = self.fault.swap(0, Ordering::SeqCst);
            if fault == 7 {
                return Err(object_store::Error::AlreadyExists {
                    path: path.to_string(),
                    source: std::io::Error::other("conditional conflict with unchanged head")
                        .into(),
                });
            }
            if fault == 4 {
                return Err(failure());
            }
            let result = self.inner.put_opts(path, payload, opts).await?;
            match fault {
                5 => {
                    self.head_started.notify_one();
                    std::future::pending::<()>().await;
                    unreachable!()
                }
                2 => return Err(failure()),
                3 => {
                    return Err(object_store::Error::Precondition {
                        path: path.to_string(),
                        source: std::io::Error::other("lost success then retried CAS").into(),
                    });
                }
                _ => return Ok(result),
            }
        }
        self.inner.put_opts(path, payload, opts).await
    }
    async fn put_multipart_opts(
        &self,
        p: &Path,
        o: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(p, o).await
    }
    async fn get_opts(&self, p: &Path, o: GetOptions) -> object_store::Result<GetResult> {
        if p.as_ref().contains("/objects/") {
            self.object_reads.fetch_add(1, Ordering::SeqCst);
            self.read_objects.lock().unwrap().push(p.to_string());
            if self.delayed_reads.load(Ordering::SeqCst) {
                let active = self.active_reads.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak_reads.fetch_max(active, Ordering::SeqCst);
                if active == 1 {
                    self.isolated_reads.fetch_add(1, Ordering::SeqCst);
                }
                tokio::task::yield_now().await;
                let result = self.inner.get_opts(p, o).await;
                self.active_reads.fetch_sub(1, Ordering::SeqCst);
                return result;
            }
            if self
                .interrupted_bodies
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                let mut result = self.inner.get_opts(p, o).await?;
                result.payload = GetResultPayload::Stream(Box::pin(futures::stream::iter([
                    Ok(bytes::Bytes::from_static(b"partial bytes")),
                    Err(failure()),
                ])));
                return Ok(result);
            }
        }
        self.inner.get_opts(p, o).await
    }
    async fn delete(&self, p: &Path) -> object_store::Result<()> {
        if self
            .fault
            .compare_exchange(6, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return Err(failure());
        }
        self.inner.delete(p).await
    }
    fn list(&self, p: Option<&Path>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(p)
    }
    async fn list_with_delimiter(&self, p: Option<&Path>) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(p).await
    }
    async fn copy(&self, a: &Path, b: &Path) -> object_store::Result<()> {
        self.inner.copy(a, b).await
    }
    async fn copy_if_not_exists(&self, a: &Path, b: &Path) -> object_store::Result<()> {
        self.inner.copy_if_not_exists(a, b).await
    }
}

#[tokio::test]
async fn immutable_body_failure_retries_once_and_caches_only_verified_bytes() {
    let store = Arc::new(FaultStore::default());
    let writer = Repository::new(store.clone(), "body-retry").unwrap();
    writer.create("main").await.unwrap();
    let mut tx = writer.begin("main").await.unwrap();
    let value = vec![7u8; 64];
    let id = tx.put(&"1/2".parse().unwrap(), &value).await.unwrap();
    tx.commit("test", "immutable body fixture", Default::default())
        .await
        .unwrap();

    let reader = Repository::new(store.clone(), "body-retry")
        .unwrap()
        .with_cache_capacity(1024 * 1024);
    let snapshot = reader.checkout("main").await.unwrap();
    let reads = store.object_reads.load(Ordering::SeqCst);
    store.interrupted_bodies.store(2, Ordering::SeqCst);
    assert!(matches!(
        snapshot.blob_limited::<Vec<u8>>(&id, 4096).await,
        Err(Error::Store(object_store::Error::Generic { .. }))
    ));
    assert_eq!(store.object_reads.load(Ordering::SeqCst), reads + 2);

    store.interrupted_bodies.store(1, Ordering::SeqCst);
    assert_eq!(
        snapshot.blob_limited::<Vec<u8>>(&id, 4096).await.unwrap(),
        value
    );
    assert_eq!(store.object_reads.load(Ordering::SeqCst), reads + 4);
    assert_eq!(
        snapshot.blob_limited::<Vec<u8>>(&id, 4096).await.unwrap(),
        value
    );
    assert_eq!(store.object_reads.load(Ordering::SeqCst), reads + 4);
    snapshot.close().await.unwrap();
}

#[tokio::test]
async fn prefetched_snapshot_pages_are_ordered_parallel_and_never_follow_value_links() {
    let store = Arc::new(FaultStore::default());
    let writer = Repository::new(store.clone(), "prefetch").unwrap();
    writer.create("main").await.unwrap();
    let mut transaction = writer.begin("main").await.unwrap();
    let region = ergo_transactions::OctreePath::new(vec![3]).unwrap();
    let mut values = Vec::new();
    for index in 0..64u32 {
        let path = region
            .child((index / 8) as u8)
            .unwrap()
            .child((index % 8) as u8)
            .unwrap();
        values.push(transaction.put(&path, &index).await.unwrap());
    }
    transaction
        .commit("test", "prefetch fixture", Default::default())
        .await
        .unwrap();
    let reader = Repository::new(store.clone(), "prefetch")
        .unwrap()
        .with_cache_capacity(1024 * 1024);
    let snapshot = reader.checkout("main").await.unwrap();
    store.read_objects.lock().unwrap().clear();
    store.delayed_reads.store(true, Ordering::SeqCst);
    store.peak_reads.store(0, Ordering::SeqCst);
    let fast = snapshot
        .scan_page_prefetched(&region, None, 17)
        .await
        .unwrap();
    assert!(store.peak_reads.load(Ordering::SeqCst) > 1);
    let ordinary = snapshot.scan_page(&region, None, 17).await.unwrap();
    assert_eq!(fast.leaves, ordinary.leaves);
    assert_eq!(fast.next, ordinary.next);
    let reads = store.read_objects.lock().unwrap();
    for value in values {
        assert!(
            !reads.contains(&format!("prefetch/objects/{value}.cbor")),
            "Node lookahead must never read application payloads"
        );
    }
}

#[tokio::test]
async fn decoded_lookahead_still_follows_cached_parents_to_uncached_descendants() {
    use ergo_transactions::OctreePath;
    let store = Arc::new(FaultStore::default());
    let writer = Repository::new(store.clone(), "deep-prefetch").unwrap();
    writer.create("main").await.unwrap();
    let mut tx = writer.begin("main").await.unwrap();
    let region = OctreePath::new(vec![3]).unwrap();
    for index in 0..4096u32 {
        let mut path = region.octants().to_vec();
        path.extend((0..4).rev().map(|shift| ((index >> (shift * 3)) & 7) as u8));
        path.extend([0; 10]);
        tx.put(&OctreePath::new(path).unwrap(), &index)
            .await
            .unwrap();
    }
    tx.commit("test", "packed leaf fixture", Default::default())
        .await
        .unwrap();
    let reader = Repository::new(store.clone(), "deep-prefetch")
        .unwrap()
        .with_cache_capacity(16 * 1024 * 1024);
    let snapshot = reader.checkout("main").await.unwrap();
    store.object_reads.store(0, Ordering::SeqCst);
    store.isolated_reads.store(0, Ordering::SeqCst);
    store.delayed_reads.store(true, Ordering::SeqCst);
    let page = snapshot
        .scan_page_prefetched(&region, None, 10000)
        .await
        .unwrap();
    assert_eq!(page.leaves.len(), 4096);
    assert!(page.next.is_none());
    let reads = store.object_reads.load(Ordering::SeqCst);
    assert!(
        store.isolated_reads.load(Ordering::SeqCst) < reads / 4,
        "Previously decoded parents must not turn their uncached packed leaves into serial GETs"
    );
}

#[tokio::test]
async fn transaction_lookahead_reads_pending_nodes_and_keeps_phantom_protection() {
    use ergo_transactions::OctreePath;
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "pending-prefetch")
        .unwrap()
        .with_cache_capacity(16 * 1024 * 1024);
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    let region = OctreePath::new(vec![3]).unwrap();
    store.object_reads.store(0, Ordering::SeqCst);
    for index in 0..512u32 {
        let path = OctreePath::new(vec![
            3,
            0,
            ((index >> 6) & 7) as u8,
            ((index >> 3) & 7) as u8,
            (index & 7) as u8,
        ])
        .unwrap();
        tx.put(&path, &index).await.unwrap();
    }
    let page = tx.scan_page_prefetched(&region, None, 1000).await.unwrap();
    assert_eq!(page.leaves.len(), 512);
    for (index, (_, cid)) in page.leaves.iter().enumerate() {
        assert_eq!(tx.blob_limited::<u32>(cid, 64).await.unwrap(), index as u32);
    }
    assert_eq!(
        store.object_reads.load(Ordering::SeqCst),
        0,
        "Pending tree nodes and values must not be fetched from object storage"
    );
    let mut other = repo.begin("main").await.unwrap();
    other.put(&"3/7".parse().unwrap(), &900u32).await.unwrap();
    other
        .commit("other", "phantom", Default::default())
        .await
        .unwrap();
    assert!(
        matches!(tx.commit("first","must conflict",Default::default()).await,Err(Error::Conflict{paths}) if paths.contains(&region))
    );
}

#[tokio::test]
async fn parallel_verified_reads_share_one_download_and_failures_remain_retryable() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "coalesced")
        .unwrap()
        .with_cache_capacity(64 * 1024);
    let value = vec![27u32; 100];
    let id = repo.put_blob(&value).await.unwrap();
    let repo = Repository::new(store.clone(), "coalesced")
        .unwrap()
        .with_cache_capacity(64 * 1024);
    store.object_reads.store(0, Ordering::SeqCst);
    store.delayed_reads.store(true, Ordering::SeqCst);
    let results = futures::future::join_all((0..16).map(|_| repo.blob::<Vec<u32>>(&id))).await;
    for result in results {
        assert_eq!(result.unwrap(), value);
    }
    assert_eq!(
        store.object_reads.load(Ordering::SeqCst),
        1,
        "Concurrent verified reads must not duplicate storage GETs"
    );
    let next = vec![71u32; 10];
    let missing =
        ergo_transactions::ContentId::of(&ergo_transactions::canonical_cbor(&next).unwrap());
    assert!(repo.blob::<Vec<u32>>(&missing).await.is_err());
    // External arrival must retry the failed download, not be masked by the
    // acknowledged-upload LRU population on this Repository instance.
    store
        .inner
        .put(
            &Path::from(format!("coalesced/objects/{missing}.cbor")),
            ergo_transactions::canonical_cbor(&next).unwrap().into(),
        )
        .await
        .unwrap();
    assert_eq!(repo.blob::<Vec<u32>>(&missing).await.unwrap(), next);
    assert_eq!(store.object_reads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn unfenced_conditional_failure_stops_before_blind_retry() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "unfenced").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    store.fault.store(7, Ordering::SeqCst);
    assert!(matches!(
        tx.commit("a", "uncertain", CommitOptions::default()).await,
        Err(Error::PublicationUnknown { .. })
    ));
    assert_eq!(store.head_updates.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn grouped_lost_acknowledgements_report_each_members_own_candidate() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "group-fault").unwrap();
    repo.create("main").await.unwrap();
    let mut submissions = Vec::new();
    for q in [1u8, 2] {
        let mut tx = repo.begin("main").await.unwrap();
        tx.put(
            &ergo_transactions::OctreePath::new(vec![q]).unwrap(),
            &u32::from(q),
        )
        .await
        .unwrap();
        submissions.push(ergo_transactions::Submission {
            transaction: tx,
            actor: "a".into(),
            message: "group".into(),
        });
    }
    store.fault.store(2, Ordering::SeqCst);
    let results = repo
        .commit_batch(submissions, CommitOptions::default())
        .await
        .unwrap();
    assert_eq!(store.head_updates.load(Ordering::SeqCst), 1);
    let mut ids = Vec::new();
    for result in results {
        let Error::PublicationUnknown { candidate, .. } = result.unwrap_err() else {
            panic!("expected unknown")
        };
        assert!(repo.was_committed("main", &candidate).await.unwrap());
        ids.push(candidate);
    }
    assert_ne!(ids[0], ids[1]);
}

#[tokio::test]
async fn uncertain_sweep_error_keeps_the_maintenance_barrier() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "sweep")
        .unwrap()
        .with_coordinated_gc();
    repo.create("main").await.unwrap().close().await.unwrap();
    repo.put_blob(&"orphan").await.unwrap();
    for _ in 0..256 {
        if repo.active_pins().await.unwrap().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let mut maintenance = repo.maintenance().await.unwrap();
    let token = maintenance.token().to_owned();
    store.fault.store(6, Ordering::SeqCst);
    assert!(maintenance.collect(|_| Ok(Vec::new())).await.is_err());
    assert!(matches!(
        maintenance.finish().await,
        Err(Error::MaintenancePoisoned { .. })
    ));
    assert!(matches!(
        repo.begin("main").await,
        Err(Error::MaintenanceBusy)
    ));
    // The controlled failing delete returned before issuing a remote request.
    repo.recover_maintenance(&token).await.unwrap();
}

#[tokio::test]
async fn cancelled_publication_keeps_its_durable_pin_until_operator_recovery() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "cancel")
        .unwrap()
        .with_coordinated_gc();
    repo.create("main").await.unwrap().close().await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    let pin = tx.pin_id().unwrap().to_owned();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    store.fault.store(5, Ordering::SeqCst);
    let job = tokio::spawn(tx.commit("a", "cancelled", CommitOptions::default()));
    store.head_started.notified().await;
    job.abort();
    let _ = job.await;
    assert!(repo.active_pins().await.unwrap().contains(&pin));
    assert!(matches!(
        repo.maintenance().await,
        Err(Error::ActivePins { .. })
    ));
    // The controlled fault has already completed its write; no request is pending now.
    repo.recover_abandoned_pin(&pin).await.unwrap();
    let maintenance = repo.maintenance().await.unwrap();
    maintenance.finish().await.unwrap();
}

#[tokio::test]
async fn failed_staging_never_advances_the_head() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "faults").unwrap();
    let initial = repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    tx.put(&"2".parse().unwrap(), &2u32).await.unwrap();
    store.fault.store(1, Ordering::SeqCst);
    assert!(matches!(
        tx.commit("a", "partial upload", CommitOptions::default())
            .await,
        Err(Error::Store(_))
    ));
    let current = repo.checkout("main").await.unwrap();
    assert_eq!(current.id(), initial.id());
    assert!(
        current
            .scan(&"/".parse().unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_immutable_lost_ack_is_read_verified_without_repeating_publication() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "immutable-ack").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    let path = "1".parse().unwrap();
    tx.put(&path, &42u32).await.unwrap();
    store.fault.store(8, Ordering::SeqCst);
    let accepted = tx
        .commit("a", "lost immutable acknowledgement", Default::default())
        .await
        .unwrap();
    assert_eq!(accepted.snapshot.get::<u32>(&path).await.unwrap(), Some(42));
    assert_eq!(store.head_updates.load(Ordering::SeqCst), 1);
    assert!(store.object_reads.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn an_absent_immutable_upload_can_retry_its_identical_create_before_one_cas() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "immutable-retry").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    let path = "2".parse().unwrap();
    tx.put(&path, &99u32).await.unwrap();
    store.fault.store(9, Ordering::SeqCst);
    let accepted = tx
        .commit("a", "verified absent immutable retry", Default::default())
        .await
        .unwrap();
    assert_eq!(accepted.snapshot.get::<u32>(&path).await.unwrap(), Some(99));
    assert_eq!(store.head_updates.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn immutable_error_proofs_never_use_cached_or_corrupt_bytes() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "immutable-proof").unwrap();
    let id = repo.put_blob(&"cached orphan").await.unwrap();
    store
        .inner
        .delete(&Path::from(format!("immutable-proof/objects/{id}.cbor")))
        .await
        .unwrap();
    store.fault.store(1, Ordering::SeqCst);
    assert!(matches!(
        repo.put_blob(&"cached orphan").await,
        Err(Error::Store(_))
    ));
    store.fault.store(10, Ordering::SeqCst);
    assert!(matches!(
        repo.put_blob(&"bad acknowledgement").await,
        Err(Error::Corrupt(_))
    ));
    assert_eq!(store.head_updates.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn lost_acknowledgement_is_resolved_using_history_after_a_later_commit() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "faults").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    store.fault.store(2, Ordering::SeqCst);
    let Error::PublicationUnknown { candidate, .. } = tx
        .commit("a", "lost ack", CommitOptions::default())
        .await
        .unwrap_err()
    else {
        panic!("expected ambiguous outcome");
    };
    let mut later = repo.begin("main").await.unwrap();
    later.put(&"2".parse().unwrap(), &2u32).await.unwrap();
    later
        .commit("b", "later", CommitOptions::default())
        .await
        .unwrap();
    assert!(repo.was_committed("main", &candidate).await.unwrap());
    assert_eq!(repo.checkout("main").await.unwrap().commit().sequence, 2);
}

#[tokio::test]
async fn a_staged_commit_is_not_proof_of_publication() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "faults").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    store.fault.store(4, Ordering::SeqCst);
    let Error::PublicationUnknown { candidate, .. } = tx
        .commit("a", "failed CAS", CommitOptions::default())
        .await
        .unwrap_err()
    else {
        panic!("expected ambiguous outcome");
    };
    assert!(!repo.was_committed("main", &candidate).await.unwrap());
    assert_eq!(repo.checkout("main").await.unwrap().commit().sequence, 0);
}

#[tokio::test]
async fn sdk_precondition_after_hidden_success_does_not_duplicate_the_transaction() {
    let store = Arc::new(FaultStore::default());
    let repo = Repository::new(store.clone(), "faults").unwrap();
    repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    store.fault.store(3, Ordering::SeqCst);
    let options = CommitOptions {
        max_attempts: 1,
        ..Default::default()
    };
    let result = tx.commit("a", "hidden success", options).await.unwrap();
    assert_eq!(result.attempts, 1);
    assert_eq!(repo.checkout("main").await.unwrap().commit().sequence, 1);
}

#[tokio::test]
async fn unsupported_cas_never_falls_back_to_an_unconditional_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        Arc::new(object_store::local::LocalFileSystem::new_with_prefix(dir.path()).unwrap());
    let repo = Repository::new(store, "local").unwrap();
    let initial = repo.create("main").await.unwrap();
    let mut tx = repo.begin("main").await.unwrap();
    tx.put(&"1".parse().unwrap(), &1u32).await.unwrap();
    assert!(
        tx.commit("a", "unsupported", CommitOptions::default())
            .await
            .is_err()
    );
    assert_eq!(repo.checkout("main").await.unwrap().id(), initial.id());
}
