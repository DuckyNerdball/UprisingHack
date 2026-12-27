# Reconstruction roadmap

Current priority — [60 FPS at 4× in the single-player preview](reconstruction/r5-performance.md), followed by a 120 Hz evaluation.
Start with [progress](reconstruction/progress.md). A completed tool is evidence for its own task only. The first integration gate requires **one uninterrupted Chapter 1 run** plus repeatable checkpoints in both battles.

| ID | Depends on | Result and acceptance |
| --- | --- | --- |
| R0 | Existing inventory | Run [workbench checks](reconstruction/tooling.md) and synthetic history and routing tests without a dump. |
| R1 | R0 | Record local inputs, timing profile, checkpoints and original comparisons for the lifecycle below. Reproduce twice. |
| R2 | R1 | Capture the submitted camera read-only. Verify two projected landmarks and one moving target per battle against the same original tick and Eye. |
| R3 | R2 | Track a static mesh and two moving instances through draw reordering and disappearance. Resolve transforms, indices, materials and resource lifetime. |
| R4 | R3 | Draw these meshes unlit through ash, independently of PICA draws. Freeze and fly the inspection camera without moving gameplay. Compare captured poses against the original. |
| R5 | R4 | Pass the whole lifecycle, including fallback, reload and teardown. Switching the experiment off restores baseline output and input. |
| R6 | R5 | Expand native skinning, materials, lighting and effects toward chapter parity. Validate a Chapter 8 Land Battle before generalizing layouts. |
| R7 | R6 | Split world and HUD, expose depth, velocity and history. Evaluate temporal upscalers, HDR and independent presentation against measured baselines. |
| R8 | R6 plus verified geometry lifetime | Add optional hybrid shadows, reflections and indirect lighting one effect at a time. Verify fallback per capability. |
| R9 | Per-subsystem evidence | Extend the same cycle to assets, animation, simulation, AI, collision, audio and remaining services. Retire Zakuro dependencies only when their callers have migrated. |

## R5 acceptance log

| Chapter phase | Required observation |
| --- | --- |
| Load and opening flight | Start a new resource generation. Original loading and scripted sequences may remain visible. |
| Air Battle | Native world geometry follows the flight camera and moving objects. Compare a fixed input trace and inspect off-axis. |
| Air to land | Invalidate camera history and instance keys. No stale draw or one-frame flash. Keep audio continuous. |
| Land Battle | Turn around, move and return to a landmark. Check occlusion, object reuse and camera motion independently of flight. Require native geometry here too. |
| Boss encounter | Exercise handoff to compatibility on unsupported passes. No duplicated damage, dialogue or input. |
| Completion and unloading | Results agree with the reference. Drain GPU work and release chapter resources. Reload twice and check for accumulating handles. |

Keep debug comparison separate from the player's camera. Record the active renderer per phase. Compatibility in either required battle fails R5. Accuracy of final lighting belongs to R6. Use the [comparison protocol](reconstruction/verification.md) at every gate.
