//! Sun, moon and the light they give, from the time of day.
//!
//! Time is in game ticks (24000 per day; 0 = sunrise, 6000 = noon), with
//! the celestial-angle easing Minecraft uses. The sun path is tilted towards
//! the south (Obsidian's choice, not Bedrock's: Bedrock's sun passes straight
//! overhead, which makes noon shadows vanish). Light colour comes from the
//! same Rayleigh/Mie atmosphere the sky shader integrates.

use glam::Vec3;

const R_EARTH: f64 = 6360e3;
const R_ATMO: f64 = 6420e3;
const BETA_R: [f64; 3] = [5.8e-6, 13.5e-6, 33.1e-6];
const BETA_M: f64 = 9e-6;
const H_R: f64 = 7994.0;
const H_M: f64 = 1200.0;
/// Ozone absorption (see sky.wgsl).
const BETA_O: [f64; 3] = [0.650e-6, 1.881e-6, 0.085e-6];

/// Sky scattering intensity of the sun and moon (shader units).
pub const SUN_INTENSITY: f32 = 20.0;
pub const MOON_INTENSITY: f32 = 0.05;

/// Sun path tilt from the zenith towards +Z (south), radians.
const TILT: f32 = 0.42;

#[derive(Clone, Copy, Debug)]
pub struct Celestial {
    pub sun_dir: Vec3,
    pub moon_dir: Vec3,
    /// Direction towards the shadow-casting light, and its irradiance.
    pub light_dir: Vec3,
    pub light_color: Vec3,
    pub light_on: bool,
    pub sun_color: Vec3,
    pub moon_color: Vec3,
    pub exposure: f32,
    pub stars: f32,
}

/// Minecraft's celestial angle (0 = noon) for a time of day in ticks.
pub fn celestial_angle(ticks: f64) -> f64 {
    let f = (ticks / 24000.0 - 0.25).rem_euclid(1.0);
    f + ((1.0 - ((f * std::f64::consts::PI).cos() + 1.0) / 2.0) - f) / 3.0
}

/// Fraction of light that crosses the atmosphere along `dir` from the ground.
pub fn transmittance(dir: Vec3) -> Vec3 {
    let d = dir.normalize().as_dvec3();
    let ro = glam::DVec3::new(0.0, R_EARTH + 200.0, 0.0);
    let b = ro.dot(d);
    let c = ro.length_squared() - R_ATMO * R_ATMO;
    let t_max = -b + (b * b - c).sqrt();
    // Below the horizon the ray crosses the planet.
    let cg = ro.length_squared() - R_EARTH * R_EARTH;
    if b < 0.0 && b * b - cg > 0.0 {
        return Vec3::ZERO;
    }
    let steps = 32;
    let dt = t_max / f64::from(steps);
    let (mut od_r, mut od_m, mut od_o) = (0.0, 0.0, 0.0);
    for i in 0..steps {
        let p = ro + d * (dt * (f64::from(i) + 0.5));
        let h = p.length() - R_EARTH;
        od_r += (-h / H_R).exp() * dt;
        od_m += (-h / H_M).exp() * dt;
        od_o += (1.0 - (h - 25000.0).abs() / 15000.0).max(0.0) * dt;
    }
    let t = |k: usize| (-(BETA_R[k] * od_r + BETA_M * 1.1 * od_m + BETA_O[k] * od_o)).exp() as f32;
    Vec3::new(t(0), t(1), t(2))
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn celestial(ticks: f64) -> Celestial {
    let a = celestial_angle(ticks) * std::f64::consts::TAU;
    let (x, y) = (-(a.sin()) as f32, a.cos() as f32);
    let sun_dir = Vec3::new(x, y * TILT.cos(), y * TILT.sin()).normalize();
    let moon_dir = -sun_dir;

    let t_sun = transmittance(sun_dir);
    let t_moon = transmittance(moon_dir);
    // Sunlight fades out just after sunset; moonlight fades in once the moon
    // is well up, so the shadow light never jumps between them.
    let sun_fade = smoothstep(-0.04, 0.06, sun_dir.y);
    let moon_fade = smoothstep(0.05, 0.2, moon_dir.y);
    let sun_light = t_sun * SUN_INTENSITY * 0.5 * sun_fade;
    let moon_light = t_moon * Vec3::new(0.55, 0.68, 1.0) * 0.22 * moon_fade;
    let (light_dir, light_color, light_on) = if sun_dir.y > -0.04 { (sun_dir, sun_light, sun_fade > 0.0) } else { (moon_dir, moon_light, moon_fade > 0.0) };

    // Brighter exposure at night so moonlit scenes stay readable (like the
    // eye adapting), never as bright as day.
    let day = smoothstep(-0.18, 0.2, sun_dir.y);
    let exposure = 4.5 + (0.75 - 4.5) * day;
    Celestial {
        sun_dir,
        moon_dir,
        light_dir,
        light_color,
        light_on,
        sun_color: t_sun * SUN_INTENSITY * 40.0,
        moon_color: t_moon * Vec3::new(0.9, 0.95, 1.0) * 1.5,
        exposure,
        stars: 1.0 - smoothstep(-0.25, 0.05, sun_dir.y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_rises_east_peaks_at_noon_sets_west() {
        let rise = celestial(0.0).sun_dir;
        let noon = celestial(6000.0).sun_dir;
        let set = celestial(12000.0).sun_dir;
        let midnight = celestial(18000.0).sun_dir;
        assert!(rise.x > 0.9 && rise.y > 0.0, "{rise}");
        assert!(noon.y > 0.85, "{noon}");
        assert!(set.x < -0.9, "{set}");
        assert!(midnight.y < -0.85, "{midnight}");
    }

    #[test]
    fn sunlight_is_white_at_noon_and_red_at_sunset() {
        let noon = transmittance(Vec3::Y);
        assert!(noon.x > 0.85 && noon.z > 0.65, "{noon}");
        let low = transmittance(Vec3::new(1.0, 0.03, 0.0));
        assert!(low.x > low.z * 3.0, "low sun is reddened: {low}");
        assert_eq!(transmittance(Vec3::new(1.0, -0.2, 0.0)), Vec3::ZERO);
    }
}
