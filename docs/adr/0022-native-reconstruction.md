# 22. Replace subsystems through verified Rust boundaries

Accepted direction. Recompilation preserves unknown behavior while we recover complete subsystem contracts through playable vertical slices. A matching decompilation would spend effort reproducing compiler decisions that are irrelevant to those contracts.

Use Rust for recovered systems, C for transitional overrides and narrow C++ wrappers only for SDKs that require them. Keep port-specific source under `kiu/`. Guest addresses and calling conventions belong in a removable adapter. A native component must be testable with owned inputs and no emulator.

Retain Original, Disabled, Shadow, Native and Automatic choices. Switch only between completed operations after draining work and transferring state or reloading a checkpoint. Shadow needs isolated inputs. Production activation needs verification and compatibility evidence. See [verification](../reconstruction/verification.md).

This costs extra adapters and two implementations during migration. Remove a dependency only after replacing its data loading, timing, error handling and teardown paths as well as the visible output.
