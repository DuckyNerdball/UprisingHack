# Local asset pipeline

Keep the original dump immutable. The first slice needs one mesh decoded with known index order and a traceable material. Cache only after comparing decoded output with an uncached load.

## Resource contract

Key resources by title, content revision and logical path or archive entry. Include source fingerprint, converter version, schema and conversion settings in cache invalidation. Each derived resource records dependencies and bounds. Validate counts, offsets, dimensions and allocation limits before decoding. Write to a temporary location and publish atomically. Discard stale or partial entries and rebuild locally.

| Input | Native output and comparison |
| --- | --- |
| Mesh and skeleton | Indexed geometry, bind pose and weights. Compare bounds and selected posed vertices. |
| Texture and material | Mip chain, color space, original shader properties and optional enhancement maps. Compare a known surface. |
| Animation | Timestamped tracks and events. Compare poses and event order at named ticks. |
| Level, light and effect | Typed placement and parameters where understood. Preserve original handling for unknown records. |

Apply overrides using [existing mod order](../adr/0010-mod-load-order.md). Keep original material behavior as the default. Optional packs may supply normal, roughness, metallic, emissive, occlusion, height and opacity maps. Plan glTF, PNG, EXR and KTX2 interchange separately from the internal cache format.

Regeneration must work after deleting the cache. Test a changed source, changed converter, malformed override and interrupted import. Keep generated game assets out of source control, releases and shared folders.
