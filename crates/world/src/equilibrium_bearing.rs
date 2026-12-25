//! Encode constructive compression reactions in canonical contact columns.
//! Both this representation and general solver output use WitnessVerifier.
use super::*;
use std::collections::BTreeMap;

const MAX_SOLVE_BODIES: usize = 25_000;
const MAX_SOLVE_COLUMNS: usize = 225_000;

struct BodyLoad {
    center: DVec3,
    mass: f64,
    // Mass-weighted offset from this body's center, in kg m.
    offset: DVec3,
}

fn body_loads(problem: &dyn ProblemInput) -> Result<Vec<BodyLoad>> {
    (0..problem.size().bodies)
        .map(|body| {
            Ok(BodyLoad {
                center: problem.body(body)?.bounds.center(),
                mass: problem.mass(body)?,
                offset: DVec3::ZERO,
            })
        })
        .collect()
}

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

/// Solve the contact-only problem without choosing a bearing at each brick
/// greedily. All contact forces have the same ray, so each body needs one
/// force-balance equation and two projected moment equations. This local
/// candidate still has to pass the canonical six-equation witness verifier.
pub(crate) fn solve_compression_witness(
    problem: &dyn ProblemInput,
    workspace: &mut dyn SolverWorkspace,
    remaining: usize,
) -> Result<Vec<(u32, f64)>> {
    let layout = bearing_solve_layout(problem)?;
    let (status, reactions) =
        solve_contact_reactions(problem, &layout, &body_loads(problem)?, remaining)?;
    verify_compression_witness(problem, &reactions, workspace)
        .with_context(|| format!("Compression solve stopped with {status:?}"))?;
    Ok(reactions)
}

fn bearing_solve_layout(problem: &dyn ProblemInput) -> Result<Layout> {
    let size = problem.size();
    let layout = Layout::of_input(problem);
    let columns = layout.anchor - layout.contact;
    ensure!(
        size.bodies <= MAX_SOLVE_BODIES && (1..=MAX_SOLVE_COLUMNS).contains(&columns),
        "Compression solve budget exceeded ({} bodies, {columns} reactions)",
        size.bodies
    );
    Ok(layout)
}

fn solve_contact_reactions(
    problem: &dyn ProblemInput,
    layout: &Layout,
    loads: &[BodyLoad],
    remaining: usize,
) -> Result<(SolverStatus, Vec<(u32, f64)>)> {
    let size = problem.size();
    let columns = layout.anchor - layout.contact;
    let force_unit = input::force_unit(problem)?;
    let load = problem.load();
    let balances = size.bodies * 3;
    let rows = balances + columns;
    let mut rhs = vec![0.; rows];
    let mass_unit = crate::physical::GRAVITY_M_S2 / force_unit;
    for (body, body_load) in loads.iter().enumerate() {
        let moment = load.project(body_load.offset) * (mass_unit / 0.008);
        rhs[body * 3..body * 3 + 3].copy_from_slice(&[
            body_load.mass * mass_unit,
            moment.x,
            moment.y,
        ]);
    }
    let mut triplets = (Vec::new(), Vec::new(), Vec::new());
    let mut has_bearing = vec![false; size.bodies];
    let mut balance = |column, body: usize, at, sign| {
        has_bearing[body] = true;
        let point = load.project(crate::physical::to_meters(at - loads[body].center)) / 0.008;
        for (axis, value) in [1., point.x, point.y].into_iter().enumerate() {
            triplets.0.push(body * 3 + axis);
            triplets.1.push(column);
            triplets.2.push(sign * value);
        }
    };
    for i in 0..size.contacts {
        let contact = problem.contact(i)?;
        let p = contact.patch;
        for (corner, (x, z)) in [
            (p.min.x, p.min.z),
            (p.max.x, p.min.z),
            (p.max.x, p.max.z),
            (p.min.x, p.max.z),
        ]
        .into_iter()
        .enumerate()
        {
            let at = DVec3::new(x, p.min.y, z);
            balance(i * 4 + corner, contact.upper, at, 1.);
            balance(i * 4 + corner, contact.lower, at, -1.);
        }
    }
    for i in 0..size.supports {
        let (body, at) = problem.support(i)?;
        balance(size.contacts * 4 + i, body, at, 1.);
    }
    if let Some(body) = loads
        .iter()
        .zip(has_bearing)
        .position(|(load, bearing)| load.mass > 0. && !bearing)
    {
        let brick = problem.body(body)?;
        anyhow::bail!(
            "Brick {} ({}) has load but no bearing",
            brick.id,
            brick.part
        );
    }
    for column in 0..columns {
        triplets.0.push(balances + column);
        triplets.1.push(column);
        triplets.2.push(-1.);
    }
    let (row, column, value) = triplets;
    let a = CscMatrix::new_from_triplets(rows, columns, row, column, value);
    let diagonal = (0..columns).collect::<Vec<_>>();
    let p = CscMatrix::new_from_triplets(
        columns,
        columns,
        diagonal.clone(),
        diagonal,
        vec![1e-4; columns],
    );
    let q = vec![0.; columns];
    let cones = [ZeroConeT(balances), NonnegativeConeT(columns)];
    let settings = DefaultSettingsBuilder::default()
        .verbose(false)
        .max_iter(80)
        .tol_feas(1e-10)
        .build()
        .map_err(|e| anyhow::anyhow!("Compression solver settings: {e:?}"))?;
    let mut solver = DefaultSolver::new(&p, &q, &a, &rhs, &cones, settings)
        .map_err(|e| anyhow::anyhow!("Compression problem: {e:?}"))?;
    solver.solve();
    let mut reactions = Vec::new();
    for (i, &force) in solver.solution.x.iter().enumerate() {
        ensure!(
            force.is_finite(),
            "Compression solver returned a nonfinite force"
        );
        if force > 0. {
            reactions.push((u32::try_from(layout.contact + i)?, force * force_unit));
            ensure!(
                reactions.len() <= remaining,
                "Stability proof exceeds its reaction budget"
            );
        }
    }
    Ok((solver.solution.status, reactions))
}

/// Pass loads on joint-only leaves to their sole surviving neighbour before
/// solving for bearings. The resulting dense witness uses the ordinary joint
/// and contact columns; the verifier still checks every original body and joint.
pub(super) fn solve_joint_bearing_witness(
    problem: &dyn ProblemInput,
    workspace: &mut dyn SolverWorkspace,
    remaining: usize,
) -> Result<(Certificate, Vec<f64>)> {
    use crate::physical::{GRAVITY_M_S2, to_meters};
    let size = problem.size();
    ensure!(
        size.joints > 0 && size.anchors == 0,
        "No joint-only bearing reduction"
    );
    let layout = bearing_solve_layout(problem)?;
    ensure!(
        layout.columns <= remaining,
        "Stability proof exceeds its reaction budget"
    );

    let mut has_bearing = vec![false; size.bodies];
    for i in 0..size.contacts {
        let contact = problem.contact(i)?;
        has_bearing[contact.lower] = true;
        has_bearing[contact.upper] = true;
    }
    for i in 0..size.supports {
        has_bearing[problem.support(i)?.0] = true;
    }
    let mut neighbours = vec![Vec::new(); size.bodies];
    for i in 0..size.joints {
        let joint = problem.joint(i)?;
        if joint.break_force.unwrap_or(0.) > 0. || joint.break_torque.unwrap_or(0.) > 0. {
            let a = input::body_index(problem, joint.a)?;
            let b = input::body_index(problem, joint.b)?;
            neighbours[a].push((b, i, -1.));
            neighbours[b].push((a, i, 1.));
        }
    }
    let mut degree: Vec<_> = neighbours.iter().map(Vec::len).collect();
    let mut leaves: Vec<_> = (0..size.bodies)
        .filter(|&body| !has_bearing[body] && degree[body] == 1)
        .collect();
    ensure!(!leaves.is_empty(), "No joint-only leaves to reduce");

    let mut witness = vec![0.; layout.columns];
    let mut loads = body_loads(problem)?;
    let acceleration = problem.load().reaction_direction() * GRAVITY_M_S2;
    while let Some(body) = leaves.pop() {
        if degree[body] != 1 {
            continue;
        }
        let &(parent, index, sign) = neighbours[body]
            .iter()
            .find(|&&(other, _, _)| degree[other] != 0)
            .context("Joint-only leaf is missing its remaining neighbour")?;
        let joint = problem.joint(index)?;
        let BodyLoad {
            center,
            mass,
            offset,
        } = loads[body];
        let force = acceleration * (sign * mass);
        let torque = (offset + to_meters(center - joint.anchor) * mass).cross(acceleration * sign);
        let column = layout.joint + index * 6;
        witness[column..column + 3].copy_from_slice(&force.to_array());
        witness[column + 3..column + 6].copy_from_slice(&torque.to_array());

        let parent_load = &mut loads[parent];
        parent_load.mass += mass;
        parent_load.offset += offset + to_meters(center - parent_load.center) * mass;
        loads[body].mass = 0.;
        loads[body].offset = DVec3::ZERO;
        degree[body] = 0;
        degree[parent] -= 1;
        if !has_bearing[parent] && degree[parent] == 1 {
            leaves.push(parent);
        }
    }
    let (status, reactions) =
        solve_contact_reactions(problem, &layout, &loads, layout.anchor - layout.contact)?;
    for (column, force) in reactions {
        witness[column as usize] = force;
    }
    let certificate = verify_witness(problem, &witness, workspace)
        .with_context(|| format!("Joint and bearing solve stopped with {status:?}"))?;
    Ok((certificate, witness))
}

pub(crate) fn verify_compression_witness(
    problem: &dyn ProblemInput,
    reactions: &[(u32, f64)],
    workspace: &mut dyn SolverWorkspace,
) -> Result<Certificate> {
    verify_sparse_witness(problem, reactions, workspace, true)
}

pub(crate) fn verify_sparse_equilibrium_witness(
    problem: &dyn ProblemInput,
    reactions: &[(u32, f64)],
    workspace: &mut dyn SolverWorkspace,
) -> Result<Certificate> {
    verify_sparse_witness(problem, reactions, workspace, false)
}

fn verify_sparse_witness(
    problem: &dyn ProblemInput,
    reactions: &[(u32, f64)],
    workspace: &mut dyn SolverWorkspace,
    compression: bool,
) -> Result<Certificate> {
    validate_problem_input(problem)?;
    let layout = Layout::of_input(problem);
    check_sparse_reactions(&layout, reactions, compression)?;
    let witness = SparseReactions {
        columns: layout.columns,
        reactions,
    };
    let verifier = WitnessVerifier::new(problem, workspace.verifier_state_mut())?;
    verifier.verify(problem, &witness, &layout, None, workspace.verifier_state())
}

pub(super) fn check_sparse_reactions(
    layout: &Layout,
    reactions: &[(u32, f64)],
    compression: bool,
) -> Result<()> {
    let columns = if compression {
        layout.contact..layout.anchor
    } else {
        0..layout.columns
    };
    ensure!(
        reactions.windows(2).all(|pair| pair[0].0 < pair[1].0)
            && reactions.iter().all(|&(column, force)| {
                columns.contains(&(column as usize))
                    && force.is_finite()
                    && if compression { force > 0. } else { force != 0. }
            }),
        "Sparse witness contains an invalid or duplicate reaction"
    );
    Ok(())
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
