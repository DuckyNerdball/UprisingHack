# Releasing

UprisingHack has two channels:

- **Stable:** `vX.Y.Z` tags. Each tag publishes a GitHub release with the Windows zip, the Linux tarball and `SHA256SUMS.txt`.
- **Nightly:** the rolling `nightly` prerelease, rebuilt from `main` each day it moves. Its notes list what's under **Unreleased** in [CHANGELOG.md](../CHANGELOG.md).

## Versions

The port is pre-1.0, so the minor number carries features and the patch number carries fixes:

- **Minor** (`0.5.0`): anything new a player can turn on or use (an option, a control, a Screen layout, a supported dump), or anything that makes an existing install recompile or changes the format of settings, saves or save states.
- **Patch** (`0.4.1`): fixes only. No new options, and no forced recompile unless the fix needs one; say so in the notes if it does.
- **Prerelease** (`0.5.0-pre`): any tag containing a hyphen is drafted as a GitHub prerelease. Set `version` in `Cargo.toml` and the `CHANGELOG.md` heading to `X.Y.Z-pre` so they match the tag.

## Changelog

Every pull request that changes something a player can notice adds a line under **Unreleased** in [CHANGELOG.md](../CHANGELOG.md), as that file describes. The PR templates ask for it. A fix that misses a release stays under Unreleased and goes out with the next one.

## Feature release (minor), from main

1. Open a chore PR that:
   - bumps `version` under `[workspace.package]` in `Cargo.toml` and runs `cargo update -w` so `Cargo.lock` follows;
   - renames `## [Unreleased]` in CHANGELOG.md to `## [X.Y.0] - YYYY-MM-DD`, adds a fresh empty `## [Unreleased]` above it, writes a short highlights paragraph under the new heading, and updates the compare links at the bottom;
   - updates the recompile time in `kiu/packaging/install.md` and `recomplauncher.json` if it changed.
2. Merge it, and wait for main's build to pass. Go through the [release checklist](release-checklist.md) with that build's archives.
3. Tag the merge commit and push the tag:

   ```sh
   git tag vX.Y.0 <merge commit>
   git push origin vX.Y.0
   ```

4. The Build workflow checks that the tag matches `Cargo.toml` and that CHANGELOG.md has a section for it, builds and smoke-launches both archives, and creates a **draft** release. Its notes are the changelog section followed by `kiu/packaging/install.md`.
5. Read the draft on the Releases page, edit it if needed, and press **Publish release**.

## Patch release, from a release branch

When main has nothing unreleased but fixes, release a patch from main as above. Otherwise:

1. Create the release branch from the last tag of that minor, once per minor:

   ```sh
   git push origin vX.Y.0^{commit}:refs/heads/release/X.Y
   ```

2. Cherry-pick the fix commits onto a branch from `release/X.Y` (`git cherry-pick -x <commit>`) and open a PR into `release/X.Y`. Its build and tests run like main's.
3. In the same PR or a second one into `release/X.Y`, bump the version to `X.Y.Z` and add a `## [X.Y.Z] - YYYY-MM-DD` section to CHANGELOG.md with the fixes.
4. Merge, go through the **Must** items of the [release checklist](release-checklist.md), tag the release branch's head as `vX.Y.Z`, push the tag, and publish the draft as above.
5. On main, add the same `## [X.Y.Z]` section to CHANGELOG.md (below Unreleased) and remove those fixes from Unreleased, so main's changelog stays complete.

## What stays manual

GitHub releases are published by a maintainer: pushing the tag and pressing **Publish release** on the draft. Everything else (version check, builds, checksums, notes) is the workflow's.
