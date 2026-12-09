//! Reproducible horizontal accelerations shared by the load certificate and the
//! time-stepped small-shake diagnostic.
use glam::DVec2;

pub(crate) const SEED: u64 = 42;
pub(crate) const PEAK_ACCELERATION_G: f64 = 0.01;
pub(crate) const SAMPLES: u32 = 30;
pub(crate) const INTERVAL_S: f64 = 0.1;

/// Return the X/Z acceleration in m/s² for one sample interval.
pub(crate) fn horizontal_acceleration(seed: u64, index: u64, peak_g: f64) -> DVec2 {
    fn mixed(mut n: u64) -> f64 {
        n = n.wrapping_add(0x9e3779b97f4a7c15);
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((n ^ (n >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    let first = seed.wrapping_add(index.wrapping_mul(2));
    let phase = mixed(first) * std::f64::consts::TAU;
    let radius = mixed(first.wrapping_add(1)).sqrt() * peak_g * crate::physical::GRAVITY_M_S2;
    DVec2::new(phase.cos() * radius, phase.sin() * radius)
}
