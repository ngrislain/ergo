//! Build a proof locally from a complete, streamed server draft.
use super::*;
use ergo_world::{
    Brick, JointSpec,
    certification::{self, DraftHeader, DraftRecord, StabilityProof},
};

#[derive(Default)]
struct Draft {
    header: Option<DraftHeader>,
    bricks: Vec<Brick>,
    joints: Vec<JointSpec>,
    anchors: Vec<u32>,
    complete: bool,
    sparse_equilibrium: bool,
}

impl Draft {
    fn push(&mut self, record: DraftRecord, base: &str) -> Result<()> {
        ensure!(!self.complete, "Extra data after the validation draft");
        if self.header.is_none() {
            let DraftRecord::Header(header) = record else {
                anyhow::bail!("Missing validation draft header");
            };
            ensure!(
                header.format == certification::FORMAT && header.base_revision == base,
                "Validation draft protocol or revision mismatch"
            );
            cid(&header.draft)?;
            ensure!(
                header.body_count <= certification::MAX_DRAFT_BODIES
                    && header.joint_count <= header.body_count * 12
                    && header.anchor_count <= header.body_count,
                "Validation draft counts exceed client limits"
            );
            self.header = Some(header);
            return Ok(());
        }
        let header = self.header.as_ref().unwrap();
        match record {
            DraftRecord::Header(_) => anyhow::bail!("Duplicate validation draft header"),
            DraftRecord::Brick(brick) => {
                ensure!(
                    self.bricks.len() < header.body_count
                        && brick.id as usize == self.bricks.len() + 1,
                    "Missing, extra or out-of-order validation body"
                );
                self.bricks.push(brick);
            }
            DraftRecord::Joint(joint) => {
                ensure!(
                    self.bricks.len() == header.body_count
                        && self.joints.len() < header.joint_count,
                    "Extra or out-of-order validation joint"
                );
                self.joints.push(joint);
            }
            DraftRecord::Anchor(anchor) => {
                ensure!(
                    self.bricks.len() == header.body_count
                        && self.joints.len() == header.joint_count
                        && self.anchors.len() < header.anchor_count,
                    "Extra or out-of-order validation anchor"
                );
                self.anchors.push(anchor);
            }
            DraftRecord::Complete => {
                ensure!(
                    self.bricks.len() == header.body_count
                        && self.joints.len() == header.joint_count
                        && self.anchors.len() == header.anchor_count,
                    "Incomplete validation draft"
                );
                self.complete = true;
            }
        }
        Ok(())
    }

    async fn read(mut response: reqwest::Response, base: &str) -> Result<Self> {
        ensure!(
            response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .is_some_and(|value| value == certification::CONTENT_TYPE),
            "Unexpected content type for validation draft"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= certification::MAX_DRAFT_BYTES as u64),
            "Validation draft exceeds 128 MiB"
        );
        let mut draft = Self {
            sparse_equilibrium: response
                .headers()
                .get(certification::SPARSE_EQUILIBRIUM_HEADER)
                .is_some_and(|value| value == "1"),
            ..Self::default()
        };
        let mut line = Vec::new();
        let mut received = 0usize;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            received = received.saturating_add(chunk.len());
            ensure!(
                received <= certification::MAX_DRAFT_BYTES,
                "Validation draft exceeds 128 MiB"
            );
            for fragment in chunk.split_inclusive(|&byte| byte == b'\n') {
                line.extend_from_slice(fragment);
                if fragment.last() == Some(&b'\n') {
                    draft.push(serde_json::from_slice(&line)?, base)?;
                    line.clear();
                }
            }
        }
        ensure!(
            line.is_empty() && draft.complete,
            "Validation draft stream ended before completion"
        );
        Ok(draft)
    }

    fn prove(self) -> Result<(String, StabilityProof)> {
        let header = self.header.context("Validation draft has no header")?;
        let proof = ergo_world::validation::prove_publication_with_encoding(
            &self.bricks,
            self.joints,
            &self.anchors,
            header.tolerances,
            &header.measurements,
            self.sparse_equilibrium,
        )
        .context("Local validation did not certify this edit; it was not submitted")?;
        Ok((header.draft, proof))
    }
}

impl Publisher {
    pub(crate) async fn certify_edit(
        &self,
        endpoint: &str,
        edit: Value,
        base: &str,
    ) -> Result<(String, StabilityProof)> {
        let method = Method::POST;
        let (response, route, started) = self
            .send_request(&method, endpoint, Some(edit), None)
            .await?;
        if !response.status().is_success() {
            Self::read_response(response, &method, route, started).await?;
            anyhow::bail!("Validation draft request did not return a draft");
        }
        let draft = Draft::read(response, base).await?;
        debug(format_args!(
            "client.validation.start bodies={}",
            draft.bricks.len()
        ));
        let solver_started = Instant::now();
        let result = tokio::task::spawn_blocking(move || draft.prove()).await?;
        debug(format_args!(
            "client.validation.finish ok={} elapsed_ms={}",
            result.is_ok(),
            solver_started.elapsed().as_millis()
        ));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::header, routing::post};

    #[tokio::test]
    async fn native_client_requires_a_complete_revision_pinned_stream() {
        let base = "a".repeat(64);
        let ticket = "b".repeat(64);
        let record = DraftRecord::Header(DraftHeader {
            format: certification::FORMAT.into(),
            draft: ticket.clone(),
            base_revision: base.clone(),
            body_count: 0,
            joint_count: 0,
            anchor_count: 0,
            tolerances: Default::default(),
            measurements: Default::default(),
        });
        let header_line = serde_json::to_string(&record).unwrap();
        let complete = format!(
            "{}\n{}\n",
            header_line,
            serde_json::to_string(&DraftRecord::Complete).unwrap(),
        );
        let incomplete = format!("{header_line}\n");
        let app = Router::new()
            .route(
                "/valid/workspace/certification",
                post(move || async move {
                    (
                        [(header::CONTENT_TYPE, certification::CONTENT_TYPE)],
                        complete,
                    )
                }),
            )
            .route(
                "/incomplete/workspace/certification",
                post(move || async move {
                    (
                        [(header::CONTENT_TYPE, certification::CONTENT_TYPE)],
                        incomplete,
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let publisher = Publisher::new(&format!("http://{addr}/"), None).unwrap();
        let (draft, proof) = publisher
            .certify_edit("/valid/workspace/certification", Value::Null, &base)
            .await
            .unwrap();
        assert_eq!(draft, ticket);
        assert!(proof.cases.is_empty());
        let error = publisher
            .certify_edit("/incomplete/workspace/certification", Value::Null, &base)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("before completion"));
        let error = publisher
            .certify_edit(
                "/valid/workspace/certification",
                Value::Null,
                &"c".repeat(64),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("revision mismatch"));
        server.abort();
    }
}
