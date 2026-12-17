use super::*;
use ergo_world::validation;

#[tokio::test]
async fn locate_finds_nearby_and_distant_pieces_without_exceeding_the_search_box() {
    let mut service = service();
    let source = scene(192.);
    let position = ergo_world::coordinates::public(source.bricks[0].position);
    let (head, imported) = seeded(&service, source).await;
    let other = service
        .import(
            &head.id,
            "alice",
            ImportRequest {
                base: head.revision,
                scene: scene(384.),
            },
        )
        .await
        .unwrap();
    service.common_world = Some(head.id);
    let (app, headers) = http(&service);
    for (offset, expected) in [
        (0., Some(&imported.assembly)),
        (192., Some(&other.assembly)),
        (-700., Some(&imported.assembly)),
        (2000., None),
    ] {
        let path = format!(
            "/api/common-world/locate?x={}&y={}&z={}",
            position.x + offset,
            position.y,
            position.z,
        );
        let (status, body) = json(&app, "GET", &path, &headers, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["assembly_id"], serde_json::json!(expected));
    }
}

fn query(values: &[(&str, String)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(values.iter().map(|(k, v)| (*k, v.as_str())))
        .finish()
}

#[tokio::test]
async fn certified_sparse_edit_streams_the_draft_and_checks_untrusted_reactions() {
    check_certified_edit(false).await;
}

#[tokio::test]
async fn certified_sparse_equilibrium_checks_untrusted_reactions() {
    check_certified_edit(true).await;
}

async fn check_certified_edit(sparse_equilibrium: bool) {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use ergo_world::certification::{DraftRecord, LoadEvidence, SPARSE_EQUILIBRIUM_HEADER};
    use serde_json::json;
    use tower::ServiceExt;

    let service = service();
    let mut source = scene(20.);
    source.bricks.truncate(1);
    let (head, imported) = seeded(&service, source.clone()).await;
    let (app, headers) = http(&service);
    let root = format!(
        "/api/shared-worlds/{}/assemblies/{}/workspace",
        head.id, imported.assembly
    );
    let endpoint = format!("{root}/certification");
    let mut after = source.clone();
    let mut new = source.bricks[0].clone();
    new.id = 2;
    new.translated(glam::DVec3::Y);
    after.bricks.push(new);
    // Include an explicit anchor in both the streamed draft and verifier's
    // canonical problem, even if the client finds a contact-only witness.
    after.fixed_bricks.push(1);
    let delta =
        ergo_world::authoring::Delta::between(&source, &after, &Default::default()).unwrap();
    let edit = json!({"base":imported.accepted.revision,"delta":delta});

    let mut request = Request::post(&endpoint)
        .header("content-type", "application/json")
        .body(Body::from(edit.to_string()))
        .unwrap();
    request.headers_mut().extend(headers.clone());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        ergo_world::certification::CONTENT_TYPE
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()[SPARSE_EQUILIBRIUM_HEADER], "1");
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let mut rows = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<DraftRecord>(line).unwrap());
    let Some(DraftRecord::Header(header)) = rows.next() else {
        panic!("Missing draft header")
    };
    assert_eq!(header.body_count, 2);
    assert_eq!(header.base_revision, imported.accepted.revision.as_str());
    let mut bricks = Vec::new();
    let mut joints = Vec::new();
    let mut anchors = Vec::new();
    let mut complete = false;
    for row in rows {
        assert!(!complete);
        match row {
            DraftRecord::Brick(brick) => bricks.push(brick),
            DraftRecord::Joint(joint) => joints.push(joint),
            DraftRecord::Anchor(anchor) => anchors.push(anchor),
            DraftRecord::Complete => complete = true,
            DraftRecord::Header(_) => panic!("Duplicate draft header"),
        }
    }
    assert!(complete);
    let (_, manifest) = super::json(&app, "GET", &root, &headers, None).await;
    assert_eq!(manifest["base_revision"], header.base_revision);

    let mut proof = validation::prove_publication_with_encoding(
        &bricks,
        joints,
        &anchors,
        header.tolerances,
        &header.measurements,
        sparse_equilibrium,
    )
    .unwrap();
    assert!(!proof.cases.is_empty());
    if sparse_equilibrium {
        for case in &mut proof.cases {
            if let LoadEvidence::Compression(reactions) = case {
                *case = LoadEvidence::SparseEquilibrium(std::mem::take(reactions));
            }
            assert!(matches!(case, LoadEvidence::SparseEquilibrium(_)));
        }
    }
    let valid = json!({"edit":edit,"draft":header.draft,"proof":proof});
    let mut forged = valid.clone();
    for load in forged["proof"]["cases"].as_array_mut().unwrap() {
        let dense = load["kind"] == "equilibrium";
        let reactions = load["reactions"].as_array_mut().unwrap();
        if dense {
            reactions.fill(json!(0.));
        } else {
            reactions.clear();
        }
    }
    let (status, rejection) = super::json(&app, "PATCH", &endpoint, &headers, Some(forged)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{rejection}");
    assert!(
        rejection["error"]
            .as_str()
            .unwrap()
            .contains("not in equilibrium")
    );
    let mut stale = valid.clone();
    stale["draft"] = json!(ContentId::of(b"other draft"));
    let (status, _) = super::json(&app, "PATCH", &endpoint, &headers, Some(stale)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, manifest) = super::json(&app, "GET", &root, &headers, None).await;
    assert_eq!(manifest["base_revision"], header.base_revision);

    let (status, accepted) =
        super::json(&app, "PATCH", &endpoint, &headers, Some(valid.clone())).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert!(accepted["pieces"]["2"].is_string());
    assert_eq!(
        accepted["accepted"]["audit"]["validation"]["equilibrium_solver"]["local_solves"],
        0
    );
    let (status, _) = super::json(&app, "PATCH", &endpoint, &headers, Some(valid)).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn sparse_edit_cannot_publish_a_stack_that_fails_only_the_seeded_loads() {
    let service = service();
    let mut demo = ergo_world::demo::Demo::new();
    demo.add("3005", 4, 0., 0., 0.);
    demo.add("3005", 4, 1., 0., 0.);
    demo.add("3005", 4, 0., 0., 1.);
    demo.add("3005", 4, 1., 0., 1.);
    demo.add("3003", 4, 0., 1., 0.);
    let mut source = scene(0.);
    source.bricks = demo.bricks;
    source.meshes = demo.meshes;
    let (head, imported) = seeded(&service, source.clone()).await;
    let (app, headers) = http(&service);
    let root = format!(
        "/api/shared-worlds/{}/assemblies/{}/workspace",
        head.id, imported.assembly
    );
    let (status, page) = json(
        &app,
        "GET",
        &format!("{root}/pages?limit=5"),
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let versions = serde_json::from_value(page["versions"].clone()).unwrap();
    let mut marginal = source.clone();
    marginal.bricks.retain(|b| matches!(b.id, 1 | 5));
    let delta = ergo_world::authoring::Delta::between(&source, &marginal, &versions).unwrap();
    validation::validate_static(&mut marginal.clone()).unwrap();
    let local_error =
        validation::validate_publication(&mut marginal, Default::default(), &Default::default())
            .unwrap_err();
    let (status, result) = json(
        &app,
        "PATCH",
        &root,
        &headers,
        Some(serde_json::json!({"base":imported.accepted.revision,"delta":delta})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{result}");
    assert_eq!(result["published"], false);
    assert_eq!(result["validation_state"], "inconclusive");
    let error = result["error"].as_str().unwrap();
    assert!(error.contains("seeded X/Z acceleration"), "{error}");
    assert!(local_error.to_string().contains("seeded X/Z acceleration"));
    let (_, manifest) = json(&app, "GET", &root, &headers, None).await;
    assert_eq!(
        manifest["base_revision"],
        imported.accepted.revision.as_str()
    );
}

#[tokio::test]
async fn manifests_and_pages_are_bounded_pinned_and_never_implicitly_load_a_scene() {
    let service = service();
    let mut source = scene(0.);
    source.bricks.clear();
    let mut demo = ergo_world::demo::Demo::new();
    for i in 0..600 {
        demo.add("3003", 4, i as f64 * 4., 0., 100.);
    }
    source.bricks = demo.bricks;
    let (head, imported) = seeded(&service, source).await;
    let (app, headers) = http(&service);
    let root = format!(
        "/api/shared-worlds/{}/assemblies/{}/workspace",
        head.id, imported.assembly
    );
    let (status, manifest) = json(&app, "GET", &root, &headers, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manifest["format"], "ergo-workspace-2");
    assert_eq!(manifest["piece_count"], 600);
    assert_eq!(manifest["next_local_id"], 601);
    assert!(manifest.get("scene").is_none());
    let mut cursor = None;
    let mut ids = BTreeSet::new();
    let mut pages = 0;
    loop {
        let mut args = vec![
            ("limit", "128".into()),
            ("revision", imported.accepted.revision.to_string()),
        ];
        if let Some(c) = cursor {
            args.push(("cursor", c));
        }
        let (status, page) = json(
            &app,
            "GET",
            &format!("{root}/pages?{}", query(&args)),
            &headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(
            page["base_revision"],
            imported.accepted.revision.to_string()
        );
        assert_eq!(page["partial"], true);
        assert!(serde_json::to_vec(&page).unwrap().len() <= ergo_world::authoring::PAGE_BYTES);
        let bricks = page["bricks"].as_array().unwrap();
        assert!(bricks.len() <= 128);
        for b in bricks {
            assert!(ids.insert(b["id"].as_u64().unwrap()));
            assert!(page["versions"].get(b["id"].to_string()).is_some());
        }
        pages += 1;
        cursor = page["next"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(pages < 10);
    }
    assert_eq!(ids.len(), 600);
}

#[tokio::test]
async fn spatial_pages_deduplicate_boundary_replicas_and_scope_the_cursor() {
    let service = service();
    let mut demo = ergo_world::demo::Demo::new();
    demo.add("3001", 4, 127., 0., 100.);
    demo.add("3003", 4, 140., 0., 100.);
    let mut source = scene(0.);
    source.bricks = demo.bricks;
    source.meshes = demo.meshes;
    let min = ergo_world::coordinates::public(source.bricks[0].render_bounds.min);
    let max = ergo_world::coordinates::public(source.bricks[0].render_bounds.max);
    let bounds = [
        (min.min(max) - glam::DVec3::ONE).to_array(),
        (min.max(max) + glam::DVec3::ONE).to_array(),
    ];
    let (head, imported) = seeded(&service, source).await;
    let (app, headers) = http(&service);
    let root = format!(
        "/api/shared-worlds/{}/assemblies/{}/workspace/pages",
        head.id, imported.assembly
    );
    let mut cursor = None;
    let mut ids = Vec::new();
    for _ in 0..20 {
        let mut args = vec![
            ("bounds", serde_json::to_string(&bounds).unwrap()),
            ("limit", "1".into()),
        ];
        if let Some(c) = cursor {
            args.push(("cursor", c));
        }
        let (status, page) = json(
            &app,
            "GET",
            &format!("{root}?{}", query(&args)),
            &headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        ids.extend(
            page["bricks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["id"].as_u64().unwrap()),
        );
        cursor = page["next"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none());
    assert_eq!(ids, vec![1]);
    let mut boundary = bounds;
    boundary[0][0] = 128.;
    let mut cursor = None;
    let mut at_boundary = Vec::new();
    for _ in 0..20 {
        let args = if let Some(c) = cursor {
            vec![("cursor", c)]
        } else {
            vec![("bounds", serde_json::to_string(&boundary).unwrap())]
        };
        let (status, page) = json(
            &app,
            "GET",
            &format!("{root}?{}", query(&args)),
            &headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        at_boundary.extend(
            page["bricks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["id"].as_u64().unwrap()),
        );
        cursor = page["next"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        at_boundary,
        vec![1],
        "A query beginning exactly at a cell boundary must not lose a crossing piece"
    );
    let empty_bounds = [[64., -128., 0.], [64., 0., 128.]];
    let (status, empty) = json(
        &app,
        "GET",
        &format!(
            "{root}?{}",
            query(&[("bounds", serde_json::to_string(&empty_bounds).unwrap())])
        ),
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert!(empty["bricks"].as_array().unwrap().is_empty());
    assert!(
        empty["next"].is_null(),
        "Absent octree prefixes must be pruned, not subdivided geometrically forever"
    );
    let (_, page) = json(&app, "GET", &format!("{root}?limit=1"), &headers, None).await;
    let cursor = page["next"].as_str().unwrap();
    let other = "f".repeat(64);
    let (status, _) = json(
        &app,
        "GET",
        &format!(
            "{root}?{}",
            query(&[("cursor", cursor.into()), ("revision", other)])
        ),
        &headers,
        None,
    )
    .await;
    assert!(!status.is_success());
}

#[tokio::test]
async fn sparse_edits_keep_unloaded_members_and_reject_stale_or_missing_versions() {
    let service = service();
    let mut source = scene(10.);
    let upper_offset = source.bricks[0].position - source.bricks[1].position + glam::DVec3::Y;
    source.bricks[1].translated(upper_offset);
    let (head, imported) = seeded(&service, source.clone()).await;
    let (app, headers) = http(&service);
    let root = format!(
        "/api/shared-worlds/{}/assemblies/{}/workspace",
        head.id, imported.assembly
    );
    let (_, page) = json(
        &app,
        "GET",
        &format!("{root}/pages?limit=1"),
        &headers,
        None,
    )
    .await;
    let mut before = source.clone();
    before.bricks.truncate(1);
    let versions = serde_json::from_value(page["versions"].clone()).unwrap();
    let mut unsupported = before.clone();
    unsupported.bricks[0].translated(glam::DVec3::X * 10.);
    let delta = ergo_world::authoring::Delta::between(&before, &unsupported, &versions).unwrap();
    let (status, rejection) = json(
        &app,
        "PATCH",
        &root,
        &headers,
        Some(serde_json::json!({"base":imported.accepted.revision,"delta":delta})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{rejection}");
    assert!(
        rejection["error"]
            .as_str()
            .is_some_and(|text| text.contains("no ground support")),
        "{rejection}"
    );
    let (_, manifest) = json(&app, "GET", &root, &headers, None).await;
    assert_eq!(
        manifest["base_revision"],
        imported.accepted.revision.as_str()
    );

    let mut after = before.clone();
    after.bricks[0].color = 14;
    after.bricks[0].rgb = ergo_world::color_rgb(14);
    let delta = ergo_world::authoring::Delta::between(&before, &after, &versions).unwrap();
    let (status, result) = json(
        &app,
        "PATCH",
        &root,
        &headers,
        Some(serde_json::json!({"base":imported.accepted.revision,"delta":delta})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let seeded_loads = &result["accepted"]["audit"]["validation"]["seeded_loads"];
    assert_eq!(seeded_loads["seed"], 42, "{result}");
    assert_eq!(seeded_loads["samples"], 30);
    let accepted: ContentId = result["accepted"]["revision"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let loaded = service
        .authoring_scene(&head.id, "alice", &imported.assembly, &accepted)
        .await
        .unwrap();
    assert_eq!(loaded["scene"]["bricks"].as_array().unwrap().len(), 2);
    assert_eq!(
        piece(&service, &head.id, &imported.pieces[&2]).await.id,
        imported.pieces[&2]
    );
    let (status, _) = json(
        &app,
        "PATCH",
        &root,
        &headers,
        Some(serde_json::json!({"base":accepted,"delta":delta})),
    )
    .await;
    assert!(!status.is_success());
    let (status, _) = json(
        &app,
        "PUT",
        &root,
        &headers,
        Some(serde_json::json!({"base":accepted,"scene":source})),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (_, manifest) = json(&app, "GET", &root, &headers, None).await;
    assert_eq!(manifest["base_revision"], accepted.to_string());
}
