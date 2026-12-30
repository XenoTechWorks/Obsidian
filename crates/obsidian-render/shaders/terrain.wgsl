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
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let rel = pc.origin.xyz + vec3<f32>(v.pos_layer.xyz) / 16.0;
    var o: VsOut;
    o.clip = pc.view_proj * vec4<f32>(rel, 1.0);
    o.uv = vec2<f32>(v.uv_shade_flags.xy) / 16.0;
    o.layer = v.pos_layer.w;
    let shade = f32(v.uv_shade_flags.z) / 255.0;
    o.color = vec4<f32>(v.color.rgb * shade, v.color.a);
    o.dist = length(rel.xz);
    return o;
}

fn apply_fog(rgb: vec3<f32>, dist: f32) -> vec3<f32> {
    let f = clamp((dist - pc.fog.x) / max(pc.fog.y - pc.fog.x, 0.001), 0.0, 1.0);
    return mix(rgb, pc.fog_color.rgb, f);
}

@fragment
fn fs_opaque(i: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    if t.a < 0.5 {
        discard;
    }
    return vec4<f32>(apply_fog(t.rgb * i.color.rgb, i.dist), 1.0);
}

@fragment
fn fs_translucent(i: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    return vec4<f32>(apply_fog(t.rgb * i.color.rgb, i.dist), t.a * i.color.a);
}
