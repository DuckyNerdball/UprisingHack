#version 450
// colors come premultiplied and in sRGB; encode for SDR sRGB, HDR10 PQ, or scRGB linear targets
layout(push_constant) uniform Screen {
    vec2 size;
    uint output_mode; // 0 = SDR UNORM, 1 = SDR sRGB, 2 = HDR10 PQ, 3 = scRGB linear
    float ui_nits;
} screen;

layout(set = 0, binding = 0) uniform sampler2D image;

layout(location = 0) in vec2 frag_uv;
layout(location = 1) in vec4 frag_color;

layout(location = 0) out vec4 out_color;

const mat3 REC709_TO_REC2020 = mat3(
    0.6274040, 0.0690970, 0.0163916,
    0.3292820, 0.9195400, 0.0880132,
    0.0433136, 0.0113612, 0.8955950
);

vec3 linear_from_srgb(vec3 c) {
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

void main() {
    vec4 color = frag_color * texture(image, frag_uv);
    if (screen.output_mode != 0u) {
        vec3 straight = color.a > 1e-5 ? clamp(color.rgb / color.a, 0.0, 1.0) : vec3(0.0);
        vec3 lin = linear_from_srgb(straight);
        if (screen.output_mode == 1u) {
            color.rgb = lin * color.a;
        } else if (screen.output_mode == 2u) {
            vec3 pq = linear_nits_to_pq(max(REC709_TO_REC2020 * (lin * screen.ui_nits), vec3(0.0)));
            color.rgb = pq * color.a;
        } else {
            color.rgb = (lin * (screen.ui_nits / 80.0)) * color.a;
        }
    }
    out_color = color;
}
