//! A bounded editable assembly in the common world. Success means server
//! acceptance/read-back; local buffers are never described as S3 commits.
use super::*;
use serde::Deserialize;
use serde_json::json;
use std::hash::{Hash, Hasher};

#[derive(Clone, Deserialize)]
pub(super) struct Binding {
    pub world_id: String,
    pub assembly_id: String,
    pub base_revision: String,
    #[serde(default)]
    pub external_dependencies: bool,
    #[serde(skip)]
    pub versions: std::collections::BTreeMap<u32, String>,
    #[serde(skip)]
    pub baseline: Option<ergo_world::WorldExport>,
}
#[derive(Deserialize)]
struct Workspace {
    #[serde(flatten)]
    binding: Binding,
}
pub(super) use crate::construction_list::{Assembly, sort};

impl Assembly {
    pub fn date(&self) -> String {
        self.created_at
            .and_then(|ms| {
                js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
                    .to_iso_string()
                    .as_string()
            })
            .map(|s| {
                format!(
                    "{} UTC",
                    s.chars().take(16).collect::<String>().replace('T', " ")
                )
            })
            .unwrap_or_else(|| "Date unavailable".into())
    }
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Assembly>,
    next: Option<String>,
    revision: String,
}
#[derive(Deserialize)]
struct Location {
    world_id: String,
    assembly_id: String,
    metadata: SharedMetadata,
    position_world: [f64; 3],
}

pub(super) fn refresh(handle: Handle) {
    let query = with_client(handle, |c| c.ui.common_query.get_untracked());
    load_page(handle, true, query);
}
pub(super) fn search(handle: Handle, query: String) {
    load_page(handle, true, query.trim().to_owned());
}
pub(super) fn more(handle: Handle) {
    let query = with_client(handle, |c| c.ui.common_query.get_untracked());
    load_page(handle, false, query);
}
fn list_center(c: &Client) -> [i64; 3] {
    c.renderer.as_ref().map_or([0; 3], |renderer| {
        let position = if renderer.navigation.mode() == NavigationMode::Orbit {
            renderer.target
        } else {
            renderer.eye()
        };
        BlockCoord::at(position).into()
    })
}

fn load_page(handle: Handle, reset: bool, query: String) {
    let Some((id, cursor, request, area, revision)) = with_client(handle, |c| {
        if c.ui.common_loading.get_untracked() && !reset {
            return None;
        }
        let id = c.ui.common_world.get_untracked()?;
        let cursor = if reset {
            None
        } else {
            Some(c.ui.common_more.get_untracked()?)
        };
        let area = if query.is_empty() {
            if reset {
                Some(list_center(c))
            } else {
                c.ui.common_area.get_untracked()
            }
        } else {
            None
        };
        let revision = if reset {
            None
        } else {
            c.ui.common_revision.get_untracked()
        };
        if reset {
            c.ui.common_query.set(query.clone());
            c.ui.common_area.set(area);
            c.ui.common_more.set(None);
        }
        c.ui.common_loading.set(true);
        c.ui.common_error.set(None);
        c.common_request += 1;
        Some((id, cursor, c.common_request, area, revision))
    }) else {
        return;
    };
    spawn_local(async move {
        let mut url = if let Some([x, y, z]) = area {
            let mut url = format!("/api/shared-worlds/{id}/nearby-assemblies?x={x}&y={y}&z={z}");
            if let Some(revision) = revision {
                url.push_str(&format!("&revision={revision}"));
            }
            url
        } else {
            let mut url = format!("/api/shared-worlds/{id}/assemblies?limit=128");
            if let Some(revision) = revision {
                url.push_str(&format!("&revision={revision}"));
            }
            url
        };
        if let Some(cursor) = cursor {
            url.push_str(&format!(
                "&after={}",
                js_sys::encode_uri_component(&cursor)
                    .as_string()
                    .unwrap_or_default()
            ));
        }
        let result = json::<Page>(&url).await.map(|mut page| {
            if !query.is_empty() {
                let needle = query.to_lowercase();
                page.items.retain(|item| {
                    item.name.to_lowercase().contains(&needle)
                        || item.id.eq_ignore_ascii_case(&query)
                });
            }
            page
        });
        let retry = with_client(handle, |c| {
            if c.common_request != request
                || c.ui.common_world.get_untracked().as_deref() != Some(id.as_str())
            {
                return None;
            }
            c.ui.common_loading.set(false);
            match result {
                Ok(page) => {
                    c.common_retry_ms = 5000;
                    c.ui.common_revision.set(Some(page.revision));
                    if reset {
                        c.ui.common_assemblies.set(page.items);
                    } else {
                        c.ui.common_assemblies.update(|items| {
                            let mut seen: std::collections::HashSet<_> =
                                items.iter().map(|item| item.id.clone()).collect();
                            for item in page.items {
                                if seen.insert(item.id.clone()) {
                                    items.push(item);
                                }
                            }
                        });
                    }
                    c.ui.common_more.set(page.next);
                }
                Err(error) if transient_read(&error) => {
                    c.ui.common_error.set(Some("Construction list delayed · keeping loaded items and retrying automatically".into()));
                    let delay = c.common_retry_ms;
                    c.common_retry_ms = (delay * 2).min(60_000);
                    return Some(delay);
                }
                Err(error) => {
                    if error
                        .downcast_ref::<MetadataReadFailure>()
                        .is_some_and(|failure| matches!(failure.status, Some(401 | 403 | 404)))
                    {
                        c.ui.common_assemblies.set(Vec::new());
                        c.ui.common_more.set(None);
                    }
                    c.ui.common_error.set(Some(error.to_string()));
                }
            }
            None
        });
        if let Some(delay) = retry {
            gloo_timers::future::TimeoutFuture::new(delay).await;
            if with_client(handle, |c| {
                c.common_request == request
                    && c.ui.common_world.get_untracked().as_deref() == Some(id.as_str())
                    && !c.ui.signing_out.get_untracked()
            }) {
                load_page(handle, reset, query);
            }
        }
    });
}
pub(super) fn open(handle: Handle, assembly: String) {
    let Some(id) = with_client(handle, |c| c.ui.common_world.get_untracked()) else {
        return;
    };
    let Some(request_id) = with_client(handle, |c| {
        if c.ui.busy.get_untracked() && !c.ui.navigating.get_untracked() {
            return None;
        }
        c.restore_region_preview();
        c.navigation_request += 1;
        c.region_request += 1;
        if let Some(controller) = c.region_abort.take() {
            controller.abort();
        }
        if let Some(shared) = &mut c.shared {
            shared.loading = false;
            shared.failed_coord = None;
        }
        c.ui.navigating.set(true);
        c.ui.busy.set(true);
        c.ui.error.set(None);
        let mut loading = crate::loading::Loading::new(js_sys::Date::now());
        loading.client_stage("Finding construction", "Checking its current location…");
        c.ui.loading.set(Some(loading));
        Some(c.navigation_request)
    }) else {
        return;
    };
    crate::read_cache::request_persistence();
    let resident = with_client(handle, |c| {
        let Some(shared) = c.shared.as_ref().filter(|s| s.id == id) else {
            return false;
        };
        if !shared.fully_resident_assemblies.contains(&assembly) {
            return false;
        }
        let Some(renderer) = c.renderer.as_mut() else {
            return false;
        };
        let members = renderer
            .bricks
            .iter()
            .filter(|b| shared.assemblies.get(&b.id) == Some(&assembly))
            .collect::<Vec<_>>();
        if members.is_empty() {
            return false;
        }
        let bounds = members
            .into_iter()
            .map(|b| b.render_bounds)
            .reduce(ergo_world::Aabb::union)
            .unwrap();
        c.ui.focused_assembly.set(Some(assembly.clone()));
        c.ui.selected.set(None);
        renderer.selected = None;
        renderer.highlighted.clear();
        renderer.fit(bounds);
        c.ui.message
            .set("Focused resident construction · reused loaded geometry".into());
        c.ui.busy.set(false);
        c.ui.navigating.set(false);
        c.ui.loading.set(None);
        true
    });
    if resident {
        return;
    }
    spawn_local(async move {
        let result = json::<Location>(&format!(
            "/api/shared-worlds/{id}/assemblies/{assembly}/location"
        ))
        .await;
        if !with_client(handle, |c| {
            c.navigation_request == request_id
                && c.ui.common_world.get_untracked().as_deref() == Some(id.as_str())
        }) {
            return;
        }
        match result {
            Ok(location) => {
                if location.world_id != id || location.assembly_id != assembly {
                    with_client(handle, |c| c.ui.fail("Wrong shared construction location"));
                    return;
                }
                let position =
                    ergo_world::coordinates::internal(DVec3::from(location.position_world));
                let coord = BlockCoord::at(position);
                if with_client(handle, |c| {
                    c.shared.as_ref().is_some_and(|shared| shared.id == id)
                }) {
                    // Keep the previous scene usable until the replacement has
                    // actually arrived; selecting another row cancels this read.
                    with_client(handle, |c| {
                        c.ui.focused_assembly.set(Some(assembly.clone()))
                    });
                    request_shared_region(handle, id.clone(), coord.into(), true);
                } else {
                    open_shared(
                        handle,
                        SharedLocation {
                            world: id,
                            metadata: location.metadata,
                            coord: Some(coord),
                        },
                    );
                }
                with_client(handle, |c| {
                    c.ui.focused_assembly.set(Some(assembly));
                    if !c.ready
                        && let Some(renderer) = &mut c.renderer
                    {
                        renderer.set_navigation(NavigationMode::Orbit);
                        renderer.teleport(position);
                    }
                    c.ui.message
                        .set("Going to construction in the shared world…".into());
                });
            }
            Err(error) => with_client(handle, |c| {
                c.ui.busy.set(false);
                c.ui.fail(error);
            }),
        }
    });
}

pub(super) fn download(handle: Handle, format: &str) {
    let Some((world, assembly)) = with_client(handle, |c| {
        Some((
            c.ui.common_world.get_untracked()?,
            c.ui.focused_assembly
                .get_untracked()
                .or_else(|| c.common_binding.as_ref().map(|b| b.assembly_id.clone()))?,
        ))
    }) else {
        return;
    };
    let document = web_sys::window().unwrap().document().unwrap();
    let link = document
        .create_element("a")
        .unwrap()
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .unwrap();
    link.set_href(&format!(
        "/api/shared-worlds/{world}/assemblies/{assembly}/export?format={format}"
    ));
    link.set_download(if format == "ldraw" {
        "construction.mpd"
    } else {
        "construction.ergo.json"
    });
    link.click();
}

pub(super) fn pump(handle: Handle) {
    let recenter = with_client(handle, |c| {
        c.shared.is_some()
            && !c.ui.common_loading.get_untracked()
            && !c.ui.navigating.get_untracked()
            && c.ui.common_query.get_untracked().is_empty()
            && c.ui.common_area.get_untracked().is_some_and(|center| {
                list_center(c)
                    .into_iter()
                    .zip(center)
                    .any(|(now, then)| now.abs_diff(then) > 1)
            })
    });
    if recenter {
        refresh(handle);
    }
    let request = with_client(handle, |c| {
        let world = c.ui.common_world.get_untracked()?;
        if !c.ui.signed_in.get_untracked()
            || c.shared.is_some()
            || c.playing
            || c.ui.busy.get_untracked()
            || c.common_fenced
            || !c.ui.dirty.get_untracked()
            || !c.complete()
        {
            return None;
        }
        let mut scene = c.scene().ok()?;
        scene.ground.clear();
        let payload = serde_json::to_string(&scene).ok()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        payload.hash(&mut hasher);
        let signature = hasher.finish();
        if c.common_attempt == Some(signature) {
            return None;
        }
        c.common_attempt = Some(signature);
        c.ui.busy.set(true);
        c.ui.message
            .set("Committing edit to the common world…".into());
        Some((world, c.common_binding.clone(), scene, c.generation))
    });
    let Some((world, binding, scene, generation)) = request else {
        return;
    };
    spawn_local(async move {
        let mut uncertain = false;
        let result: anyhow::Result<Binding> = async {
            #[derive(Deserialize)]
            struct Head {
                revision: String,
            }
            let base = if let Some(b) = &binding {
                b.base_revision.clone()
            } else {
                json::<Head>(&format!("/api/shared-worlds/{world}"))
                    .await?
                    .revision
            };
            let url = if let Some(b) = &binding {
                format!(
                    "/api/shared-worlds/{world}/assemblies/{}/workspace",
                    b.assembly_id
                )
            } else {
                format!("/api/shared-worlds/{world}/assemblies")
            };
            let body = if let Some(binding) = &binding {
                let before = binding.baseline.as_ref().ok_or_else(|| {
                    anyhow::anyhow!("Reload the paged authoring workspace before editing")
                })?;
                let delta =
                    ergo_world::authoring::Delta::between(before, &scene, &binding.versions)?;
                json!({"base":base,"delta":delta})
            } else {
                let neighbor_hints =
                    ergo_world::authoring::propose_neighbors(&scene.bricks, &scene.bricks);
                json!({"base":base,"scene":scene,"neighbor_hints":neighbor_hints})
            };
            let request = if binding.is_some() {
                Request::patch(&url)
            } else {
                Request::post(&url)
            };
            uncertain = true;
            let response = request
                .header("X-Ergo-Request", "1")
                .json(&body)?
                .send()
                .await?;
            if !response.ok() {
                uncertain = response.status() >= 500;
                anyhow::bail!(response.text().await?);
            }
            let accepted: serde_json::Value = response.json().await?;
            let assembly = accepted["assembly"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Missing shared assembly receipt"))?;
            let revision = accepted["accepted"]["revision"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Missing accepted revision"))?;
            let mut read = json::<Workspace>(&format!(
                "/api/shared-worlds/{world}/assemblies/{assembly}/workspace?revision={revision}"
            ))
            .await?;
            anyhow::ensure!(
                read.binding.base_revision == revision
                    && read.binding.world_id == world
                    && read.binding.assembly_id == assembly,
                "Shared edit could not be read back"
            );
            let mut versions = binding
                .as_ref()
                .map(|b| b.versions.clone())
                .unwrap_or_default();
            versions.retain(|id, _| scene.bricks.iter().any(|b| b.id == *id));
            for (local, global) in accepted["pieces"]
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("Missing accepted piece identities"))?
            {
                let local = local.parse::<u32>()?;
                let global = global
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("Invalid piece identity"))?;
                let piece = json::<serde_json::Value>(&format!(
                    "/api/shared-worlds/{world}/pieces/{global}?revision={revision}"
                ))
                .await?;
                versions.insert(local, ergo_world::authoring::version(&piece)?);
            }
            read.binding.versions = versions;
            read.binding.baseline = Some(scene.clone());
            uncertain = false;
            Ok(read.binding)
        }
        .await;
        let committed = with_client(handle, |c| {
            if c.generation != generation {
                return None;
            }
            c.ui.busy.set(false);
            match result {
                Ok(binding) => {
                    let assembly = binding.assembly_id.clone();
                    c.common_binding = Some(binding);
                    c.ui.dirty.set(false);
                    c.ui.message.set(
                        "Committed to the common world in S3 · author attribution recorded".into(),
                    );
                    Some(assembly)
                }
                Err(error) => {
                    c.common_fenced = uncertain;
                    c.ui.message
                        .set(format!("Preview only — not confirmed in S3: {error}"));
                    if uncertain {
                        c.ui.fail("Shared outcome is uncertain. Reopen/reconcile the construction before further commits; no automatic retry was sent.");
                    }
                    None
                }
            }
        });
        refresh(handle);
        if let Some(assembly) = committed {
            open(handle, assembly);
        }
    });
}

pub(super) fn agent_handoff(handle: Handle) {
    let (position, assembly) = with_client(handle, |c| {
        let position = c
            .renderer
            .as_ref()
            .map(|r| ergo_world::coordinates::public(r.target))
            .unwrap_or_default();
        let assembly = c
            .common_binding
            .as_ref()
            .map(|b| b.assembly_id.clone())
            .or_else(|| {
                let selected = c.ui.selected.get_untracked()?.id;
                c.shared.as_ref()?.assemblies.get(&selected).cloned()
            })
            .or_else(|| c.ui.focused_assembly.get_untracked());
        (position, assembly)
    });
    let mut url = format!("/login?x={}&y={}&z={}", position.x, position.y, position.z);
    if let Some(id) = assembly {
        url.push_str(&format!("&assembly={id}"));
    }
    url.push_str("#connect");
    if let Some(window) = web_sys::window() {
        let _ = window.location().set_href(&url);
    }
}
