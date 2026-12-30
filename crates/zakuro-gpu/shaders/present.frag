#version 450
// compiled twice, as is and w/ STEREO defined, which draws the top screen's two pictures in one for 3D
//   glslc present.frag -o present.frag.spv
//   glslc -DSTEREO present.frag -o present_stereo.frag.spv
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 colour;
layout(set = 0, binding = 0) uniform sampler2D screen;
#ifdef STEREO
layout(set = 0, binding = 1) uniform sampler2D right_eye;
#endif
// where the screen lies in the image, its corner and size as texture coords,
// then the corners inset by half a texel, which samples stay inside so filtering takes nothing from around it
// the whole image when it holds just the screen
// then how a screen drawn bigger than its pixels gets filtered, 0 smooth, 1 pixels, 2 sharp
// output_mode: 0 SDR UNORM, 1 SDR sRGB, 2 HDR10 PQ (Rec.2020), 3 scRGB linear (1.0 = 80 nits)
// source_hdr: 0 sRGB input up to 1.0, 1 the same past it (1.0 = paper_white)
layout(push_constant) uniform Crop {
    layout(offset = 16) vec4 area;
    vec4 bounds;
    int mode;
    int output_mode;
    int source_hdr;
    float paper_white;
#ifdef STEREO
    // how the eyes are shown, 1 in red and cyan, 2 on alternate rows, if they swap, then where the right eye's picture lies
    int stereo;
    int swap;
    int right_hdr;
    int unused;
    vec4 right_area;
    vec4 right_bounds;
#endif
} crop;

const mat3 REC709_TO_REC2020 = mat3(
    0.6274040, 0.0690970, 0.0163916,
    0.3292820, 0.9195400, 0.0880132,
    0.0433136, 0.0113612, 0.8955950
);

vec3 srgb_to_linear(vec3 c) {
    vec3 x = max(c, vec3(0.0));
    return mix(x / 12.92, pow((x + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), x));
}

vec3 linear_nits_to_pq(vec3 nits) {
    vec3 y = clamp(nits / 10000.0, 0.0, 1.0);
    const float m1 = 2610.0 / 16384.0;
    const float m2 = 2523.0 / 32.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = 2413.0 / 128.0;
    const float c3 = 2392.0 / 128.0;
    vec3 ym1 = pow(y, vec3(m1));
    return pow((c1 + c2 * ym1) / (1.0 + c3 * ym1), vec3(m2));
}

vec3 to_display(vec3 rgb, int is_hdr) {
    if (crop.output_mode == 0) {
        return clamp(rgb, 0.0, 1.0);
    }
    vec3 lin = srgb_to_linear(is_hdr != 0 && crop.output_mode != 1 ? rgb : clamp(rgb, 0.0, 1.0));
    if (crop.output_mode == 1) {
        return lin;
    }
    vec3 nits = lin * crop.paper_white;
    if (crop.output_mode == 2) {
        return linear_nits_to_pq(max(REC709_TO_REC2020 * nits, vec3(0.0)));
    }
    return nits / 80.0;
}

// a screen drawn bigger than the window shows it gets averaged over every texel a window pixel covers,
// smoothing its edges like drawing at a higher res should
// one drawn smaller gets filtered as asked
// a bit over a texel a pixel still counts as one, at 1 to 1 the derivatives land on either side of it
vec3 shown(sampler2D image, vec4 area, vec4 bounds) {
    vec2 at = area.xy + uv * area.zw;
    vec2 size = vec2(textureSize(image, 0));
    vec2 covered = fwidth(at) * size;
    if (max(covered.x, covered.y) <= 1.001) {
        vec2 texel = at * size;
        if (crop.mode == 1) {
            // the nearest texel, its middle sampled
            at = (floor(texel) + 0.5) / size;
        } else if (crop.mode == 2) {
            // bilinear between texel centers, its blend squeezed into the one window pixel each texel's edge falls in, at any scale
            vec2 scale = 1.0 / max(covered, vec2(1e-6));
            vec2 centred = texel - 0.5;
            vec2 blend = clamp((fract(centred) - 0.5) * scale + 0.5, 0.0, 1.0);
            at = (floor(centred) + 0.5 + blend) / size;
        }
        return texture(image, clamp(at, bounds.xy, bounds.zw)).rgb;
    }
    // each sample is bilinear, so it already averages its four texels
    ivec2 taps = ivec2(clamp(ceil(covered), 1.0, 4.0));
    vec3 sum = vec3(0.0);
    for (int y = 0; y < taps.y; y++) {
        for (int x = 0; x < taps.x; x++) {
            vec2 offset = ((vec2(x, y) + 0.5) / vec2(taps) - 0.5) * covered / size;
            sum += texture(image, clamp(at + offset, bounds.xy, bounds.zw)).rgb;
        }
    }
    return sum / float(taps.x * taps.y);
}

void main() {
#ifdef STEREO
    vec3 left = shown(screen, crop.area, crop.bounds);
    vec3 right = shown(right_eye, crop.right_area, crop.right_bounds);
    int left_hdr = crop.source_hdr;
    int right_hdr = crop.right_hdr;
    if (crop.swap != 0) {
        vec3 other = left;
        left = right;
        right = other;
        int other_hdr = left_hdr;
        left_hdr = right_hdr;
        right_hdr = other_hdr;
    }
    if (crop.stereo == 1) {
        // Dubois' red and cyan projection operates on sRGB-encoded values.
        vec3 l_srgb = clamp(left, 0.0, 1.0);
        vec3 r_srgb = clamp(right, 0.0, 1.0);
        vec3 red = vec3(dot(l_srgb, vec3(0.437, 0.449, 0.164)), dot(l_srgb, vec3(-0.062, -0.062, -0.024)), dot(l_srgb, vec3(-0.048, -0.050, -0.017)));
        vec3 cyan = vec3(dot(r_srgb, vec3(-0.011, -0.032, -0.007)), dot(r_srgb, vec3(0.377, 0.761, 0.009)), dot(r_srgb, vec3(-0.026, -0.093, 1.234)));
        colour = vec4(to_display(clamp(red + cyan, 0.0, 1.0), 0), 1.0);
    } else {
        // window rows from the top, even ones the left eye's
        bool even = (int(gl_FragCoord.y) & 1) == 0;
        colour = vec4(to_display(even ? left : right, even ? left_hdr : right_hdr), 1.0);
    }
#else
    colour = vec4(to_display(shown(screen, crop.area, crop.bounds), crop.source_hdr), 1.0);
#endif
}
