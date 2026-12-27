# Modding SDK direction

Expose a resource key and a documented replacement contract as each subsystem becomes stable. The long-term test is a contributor creating a campaign without rebuilding the engine.

| Level | Initial contract | Later coverage |
| --- | --- | --- |
| Data | Validated manifests, dependencies and replacement assets | Weapons, enemies, encounters, levels, lighting and UI |
| Script | Sandboxed events, explicit capabilities, execution budgets and stable handles | AI, powers, missions, custom campaigns and scripted sequences |
| Native | Opt-in trusted plugins with a versioned binary interface | Rendering passes, importers and development tools |

Choose the script runtime after testing deterministic execution, memory ceilings and reload behavior. Do not expose Rust layout or guest addresses as an ABI. Native plugins run with host privileges. Keep them separate from sandboxed content and require explicit local trust.

Resolve dependency cycles and conflicts before activation. Report the winning source for each asset. Stage reloads at safe boundaries, retain old resources until readers finish and restore the previous set on failure. Block incompatible simulation edits during a match. See [multiplayer](multiplayer.md).

Deliver asset inspection and a sample independently authored replacement first. Version API examples, migration notes, level and encounter editors with the interfaces they exercise.
