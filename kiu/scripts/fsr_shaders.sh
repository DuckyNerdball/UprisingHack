#!/bin/sh
# Compiles the shaders of AMD's FSR 3.1.4 upscaler that kiu-renderer uses, into its src/fsr/.
# Needs git, glslc and network access. 1.1.4 is the last FidelityFX SDK with Vulkan shaders.
set -eu
commit=c6efa6bf7f2027b3ec94f28578bb5965eabb9e55
out=$(cd "$(dirname "$0")/../crates/kiu-renderer/src/fsr" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$work" init -q
git -C "$work" fetch -q --depth 1 --filter=blob:none https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK "$commit"
git -C "$work" sparse-checkout set --no-cone /LICENSE.txt /sdk/include/FidelityFX/gpu/ /sdk/src/backends/vk/shaders/fsr3upscaler/
git -C "$work" checkout -q FETCH_HEAD
gpu=$work/sdk/include/FidelityFX/gpu
callbacks=$gpu/fsr3upscaler/ffx_fsr3upscaler_callbacks_glsl.h
# The luma history is a 16-bit float image, which the GLSL has as 8 bits and the HLSL does not.
sed -i 's/\(BIND_UAV_LUMA_HISTORY, \)rgba8/\1rgba16f/' "$callbacks"
# A set's layout is as long as its last binding.
sed -i 's/binding = 1000/binding = 13/; s/binding = 1001/binding = 14/' "$callbacks"
grep -q 'BIND_UAV_LUMA_HISTORY, rgba16f' "$callbacks"
grep -q 'binding = 14) uniform sampler' "$callbacks"

compile() { # pass, whether the colors go past 1, file
    glslc --target-env=vulkan1.1 -O -fshader-stage=compute -I"$gpu" -I"$gpu/fsr3upscaler" \
        -DFFX_GPU=1 -DFFX_GLSL=1 -DFFX_HALF=0 -DFFX_SPD_NO_WAVE_OPERATIONS=1 \
        -DFFX_FSR3UPSCALER_OPTION_UPSAMPLE_SAMPLERS_USE_DATA_HALF=0 \
        -DFFX_FSR3UPSCALER_OPTION_ACCUMULATE_SAMPLERS_USE_DATA_HALF=0 \
        -DFFX_FSR3UPSCALER_OPTION_REPROJECT_SAMPLERS_USE_DATA_HALF=0 \
        -DFFX_FSR3UPSCALER_OPTION_POSTPROCESSLOCKSTATUS_SAMPLERS_USE_DATA_HALF=0 \
        -DFFX_FSR3UPSCALER_OPTION_UPSAMPLE_USE_LANCZOS_TYPE=2 \
        -DFFX_FSR3UPSCALER_OPTION_REPROJECT_USE_LANCZOS_TYPE=1 \
        -DFFX_FSR3UPSCALER_OPTION_HDR_COLOR_INPUT="$2" \
        -DFFX_FSR3UPSCALER_OPTION_LOW_RESOLUTION_MOTION_VECTORS=1 \
        -DFFX_FSR3UPSCALER_OPTION_JITTERED_MOTION_VECTORS=0 \
        -DFFX_FSR3UPSCALER_OPTION_INVERTED_DEPTH=0 \
        -DFFX_FSR3UPSCALER_OPTION_APPLY_SHARPENING=1 \
        "$work/sdk/src/backends/vk/shaders/fsr3upscaler/ffx_fsr3upscaler_$1_pass.glsl" -o "$3"
}
for pass in prepare_inputs luma_pyramid shading_change_pyramid shading_change prepare_reactivity luma_instability accumulate; do
    compile "$pass" 0 "$out/$pass.spv"
    compile "$pass" 1 "$work/hdr.spv"
    # only what differs is kept twice
    cmp -s "$out/$pass.spv" "$work/hdr.spv" || cp "$work/hdr.spv" "$out/${pass}_hdr.spv"
done
cp "$work/LICENSE.txt" "$out/LICENSE.txt"
