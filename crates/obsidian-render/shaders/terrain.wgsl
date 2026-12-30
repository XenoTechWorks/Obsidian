// Terrain shading: texture array sample x vertex colour x baked shade,
// blended toward the sky colour with distance.

struct Push {
    view_proj: mat4x4<f32>,
    // Section minimum corner relative to the camera (xyz).
    origin: vec4<f32>,
    fog_color: vec4<f32>,
    // x = fog start, y = fog end (blocks, horizontal distance).
    fog: vec4<f32>,
};

var<immediate> pc: Push;

@group(0) @binding(0) var tex: texture_2d_array<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsIn {
    @location(0) pos_layer: vec4<u32>,
    @location(1) uv_shade_flags: vec4<u32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) color: vec4<f32>,
    @location(3) dist: f32,
    @location(4) @interpolate(flat) flags: u32,
    // Face light x ambient occlusion.
    @location(5) shade: f32,
};

// Vertex colours (biome tints) are sRGB values; the texture is sampled
// from an sRGB image, so shading happens in linear space.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let rel = pc.origin.xyz + vec3<f32>(v.pos_layer.xyz) / 16.0;
    var o: VsOut;
    o.clip = pc.view_proj * vec4<f32>(rel, 1.0);
    o.uv = vec2<f32>(v.uv_shade_flags.xy) / 16.0;
    o.layer = v.pos_layer.w;
    o.shade = f32(v.uv_shade_flags.z) / 255.0;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.dist = length(rel.xz);
    o.flags = v.uv_shade_flags.w;
    return o;
}

fn apply_fog(rgb: vec3<f32>, dist: f32) -> vec3<f32> {
    let f = clamp((dist - pc.fog.x) / max(pc.fog.y - pc.fog.x, 0.001), 0.0, 1.0);
    return mix(rgb, pc.fog_color.rgb, f);
}

// Vertex flag: the texture's alpha is an overlay mask (grass block sides).
// Where alpha is set the pixel takes the tint; elsewhere it keeps its own
// colour, and the face is always opaque.
const FLAG_OVERLAY: u32 = 2u;

@fragment
fn fs_opaque(i: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    if (i.flags & FLAG_OVERLAY) != 0u {
        let rgb = mix(t.rgb, t.rgb * i.color.rgb, t.a);
        return vec4<f32>(apply_fog(rgb * i.shade, i.dist), 1.0);
    }
    if t.a < 0.5 {
        discard;
    }
    return vec4<f32>(apply_fog(t.rgb * i.color.rgb * i.shade, i.dist), 1.0);
}

@fragment
fn fs_translucent(i: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    return vec4<f32>(apply_fog(t.rgb * i.color.rgb * i.shade, i.dist), t.a * i.color.a);
}
