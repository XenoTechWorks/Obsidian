// Terrain: albedo x (sky ambient + sun/moon with soft shadows + block
// light), physically based fog that takes the sky's colour, swaying
// foliage, and water with fresnel sky reflections and sun glints.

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
    @location(3) rel: vec3<f32>,
    @location(4) @interpolate(flat) flags: u32,
    @location(5) ao: f32,
    @location(6) light: vec2<f32>,
    @location(7) @interpolate(flat) normal_idx: u32,
};

const F_OVERLAY: u32 = 2u;
const F_WAVE: u32 = 4u;
const F_WATER: u32 = 8u;
const F_LAVA: u32 = 16u;
const F_EMISSIVE: u32 = 32u;
const N_PLANT: u32 = 6u;

fn normal_of(i: u32) -> vec3<f32> {
    switch i {
        case 0u: { return vec3<f32>(0.0, 1.0, 0.0); }
        case 1u: { return vec3<f32>(0.0, -1.0, 0.0); }
        case 2u: { return vec3<f32>(0.0, 0.0, -1.0); }
        case 3u: { return vec3<f32>(0.0, 0.0, 1.0); }
        case 4u: { return vec3<f32>(1.0, 0.0, 0.0); }
        case 5u: { return vec3<f32>(-1.0, 0.0, 0.0); }
        default: { return vec3<f32>(0.0, 1.0, 0.0); }
    }
}

fn wave(world: vec3<f32>, flags: u32, normal_idx: u32, v: f32) -> vec3<f32> {
    if (flags & F_WAVE) == 0u {
        return vec3<f32>(0.0);
    }
    let t = g.camera.w;
    let ph = world.x * 0.6 + world.z * 0.45 + world.y * 0.2;
    var amp = 0.025;
    if normal_idx == N_PLANT {
        // Plants sway from the root: only the top edge moves.
        amp = select(0.0, 0.07, v < 0.5);
    }
    let gust = 0.6 + 0.4 * sin(t * 0.37 + world.x * 0.05);
    return vec3<f32>(sin(t * 1.9 + ph), sin(t * 2.7 + ph * 1.3) * 0.25, cos(t * 1.6 + ph * 0.8)) * amp * gust;
}

fn vertex_common(v: VsIn) -> VsOut {
    var rel = pc.origin.xyz + vec3<f32>(v.pos_layer.xyz) / 16.0;
    let flags = v.uv_ao_flags.w;
    let uv = vec2<f32>(v.uv_ao_flags.xy) / 16.0;
    rel += wave(g.camera.xyz + rel, flags, v.light_normal.z, uv.y);
    var o: VsOut;
    o.clip = vec4<f32>(rel, 1.0);
    o.uv = uv;
    o.layer = v.pos_layer.w;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.rel = rel;
    o.flags = flags;
    o.ao = f32(v.uv_ao_flags.z) / 255.0;
    o.light = vec2<f32>(v.light_normal.xy) / 255.0;
    o.normal_idx = v.light_normal.z;
    return o;
}

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var o = vertex_common(v);
    o.clip = g.view_proj * vec4<f32>(o.rel, 1.0);
    return o;
}

@vertex
fn vs_shadow(v: VsIn) -> VsOut {
    var o = vertex_common(v);
    o.clip = g.shadow_mat * vec4<f32>(o.rel, 1.0);
    return o;
}

@fragment
fn fs_shadow(i: VsOut) {
    let t = textureSample(tex, samp, i.uv, i.layer);
    if t.a < 0.5 && (i.flags & F_OVERLAY) == 0u {
        discard;
    }
}

const POISSON: array<vec2<f32>, 12> = array<vec2<f32>, 12>(
    vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
    vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
    vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893), vec2<f32>(0.507, 0.064),
    vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598)
);

// Fraction of the shadow light reaching a point: 12-tap rotated Poisson PCF
// over hardware 2x2 comparisons. Outside the map, falls back to sky light.
fn shadow_at(rel: vec3<f32>, n: vec3<f32>, frag: vec2<f32>, sky: f32) -> f32 {
    let fallback = smoothstep(0.8, 0.95, sky);
    if g.light_dir.w <= 0.0 {
        return fallback;
    }
    let texel = g.params2.x;
    let p = rel + n * texel * 2.0;
    let sc = g.shadow_mat * vec4<f32>(p, 1.0);
    let uv = sc.xy * 0.5 + 0.5;
    let z = sc.z;
    let edge = max(abs(uv.x - 0.5), abs(uv.y - 0.5)) * 2.0;
    if edge >= 1.0 || z <= 0.0 || z >= 1.0 {
        return fallback;
    }
    let a = hash12(frag) * 2.0 * PI;
    let rot = mat2x2<f32>(cos(a), sin(a), -sin(a), cos(a));
    let res = 2.0 * g.params.y / texel;
    let radius = 1.8 / res;
    var lit = 0.0;
    for (var k = 0; k < 12; k++) {
        lit += textureSampleCompareLevel(shadow_map, shadow_samp, uv + rot * POISSON[k] * radius, z);
    }
    lit /= 12.0;
    return mix(lit, fallback, smoothstep(0.85, 1.0, edge));
}

// Incoming light (irradiance) times albedo/pi: outgoing radiance.
fn shade(albedo: vec3<f32>, rel: vec3<f32>, n: vec3<f32>, plant: bool, ao: f32, light: vec2<f32>, frag: vec2<f32>) -> vec3<f32> {
    let sky = light.x;
    let skyf = sky * sky;
    let l = g.light_dir.xyz;
    var ndl = max(dot(n, l), 0.0);
    var amb_n = n;
    if plant {
        // Thin two-sided leaves: lit from either side, and some light passes through.
        ndl = 0.35 + 0.65 * max(l.y, 0.0);
        amb_n = vec3<f32>(0.0, 1.0, 0.0);
    }
    var direct = vec3<f32>(0.0);
    if ndl > 0.0 && g.light_color.a > 0.0 {
        direct = g.light_color.rgb * ndl * shadow_at(rel, n, frag, sky) * smoothstep(0.3, 0.8, sky);
    }
    let ambient = sky_irradiance(amb_n) * skyf * ao;
    let blk = pow(light.y, 2.0);
    let block = g.block_light.rgb * blk * mix(ao, 1.0, 0.3);
    // Minimum light, like Bedrock's default brightness setting: caves are dark
    // but readable.
    let floor_light = vec3<f32>(0.45, 0.48, 0.55) * ao;
    return albedo / PI * (ambient + direct + block + floor_light);
}

fn apply_fog(c: vec3<f32>, rel: vec3<f32>, sky: f32) -> vec3<f32> {
    let dist = length(rel);
    let dir = rel / max(dist, 0.001);
    // The fog takes the colour of the sky behind it; underground it darkens.
    let fog_col = sky_sample(dir) * mix(0.02, 1.0, smoothstep(0.0, 0.7, sky));
    let haze = 1.0 - exp(-dist * g.fog.z);
    let edge = smoothstep(g.fog.x, g.fog.y, length(rel.xz));
    return mix(c, fog_col, clamp(max(haze, edge), 0.0, 1.0));
}

struct FragIn {
    @builtin(position) frag: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) color: vec4<f32>,
    @location(3) rel: vec3<f32>,
    @location(4) @interpolate(flat) flags: u32,
    @location(5) ao: f32,
    @location(6) light: vec2<f32>,
    @location(7) @interpolate(flat) normal_idx: u32,
};

@fragment
fn fs_opaque(i: FragIn) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    // Alpha sharpened to the pixel footprint: crisp, anti-aliased cutout
    // edges with alpha-to-coverage, and leaves that keep their density in
    // the distance instead of thinning out with the mipmaps.
    let fw = max(fwidth(t.a), 0.0001);
    var alpha = clamp((t.a - 0.5) / fw + 0.5, 0.0, 1.0);
    var albedo = t.rgb * i.color.rgb;
    if (i.flags & F_OVERLAY) != 0u {
        albedo = mix(t.rgb, t.rgb * i.color.rgb, t.a);
        alpha = 1.0;
    }
    if alpha <= 0.0 {
        discard;
    }
    let plant = i.normal_idx == N_PLANT;
    let n = normal_of(i.normal_idx);
    var c = shade(albedo, i.rel, n, plant, i.ao, i.light, i.frag.xy);
    if (i.flags & F_EMISSIVE) != 0u {
        c += albedo * select(1.2, 2.5, (i.flags & F_LAVA) != 0u);
    }
    return vec4<f32>(apply_fog(c, i.rel, max(i.light.x, i.light.y * 0.5)), alpha);
}

fn water_height(p: vec2<f32>, t: f32) -> f32 {
    var h = 0.0;
    h += sin(p.x * 0.8 + t * 1.3) * 0.25;
    h += sin(p.y * 1.1 - t * 1.1 + p.x * 0.3) * 0.2;
    h += noise2(p * 1.7 + vec2<f32>(t * 0.6, t * 0.4)) * 0.5;
    h += noise2(p * 3.9 - vec2<f32>(t * 0.9, -t * 0.7)) * 0.25;
    return h;
}

@fragment
fn fs_translucent(i: FragIn) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, i.uv, i.layer);
    let albedo = t.rgb * i.color.rgb;
    var n = normal_of(i.normal_idx);
    let plant = i.normal_idx == N_PLANT;
    if (i.flags & F_WATER) == 0u {
        let c = shade(albedo, i.rel, n, plant, i.ao, i.light, i.frag.xy);
        return vec4<f32>(apply_fog(c, i.rel, i.light.x), t.a * i.color.a);
    }
    // Water.
    let world = g.camera.xyz + i.rel;
    if n.y > 0.5 {
        let e = 0.06;
        let tt = g.camera.w;
        let h0 = water_height(world.xz, tt);
        let hx = water_height(world.xz + vec2<f32>(e, 0.0), tt);
        let hz = water_height(world.xz + vec2<f32>(0.0, e), tt);
        // Calmer in the distance, where ripples are smaller than a pixel.
        let strength = 0.3 / (1.0 + length(i.rel) * 0.02);
        n = normalize(vec3<f32>(-(hx - h0) / e * strength, 1.0, -(hz - h0) / e * strength));
    }
    let dist = length(i.rel);
    let v = i.rel / -max(dist, 0.001);
    // How much water the view ray crosses before reaching the ground behind.
    let dz = textureLoad(scene_depth, vec2<i32>(i.frag.xy), 0);
    var thickness = 64.0;
    if dz > 0.0 {
        let ndc = i.frag.xy * g.screen.zw * 2.0 - 1.0;
        let p = g.inv_view_proj * vec4<f32>(ndc, dz, 1.0);
        thickness = max(length(p.xyz / p.w) - dist, 0.0);
    }
    // Beer-Lambert: red is absorbed first, so depth turns the water blue-green;
    // the biome's water colour tints what is scattered back.
    let absorb = vec3<f32>(0.42, 0.12, 0.07);
    let transmit = exp(-absorb * thickness);
    let opacity = clamp(1.0 - dot(transmit, vec3<f32>(0.2, 0.5, 0.3)), 0.12, 1.0);
    let scatter = shade(i.color.rgb * vec3<f32>(0.07, 0.16, 0.22), i.rel, vec3<f32>(0.0, 1.0, 0.0), false, i.ao, i.light, i.frag.xy) * (0.75 + 0.25 * t.rgb / max(dot(t.rgb, vec3<f32>(0.333)), 0.01));
    let fres = 0.02 + 0.98 * pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 5.0);
    let r = reflect(-v, n);
    let skyf = i.light.x * i.light.x;
    let refl = sky_sample(vec3<f32>(r.x, abs(r.y), r.z)) * skyf;
    var sun = 0.0;
    if g.light_color.a > 0.0 {
        sun = pow(max(dot(r, g.light_dir.xyz), 0.0), 700.0) * shadow_at(i.rel, vec3<f32>(0.0, 1.0, 0.0), i.frag.xy, i.light.x);
    }
    // result = reflection * F + (1 - F) * (scatter * opacity + behind * (1 - opacity))
    let a = fres + (1.0 - fres) * opacity;
    var c = (refl * fres + (1.0 - fres) * opacity * scatter) / max(a, 0.001);
    c += (g.sun_color.rgb + g.moon_color.rgb) * 0.03 * sun / max(a, 0.001);
    return vec4<f32>(apply_fog(c, i.rel, i.light.x), a);
}

// Entities: models with their own normals, textures from `entity_tex`,
// lit by the light at the entity's position like terrain is.

const EF_ALPHA_TEST: u32 = 1u;
const EF_COLOR_MASK: u32 = 2u;
const EF_EMISSIVE: u32 = 4u;

struct EntIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) uv: vec2<f32>,
};

struct EntOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) rel: vec3<f32>,
    @location(2) n: vec3<f32>,
};

fn entity_common(v: EntIn) -> EntOut {
    var o: EntOut;
    o.rel = (pc.mat * vec4<f32>(v.pos, 1.0)).xyz;
    o.n = (pc.mat * vec4<f32>(v.normal.xyz, 0.0)).xyz;
    o.uv = v.uv * pc.extra.xy;
    o.clip = vec4<f32>(o.rel, 1.0);
    return o;
}

@vertex
fn vs_entity(v: EntIn) -> EntOut {
    var o = entity_common(v);
    o.clip = g.view_proj * vec4<f32>(o.rel, 1.0);
    return o;
}

@vertex
fn vs_entity_shadow(v: EntIn) -> EntOut {
    var o = entity_common(v);
    o.clip = g.shadow_mat * vec4<f32>(o.rel, 1.0);
    return o;
}

fn entity_sample(uv: vec2<f32>) -> vec4<f32> {
    return textureSample(entity_tex, samp, uv, u32(pc.misc.z));
}

// Shaded colour and coverage of an entity fragment.
fn entity_shade(i: EntOut, frag: vec2<f32>, t: vec4<f32>) -> vec4<f32> {
    let flags = u32(pc.origin.w);
    var alpha = 1.0;
    if (flags & EF_ALPHA_TEST) != 0u {
        let fw = max(fwidth(t.a), 0.0001);
        alpha = clamp((t.a - 0.5) / fw + 0.5, 0.0, 1.0);
    }
    var albedo = t.rgb;
    var glow = 0.0;
    if (flags & EF_COLOR_MASK) != 0u {
        // Texture alpha marks the parts that take the entity's colour.
        albedo = mix(t.rgb, t.rgb * pc.origin.rgb, select(t.a, 1.0, (flags & EF_ALPHA_TEST) != 0u));
    }
    if (flags & EF_EMISSIVE) != 0u {
        // Low alpha glows (cut-out emissive layers glow where drawn).
        glow = select(1.0 - t.a, 1.0, (flags & EF_ALPHA_TEST) != 0u);
    }
    var n = i.n;
    let len = length(n);
    n = select(vec3<f32>(0.0, 1.0, 0.0), n / len, len > 0.0001);
    var c = shade(albedo, i.rel, n, false, 1.0, pc.misc.xy, frag);
    c += albedo * 1.2 * glow;
    return vec4<f32>(apply_fog(c, i.rel, pc.misc.x), alpha);
}

@fragment
fn fs_entity(i: EntOut) -> @location(0) vec4<f32> {
    let t = entity_sample(i.uv);
    let c = entity_shade(i, i.clip.xy, t);
    if c.a <= 0.0 {
        discard;
    }
    return c;
}

@fragment
fn fs_entity_blend(i: EntOut) -> @location(0) vec4<f32> {
    let t = entity_sample(i.uv);
    let c = entity_shade(i, i.clip.xy, t);
    return vec4<f32>(c.rgb, t.a);
}

@fragment
fn fs_entity_shadow(i: EntOut) {
    let t = entity_sample(i.uv);
    if (u32(pc.origin.w) & EF_ALPHA_TEST) != 0u && t.a < 0.5 {
        discard;
    }
}
