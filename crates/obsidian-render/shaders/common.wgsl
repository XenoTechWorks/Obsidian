// Shared by every shader (build.rs prepends this file).
//
// Units: radiance in an HDR scale where the noon sun is ~20 and the clear
// noon sky ~1-2; the composite pass applies exposure and tonemapping.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // Camera-relative position -> shadow clip space.
    shadow_mat: mat4x4<f32>,
    // xyz: direction towards the sun; w: sun intensity.
    sun_dir: vec4<f32>,
    // xyz: direction towards the moon; w: moon intensity.
    moon_dir: vec4<f32>,
    // The shadow-casting light (sun or moon): xyz towards it.
    light_dir: vec4<f32>,
    // Direct light reaching the ground (rgb, includes transmittance).
    light_color: vec4<f32>,
    // x: render-distance fog start, y: fog end, z: haze density.
    fog: vec4<f32>,
    // xyz: camera world position wrapped to 4096; w: time in seconds.
    camera: vec4<f32>,
    // x: exposure, y: shadow half-size (blocks), z: cloud layer height above
    // the camera, w: star brightness.
    params: vec4<f32>,
    // width, height, 1/width, 1/height
    screen: vec4<f32>,
    // rgb: block light (torch) colour at full level.
    block_light: vec4<f32>,
    // x: shadow map texel size in blocks, y: cloud coverage, z: wetness.
    params2: vec4<f32>,
    // Radiance of the sun and moon discs (rgb, after the atmosphere).
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
};

struct Push {
    // Terrain: xyz section origin relative to the camera.
    // Entities: rgb colour-mask tint (linear), w material flags.
    origin: vec4<f32>,
    // Entities: x sky light, y block light (0..1), z texture layer.
    misc: vec4<f32>,
    // HUD: projection. Entities: camera-relative model matrix.
    mat: mat4x4<f32>,
    // Entities: xy texture size / layer size.
    extra: vec4<f32>,
};

var<immediate> pc: Push;

@group(0) @binding(0) var tex: texture_2d_array<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var shadow_map: texture_depth_2d;
@group(0) @binding(3) var shadow_samp: sampler_comparison;
@group(0) @binding(4) var<uniform> g: Globals;
@group(0) @binding(5) var sky_lut: texture_2d<f32>;
@group(0) @binding(6) var lin_samp: sampler;
@group(0) @binding(7) var hdr: texture_2d<f32>;
// Opaque scene depth (reverse-Z), single-sampled.
@group(0) @binding(8) var scene_depth: texture_depth_2d;
// Entity textures, each in the top-left corner of a layer.
@group(0) @binding(9) var entity_tex: texture_2d_array<f32>;

const PI: f32 = 3.14159265;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// --- Hashes and noise -------------------------------------------------------

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn hash13(p: vec3<f32>) -> f32 {
    var p3 = fract(p * 0.1031);
    p3 += dot(p3, p3.zyx + 31.32);
    return fract((p3.x + p3.y) * p3.z);
}

fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash12(i);
    let b = hash12(i + vec2<f32>(1.0, 0.0));
    let c = hash12(i + vec2<f32>(0.0, 1.0));
    let d = hash12(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm2(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var v = 0.0;
    var a = 0.5;
    for (var i = 0; i < 5; i++) {
        v += a * noise2(p);
        p = vec2<f32>(p.x * 1.6 + p.y * 1.2, -p.x * 1.2 + p.y * 1.6);
        a *= 0.5;
    }
    return v;
}

// --- Sky lookup table ---------------------------------------------------------
// Equirectangular, with more resolution near the horizon (v = sqrt of the
// elevation fraction), as in Hillaire's sky-view LUT.

fn sky_uv(dir: vec3<f32>) -> vec2<f32> {
    let az = atan2(dir.z, dir.x);
    let el = asin(clamp(dir.y, -1.0, 1.0));
    let u = az / (2.0 * PI) + 0.5;
    let v = 0.5 - 0.5 * sign(el) * sqrt(abs(el) / (0.5 * PI));
    return vec2<f32>(u, v);
}

fn sky_dir(uv: vec2<f32>) -> vec3<f32> {
    let az = (uv.x - 0.5) * 2.0 * PI;
    let s = (0.5 - uv.y) * 2.0;
    let el = sign(s) * s * s * 0.5 * PI;
    return vec3<f32>(cos(el) * cos(az), sin(el), cos(el) * sin(az));
}

fn sky_sample(dir: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(sky_lut, lin_samp, sky_uv(dir), 0.0).rgb;
}

// Light arriving from the sky dome on a surface facing `n` (cosine
// weighted, approximated with five lookups).
fn sky_irradiance(n: vec3<f32>) -> vec3<f32> {
    let up = sky_sample(vec3<f32>(0.0, 1.0, 0.0));
    var side = vec3<f32>(n.x, 0.0, n.z);
    if dot(side, side) < 0.01 {
        side = vec3<f32>(1.0, 0.0, 0.0);
    }
    side = normalize(side);
    let horizon = sky_sample(normalize(side + vec3<f32>(0.0, 0.25, 0.0)));
    let opposite = sky_sample(normalize(-side + vec3<f32>(0.0, 0.25, 0.0)));
    let around = (horizon + opposite + sky_sample(vec3<f32>(side.z, 0.25, -side.x)) + sky_sample(vec3<f32>(-side.z, 0.25, side.x))) * 0.25;
    // Upward faces see the zenith; side faces mostly their half of the horizon;
    // downward faces get bounce light only.
    let w_up = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    let sideways = mix(around, horizon, 0.5);
    let ground_bounce = around * 0.25;
    return mix(mix(ground_bounce, sideways, smoothstep(0.0, 0.5, w_up)), mix(sideways, up, 0.6), smoothstep(0.5, 1.0, w_up)) * PI;
}

// Stephen Hill's fit of the ACES RRT + ODT, with the input and output
// colour matrices: highlights desaturate towards white instead of
// clipping to saturated hues.
fn rrt_odt(v: vec3<f32>) -> vec3<f32> {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

fn aces(x: vec3<f32>) -> vec3<f32> {
    let input = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777),
    );
    let output = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602),
    );
    return clamp(output * rrt_odt(input * x), vec3<f32>(0.0), vec3<f32>(1.0));
}

struct FsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// A triangle covering the screen.
fn fullscreen(i: u32) -> FsOut {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: FsOut;
    o.clip = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}
