//! GLSL sources of the compositor's own effects (iris, flash, launch card, blur, liquid glass)


/// Screen on / off iris: `u_open` 1 = everything visible, 0 = all black. The hole is a
/// superellipse (follows the screen's shape) with a soft rim, so the black creeps in from the
/// edges / the picture grows out of the middle.
pub(super) const IRIS_FRAGMENT_SHADER: &str = r#"
precision mediump float;
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
uniform float u_open;

void main() {
    vec2 p = abs(v_coords - 0.5) * 2.0;
    // superellipse radius: 1.0 at the edge midpoints, ~1.19 in the corners
    vec2 q = p * p;
    float d = sqrt(sqrt(q.x * q.x + q.y * q.y));
    float feather = 0.45;
    float r = u_open * (1.19 + feather);
    float a = smoothstep(r - feather, r, d);
    gl_FragColor = vec4(0.0, 0.0, 0.0, a * alpha);
}
"#;

/// The screenshot flash: white over everything, fading (`alpha`)
pub(super) const FLASH_FRAGMENT_SHADER: &str = r#"
precision mediump float;
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
uniform float u_flash;

void main() {
    gl_FragColor = vec4(u_flash, u_flash, u_flash, u_flash) * alpha;
}
"#;

/// A flat rounded rect (the cold-start launch card): `u_area` = the element's size in pixels,
/// `u_rect` = the shape inside it (x, y, w, h; exact, fractional), `u_color` premultiplied
pub(super) const CARD_FRAGMENT_SHADER: &str = r#"
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
uniform vec2 u_area;
uniform vec4 u_rect;
uniform float u_radius;
uniform vec4 u_color;

void main() {
    vec2 h = u_rect.zw * 0.5;
    float r = min(u_radius, min(h.x, h.y));
    vec2 q = abs(v_coords * u_area - (u_rect.xy + h)) - (h - vec2(r));
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    gl_FragColor = u_color * (clamp(0.5 - d, 0.0, 1.0) * alpha);
}
"#;


pub(super) const BLUR_FRAGMENT_SHADER: &str = r#"
//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
uniform vec2 u_step;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

void main() {
    vec4 sum = texture2D(tex, v_coords) * 0.227027;
    sum += texture2D(tex, clamp(v_coords + u_step * 1.0, 0.002, 0.998)) * 0.1945946;
    sum += texture2D(tex, clamp(v_coords - u_step * 1.0, 0.002, 0.998)) * 0.1945946;
    sum += texture2D(tex, clamp(v_coords + u_step * 2.0, 0.002, 0.998)) * 0.1216216;
    sum += texture2D(tex, clamp(v_coords - u_step * 2.0, 0.002, 0.998)) * 0.1216216;
    sum += texture2D(tex, clamp(v_coords + u_step * 3.0, 0.002, 0.998)) * 0.054054;
    sum += texture2D(tex, clamp(v_coords - u_step * 3.0, 0.002, 0.998)) * 0.054054;
    sum += texture2D(tex, clamp(v_coords + u_step * 4.0, 0.002, 0.998)) * 0.016216;
    sum += texture2D(tex, clamp(v_coords - u_step * 4.0, 0.002, 0.998)) * 0.016216;
    gl_FragColor = vec4(sum.rgb, 1.0) * alpha;
}
"#;

/// Halves or doubles a picture softly: a centre tap, four diagonal ones at `u_step` and four on the
/// axes at twice that, weighted by `u_weights` (centre, each diagonal, each axis tap)
pub(super) const RESIZE_FRAGMENT_SHADER: &str = r#"
//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
uniform vec2 u_step;
uniform vec3 u_weights;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

vec3 at(vec2 offset) {
    return texture2D(tex, clamp(v_coords + offset, 0.002, 0.998)).rgb;
}

void main() {
    vec2 s = u_step;
    vec3 sum = (at(s) + at(-s) + at(vec2(s.x, -s.y)) + at(vec2(-s.x, s.y))) * u_weights.y;
    if (u_weights.x > 0.0) {
        sum += at(vec2(0.0)) * u_weights.x;
    }
    if (u_weights.z > 0.0) {
        sum += (at(vec2(2.0 * s.x, 0.0)) + at(vec2(-2.0 * s.x, 0.0)) + at(vec2(0.0, 2.0 * s.y)) + at(vec2(0.0, -2.0 * s.y)))
            * u_weights.z;
    }
    gl_FragColor = vec4(sum, 1.0) * alpha;
}
"#;

/// Apple-style vibrant frosted backdrop shader (UIVisualEffectView / iOS Control Center look):
/// - Pure, ultra-smooth, uniform Gaussian blur everywhere (zero random noise, zero edge ring)
/// - Apple's signature color vibrancy / saturation boost (1.45x) so blurred colors glow cleanly
pub(super) const LIQUID_GLASS_FRAGMENT_SHADER: &str = r#"
//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
uniform vec2 u_panel;      // the panel's size on screen (px)
uniform vec4 u_uv_bounds;  // (uv_min_x, uv_min_y, uv_size_x, uv_size_y)
uniform float u_strength;  // 0..1 animation progress
uniform vec4 u_lens;       // (refraction 0..2, edge width px, dispersion 0..0.5, whole-surface lens depth px)
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

void main() {
    vec2 uv_min = u_uv_bounds.xy;
    vec2 uv_size = max(u_uv_bounds.zw, vec2(0.0001));
    vec2 local_uv = clamp((v_coords - uv_min) / uv_size, 0.0, 1.0);
    vec2 panel_size = u_panel;
    vec2 half_size = panel_size * 0.5;
    vec2 p = local_uv * panel_size - half_size;

    // Liquid glass lens over the WHOLE surface: the panel is a convex cushion whose height
    // follows a superellipse of the panel (smooth gradient everywhere, no medial-axis seams).
    // Samples shift toward the centre by `depth` (gentle in the middle, growing toward the
    // rim: the backdrop is magnified through the whole panel) plus a steeper bevel within
    // `edge` px of the rim, with R/B split for chromatic dispersion and a soft edge light.
    vec2 uv_lo = uv_min + vec2(0.002);
    vec2 uv_hi = uv_min + uv_size - vec2(0.002);
    float refraction = u_lens.x;
    float edge = max(u_lens.y, 0.0);
    float depth = max(u_lens.w, 0.0);
    vec3 col;
    float rim = 0.0;
    if (refraction > 0.001 && (edge > 0.5 || depth > 0.5)) {
        // the height is |q|^6 summed over both axes, r its sixth root: written out, as this runs
        // for every pixel of the screen
        vec2 q = clamp(abs(p) / max(half_size, vec2(1.0)), vec2(0.0), vec2(1.0));
        vec2 q2 = q * q;
        vec2 q5 = q2 * q2 * q;
        float r2 = pow(max(dot(q5, q), 1e-20), 1.0 / 3.0);
        float r = sqrt(r2);                             // 0 centre .. 1 at the edges
        // which way it slopes (outward); smooth across the surface
        vec2 g = q5 * sign(p) / max(half_size, vec2(1.0));
        float gl = length(g);
        vec2 n = gl > 1e-14 ? g / gl : vec2(0.0);
        float short_half = min(half_size.x, half_size.y);
        // (smoothstep with equal edges is undefined in GLSL: edge 0 gave NaN — no backdrop — in
        // a band along every edge)
        if (edge > 0.5) {
            float edge_start = clamp(1.0 - edge / max(short_half, 1.0), 0.0, 0.999);
            rim = smoothstep(edge_start, 1.0, r);
        }
        // whole-surface zoom (r^2: soft centre, steeper outward) + rim bevel
        float amount = refraction * (depth * r2 + edge * 0.9 * rim * rim);
        vec2 shift_px = -n * amount;
        vec2 px_to_uv = uv_size / panel_size;
        float disp = u_lens.z;
        vec2 base = v_coords + shift_px * px_to_uv;
        col = texture2D(tex, clamp(base, uv_lo, uv_hi)).rgb;
        if (disp > 0.001) {
            vec2 fringe = shift_px * px_to_uv * disp;
            col.r = texture2D(tex, clamp(base + fringe, uv_lo, uv_hi)).r;
            col.b = texture2D(tex, clamp(base - fringe, uv_lo, uv_hi)).b;
        }
    } else {
        col = texture2D(tex, clamp(v_coords, uv_lo, uv_hi)).rgb;
    }

    // Apple UIVisualEffectView vibrancy: rich saturation boost + gentle luminous lift
    float luma = dot(col, vec3(0.299, 0.587, 0.114));
    col = mix(vec3(luma), col, mix(1.0, 1.48, u_strength));
    col = mix(col, col * 1.06 + vec3(0.025), u_strength);

    // edge light on the rim (stronger toward the top-left light)
    if (rim > 0.0) {
        float lit = 0.55 + 0.45 * clamp(-(p.x / half_size.x + p.y / half_size.y) * 0.5, -1.0, 1.0);
        float rim2 = rim * rim;
        col += vec3(rim2 * rim2 * rim2 * 0.16 * lit * min(refraction, 1.0));
    }

    gl_FragColor = vec4(clamp(col, 0.0, 1.0), 1.0) * alpha;
}
"#;
