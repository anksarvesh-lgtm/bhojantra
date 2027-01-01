// Ported from `WEBGPU_LENS_WGSL` in `naughtyduk/liquidGL/scripts/liquidGL.js`
// (commit 88f681ab7035fd55b04f63edff1841e32c4199e9).
// License: MIT License, Copyright (c) NaughtyDuk (applies strictly to `scripts/` and `package/`).
// Zero assets from `liquidGL/assets/` are used or redistributed.

struct LensUniforms {
  resolution: vec2<f32>,
  textureResolution: vec2<f32>,
  bounds: vec4<f32>,
  subpixel: vec2<f32>,
  boxSize: vec2<f32>,
  refraction: f32,
  aberration: f32,
  bevelDepth: f32,
  bevelWidth: f32,
  frost: f32,
  radius: f32,
  time: f32,
  specular: f32,
  revealProgress: f32,
  revealType: f32,
  tiltX: f32,
  tiltY: f32,
  magnify: f32,
  tint: vec4<f32>,
  stackMapping: vec4<f32>,
  stackRegion: vec4<f32>,
  interaction: vec4<f32>,
  interactionRadius: vec4<f32>,
  shadowMapping: vec4<f32>,
};

@group(0) @binding(0) var u_tex: texture_2d<f32>;
@group(0) @binding(1) var u_samp: sampler;
@group(0) @binding(2) var u_stack: texture_2d<f32>;
@group(0) @binding(3) var u_shadow: texture_2d<f32>;
@group(1) @binding(0) var<uniform> u: LensUniforms;

fn sampleSource(uv: vec2<f32>) -> vec4<f32> {
  let background = textureSampleLevel(u_tex, u_samp, uv, 0.0);
  let screenUV = u.stackMapping.xy + uv * u.stackMapping.zw;
  if (u.stackRegion.z > 0.0 &&
      all(screenUV >= u.stackRegion.xy) &&
      all(screenUV <= u.stackRegion.xy + u.stackRegion.zw)) {
    let lower = textureSampleLevel(u_stack, u_samp, screenUV, 0.0);
    return lower + background * (1.0 - lower.a);
  }
  return background;
}

struct VSOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@location(0) a_position: vec2<f32>) -> VSOut {
  var o: VSOut;
  o.uv = (a_position + vec2<f32>(1.0)) * 0.5;
  o.pos = vec4<f32>(a_position, 0.0, 1.0);
  return o;
}

fn udRoundBox(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
  return length(max(abs(p) - b + vec2<f32>(r), vec2<f32>(0.0))) - r;
}

fn cornerNormal(p: vec2<f32>, b: vec2<f32>, r: f32, fb: vec2<f32>) -> vec2<f32> {
  let q = abs(p) - b + vec2<f32>(r);
  let m = max(q, vec2<f32>(0.0));
  let l = length(m);
  if (l <= 0.0) { return fb; }
  let w = smoothstep(0.0, max(r * 0.5, 1.0), min(m.x, m.y));
  if (w <= 0.0) { return fb; }
  let s = vec2<f32>(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
  return normalize(mix(fb, s * (m / l), w));
}

fn random2(st: vec2<f32>) -> f32 {
  return fract(sin(dot(st, vec2<f32>(12.9898, 78.233))) * 43758.5453123);
}

fn deformPoint(point: vec2<f32>) -> vec2<f32> {
  if (u.interactionRadius.x <= 0.0) { return point; }
  let centre = (vec2<f32>(u.interaction.x, 1.0 - u.interaction.y) - vec2<f32>(0.5)) * u.boxSize;
  let reach = u.interactionRadius.x * min(u.boxSize.x, u.boxSize.y);
  let influence = 1.0 - smoothstep(0.0, reach, length(point - centre));
  return point - vec2<f32>(u.interaction.z, -u.interaction.w) * u.boxSize * influence;
}

fn edgeFactor(p_px: vec2<f32>, b_px: vec2<f32>, radius_px: f32) -> f32 {
  let d = -udRoundBox(p_px, b_px, radius_px);
  let bevel_px = u.bevelWidth * min(u.boxSize.x, u.boxSize.y);
  return 1.0 - smoothstep(0.0, bevel_px, d);
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
  let lensUV = (in.uv * u.resolution - u.subpixel) / u.boxSize;
  let originalPoint = (lensUV - vec2<f32>(0.5)) * u.boxSize;
  let p_px = deformPoint(originalPoint);
  let b_px = 0.5 * u.boxSize;
  let p = p_px / u.boxSize.y;
  let dmask = udRoundBox(p_px, b_px, u.radius);
  let inShape = 1.0 - smoothstep(-0.5, 0.5, dmask);
  var shadowAlpha = 0.0;
  if (u.shadowMapping.z > 0.0 && inShape < 1.0) {
    let shadowUV = u.shadowMapping.xy + vec2<f32>(lensUV.x, 1.0 - lensUV.y) * u.shadowMapping.zw;
    shadowAlpha = textureSampleLevel(u_shadow, u_samp, shadowUV, 0.0).r * 0.1 * (1.0 - inShape);
    if (u.revealType == 1.0) { shadowAlpha *= u.revealProgress; }
    let noise = fract(52.9829189 * fract(dot(floor(in.pos.xy), vec2<f32>(0.06711056, 0.00583715))));
    shadowAlpha = floor(shadowAlpha * 255.0 + noise) / 255.0;
  }
  if (inShape <= 0.0) { return vec4<f32>(0.0, 0.0, 0.0, shadowAlpha); }

  let edge = edgeFactor(p_px, b_px, u.radius);
  let offsetAmt = edge * u.refraction + pow(edge, 10.0) * u.bevelDepth;
  let centreBlend = smoothstep(0.15, 0.45, length(p));
  var refractDir = cornerNormal(p_px, b_px, u.radius, normalize(p + vec2<f32>(0.000001)));
  if (u.interactionRadius.x > 0.0) {
    let gradient = vec2<f32>(
      udRoundBox(deformPoint(originalPoint + vec2<f32>(0.5, 0.0)), b_px, u.radius) - udRoundBox(deformPoint(originalPoint - vec2<f32>(0.5, 0.0)), b_px, u.radius),
      udRoundBox(deformPoint(originalPoint + vec2<f32>(0.0, 0.5)), b_px, u.radius) - udRoundBox(deformPoint(originalPoint - vec2<f32>(0.0, 0.5)), b_px, u.radius)
    );
    if (length(gradient) > 0.0001) { refractDir = normalize(mix(refractDir, normalize(gradient), min(length(p_px - originalPoint), 1.0))); }
  }
  let offset = refractDir * offsetAmt * centreBlend;

  let tiltRefractionScale = 0.05;
  let deg2rad = 0.017453292519943295;
  let tiltOffset = vec2<f32>(tan(u.tiltY * deg2rad), -tan(u.tiltX * deg2rad)) * tiltRefractionScale;

  let localUV = (lensUV - vec2<f32>(0.5)) / vec2<f32>(u.magnify) + vec2<f32>(0.5);
  let flippedUV = vec2<f32>(localUV.x, 1.0 - localUV.y);
  let mapped = u.bounds.xy + flippedUV * u.bounds.zw;
  let refracted = mapped + offset - tiltOffset;

  let oob = max(max(-refracted.x, refracted.x - 1.0), max(-refracted.y, refracted.y - 1.0));
  let blend = 1.0 - smoothstep(0.0, 0.01, oob);
  let sampleUV = mix(mapped, refracted, blend);

  let baseCol = sampleSource(mapped);
  let texel = vec2<f32>(1.0) / u.textureResolution;
  var refrCol: vec4<f32>;
  let chroma = offset * u.aberration;

  if (u.frost > 0.0) {
    let radius = u.frost * 4.0;
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 16; i = i + 1) {
      let fi = f32(i);
      let angle = random2(in.uv + vec2<f32>(fi)) * 6.283185;
      let dist = sqrt(random2(in.uv - vec2<f32>(fi))) * radius;
      let foff = vec2<f32>(cos(angle), sin(angle)) * texel * dist;
      if (u.aberration > 0.0) {
        let c0 = sampleSource(sampleUV + foff - chroma);
        let c1 = sampleSource(sampleUV + foff);
        let c2 = sampleSource(sampleUV + foff + chroma);
        sum = sum + vec4<f32>(c0.r, c1.g, c2.b, c1.a);
      } else {
        sum = sum + sampleSource(sampleUV + foff);
      }
    }
    refrCol = sum / 16.0;
  } else {
    refrCol = sampleSource(sampleUV);
    refrCol = refrCol + sampleSource(sampleUV + vec2<f32>(texel.x, 0.0));
    refrCol = refrCol + sampleSource(sampleUV + vec2<f32>(-texel.x, 0.0));
    refrCol = refrCol + sampleSource(sampleUV + vec2<f32>(0.0, texel.y));
    refrCol = refrCol + sampleSource(sampleUV + vec2<f32>(0.0, -texel.y));
    refrCol = refrCol / 5.0;
    if (u.aberration > 0.0) {
      let chromaR = sampleSource(sampleUV - chroma).r;
      let chromaB = sampleSource(sampleUV + chroma).b;
      refrCol = vec4<f32>(chromaR, refrCol.g, chromaB, refrCol.a);
    }
  }

  if (refrCol.a < 0.1) { refrCol = baseCol; }
  var finalCol = refrCol;
  finalCol = vec4<f32>(mix(finalCol.rgb, finalCol.rgb * u.tint.rgb, u.tint.a), finalCol.a);

  if (u.specular > 0.5) {
    let lp1 = vec2<f32>(sin(u.time * 0.2), cos(u.time * 0.3)) * 0.6 + vec2<f32>(0.5);
    let lp2 = vec2<f32>(sin(u.time * -0.4 + 1.5), cos(u.time * 0.25 - 0.5)) * 0.6 + vec2<f32>(0.5);
    var h = 0.0;
    h = h + smoothstep(0.4, 0.0, distance((p_px + b_px) / u.boxSize, lp1)) * 0.1;
    h = h + smoothstep(0.5, 0.0, distance((p_px + b_px) / u.boxSize, lp2)) * 0.08;
    finalCol = vec4<f32>(finalCol.rgb + vec3<f32>(h), finalCol.a);
  }

  if (u.revealType == 1.0) {
    finalCol = vec4<f32>(finalCol.rgb * u.revealProgress, finalCol.a * u.revealProgress);
  }

  return vec4<f32>(finalCol.rgb * inShape, finalCol.a * inShape + shadowAlpha);
}
