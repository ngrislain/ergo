//! Native HTTP publication only. The remote server owns authorization, physical
//! validation, and storage; no local simulation can authorize a remote commit.
use crate::diagnostics::debug;
use anyhow::{Context, Result, ensure};
use ergo_world::WorldExport;
use reqwest::{Client, Method, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

#[path = "certified_edit.rs"]
mod certified_edit;
#[path = "login.rs"]
mod login;

const MAX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct Publisher {
    base: Url,
    token: Option<String>,
    client: Client,
    construction_timeout: Duration,
}
pub(crate) struct ConditionalRead {
    pub status: u16,
    pub body: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    world_id: Option<String>,
    base_revision: Option<String>,
    name: Option<String>,
    expected_local_revision: Option<u32>,
    authenticated_editing: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct RemoteFailure {
    pub(crate) status: u16,
    body: Value,
}
impl std::fmt::Display for RemoteFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Publication API returned HTTP {}: {}",
            self.status,
            self.body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Unexpected response")
        )
    }
}
impl std::error::Error for RemoteFailure {}

fn cid(value: &str) -> Result<&str> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "Invalid revision/content ID"
    );
    Ok(value)
}

pub fn open_login(url: Option<String>, token_file: Option<PathBuf>) -> Result<()> {
    login::configure(url, token_file, true)?
        .context("Set --publish-url or ERGO_PUBLISH_URL for browser sign-in")?;
    Ok(())
}

/// The common world advertised by the server's public configuration, read
/// without credentials so the MCP handshake never waits for sign-in.
pub async fn public_common_world(url: Option<String>) -> Result<Option<String>> {
    let Some(url) = url.or_else(|| env::var("ERGO_PUBLISH_URL").ok()) else {
        return Ok(None);
    };
    // This placeholder is never sent in an HTTP request.
    let mut publisher = Publisher::new(&url, Some("anonymous".into()))?;
    publisher.token = None;
    publisher.common_world().await
}

/// The browser sign-in URL while approval is outstanding.
pub fn pending_sign_in() -> Option<String> {
    login::pending_sign_in()
}

impl Publisher {
    pub async fn user_position(&self) -> Value {
        match self.request(Method::GET, "/api/user-position", None).await {
            Ok(value) => {
                json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":false})
            }
            Err(error) => {
                let value = json!({"error":format!("{error:#}")});
                json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":true})
            }
        }
    }
    pub async fn allowance(&self) -> Value {
        match self
            .request(Method::GET, "/api/shared-worlds/allowance", None)
            .await
        {
            Ok(value) => {
                json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":false})
            }
            Err(error) => {
                let value = json!({"error":format!("{error:#}"),"http_status":error.downcast_ref::<RemoteFailure>().map(|e|e.status)});
                json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value,"isError":true})
            }
        }
    }
    pub fn from_env(url: Option<String>, token_file: Option<PathBuf>) -> Result<Option<Self>> {
        login::configure(url, token_file, false)
    }

    fn new(url: &str, token: Option<String>) -> Result<Self> {
        let base = Url::parse(url).context("Invalid ERGO_PUBLISH_URL")?;
        let host = base.host_str().unwrap_or_default();
        let loopback = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        ensure!(
            base.host().is_some()
                && base.username().is_empty()
                && base.password().is_none()
                && base.path() == "/"
                && base.query().is_none()
                && base.fragment().is_none()
                && (base.scheme() == "https" || (base.scheme() == "http" && loopback)),
            "ERGO_PUBLISH_URL must be an HTTPS origin (HTTP is allowed only on loopback)"
        );
        let token = token.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        ensure!(
            loopback || token.is_some(),
            "Remote publishing requires ERGO_PUBLISH_TOKEN or ERGO_PUBLISH_TOKEN_FILE"
        );
        if let Some(token) = &token {
            ensure!(
                token.len() < 4096
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "Invalid MCP publication token format"
            );
        }
        let configured_timeout = env::var("ERGO_MCP_HTTP_TIMEOUT_SECONDS").ok();
        Ok(Self {
            base,
            token,
            construction_timeout: construction_timeout(configured_timeout.as_deref())?,
            client: Client::builder()
                .timeout(http_timeout(configured_timeout.as_deref())?)
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url> {
        Ok(self.base.join(path.trim_start_matches('/'))?)
    }

    pub(crate) async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let response = self.request_conditional(method, path, body, None).await?;
        ensure!(
            response.status != 304,
            "Unexpected unconditional not-modified response"
        );
        Ok(response.body)
    }
    pub(crate) async fn request_conditional(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        etag: Option<&str>,
    ) -> Result<ConditionalRead> {
        let (response, route, started) = self.send_request(&method, path, body, etag).await?;
        Self::read_response(response, &method, route, started).await
    }

    async fn send_request<'a>(
        &self,
        method: &Method,
        path: &'a str,
        body: Option<Value>,
        etag: Option<&str>,
    ) -> Result<(reqwest::Response, &'a str, Instant)> {
        let body = body.as_ref().map(encode_request).transpose()?;
        self.send_encoded(method, path, body, etag).await
    }

    pub(crate) async fn submit_edit(&self, path: &str, body: Vec<u8>) -> Result<Value> {
        let method = Method::PATCH;
        let (response, route, started) = self.send_encoded(&method, path, Some(body), None).await?;
        let result = Self::read_response(response, &method, route, started).await?;
        ensure!(
            result.status != 304,
            "Unexpected not-modified response to edit"
        );
        Ok(result.body)
    }

    async fn send_encoded<'a>(
        &self,
        method: &Method,
        path: &'a str,
        body: Option<Vec<u8>>,
        etag: Option<&str>,
    ) -> Result<(reqwest::Response, &'a str, Instant)> {
        let mut request = self
            .client
            .request(method.clone(), self.url(path)?)
            .header("X-Ergo-Request", "1");
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        if method == Method::HEAD {
            request = request.timeout(Duration::from_secs(30));
        }
        let endpoint = path.split('?').next().unwrap_or(path);
        let deadline = if uses_construction_timeout(method, endpoint) {
            request = request.timeout(self.construction_timeout);
            "construction"
        } else if method == Method::HEAD {
            "freshness"
        } else {
            "ordinary"
        };
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(bytes) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(bytes);
        }
        // Only log fixed route labels. A path can contain IDs or a query cursor.
        let mut segments = endpoint.rsplit('/');
        let route = match (segments.next(), segments.next()) {
            (
                Some(
                    label @ ("config" | "allowance" | "user-position" | "me" | "locate"
                    | "workspace" | "certification" | "pages" | "groups" | "view"
                    | "download" | "export" | "assemblies" | "shared-worlds"),
                ),
                _,
            ) => label,
            (
                _,
                Some(label @ ("shared-worlds" | "assemblies" | "groups" | "meshes" | "pieces")),
            ) => label,
            _ => "other",
        };
        let started = Instant::now();
        debug(format_args!(
            "http.request method={method} route={route} deadline={deadline} conditional={}",
            etag.is_some()
        ));
        let response = request.send().await.map_err(|error| {
            let kind = if error.is_timeout() {
                "timed out"
            } else {
                "failed"
            };
            debug(format_args!(
                "http.send_failed method={method} route={route} timeout={} elapsed_ms={}",
                error.is_timeout(),
                started.elapsed().as_millis()
            ));
            anyhow::Error::from(error.without_url()).context(format!(
                "Publication {method} request {kind}; no automatic retry"
            ))
        })?;
        let status = response.status();
        debug(format_args!(
            "http.response method={method} route={route} status={status} elapsed_ms={}",
            started.elapsed().as_millis()
        ));
        Ok((response, route, started))
    }

    async fn read_response(
        mut response: reqwest::Response,
        method: &Method,
        route: &str,
        started: Instant,
    ) -> Result<ConditionalRead> {
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED
            || method == Method::HEAD && status.is_success()
        {
            return Ok(ConditionalRead {
                status: status.as_u16(),
                body: Value::Null,
            });
        }
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= MAX_RESPONSE_BYTES as u64),
            "Publication response exceeds 128 MiB"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            debug(format_args!(
                "http.body_failed method={method} route={route} timeout={} bytes={} elapsed_ms={}",
                error.is_timeout(),
                bytes.len(),
                started.elapsed().as_millis()
            ));
            error.without_url()
        })? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_RESPONSE_BYTES,
                "Publication response exceeds 128 MiB"
            );
            bytes.extend_from_slice(&chunk);
        }
        debug(format_args!(
            "http.body_read method={method} route={route} bytes={} elapsed_ms={}",
            bytes.len(),
            started.elapsed().as_millis()
        ));
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"error":"Non-JSON response from publication API"}));
        if !status.is_success() {
            return Err(RemoteFailure {
                status: status.as_u16(),
                body,
            }
            .into());
        }
        Ok(ConditionalRead {
            status: status.as_u16(),
            body,
        })
    }

    pub async fn publish(&self, scene: WorldExport, revision: u32, arguments: Value) -> Value {
        let mut details = json!({"published":false,"publication_state":"not_attempted", "local_revision":revision,"working_copy_changed":false});
        let result = self.perform(scene, revision, arguments, &mut details).await;
        match result {
            Ok(()) => {
                details["published"] = json!(true);
                details["publication_state"] = json!("confirmed");
                json!({"content":[{"type":"text","text":details.to_string()}],"structuredContent":details,"isError":false})
            }
            Err(error) => {
                if let Some(remote) = error.downcast_ref::<RemoteFailure>() {
                    details["http_status"] = json!(remote.status);
                    details["server_response"] = remote.body.clone();
                    if details["publication_state"] != "accepted_unconfirmed"
                        && (400..500).contains(&remote.status)
                    {
                        details["publication_state"] = json!("rejected");
                        details["published"] = json!(false);
                    }
                    if details.get("world_id").is_none()
                        && let Some(world) = remote.body.get("world").and_then(Value::as_str)
                    {
                        details["world_id"] = json!(world);
                    }
                }
                details["error"] = json!(format!("{error:#}"));
                details["automatic_retry"] = json!(false);
                details["next_action"] = json!(if details["publication_state"] == "unknown"
                    || details["publication_state"] == "accepted_unconfirmed"
                {
                    "Do not repeat this non-idempotent import automatically. Inspect the world/accepted revision or candidate in authenticated shared-world history before retrying."
                } else {
                    "Correct the reported configuration, permissions, base revision, or server validation failure before publishing again."
                });
                json!({"content":[{"type":"text","text":details.to_string()}],"structuredContent":details,"isError":true})
            }
        }
    }

    async fn perform(
        &self,
        mut scene: WorldExport,
        revision: u32,
        arguments: Value,
        details: &mut Value,
    ) -> Result<()> {
        let args: Arguments = serde_json::from_value(arguments)?;
        ensure!(
            args.expected_local_revision
                .is_none_or(|expected| expected == revision),
            "Local working-copy revision changed"
        );
        ensure!(
            !scene.bricks.is_empty(),
            "Cannot publish an empty construction"
        );
        let view_coord: [i64; 3] =
            ergo_world::BlockCoord::at(scene.bricks[0].bounds.center()).into();
        if let Some(name) = args.name {
            scene.name = name;
        }
        ensure!(
            !scene.name.trim().is_empty() && scene.name.chars().count() <= 120,
            "Construction name must contain 1..120 characters"
        );
        if let Some(base) = &args.base_revision {
            cid(base)?;
        }
        let (world, base) = if let Some(world) = args.world_id {
            ensure!(
                args.authenticated_editing.is_none(),
                "authenticated_editing is a new-world setting; existing-world access changes require its owner"
            );
            let world = uuid::Uuid::parse_str(&world)
                .context("Invalid shared-world UUID")?
                .to_string();
            details["world_id"] = json!(world);
            let head = self
                .request(Method::GET, &format!("/api/shared-worlds/{world}"), None)
                .await?;
            ensure!(
                head["id"] == world,
                "Publication API returned the wrong world"
            );
            let base = args.base_revision.unwrap_or(
                head["revision"]
                    .as_str()
                    .context("Missing world revision")?
                    .to_owned(),
            );
            cid(&base)?;
            (world, base)
        } else {
            ensure!(
                args.base_revision.is_none(),
                "base_revision requires world_id"
            );
            details["publication_state"] = json!("unknown");
            details["published"] = Value::Null;
            details["phase"] = json!("create_world");
            let head = self
                .request(
                    Method::POST,
                    "/api/shared-worlds",
                    Some(json!({"name":scene.name,"geo":scene.geo,"authenticated_editing":args.authenticated_editing.unwrap_or(true)})),
                )
                .await?;
            let world =
                uuid::Uuid::parse_str(head["id"].as_str().context("Missing created world ID")?)?
                    .to_string();
            details["world_id"] = json!(world);
            details["world_created"] = json!(true);
            let base = head["revision"]
                .as_str()
                .context("Missing created world revision")?
                .to_owned();
            cid(&base)?;
            (world, base)
        };
        details["base_revision"] = json!(base);
        details["phase"] = json!("import_assembly");
        details["publication_state"] = json!("unknown");
        details["published"] = Value::Null;
        let neighbor_hints = ergo_world::authoring::propose_neighbors(&scene.bricks, &scene.bricks);
        let imported = self
            .request(
                Method::POST,
                &format!("/api/shared-worlds/{world}/assemblies"),
                Some(json!({"base":base,"scene":scene,"neighbor_hints":neighbor_hints})),
            )
            .await?;
        ensure!(
            imported["accepted"]["id"] == world,
            "Publication API returned the wrong accepted world"
        );
        let accepted = cid(imported["accepted"]["revision"]
            .as_str()
            .context("Missing accepted revision")?)?
        .to_owned();
        let assembly = cid(imported["assembly"]
            .as_str()
            .context("Missing assembly ID")?)?
        .to_owned();
        details["accepted_revision"] = json!(accepted);
        details["assembly_id"] = json!(assembly);
        details["pieces"] = imported["pieces"].clone();
        details["client_certification"] = imported["client_certification"].clone();
        details["audit"] = imported["accepted"]["audit"].clone();
        details["publication_state"] = json!("accepted_unconfirmed");
        details["phase"] = json!("read_back");
        let head = self
            .request(
                Method::GET,
                &format!("/api/shared-worlds/{world}?revision={accepted}"),
                None,
            )
            .await?;
        ensure!(
            head["id"] == world && head["revision"] == accepted,
            "Accepted world revision could not be confirmed"
        );
        let path = format!("/api/shared-worlds/{world}/assemblies/{assembly}?revision={accepted}");
        let read_back = self.request(Method::GET, &path, None).await?;
        ensure!(
            read_back["id"] == assembly,
            "Accepted assembly could not be read back"
        );
        details["assembly_url"] = json!(self.url(&path)?.as_str());
        details["view_url"] = json!(
            self.url(&format!(
                "/app?shared_world={world}&x={}&y={}&z={}",
                view_coord[0], view_coord[1], view_coord[2]
            ))?
            .as_str()
        );
        details["world_url"] = json!(
            self.url(&format!("/api/shared-worlds/{world}?revision={accepted}"))?
                .as_str()
        );
        Ok(())
    }
}

pub(crate) fn encode_request(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(
        bytes.len() <= MAX_RESPONSE_BYTES,
        "Publication request exceeds 128 MiB"
    );
    Ok(bytes)
}

fn uses_construction_timeout(method: &Method, endpoint: &str) -> bool {
    (method == Method::GET
        && ["/view", "/download", "/export"]
            .iter()
            .any(|suffix| endpoint.ends_with(suffix)))
        || (method == Method::PATCH && endpoint.ends_with("/workspace"))
        || ((method == Method::POST || method == Method::PATCH)
            && endpoint.ends_with("/workspace/certification"))
}

fn http_timeout(value: Option<&str>) -> Result<Duration> {
    let seconds = value.map(str::parse::<u64>).transpose()?.unwrap_or(300);
    ensure!(
        (1..=3600).contains(&seconds),
        "ERGO_MCP_HTTP_TIMEOUT_SECONDS must be 1..3600"
    );
    Ok(Duration::from_secs(seconds))
}
fn construction_timeout(value: Option<&str>) -> Result<Duration> {
    value.map_or(Ok(Duration::from_secs(3600)), |value| {
        http_timeout(Some(value))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn manifest_reads_use_the_ordinary_http_deadline() {
        use reqwest::Method;

        assert!(!super::uses_construction_timeout(
            &Method::GET,
            "/workspace"
        ));
        assert!(!super::uses_construction_timeout(
            &Method::GET,
            "/workspace/pages"
        ));
        assert!(super::uses_construction_timeout(
            &Method::PATCH,
            "/workspace"
        ));
        assert!(super::uses_construction_timeout(&Method::GET, "/export"));
    }

    #[test]
    fn http_deadlines_are_explicit_and_bounded() {
        assert_eq!(super::http_timeout(None).unwrap().as_secs(), 300);
        assert_eq!(super::http_timeout(Some("600")).unwrap().as_secs(), 600);
        assert_eq!(super::http_timeout(Some("3600")).unwrap().as_secs(), 3600);
        assert_eq!(super::construction_timeout(None).unwrap().as_secs(), 3600);
        assert_eq!(
            super::construction_timeout(Some("600")).unwrap().as_secs(),
            600
        );
        for value in ["0", "3601", "invalid"] {
            assert!(super::http_timeout(Some(value)).is_err());
        }
    }
    use super::*;
    use axum::{
        Json, Router,
        body::to_bytes,
        extract::{Request, State},
        http::StatusCode,
        response::{IntoResponse, Response},
    };
    use std::sync::{Arc, Mutex};

    const WORLD: &str = "12345678-1234-4234-8234-123456789abc";
    #[test]
    fn explicit_full_exports_allow_large_scenes_but_remain_byte_bounded() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new()
                .route(
                    "/export",
                    axum::routing::get(|| async {
                        Json(json!({"scene_payload":"x".repeat(9 * 1024 * 1024)}))
                    }),
                )
                .route(
                    "/oversized",
                    axum::routing::get(|| async { vec![0u8; MAX_RESPONSE_BYTES + 1] }),
                );
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let publisher = Publisher::new(&format!("http://{address}"), None).unwrap();
            let read = publisher
                .request(Method::GET, "/export", None)
                .await
                .unwrap();
            assert_eq!(
                read["scene_payload"].as_str().unwrap().len(),
                9 * 1024 * 1024
            );
            let error = publisher
                .request(Method::GET, "/oversized", None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("response exceeds 128 MiB"));
            server.abort();
        });
    }
    #[derive(Clone)]
    struct Mock {
        mode: &'static str,
        requests: Arc<Mutex<Vec<(String, Value)>>>,
    }
    async fn api(State(mock): State<Mock>, request: Request) -> Response {
        assert_eq!(request.headers()["authorization"], "Bearer test-token");
        assert_eq!(request.headers()["X-Ergo-Request"], "1");
        let method = request.method().clone();
        let path = request.uri().path().to_owned();
        let body = to_bytes(request.into_body(), 1024 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        mock.requests
            .lock()
            .unwrap()
            .push((format!("{method} {path}"), body));
        if mock.mode == "redirect" {
            return (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", "/must-not-follow")],
            )
                .into_response();
        }
        if mock.mode == "forbidden" {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error":"permission denied"})),
            )
                .into_response();
        }
        if path.ends_with("/assemblies") && ["unknown", "conflict"].contains(&mock.mode) {
            return (
                if mock.mode == "conflict" {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                Json(
                    json!({"error":"publication failure","candidate":"4".repeat(64),"world":WORLD}),
                ),
            )
                .into_response();
        }
        if mock.mode == "readback_missing" && method == Method::GET {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":"read-back unavailable"})),
            )
                .into_response();
        }
        let response = if path.contains("/assemblies/") {
            json!({"id":"2".repeat(64)})
        } else if path.ends_with("/assemblies") {
            json!({"accepted":{"id":WORLD,"revision":"1".repeat(64),"audit":{"actor":"alice"}},"assembly":"2".repeat(64),"pieces":{"1":"3".repeat(64)}})
        } else {
            json!({"id":WORLD,"revision":if method == Method::POST {"0".repeat(64)}else{"1".repeat(64)}})
        };
        Json(response).into_response()
    }
    fn scene() -> WorldExport {
        let demo = ergo_world::demo::physics_lab();
        WorldExport {
            schema: ergo_world::SCHEMA_VERSION,
            name: "MCP test".into(),
            geo: Default::default(),
            bricks: demo.bricks,
            meshes: demo.meshes,
            joints: Vec::new(),
            fixed_bricks: Vec::new(),
            ground: Vec::new(),
            groups: Vec::new(),
            model: None,
        }
    }
    #[test]
    fn opening_a_paged_workspace_reads_only_the_manifest_and_rechecks_permission() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            use std::sync::atomic::{AtomicBool,AtomicUsize,Ordering};
            #[derive(Clone)]
            struct CacheMock {gets:Arc<AtomicUsize>,heads:Arc<AtomicUsize>,denied:Arc<AtomicBool>}
            async fn endpoint(State(state):State<CacheMock>,request:Request)->Response {
                assert_eq!(request.headers()["authorization"],"Bearer test-token");
                if state.denied.load(Ordering::SeqCst){return StatusCode::FORBIDDEN.into_response();}
                let mut response=if request.method()==Method::HEAD {
                    state.heads.fetch_add(1,Ordering::SeqCst);
                    assert_eq!(request.headers()["if-none-match"],"W/\"test-merkle\"");
                    StatusCode::NOT_MODIFIED.into_response()
                }else{
                    state.gets.fetch_add(1,Ordering::SeqCst);
                    Json(json!({"format":"ergo-workspace-2","world_id":WORLD,"assembly_id":"2".repeat(64),"base_revision":"1".repeat(64),"name":"Paged model","geo":ergo_world::GeoReference::default(),"piece_count":75000,"next_local_id":75001,"next_group_id":501,"external_dependencies":true})).into_response()
                };
                response.headers_mut().insert("etag","W/\"test-merkle\"".parse().unwrap());
                response.headers_mut().insert("x-ergo-revision","1".repeat(64).parse().unwrap());response
            }
            let state=CacheMock{gets:Arc::new(AtomicUsize::new(0)),heads:Arc::new(AtomicUsize::new(0)),denied:Arc::new(AtomicBool::new(false))};
            let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
            let app=Router::new().fallback(endpoint).with_state(state.clone());let server=tokio::spawn(async move{axum::serve(listener,app).await.unwrap();});
            let publisher=Publisher::new(&format!("http://{address}"),Some("test-token".into())).unwrap();
            let mut binding = crate::shared::Binding {
                format: "ergo-workspace-binding-2".into(),
                origin: format!("http://{address}/"),
                world_id: WORLD.into(),
                assembly_id: None,
                base_revision: "0".repeat(64),
                pending: false,
                external_dependencies: true,
                client_certification: false,
                receipt: None,
                versions: Default::default(),
                next: None,
                total_pieces: None,
                next_local_id: 1,
                next_group_id: 1,
                blocked_transform_groups: Default::default(),
            };
            let directory=tempfile::tempdir().unwrap();let path=directory.path().join("model.json");let assembly="2".repeat(64);
            let first=publisher.load_shared_file(&mut binding,&assembly,Some(&path)).await.unwrap();crate::persist(&path,&first).unwrap();
            let cached=publisher.load_shared_file(&mut binding,&assembly,Some(&path)).await.unwrap();
            assert!(cached.bricks.is_empty());assert!(first.bricks.is_empty());assert_eq!(binding.total_pieces,Some(75000));assert_eq!(binding.next_local_id,75001);assert_eq!(state.gets.load(Ordering::SeqCst),2);assert_eq!(state.heads.load(Ordering::SeqCst),0);
            std::fs::write(&path,b"corrupted local cache").unwrap();
            let repaired=publisher.load_shared_file(&mut binding,&assembly,Some(&path)).await.unwrap();crate::persist(&path,&repaired).unwrap();
            assert_eq!(state.gets.load(Ordering::SeqCst),3);
            state.denied.store(true,Ordering::SeqCst);
            assert!(publisher.load_shared_file(&mut binding,&assembly,Some(&path)).await.is_err(),"Revocation cannot fall back to local bytes");
            assert_eq!(state.gets.load(Ordering::SeqCst),3);server.abort();
        });
    }
    async fn exercise(mode: &'static str, args: Value) -> (Value, Vec<(String, Value)>) {
        let mock = Mock {
            mode,
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(api).with_state(mock.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let publisher =
            Publisher::new(&format!("http://{address}"), Some("test-token".into())).unwrap();
        let result = publisher.publish(scene(), 7, args).await;
        server.abort();
        let requests = mock.requests.lock().unwrap().clone();
        (result, requests)
    }
    #[test]
    fn publishing_is_confirmed_by_accepted_revision_and_assembly_readback() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (result, requests) = exercise(
                "ok",
                json!({"name":"Remote sculpture","expected_local_revision":7}),
            )
            .await;
            assert_eq!(result["isError"], false, "{result}");
            let receipt = &result["structuredContent"];
            assert_eq!(receipt["publication_state"], "confirmed");
            assert_eq!(receipt["accepted_revision"], "1".repeat(64));
            assert_eq!(receipt["assembly_id"], "2".repeat(64));
            assert!(
                receipt["assembly_url"]
                    .as_str()
                    .unwrap()
                    .ends_with(&format!("?revision={}", "1".repeat(64)))
            );
            assert_eq!(requests.len(), 4);
            assert_eq!(requests[0].1["name"], "Remote sculpture");
            assert_eq!(requests[1].1["scene"]["name"], "Remote sculpture");
            assert!(requests[2].0.starts_with("GET "));
            assert!(requests[3].0.contains("/assemblies/"));
        });
    }
    #[test]
    fn rejections_unknown_outcomes_and_redirects_are_never_retried() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for (mode, state, calls) in [
                ("forbidden", "rejected", 1),
                ("unknown", "unknown", 2),
                ("redirect", "unknown", 1),
                ("readback_missing", "accepted_unconfirmed", 3),
            ] {
                let (result, requests) = exercise(mode, json!({})).await;
                assert_eq!(result["isError"], true, "{result}");
                assert_eq!(result["structuredContent"]["publication_state"], state);
                assert_eq!(requests.len(), calls);
                if mode == "unknown" {
                    assert!(result["structuredContent"]["published"].is_null());
                    assert_eq!(result["structuredContent"]["world_id"], WORLD);
                    assert_eq!(
                        result["structuredContent"]["server_response"]["candidate"],
                        "4".repeat(64)
                    );
                }
            }
            let base = "5".repeat(64);
            let (result, requests) =
                exercise("conflict", json!({"world_id":WORLD,"base_revision":base})).await;
            assert_eq!(result["structuredContent"]["http_status"], 409);
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].1["base"], base);
            let (result, requests) = exercise("ok", json!({"expected_local_revision":6})).await;
            assert_eq!(result["isError"], true);
            assert!(requests.is_empty());
        });
    }
    #[test]
    fn configuration_prevents_credentials_in_urls_and_insecure_remote_transport() {
        for url in [
            "http://ergo.example",
            "https://user:secret@ergo.example",
            "https://ergo.example/path",
            "https://ergo.example?token=secret",
            "https://ergo.example#fragment",
        ] {
            assert!(Publisher::new(url, Some("token".into())).is_err(), "{url}");
        }
        assert!(Publisher::new("https://ergo.example", None).is_err());
        assert!(Publisher::new("http://127.0.0.1:3000", None).is_ok());
    }
}
