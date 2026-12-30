//! Sub-chunk meshing.
//!
//! Each non-empty sub-chunk becomes one [`SectionMesh`]: a vertex list and an
//! index list whose first `opaque_indices` entries are drawn by the opaque
//! (alpha-tested) pipeline and the rest by the translucent one.
//!
//! Shading is directional face brightness times per-vertex ambient
//! occlusion. Bedrock's sky and block light are not implemented yet, so
//! enclosed spaces are not darkened.

mod mesher;
mod vertex;

pub use mesher::{Neighborhood, mesh_section};
pub use vertex::{SectionMesh, Vertex};
