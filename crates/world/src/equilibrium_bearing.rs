//! Encode constructive compression reactions in canonical contact columns.
//! Both this representation and general solver output use WitnessVerifier.
use super::*;
use std::collections::BTreeMap;

pub(crate) struct BearingReaction {
    pub upper: usize,
    pub lower: Option<usize>,
    pub projected: DVec2,
    pub mass: f64,
}

struct Patch {
    column: usize,
    min: DVec2,
    max: DVec2,
}

impl Patch {
    fn corner_weights(&self, point: DVec2) -> Option<[f64; 4]> {
        let span = self.max - self.min;
        if span.min_element() <= 0. {
            return None;
        }
        let normalized = (point - self.min) / span;
        if normalized.min_element() < -1e-10 || normalized.max_element() > 1. + 1e-10 {
            return None;
        }
        let DVec2 { x, y } = normalized.clamp(DVec2::ZERO, DVec2::ONE);
        Some([(1. - x) * (1. - y), x * (1. - y), x * y, (1. - x) * y])
    }
}

/// Convert an interior pressure point to nonnegative reactions on the four
/// canonical corners of the real contact. The independent check below covers
/// rounding, overlapping patches and any differences in bearing elevations.
pub(crate) fn compression_witness(
    problem: &dyn ProblemInput,
    bearings: &[BearingReaction],
    workspace: &mut dyn SolverWorkspace,
    remaining: usize,
) -> Result<Vec<(u32, f64)>> {
    let layout = Layout::of_input(problem);
    let origin = problem.body(0)?.bounds.center();
    let project = |p| {
        problem
            .load()
            .project(crate::physical::to_meters(p - origin))
    };
    let mut contacts = HashMap::<(usize, usize), Vec<Patch>>::new();
    for i in 0..problem.size().contacts {
        let contact = problem.contact(i)?;
        contacts
            .entry((contact.upper, contact.lower))
            .or_default()
            .push(Patch {
                column: layout.contact + i * 4,
                min: project(contact.patch.min),
                max: project(contact.patch.max),
            });
    }
    let mut ground = HashMap::<usize, Vec<(usize, DVec2)>>::new();
    for i in 0..problem.size().supports {
        let (body, point) = problem.support(i)?;
        ground
            .entry(body)
            .or_default()
            .push((layout.support + i, project(point)));
    }
    let mut reactions = BTreeMap::<u32, f64>::new();
    let mut add = |column, force| -> Result<()> {
        if force != 0. {
            *reactions.entry(u32::try_from(column)?).or_default() += force;
            ensure!(
                reactions.len() <= remaining,
                "Stability proof exceeds its reaction budget"
            );
        }
        Ok(())
    };
    for bearing in bearings {
        let force = bearing.mass * crate::physical::GRAVITY_M_S2;
        match bearing.lower {
            Some(lower) => {
                let (column, weights) = contacts
                    .get(&(bearing.upper, lower))
                    .into_iter()
                    .flatten()
                    .find_map(|patch| {
                        patch
                            .corner_weights(bearing.projected)
                            .map(|w| (patch.column, w))
                    })
                    .context("Compression reaction does not map to a canonical bearing patch")?;
                for (offset, weight) in weights.into_iter().enumerate() {
                    add(column + offset, force * weight)?;
                }
            }
            None => {
                let (column, _) = ground
                    .get(&bearing.upper)
                    .into_iter()
                    .flatten()
                    .find(|(_, point)| (*point - bearing.projected).abs().max_element() <= 1e-12)
                    .context("Compression reaction does not map to a canonical ground point")?;
                add(*column, force)?;
            }
        }
    }
    let reactions = reactions.into_iter().collect::<Vec<_>>();
    verify_compression_witness(problem, &reactions, workspace)?;
    Ok(reactions)
}

pub(crate) fn verify_compression_witness(
    problem: &dyn ProblemInput,
    reactions: &[(u32, f64)],
    workspace: &mut dyn SolverWorkspace,
) -> Result<Certificate> {
    validate_problem_input(problem)?;
    let layout = Layout::of_input(problem);
    ensure!(
        reactions.windows(2).all(|pair| pair[0].0 < pair[1].0)
            && reactions.iter().all(|&(column, force)| {
                (layout.contact..layout.anchor).contains(&(column as usize))
                    && force.is_finite()
                    && force > 0.
            }),
        "Compression witness contains an invalid or duplicate contact reaction"
    );
    let witness = SparseReactions {
        columns: layout.columns,
        reactions,
    };
    let verifier = WitnessVerifier::new(problem, workspace.verifier_state_mut())?;
    verifier.verify(problem, &witness, &layout, None, workspace.verifier_state())
}

struct SparseReactions<'a> {
    columns: usize,
    reactions: &'a [(u32, f64)],
}

impl ReactionRead for SparseReactions<'_> {
    fn reaction_len(&self) -> usize {
        self.columns
    }

    fn read_reactions(&self, start: usize, out: &mut [f64]) -> Result<()> {
        let end = start
            .checked_add(out.len())
            .context("Reaction range overflow")?;
        ensure!(end <= self.columns, "Reaction range is absent");
        out.fill(0.);
        let first = self
            .reactions
            .partition_point(|&(column, _)| (column as usize) < start);
        for &(column, force) in &self.reactions[first..] {
            let column = column as usize;
            if column >= end {
                break;
            }
            out[column - start] = force;
        }
        Ok(())
    }
}
