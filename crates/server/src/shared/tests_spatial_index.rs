use super::*;
use ergo_world::BlockCoord;
use serde_json::{Value, json};

fn url(world: &str, cells: &[BlockCoord], revision: Option<&ContentId>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("cells", &serde_json::to_string(cells).unwrap());
    if let Some(revision) = revision {
        query.append_pair("revision", revision.as_str());
    }
    format!(
        "/api/shared-worlds/{world}/spatial-index?{}",
        query.finish()
    )
}

async fn read(app: &Router, headers: &HeaderMap, path: &str) -> Value {
    let (status, body) = super::json(app, "GET", path, headers, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn spatial_index_tracks_named_replica_cells_and_detects_only_local_geometry_changes() {
    let service = service();
    let source = scene(127.);
    let (mut head, imported) = seeded(&service, source.clone()).await;
    let first = head.revision.clone();
    let original = piece(&service, &head.id, &imported.pieces[&1]).await;
    let mut cells: Vec<_> = original.replicas.iter().copied().collect();
    assert!(cells.len() > 1);
    let empty = [50, 0, 0].into();
    cells.push(empty);
    let (app, headers) = http(&service);
    let path = url(&head.id, &cells, None);
    let before = read(&app, &headers, &path).await;
    assert_eq!(before["items"].as_array().unwrap().len(), 1);
    assert_eq!(before["items"][0]["id"], imported.assembly.as_str());
    assert_eq!(before["items"][0]["name"], "Assembly");
    for cell in &before["cells"].as_array().unwrap()[..cells.len() - 1] {
        assert_eq!(cell["assemblies"], json!([imported.assembly]));
        assert_eq!(cell["geometry_source"], "packed");
    }
    assert_eq!(before["cells"][cells.len() - 1]["geometry_source"], "empty");

    head.revision = service
        .import(
            &head.id,
            "alice",
            ImportRequest {
                base: head.revision.clone(),
                scene: scene(60_000.),
            },
        )
        .await
        .unwrap()
        .accepted
        .revision;
    let distant = read(&app, &headers, &path).await;
    assert_ne!(distant["revision"], before["revision"]);
    assert_eq!(distant["cells"], before["cells"]);
    assert_eq!(distant["items"], before["items"]);

    let mut renamed = source.clone();
    renamed.name = "Renamed construction".into();
    let delta =
        ergo_world::authoring::Delta::between(&source, &renamed, &Default::default()).unwrap();
    head.revision = service
        .edit_assembly(
            &head.id,
            "alice",
            &imported.assembly,
            edits::EditRequest {
                base: head.revision.clone(),
                delta,
            },
        )
        .await
        .unwrap()
        .accepted
        .revision;
    let named = read(&app, &headers, &path).await;
    assert_eq!(named["cells"], before["cells"]);
    assert_eq!(named["items"][0]["name"], renamed.name);

    let mut repaint = edit(&service, &head, &original.id, glam::DVec3::ZERO).await;
    repaint.pieces[0].geometry.as_mut().unwrap().color = 14;
    head.revision = service
        .prepare(&head.id, "alice", repaint)
        .await
        .unwrap()
        .publish()
        .await
        .unwrap()
        .revision;
    let painted = read(&app, &headers, &format!("{path}&versions_only=true")).await;
    for i in 0..cells.len() - 1 {
        assert_ne!(
            painted["cells"][i]["geometry_version"],
            before["cells"][i]["geometry_version"]
        );
        assert!(painted["cells"][i].get("assemblies").is_none());
    }
    assert_eq!(
        painted["cells"][cells.len() - 1]["geometry_version"],
        before["cells"][cells.len() - 1]["geometry_version"]
    );
    assert_eq!(painted["items"], json!([]));

    let selected = [cells[0]];
    let versions = read(
        &app,
        &headers,
        &format!(
            "{}&versions_only=true&pages=true",
            url(&head.id, &selected, Some(&head.revision))
        ),
    )
    .await;
    let page_versions = versions["cells"][0]["page_versions"].as_object().unwrap();
    assert_eq!(page_versions.len(), 1);
    let shard: u8 = page_versions.keys().next().unwrap().parse().unwrap();
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("revision", head.revision.as_str())
        .append_pair("cells", &json!(selected).to_string())
        .append_pair("shards", &json!([shard]).to_string())
        .finish();
    let subset = read(
        &app,
        &headers,
        &format!("/api/shared-worlds/{}/certification-input?{query}", head.id),
    )
    .await;
    assert_eq!(subset["data"]["partial"], true);
    assert_eq!(subset["data"]["poses"][0]["birth"], original.id.as_str());
    assert_eq!(subset["data"]["poses"][0]["color"], 14);

    let mut relocation = edit(&service, &head, &original.id, glam::DVec3::X * 512.).await;
    head.revision = service
        .prepare(&head.id, "alice", relocation.clone())
        .await
        .unwrap()
        .publish()
        .await
        .unwrap()
        .revision;
    let moved = piece(&service, &head.id, &original.id).await;
    let after = read(&app, &headers, &path).await;
    assert_eq!(after["items"], json!([]));
    let next_cells: Vec<_> = moved.replicas.iter().copied().collect();
    assert!(moved.replicas.is_disjoint(&original.replicas));
    let next_url = url(&head.id, &next_cells, None);
    let destination = read(&app, &headers, &next_url).await;
    assert_eq!(destination["items"][0]["name"], renamed.name);

    relocation.base = head.revision.clone();
    relocation.pieces[0].geometry = None;
    service
        .prepare(&head.id, "alice", relocation)
        .await
        .unwrap()
        .publish()
        .await
        .unwrap();
    assert_eq!(read(&app, &headers, &next_url).await["items"], json!([]));
    let historical = url(&head.id, &cells, Some(&first));
    assert_eq!(read(&app, &headers, &historical).await, before);
    let (_, other) = crate::auth::Auth::test_session("bob");
    let (status, _) = super::json(&app, "GET", &historical, &other, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn spatial_backfill_checks_all_rows_and_preserves_canonical_state() {
    let service = service();
    let (head, imported) = seeded(&service, scene(127.)).await;
    let mut tx = service.repo(&head.id).unwrap().begin("main").await.unwrap();
    let prefix = OctreePath::new(vec![3, 4, 3]).unwrap();
    let path = |coord| paged::append(&prefix, &block_path(coord).octants()[1..]);
    let first = piece(&service, &head.id, &imported.pieces[&1]).await;
    let cells: Vec<_> = first.replicas.iter().copied().collect();
    tx.remove(&OctreePath::new(vec![3, 4, 2]).unwrap())
        .await
        .unwrap();
    tx.remove(&path(cells[0])).await.unwrap();
    let wrong = BTreeMap::from([(imported.assembly.clone(), 8u32)]);
    tx.put(&path(cells[1]), &wrong).await.unwrap();
    tx.put(&path([50, 0, 0].into()), &wrong).await.unwrap();
    let corrupted = tx
        .commit("test", "Incomplete index fixture", Default::default())
        .await
        .unwrap();
    let previous = corrupted.snapshot.id().clone();
    corrupted.snapshot.close().await.unwrap();

    let (app, headers) = http(&service);
    let path = url(&head.id, &cells, None);
    let (status, _) = super::json(&app, "GET", &path, &headers, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let checked = service.index_assemblies(&head.id, false).await.unwrap();
    assert_eq!(checked["revision"], previous.as_str());
    assert_eq!(checked["fully_indexed"], false);
    for category in ["missing", "stale", "extra"] {
        assert_eq!(checked["spatial_before"][category], 1);
    }
    let applied = service.index_assemblies(&head.id, true).await.unwrap();
    let verified = service.index_assemblies(&head.id, false).await.unwrap();
    assert_eq!(verified["spatial_before"]["complete"], true);
    assert_eq!(verified["canonical_basis"], checked["canonical_basis"]);
    assert_eq!(verified["revision"], applied["revision"]);
    assert_eq!(
        read(&app, &headers, &path).await["items"][0]["id"],
        imported.assembly.as_str()
    );
}
