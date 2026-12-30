# Rendering

Obsidian aims to look better than vanilla Bedrock out of the box, without
shader packs, while keeping Bedrock's data (textures, light levels, biome
colours) as the input. Where it departs from Bedrock's look, that is listed
below as a choice, not a compatibility claim.

## Frame

1. **Sky lookup table** (256x128, RGBA16F): single-scattering atmosphere
   (Rayleigh, Mie, ozone absorption; Earth parameters), 32 quadratically
   spaced samples per ray, plus an isotropic term standing in for multiple
   scattering. Rebuilt every frame from the sun and moon positions.
2. **Shadow map** (4096², D32): from the sun by day and the moon by night,
   orthographic, centred on the camera and snapped to whole texels so edges
   do not crawl. Alpha-tested foliage casts leaf-shaped shadows.
3. **Scene** in HDR (RGBA16F) with 4x MSAA:
   * sky: the lookup table, a limb-darkened sun, the moon, stars, and a
     procedural cloud layer at y 192 lit from the sun's side;
   * opaque terrain, with alpha-to-coverage on alpha-sharpened cutout
     textures (anti-aliased leaf edges that keep their density in the
     distance);
   * the opaque depth is resolved, then translucent terrain is drawn; water
     reads that depth to know how much water each pixel looks through.
4. **Composite**: exposure, ACES (Stephen Hill's RRT/ODT fit with colour
   matrices), a light vignette, dithering; then the HUD on top.

## Lighting

Per vertex: sky light and block light (smooth, Bedrock's levels from the
mesher), ambient occlusion and the face normal, kept separate so the shader
can light them differently:

* sky ambient: irradiance from the sky lookup table for the surface's
  orientation, scaled by sky light squared and AO;
* sun/moon: Lambert x 12-tap rotated Poisson PCF shadows, gated by sky light
  (no sunlight in caves beyond the shadow map's reach);
* block light: a warm torch colour x level squared;
* a minimum light similar to Bedrock's default brightness setting;
* emissive blocks (lava, glowstone, torches...) add their own colour.

Fog takes the colour of the sky behind it (aerial perspective) with
distance haze, darkens underground, and hides the render-distance edge.

## Water

Animated wave normals, fresnel reflection of the sky (scaled by sky light),
sun/moon glints through the shadow map, and Beer-Lambert absorption by the
measured thickness of water behind the surface: shallow water shows the
ground, deep water turns blue, tinted by the biome's water colour.

## Foliage

Leaves and plants sway (plants from the root); the same motion is applied in
the shadow pass so shadows move with them.

## Day and night

Time of day in ticks (0 sunrise, 6000 noon), with Minecraft's celestial
angle easing. Defaults to the world's `Time` from level.dat; advances 20
ticks a second; `T` adds an hour; `--time`, `--freeze-time` set it.

## Choices that differ from Bedrock

* The sun's path is tilted 24° towards the south (Bedrock's passes straight
  overhead), so midday shadows have shape.
* Sky, sunrise/sunset colours and clouds are physically based / procedural,
  not Bedrock's sky colours or cloud texture.
* Exposure changes with the time of day (brighter at night, like the eye
  adapting).

## Options

`--msaa 1|2|4|8`, `--shadows <res>` (0 = off), `--shadow-distance <blocks>`,
`--time <ticks>`, `--freeze-time`.

## Not done yet

Bloom, volumetric light, screen-space reflections (water reflects only the
sky), underwater view effects, rain and snow, animated textures, particles. Entities are drawn in the
opaque pass (and the shadow map) with the same lighting, shadows and fog as
terrain; blended entity materials go before translucent terrain.
