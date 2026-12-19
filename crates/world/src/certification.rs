//! Transport for proposing, but never authorizing, a certified shared edit.
use crate::{
    Aabb, BlockCoord, Brick, JointSpec, groups::Group, physical::ConnectionMeasurements,
    validation::StaticTolerances,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "ergo-indexed-certification-1";
pub const CELL_BATCH: usize = 8;
pub const MEMBER_BATCH: usize = 64;
pub const MAX_REACTIONS: usize = 4_000_000;
pub const MAX_DRAFT_BODIES: usize = 100_000;
pub const MAX_DRAFT_BYTES: usize = 128 * 1024 * 1024;

/// Stable proof ordering independent of the server's allocation of new births.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub assembly: String,
    pub local_id: u32,
}

#[derive(Serialize, Deserialize)]
pub struct Pose {
    pub birth: String,
    pub member: Member,
    pub part: String,
    pub color: u32,
    pub rgb: Option<u32>,
    #[serde(with = "crate::coordinates::vec3")]
    pub position: glam::DVec3,
    #[serde(with = "crate::coordinates::mat3")]
    pub transform: glam::DMat3,
    pub step: u32,
}

impl Pose {
    pub fn into_body(self, measurements: &ConnectionMeasurements) -> Result<Brick> {
        let bounds = Aabb::new(self.position, self.position);
        let mut body = Brick {
            id: self.member.local_id,
            rgb: self.rgb.unwrap_or_else(|| crate::color_rgb(self.color)),
            part: self.part,
            color: self.color,
            position: self.position,
            transform: self.transform,
            bounds,
            render_bounds: bounds,
            step: self.step,
        };
        measurements.normalize_brick(&mut body)?;
        Ok(body)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Cell {
    pub coord: BlockCoord,
    pub poses: Vec<Pose>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AssemblyRules {
    pub joints: Vec<JointSpec>,
    pub anchors: Vec<u32>,
    pub groups: Vec<Group>,
}

#[derive(Serialize, Deserialize)]
pub struct ExternalJoint {
    pub a: String,
    pub b: String,
    pub spec: JointSpec,
}

#[derive(Serialize, Deserialize)]
pub struct FrozenModel {
    pub tolerances: StaticTolerances,
    pub measurements: ConnectionMeasurements,
    pub external_joints: Vec<ExternalJoint>,
}

#[derive(Serialize, Deserialize)]
pub struct InputPage<T> {
    pub revision: String,
    pub data: T,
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
