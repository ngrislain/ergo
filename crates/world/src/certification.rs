//! Transport for proposing, but never authorizing, a certified shared edit.
use crate::{Brick, JointSpec, physical::ConnectionMeasurements, validation::StaticTolerances};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "ergo-edit-certification-1";
pub const CONTENT_TYPE: &str = "application/x-ndjson";
pub const SPARSE_EQUILIBRIUM_HEADER: &str = "ergo-sparse-equilibrium";
pub const MAX_REACTIONS: usize = 4_000_000;
pub const MAX_DRAFT_BODIES: usize = 100_000;
pub const MAX_DRAFT_BYTES: usize = 128 * 1024 * 1024;

/// Counts and frozen inputs for the bounded stream that follows. Drafts do
/// not publish objects or authorize changes to the world.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftHeader {
    pub format: String,
    pub draft: String,
    pub base_revision: String,
    pub body_count: usize,
    pub joint_count: usize,
    pub anchor_count: usize,
    pub tolerances: StaticTolerances,
    pub measurements: ConnectionMeasurements,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum DraftRecord {
    Header(DraftHeader),
    Brick(Brick),
    Joint(JointSpec),
    Anchor(u32),
    Complete,
}

/// One result per canonical component and load case, in that order.
/// Compression uses sparse contact/ground column values and zero joint loads.
/// Sparse equilibrium omits zeroes from the same columns as dense equilibrium.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "reactions", rename_all = "snake_case")]
pub enum LoadEvidence {
    Compression(Vec<(u32, f64)>),
    Equilibrium(Vec<f64>),
    SparseEquilibrium(Vec<(u32, f64)>),
}

impl LoadEvidence {
    pub(crate) fn reaction_count(&self) -> usize {
        match self {
            Self::Compression(reactions) | Self::SparseEquilibrium(reactions) => reactions.len(),
            Self::Equilibrium(reactions) => reactions.len(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StabilityProof {
    pub cases: Vec<LoadEvidence>,
}

impl StabilityProof {
    pub fn check_limits(&self, bodies: usize) -> Result<()> {
        ensure!(
            self.cases.len() <= bodies.saturating_mul(crate::shake::SAMPLES as usize + 1),
            "Too many stability load cases"
        );
        let mut count = 0usize;
        for evidence in &self.cases {
            count = count.saturating_add(evidence.reaction_count());
            ensure!(
                count <= MAX_REACTIONS,
                "Stability proof exceeds its reaction budget"
            );
        }
        Ok(())
    }
}
