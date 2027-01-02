# Vulkan rendering plan

Use ash directly. Keep Vulkan-specific resource transitions and synchronization visible. Start with an offscreen color and depth target, a fixed unlit shader, owned vertices and indices, and the selected camera. Compare a frozen tick and an independent inspection view before touching presentation.

| Tier | Required evidence |
| --- | --- |
| Compatibility | Current Zakuro path remains playable with the experiment off or unsupported |
| Native | Original style, animation, geometry, effects, UI and camera parity across supported content |
| Enhanced | Independently selectable raster effects, modern lighting, HDR and supported temporal reconstruction |
| Ray Traced | Optional hybrid shadows, reflections and indirect lighting with raster fallback |

## Pass order and resources

Upload versioned geometry and pose data. Declare read/write dependencies for skinning, opaque depth and color, velocity, optional lighting, transparent effects, temporal resolve, tone mapping and final UI composition. Track image layouts, queue ownership and lifetime until the last fence completes. Keep the HUD out of temporal history. Preserve native UI replay and input mapping. Handle both eyes independently when Stereo 3D is enabled.

For temporal reconstruction validate render and output extents, projection jitter, depth range, exposure, motion scale and sign, previous transforms and previous bone poses. Invalidate history on camera cuts, respawns, resolution changes or fallback. A static camera with a moving character must produce object motion. Transparent effects need explicit treatment. Evaluate DLSS, FSR and XeSS separately per supported SDK, platform and device. Evaluate frame generation separately from simulation and upscaling.

For ray tracing, build reusable geometry acceleration structures and per-frame instance structures from validated world data. Update animated geometry, visibility masks and material opacity. Test an off-screen occluder before enabling shadows. Budget GPU memory and update time. Disable unsupported effects without changing gameplay. Path tracing is outside scope.
