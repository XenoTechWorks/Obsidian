// Sky: a physically based single-scattering atmosphere (Rayleigh + Mie,
// Earth parameters) baked into a small lookup table each frame, then the
// visible sky with the sun, moon, stars and a procedural cloud layer.

const R_EARTH: f32 = 6360e3;
const R_ATMO: f32 = 6420e3;
const BETA_R: vec3<f32> = vec3<f32>(5.8e-6, 13.5e-6, 33.1e-6);
const BETA_M: f32 = 9e-6;
const H_R: f32 = 7994.0;
const H_M: f32 = 1200.0;
const MIE_G: f32 = 0.76;
// Ozone absorbs orange light (the Chappuis band): it keeps the zenith blue
// at twilight. A tent profile peaking 25 km up.
const BETA_O: vec3<f32> = vec3<f32>(0.650e-6, 1.881e-6, 0.085e-6);

fn ozone(h: f32) -> f32 {
    return max(0.0, 1.0 - abs(h - 25000.0) / 15000.0);
}

// Distance along the ray to the far side of a sphere around the planet
// centre, or -1.
fn ray_sphere_far(ro: vec3<f32>, rd: vec3<f32>, r: f32) -> f32 {
    let b = dot(ro, rd);
    let c = dot(ro, ro) - r * r;
    let d = b * b - c;
    if d < 0.0 {
        return -1.0;
    }
    return -b + sqrt(d);
}

fn scatter(rd: vec3<f32>, l: vec3<f32>, intensity: f32) -> vec3<f32> {
    if intensity <= 0.0 {
        return vec3<f32>(0.0);
    }
    let ro = vec3<f32>(0.0, R_EARTH + 200.0, 0.0);
    let t_max = ray_sphere_far(ro, rd, R_ATMO);
    // Samples spaced quadratically: dense near the viewer, where the air is
    // thickest and most of the horizon's blue comes from.
    let steps = 32;
    let mu = dot(rd, l);
    let phase_r = 3.0 / (16.0 * PI) * (1.0 + mu * mu);
    let g2 = MIE_G * MIE_G;
    let phase_m = 3.0 / (8.0 * PI) * ((1.0 - g2) * (1.0 + mu * mu)) / ((2.0 + g2) * pow(1.0 + g2 - 2.0 * MIE_G * mu, 1.5));
    var od_r = 0.0;
    var od_m = 0.0;
    var od_o = 0.0;
    var sum_r = vec3<f32>(0.0);
    var sum_m = vec3<f32>(0.0);
    for (var i = 0; i < steps; i++) {
        let a = f32(i) / f32(steps);
        let b = f32(i + 1) / f32(steps);
        let t0 = t_max * a * a;
        let t1 = t_max * b * b;
        let p = ro + rd * ((t0 + t1) * 0.5);
        let h = length(p) - R_EARTH;
        let hr = exp(-h / H_R) * (t1 - t0);
        let hm = exp(-h / H_M) * (t1 - t0);
        od_r += hr;
        od_m += hm;
        od_o += ozone(h) * (t1 - t0);
        let t_l = ray_sphere_far(p, l, R_ATMO);
        let dl = t_l / 8.0;
        var odl_r = 0.0;
        var odl_m = 0.0;
        var odl_o = 0.0;
        var blocked = false;
        for (var j = 0; j < 8; j++) {
            let pl = p + l * (dl * (f32(j) + 0.5));
            let hl = length(pl) - R_EARTH;
            if hl < 0.0 {
                blocked = true;
                break;
            }
            odl_r += exp(-hl / H_R) * dl;
            odl_m += exp(-hl / H_M) * dl;
            odl_o += ozone(hl) * dl;
        }
        if !blocked {
            let tau = BETA_R * (od_r + odl_r) + vec3<f32>(BETA_M * 1.1 * (od_m + odl_m)) + BETA_O * (od_o + odl_o);
            let att = exp(-tau);
            sum_r += att * hr;
            sum_m += att * hm;
        }
    }
    // Single scattering leaves the horizon too dark and brown; light
    // scattered more than once mostly fills it in evenly. A cheap isotropic
    // term stands in for it.
    let multi = (sum_r * BETA_R * 0.7 + sum_m * BETA_M * 0.25) / (4.0 * PI);
    return intensity * (sum_r * BETA_R * phase_r + sum_m * BETA_M * phase_m + multi);
}

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FsOut {
    return fullscreen(i);
}

@fragment
fn fs_sky_lut(i: FsOut) -> @location(0) vec4<f32> {
    let dir = sky_dir(i.uv);
    // Below the horizon: the horizon colour fading towards a darker ground haze.
    let up = normalize(vec3<f32>(dir.x, max(dir.y, 0.035), dir.z));
    var c = scatter(up, g.sun_dir.xyz, g.sun_dir.w) + scatter(up, g.moon_dir.xyz, g.moon_dir.w);
    // Airglow and starlight: keeps moonless nights from being pure black.
    c += vec3<f32>(0.0008, 0.0011, 0.0022);
    if dir.y < 0.0 {
        // Below the horizon only the near air is lit: darker, and less of
        // the sun's glow.
        c *= mix(1.0, 0.4, smoothstep(0.0, -0.12, dir.y));
    }
    return vec4<f32>(c, 1.0);
}

fn view_dir(uv: vec2<f32>) -> vec3<f32> {
    let p = g.inv_view_proj * vec4<f32>(uv * 2.0 - 1.0, 1.0, 1.0);
    return normalize(p.xyz / p.w);
}

fn disc(dir: vec3<f32>, centre: vec3<f32>, radius: f32) -> f32 {
    let c = dot(dir, centre);
    return smoothstep(cos(radius * 1.15), cos(radius), c);
}

fn clouds(dir: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    let h = g.params.z;
    if (h > 0.0 && dir.y < 0.015) || (h < 0.0 && dir.y > -0.015) || h == 0.0 {
        return base;
    }
    let t = h / dir.y;
    if t > 6000.0 {
        return base;
    }
    let wind = vec2<f32>(g.camera.w * 1.5, g.camera.w * 0.4);
    let p = (g.camera.xz + dir.xz * t + wind) * 0.0035;
    let n = fbm2(p);
    let cover = g.params2.y;
    let d = smoothstep(1.0 - cover - 0.05, 1.0 - cover + 0.3, n);
    if d <= 0.0 {
        return base;
    }
    // Lit from the sun's side: sample the density a little towards the light.
    let towards = fbm2(p + g.light_dir.xz * 0.15);
    let self_shadow = clamp(1.0 - (towards - n) * 2.5, 0.35, 1.0);
    let ambient = sky_sample(vec3<f32>(0.0, 1.0, 0.0)) * 2.2;
    let direct = (g.sun_color.rgb * 0.045 + g.moon_color.rgb * 0.045) * self_shadow;
    let col = (ambient + direct) * mix(1.0, 0.7, d);
    let fade = 1.0 - smoothstep(1500.0, 6000.0, t);
    return mix(base, col, d * fade * 0.95);
}

@fragment
fn fs_sky(i: FsOut) -> @location(0) vec4<f32> {
    let dir = view_dir(i.uv);
    var c = sky_sample(dir);
    let above = smoothstep(-0.02, 0.02, dir.y);

    // Stars, fading in at dusk and out near the horizon.
    if g.params.w > 0.0 && dir.y > 0.0 {
        let p = dir * 300.0;
        let cell = floor(p);
        let h = hash13(cell);
        if h > 0.996 {
            let jitter = vec3<f32>(hash13(cell + 7.1), hash13(cell + 3.7), hash13(cell + 1.3)) - 0.5;
            let d = length(fract(p) - 0.5 - jitter * 0.5);
            let twinkle = 0.75 + 0.25 * sin(g.camera.w * 2.5 + h * 1000.0);
            let s = smoothstep(0.12, 0.0, d) * (h - 0.996) * 250.0 * twinkle;
            c += vec3<f32>(0.9, 0.95, 1.0) * s * g.params.w * 0.02 * smoothstep(0.0, 0.2, dir.y);
        }
    }

    // Sun: limb-darkened disc plus a soft glow.
    let sun_cos = dot(dir, g.sun_dir.xyz);
    let sun = disc(dir, g.sun_dir.xyz, 0.03);
    let limb = 0.6 + 0.4 * sqrt(max(1.0 - pow(acos(clamp(sun_cos, -1.0, 1.0)) / 0.03, 2.0), 0.0));
    c += g.sun_color.rgb * sun * limb * above;
    // Moon: grey disc with darker patches.
    let moon = disc(dir, g.moon_dir.xyz, 0.025);
    if moon > 0.0 {
        let m = fbm2((dir - g.moon_dir.xyz).xz * 120.0 + (dir - g.moon_dir.xyz).y * 60.0);
        c += g.moon_color.rgb * moon * (0.65 + 0.35 * m) * above;
    }

    c = clouds(dir, c);
    return vec4<f32>(c, 1.0);
}
