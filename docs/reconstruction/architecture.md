# Ownership and crate boundaries

Current workspace packages are `kiu/crates/kiu-engine` and `kiu/tools/kiu-recon`. Keep new modules in the smallest useful package until a second consumer or a dependency boundary warrants another crate.

| Proposed producer | Owns | Output |
| --- | --- | --- |
| `kiu-bridge` | Build detection, checked guest reads, calling conventions, hook registration | Validated, owned values from a single tick |
| `kiu-engine` | Replacement policy, lifecycle, simulation snapshots | Immutable scene samples and timestamped events |
| `kiu-assets` | Local decoding, import cache, mod precedence | Versioned CPU resources with stable keys |
| `kiu-renderer` | Vulkan resources, render graph, presentation history | World color, depth and optional auxiliary images |
| `kiu-modding` | API contracts, capability checks and script lifetime | Validated changes applied at declared boundaries |

The bridge depends on the engine. The engine cannot call into Zakuro, a graphics driver or the workbench. The renderer consumes snapshots. Inspection cameras and interpolated transforms stay private to presentation. Load, cut, rewind and unload advance a generation. Defer resource destruction until outstanding GPU work completes.

## Integration order

First observe the original submission with a default-off probe. Validate the title, build and field ranges before reading. An unsupported build, missing resource or uncertain pass leaves the original presentation intact. Only later add a hook to choose one complete world image per Eye. Preserve the existing Screen Transform, Placement list and hit-test pipeline.

Revisit the crate split when the first complete owned scene is available. Avoid mirroring every guest class as a public native type. Keep native asset IDs independent of guest pointers and Vulkan handles.
