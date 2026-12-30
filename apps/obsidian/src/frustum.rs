//! View-frustum culling against camera-relative boxes.

use glam::{Mat4, Vec3, Vec4};

pub struct Frustum {
    planes: [Vec4; 4],
}

impl Frustum {
    /// Side planes of a view-projection matrix (Gribb-Hartmann). The near
    /// plane is omitted (boxes behind the camera are caught by the sides at
    /// any useful field of view) and the far plane is at infinity.
    pub fn new(m: Mat4) -> Self {
        let r = |i| m.row(i);
        let planes = [r(3) + r(0), r(3) - r(0), r(3) + r(1), r(3) - r(1)];
        Self { planes: planes.map(|p| p / p.truncate().length()) }
    }

    pub fn intersects_box(&self, min: Vec3, max: Vec3) -> bool {
        self.planes.iter().all(|p| {
            let n = p.truncate();
            // Corner farthest along the plane normal.
            let v = Vec3::new(if n.x >= 0.0 { max.x } else { min.x }, if n.y >= 0.0 { max.y } else { min.y }, if n.z >= 0.0 { max.z } else { min.z });
            n.dot(v) + p.w >= 0.0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;

    #[test]
    fn culls_behind_and_keeps_ahead() {
        let cam = Camera::new(glam::DVec3::ZERO, 0.0, 0.0); // facing +Z
        let f = Frustum::new(cam.view_proj(16.0 / 9.0));
        assert!(f.intersects_box(Vec3::new(-1.0, -1.0, 10.0), Vec3::new(1.0, 1.0, 12.0)));
        assert!(!f.intersects_box(Vec3::new(-1.0, -1.0, -12.0), Vec3::new(1.0, 1.0, -10.0)));
        assert!(!f.intersects_box(Vec3::new(100.0, -1.0, 1.0), Vec3::new(102.0, 1.0, 3.0)));
    }
}
