//! Sub-chunk meshing.
//!
//! Each non-empty sub-chunk becomes one [`SectionMesh`]: a vertex list and an
//! index list whose first `opaque_indices` entries are drawn by the opaque
//! (alpha-tested) pipeline and the rest by the translucent one.
//!
//! Shading is directional face brightness times per-vertex ambient
//! occlusion times smooth sky/block light (see [`light`]).

pub mod entity;
pub mod light;
mod mesher;
mod vertex;

pub use mesher::{Neighborhood, mesh_section, section_light};
pub use vertex::{SectionMesh, Vertex};
