// HDR -> display: exposure, ACES filmic tonemapping, a light vignette, and
// dithering against banding in the 8-bit output.

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FsOut {
    return fullscreen(i);
}

@fragment
fn fs_composite(i: FsOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(hdr, lin_samp, i.uv, 0.0).rgb;
    var m = aces(c * g.params.x);
    let d = i.uv - 0.5;
    m *= 1.0 - dot(d, d) * 0.3;
    let n = (hash12(i.clip.xy) - 0.5) / 255.0;
    return vec4<f32>(m + vec3<f32>(n), 1.0);
}
