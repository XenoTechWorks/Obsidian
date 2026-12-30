/// One mesh vertex, 20 bytes.
///
/// Positions are in 1/16-block units relative to the section's minimum
/// corner (0..=256 per axis), so sub-block shapes stay exact and large world
/// coordinates never lose float precision: the shader adds the section's
/// camera-relative origin.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vertex {
    pub pos: [u16; 3],
    /// Texture array layer.
    pub layer: u16,
    /// Texture coordinates in 1/16 of the texture (0..=16).
    pub uv: [u8; 2],
    /// Ambient occlusion 0..=255 (255 = unoccluded).
    pub ao: u8,
    /// Material bits, see the `FLAG_*` constants in the mesher.
    pub flags: u8,
    /// RGBA multiplier (biome tint, liquid alpha).
    pub color: [u8; 4],
    /// Smooth sky light and block light, level x 17 (0..=255).
    pub light: [u8; 2],
    /// Face normal: 0 up, 1 down, 2 north, 3 south, 4 east, 5 west,
    /// 6 plant (lit like an upward face, two-sided).
    pub normal: u8,
    pub pad: u8,
}

const _: () = assert!(std::mem::size_of::<Vertex>() == 20);

pub const NORMAL_PLANT: u8 = 6;

impl Vertex {
    /// Raw bytes for upload.
    pub fn slice_as_bytes(v: &[Vertex]) -> &[u8] {
        // SAFETY: Vertex is repr(C), 20 bytes, made only of integer fields
        // with no padding (checked by the size assertion above).
        unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SectionMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Indices `[0, opaque_indices)` are opaque; the rest translucent.
    pub opaque_indices: u32,
}

impl SectionMesh {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn translucent_indices(&self) -> u32 {
        self.indices.len() as u32 - self.opaque_indices
    }

    pub fn index_bytes(&self) -> &[u8] {
        // SAFETY: u32 has no padding and any byte pattern is valid to read.
        unsafe { std::slice::from_raw_parts(self.indices.as_ptr().cast::<u8>(), std::mem::size_of_val(self.indices.as_slice())) }
    }
}
