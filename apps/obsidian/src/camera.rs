//! Free-flying camera using Bedrock's orientation conventions.
//!
//! Yaw is in degrees, 0 facing south (+Z), increasing clockwise seen from
//! above (90 = west, 180 = north, 270 = east). Pitch is in degrees, positive
//! looking down. Position is kept in f64 so precision holds far from the
//! origin; rendering uses camera-relative coordinates.

use glam::{DVec3, Mat4, Vec3};

pub struct Camera {
    pub position: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y_degrees: f32,
}

impl Camera {
    pub fn new(position: DVec3, yaw: f32, pitch: f32) -> Self {
        Self { position, yaw, pitch, fov_y_degrees: 70.0 }
    }

    pub fn forward(&self) -> Vec3 {
        let (y, p) = (self.yaw.to_radians(), self.pitch.to_radians());
        Vec3::new(-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos())
    }

    /// Horizontal forward and right vectors, for walking.
    pub fn flat_axes(&self) -> (Vec3, Vec3) {
        let y = self.yaw.to_radians();
        let forward = Vec3::new(-y.sin(), 0.0, y.cos());
        let right = Vec3::new(-forward.z, 0.0, forward.x);
        (forward, right)
    }

    pub fn look(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw + dx).rem_euclid(360.0);
        self.pitch = (self.pitch + dy).clamp(-89.9, 89.9);
    }

    /// View-projection for camera-relative positions: reverse-Z infinite
    /// perspective, Y flipped for Vulkan's clip space.
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let view = Mat4::look_to_rh(Vec3::ZERO, self.forward(), Vec3::Y);
        let mut proj = Mat4::perspective_infinite_reverse_rh(self.fov_y_degrees.to_radians(), aspect, 0.05);
        proj.y_axis.y = -proj.y_axis.y;
        proj * view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_yaw_convention() {
        let mut c = Camera::new(DVec3::ZERO, 0.0, 0.0);
        assert!((c.forward() - Vec3::Z).length() < 1e-5, "yaw 0 faces south");
        c.yaw = 90.0;
        assert!((c.forward() - Vec3::NEG_X).length() < 1e-5, "yaw 90 faces west");
        c.yaw = 0.0;
        c.pitch = 90.0;
        assert!((c.forward() - Vec3::NEG_Y).length() < 1e-5, "positive pitch looks down");
        let (f, r) = Camera::new(DVec3::ZERO, 0.0, 0.0).flat_axes();
        assert!((f - Vec3::Z).length() < 1e-5 && (r - Vec3::NEG_X).length() < 1e-5, "facing south, right is west");
    }
}
