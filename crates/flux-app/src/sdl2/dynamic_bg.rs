//! Lightweight Mali-G52 GLES2 procedural dynamic background shader presets
//! for Full-Element Theme Phase 3 (`aurora` / `grid` / `starfield` / `waves` / `crt`).
//!
//! Kept in a dedicated lazily-compiled program (`dynamic_bg_v1.bin`) so cold boot
//! and themes with `shader = "none"` pay zero shader compile or GPU cost.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicBgUniforms {
    /// 0 = disabled, 1 = aurora, 2 = grid, 3 = starfield, 4 = waves, 5 = crt.
    pub preset: i32,
    pub time_secs: f32,
    pub intensity: f32,
    pub color_a: [f32; 3],
    pub color_b: [f32; 3],
    pub accent: [f32; 3],
    /// Background dim factor in `0.0..=0.95` applied directly on the GPU (`rgb *= 1.0 - dim`)
    /// so the CPU UI canvas stays pure transparent (`da == 0`) instead of `dim_alpha << 24`.
    pub dim: f32,
}

impl Default for DynamicBgUniforms {
    fn default() -> Self {
        Self {
            preset: 0,
            time_secs: 0.0,
            intensity: 0.65,
            color_a: [0.05, 0.06, 0.09],
            color_b: [0.03, 0.04, 0.06],
            accent: [0.22, 0.74, 0.97],
            dim: 0.0,
        }
    }
}

impl DynamicBgUniforms {
    pub fn is_active(&self) -> bool {
        self.preset > 0
    }
}

#[cfg(unix)]
pub const DYNAMIC_BG_SHADER_CACHE_NAME: &str = "dynamic_bg_v3.bin";

#[cfg(unix)]
pub const DYNAMIC_BG_FRAGMENT_SHADER_SRC: &str = r#"
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying vec2 v_uv;
uniform int u_preset;
uniform float u_time;
uniform float u_intensity;
uniform vec4 u_color_a;
uniform vec4 u_color_b;
uniform vec4 u_accent;
uniform vec4 u_bcsh;
uniform vec4 u_color_tint;

vec3 apply_bcsh_tint(vec3 c) {
    c = (c - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;
    float luma = dot(c, vec3(0.299, 0.587, 0.114));
    c = mix(vec3(luma), c, u_bcsh.z);
    float angle = u_bcsh.w;
    if (abs(angle) > 0.001) {
        float cosA = cos(angle);
        float sinA = sin(angle);
        vec3 k = vec3(0.57735);
        c = c * cosA + cross(k, c) * sinA + k * dot(k, c) * (1.0 - cosA);
    }
    return clamp(c * u_color_tint.rgb, 0.0, 1.0);
}

float hash21(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

void main() {
    vec2 uv = v_uv;
    float t = u_time;
    float inten = clamp(u_intensity, 0.0, 1.0);
    vec3 ca = u_color_a.rgb;
    vec3 cb = u_color_b.rgb;
    vec3 acc = u_accent.rgb;
    vec3 rgb = mix(ca, cb, uv.y);

    if (u_preset == 1) {
        // Aurora: flowing northern-lights ribbons
        float w1 = sin(uv.x * 5.0 + t * 0.65) * 0.12 + sin(uv.x * 9.0 - t * 0.42) * 0.05;
        float w2 = cos(uv.x * 4.2 - t * 0.52) * 0.14 + sin(uv.x * 7.5 + t * 0.35) * 0.04;
        float band1 = exp(-pow((uv.y - (0.34 + w1)) * 5.2, 2.0));
        float band2 = exp(-pow((uv.y - (0.56 + w2)) * 4.6, 2.0));
        float shimmer = 0.75 + 0.25 * sin(uv.x * 16.0 + t * 1.1 + uv.y * 4.0);
        vec3 acc2 = vec3(acc.g * 0.7 + 0.15, acc.b * 0.8 + 0.1, acc.r * 0.6 + 0.25);
        rgb += acc * band1 * shimmer * 0.58 * inten;
        rgb += acc2 * band2 * (1.2 - shimmer * 0.35) * 0.46 * inten;
    } else if (u_preset == 2) {
        // Grid: retro synthwave perspective horizon grid
        float horizon = 0.46;
        if (uv.y < horizon) {
            float sky_t = clamp(uv.y / horizon, 0.0, 1.0);
            rgb = mix(ca, cb, sky_t);
            float glow = exp(-pow((uv.y - horizon) * 6.5, 2.0)) * exp(-pow((uv.x - 0.5) * 2.4, 2.0));
            rgb += acc * glow * 0.42 * inten;
        } else {
            float dy = max(uv.y - horizon, 0.012);
            float z = 0.28 / dy;
            float gx = (uv.x - 0.5) * z * 3.2;
            float gz = z * 2.4 - t * 1.35;
            float lx = abs(fract(gx + 0.5) - 0.5);
            float lz = abs(fract(gz + 0.5) - 0.5);
            float line = max(smoothstep(0.055, 0.0, lx), smoothstep(0.065, 0.0, lz));
            float fog = smoothstep(0.0, 0.22, dy);
            rgb = mix(cb * 0.75, ca * 0.45, fog);
            rgb += acc * line * fog * 0.72 * inten;
            float hglow = exp(-dy * 14.0);
            rgb += acc * hglow * 0.32 * inten;
        }
    } else if (u_preset == 3) {
        // Starfield: dual parallax twinkling stars
        vec2 p1 = uv * vec2(26.0, 19.5) + vec2(t * 0.18, t * 0.06);
        vec2 id1 = floor(p1);
        vec2 f1 = fract(p1) - 0.5;
        float h1 = hash21(id1);
        float s1 = step(0.84, h1) * smoothstep(0.22, 0.02, length(f1));
        float tw1 = 0.60 + 0.40 * sin(t * 2.4 + h1 * 40.0);

        vec2 p2 = uv * vec2(14.0, 10.5) + vec2(t * 0.42, t * 0.12);
        vec2 id2 = floor(p2);
        vec2 f2 = fract(p2) - 0.5;
        float h2 = hash21(id2 + 19.7);
        float s2 = step(0.90, h2) * smoothstep(0.20, 0.015, length(f2));
        float tw2 = 0.65 + 0.35 * sin(t * 3.1 + h2 * 50.0);

        vec3 star_col = mix(vec3(0.95, 0.97, 1.0), acc, 0.45);
        rgb += star_col * (s1 * tw1 * 0.55 + s2 * tw2 * 0.95) * inten;
    } else if (u_preset == 4) {
        // Waves: layered translucent silk waves
        float y1 = 0.36 + 0.07 * sin(uv.x * 5.2 + t * 0.85) + 0.03 * cos(uv.x * 11.0 - t * 0.5);
        float y2 = 0.54 + 0.08 * sin(uv.x * 4.0 - t * 0.68 + 1.4);
        float y3 = 0.72 + 0.06 * cos(uv.x * 6.4 + t * 0.92 + 2.6);
        float r1 = exp(-abs(uv.y - y1) * 28.0);
        float r2 = exp(-abs(uv.y - y2) * 24.0);
        float r3 = exp(-abs(uv.y - y3) * 26.0);
        float fill2 = smoothstep(y2 + 0.02, y2 - 0.18, uv.y) * 0.14;
        float fill3 = smoothstep(y3 + 0.02, y3 - 0.22, uv.y) * 0.16;
        rgb += acc * (r1 * 0.45 + r2 * 0.55 + r3 * 0.40 + fill2 + fill3) * inten;
    } else if (u_preset == 5) {
        // CRT: phosphor scanlines + rolling sync beam + soft vignette
        float scan = 0.5 + 0.5 * sin(uv.y * 768.0 * 3.14159);
        float beam_y = fract(t * 0.16);
        float beam = exp(-pow((uv.y - beam_y) * 14.0, 2.0));
        vec2 dv = uv - 0.5;
        float vig = clamp(1.0 - dot(dv, dv) * 1.35, 0.35, 1.0);
        rgb = rgb * mix(1.0, 0.80 + 0.20 * scan, 0.65 * inten) * vig;
        rgb += acc * (beam * 0.22 + 0.06 * scan) * inten;
    }

    rgb = apply_bcsh_tint(clamp(rgb, 0.0, 1.0)) * u_color_a.a;
    gl_FragColor = vec4(rgb, 1.0);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_dynamic_bg_uniforms_are_inactive() {
        let u = DynamicBgUniforms::default();
        assert!(!u.is_active());
        assert_eq!(u.preset, 0);
    }

    #[cfg(unix)]
    #[test]
    fn dynamic_bg_shader_declares_all_five_presets_and_uniforms() {
        for needle in [
            "u_preset == 1",
            "u_preset == 2",
            "u_preset == 3",
            "u_preset == 4",
            "u_preset == 5",
            "uniform vec4 u_color_a;",
            "uniform vec4 u_color_b;",
            "uniform vec4 u_accent;",
            "apply_bcsh_tint",
        ] {
            assert!(
                DYNAMIC_BG_FRAGMENT_SHADER_SRC.contains(needle),
                "missing {needle} in dynamic bg shader"
            );
        }
    }
}
