# Verification protocol

## Checks available today

From `kiu/` run the following checks on a clean checkout. They use source metadata and synthetic inputs. The existing CI workspace test command includes both packages on code changes. Run the evidence check locally after edits to FINDINGS alone because documentation-only changes skip that workflow.

```sh
cargo test --locked -p kiu-engine -p kiu-recon
cargo clippy --locked -p kiu-engine -p kiu-recon --all-targets -- -D warnings
cargo run --locked -p kiu-recon -- check
```

## Differential execution contract

Capture the same starting registers, memory aliases, timing, random state and event cursor. Restore **two isolated copies**. Run the original and candidate once each. Compare return values, observable writes, untouched guard regions, ordering and requested side effects. Commit only the original result in Shadow. If a service, device, audio or save operation cannot be intercepted and isolated, skip Shadow and record why.

| Request | Allowed route |
| --- | --- |
| Disabled | Original, with experiment suppressed |
| Original | Original reference |
| Shadow | Compare only when isolation and session compatibility are established |
| Native | Verified, compatible implementation only |
| Automatic | Same safe gate today. Later choose among eligible implementations by capability. |

The engine registry currently resolves policy only. Future adapter code must check build identity, session and subsystem state, enforce Disabled before per-function requests, and drain work before swapping routes. Unknown names fall back. On mismatch preserve the first divergent tick, disable affected replacements and restore a known checkpoint if necessary. Never retry a committed effect.

## Local gameplay gate

Use the player's local dump with `kiu/tools/kiutrace` or the frontend. Keep saves, states and capture files under ignored local directories. Record build, region, fixture ID, input sequence, seed if controlled, tick profile, GPU, driver, resolution, Eye, options and active route. Replay the original twice before comparing a candidate.

Compare integer state and event order exactly. Define floating tolerances per field from observed baseline variation before testing. Record the maximum error and location. For unlit R4 compare projected positions, silhouette and depth order. For parity compare world and HUD separately with declared masks and screenshot thresholds.

Record warmup, sample count, CPU and GPU frame times, p50/p95/p99, dropped frames, input latency, audio underruns and live resource counts. Compare identical traces with the experiment off, observing and active. Require no unexplained state divergence or resource growth. Investigate regressions outside repeated baseline variation. Run the [full lifecycle](../RECONSTRUCTION_ROADMAP.md) before promotion. Publish only redistributable fixtures and aggregate measurements to CI.
