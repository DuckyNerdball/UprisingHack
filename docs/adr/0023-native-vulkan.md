# 23. A separate Vulkan renderer for recovered scenes

Accepted direction. Capture the game engine's scene submissions before PICA command generation. Start with a read-only observer. Move traversal, resource management, animation, culling and submission into native ownership only after parity checks.

Use Vulkan through ash on Linux and Windows. Keep a Vulkan render graph and direct device access. A second graphics backend and path tracing are outside this roadmap. The existing renderer remains the Compatibility tier. Native, Enhanced and Ray Traced share scene data. Probe required device features and SDK support separately. Set the minimum Vulkan version after hardware tests.

A final screen image loses object identity and may already include the HUD. Preserve [native UI replay](0001-native-ui-pass-replay.md), [widescreen projection](0003-dynamic-widescreen-projection-and-quad-squeeze.md) and [Stereo 3D](0020-stereo-3d-draws-the-right-eye-only-when-on.md) or fall back for the entire frame. The independent inspection view can ship to developers ahead of that integration.
