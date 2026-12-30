// Screen overlay (HUD), drawn on the final image after tonemapping.

struct VsIn {
    @location(0) pos_layer: vec4<u32>,
    @location(1) uv_ao_flags: vec4<u32>,
    @location(2) color: vec4<f32>,
    @location(3) light_normal: vec4<u32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs_hud(v: VsIn) -> VsOut {
    var o: VsOut;
    o.clip = pc.mat * vec4<f32>(vec3<f32>(v.pos_layer.xyz) / 16.0, 1.0);
    o.uv = vec2<f32>(v.uv_ao_flags.xy) / 16.0;
    o.layer = v.pos_layer.w;
    let shade = f32(v.uv_ao_flags.z) / 255.0;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb) * shade, v.color.a);
    return o;
}

@fragment
fn fs_hud(i: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    return vec4<f32>(t.rgb * i.color.rgb, t.a * i.color.a);
}
