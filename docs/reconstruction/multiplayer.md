# Multiplayer boundary

Keep session compatibility independent of presentation choices. The reconstruction effort does not select a transport or require rollback.

| Domain | Policy |
| --- | --- |
| Movement, AI, hit tests, gameplay camera, damage, RNG, rewards | Authoritative simulation, versioned and compared at equal ticks |
| Cosmetic camera, UI, lighting, upscaling and visual particles | Presentation only, subject to session visibility policy |
| Mixed effects | Simulate gameplay consequences once and send immutable events to presentation |

Before joining compare wire version, region compatibility, timing, gameplay replacements and gameplay mods. Reject mismatches before applying changes. Keep a shared public FOV and visibility policy. Private sessions may agree on compatible changes. Keep modified rewards separate and avoid automatic downloads.

Start at matched console cadence with timing mods off. Validate fixed 60 separately. Keep variable-step multiplayer gated on evidence. Use matching builds on two PCs first, then exercise six-player play. Compare results and rewards with different rendering tiers. For divergence, compare a canonical simulation digest at matching ticks and locate the first differing event. Exclude pointers, padding and presentation state. Test duplicate side effects and snapshot cost before considering resimulation.
