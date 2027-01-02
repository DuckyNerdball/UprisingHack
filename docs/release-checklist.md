# Release checklist

What to test before a tag is pushed. [RELEASING.md](RELEASING.md) has the steps of the release itself.
Copy the list into the release's issue or PR and tick it there.

**Must** items block a release. The rest can ship as a known issue in the notes.
Test the archives the Build workflow made, not a local build: they are what players get.

## 1. Before testing

- [ ] **Must:** the release's work is on `main` through a PR, and the Build workflow passed on **Windows and Linux**.
- [ ] `upstream/main` is merged, or the fixes left out are known.
- [ ] No open bug is a regression since the last release.
- [ ] The version in `Cargo.toml` is higher than the last tag.
- [ ] CHANGELOG.md has one **Added**, **Changed** and **Fixed** section under the release, without lines the last release already had.
- [ ] README.md names menus and options as they are now.

## 2. Automated checks

Run these with nothing else using the processor or the graphics card.

- [ ] **Must:** `cargo test --profile iter --locked --workspace`
- [ ] **Must:** from `kiu/`, each `python3 -m unittest scripts/tests/test_*.py`
- [ ] `cargo run --locked -p kiu-recon -- check`
- [ ] `scripts/menu_check.py`: capture with the last release and this one, compare, and look at every picture that differs.
- [ ] `scripts/stress.py run combat warps reloads`: no crash, hang or memory that keeps growing ([stress testing](stress-testing.md)).
- [ ] `scripts/rate_check.py`: the game's clocks keep time at 60, 120, 144 and 240 Hz.

## 3. Install and update

On Windows and on Linux:

- [ ] **Must:** unzip into an empty folder, choose a dump, recompile, reach the title.
- [ ] **Must:** update over the **last release** with its saves, save states, settings, Mods and saved menu layouts. All are still there and load.
- [ ] **Must:** the old recompiled game still starts, and the new one takes over when its recompile ends.
- [ ] Windows without a compiler: the offered download works.
- [ ] Windows: `UserData` stays beside the program, and the folder can be moved.
- [ ] A folder whose path has spaces and accented letters.
- [ ] RecompLauncher: install, update, Play, and a few of its settings take effect.
- [ ] Delete the shader caches, then start a battle: no long freeze.

## 4. Each supported game

- [ ] **Must:** USA. Everything below.
- [ ] Europe: boot, one Air and one Land Battle, the menus, a second language.
- [ ] Japan: the same.
- [ ] Undub: boot, one battle, its voices.

## 5. Play

On the default settings:

- [ ] **Must:** a new file, from the name to the end of Chapter 1, without loading a state.
- [ ] **Must:** save, quit, start again, and the file is as it was left.
- [ ] One later chapter with each of: a vehicle, a boss with phases, a Crisis, a retry from Defeated!.
- [ ] Chapter 7's castle and Chapter 25, for stuck white or black screens (#108).
- [ ] Practice Range, then a chapter, for broken colors (#129).
- [ ] The Idol, Power and weapon flow: fuse, set Powers, Idol Toss, Offering.
- [ ] Two hours in one session: speed and memory stay level.

## 6. Input

- [ ] **Must:** mouse and keyboard: aim in Air and Land, dash, dodge, menus by hover, click and wheel.
- [ ] **Must:** a controller alone, from the Setup Screen to a finished battle.
- [ ] Gyro on real hardware: DualShock 4, DualSense, Switch Pro or Joy-Con. Name in the notes those not tried.
- [ ] Rebind, restart, and the bindings hold. A conflict offers a way out.
- [ ] Unplug and reconnect the controller in a battle.
- [ ] Alt-Tab in a battle: no stuck key, and the mouse is let go and caught again.

## 7. Picture and sound

- [ ] **Must:** 5:3, 16:9 and 21:9 on one screen: a battle, Pause, Chapter Select, Fiend's Cauldron and Chapter Results.
- [ ] 4:3, and Dual screen mode in each arrangement.
- [ ] Every Screen marked `?` under Rearranged in [screen status](screen-status.md).
- [ ] 60 Hz, a faster display, and VRR. Windowed and fullscreen.
- [ ] Vulkan and OpenGL. AMD, NVIDIA and Intel, at least one chapter each.
- [ ] Stereo 3D on, then off again.
- [ ] Music, voices and effects in step after an hour. Changing the output device.

## 8. Options that change a lot

- [ ] A texture pack and a code Mod, on, off and reordered.
- [ ] Save states: save, load, load one from the last release.
- [ ] Each setting changed once, then the program restarted: it stays. Restore Defaults works.

## Also for 0.7.0

New since 0.6.0, so there is no earlier release to compare with:

- [ ] **Must:** the one settings menu, opened from Setup, the Main Menu, Pause and the menu over a game, by mouse and by controller. Back returns to where it was opened.
- [ ] **Must:** the game's own settings changed there (assists, volumes, subtitles) are in the save after a restart.
- [ ] **Must:** with **Native renderer** off, pictures and speed are as in 0.6.0.
- [ ] **Native renderer** on: Chapter 1 from start to end, Low to High, 1x and 4x. Turn it on and off in a battle.
- [ ] A graphics card without ray tracing: the presets fall back and nothing crashes.
- [ ] FSR and motion blur in fast flight. HDR on a real HDR display; on an SDR one it stays off.
- [ ] **Setup**'s language and graphics choices, with no second dump, a wrong one and the right one.
- [ ] German, Italian and Japanese from another dump, and Japanese voices with English text.
- [ ] **Manage saves**: export, import each of folder, files and ZIP, restore the backup. Try a broken ZIP. The live save is never lost.
- [ ] **Import** for Mods: a folder, a ZIP, a duplicate name.
- [ ] **Check for updates** on a stable build, and with no network. It only links to the release.
- [ ] **Modern aiming** and **Mouse acceleration**, on and off in a chapter.
- [ ] **Together** with two computers: join, play a match, leave, pull one cable.
- [ ] The opening movie, the Retreat Dialog and the Fiend's Cauldron at every intensity.
- [ ] Settings made by 0.6.0: options that moved or were renamed keep their values.

## 9. The draft release

- [ ] Both archives and `SHA256SUMS.txt` are there, and the sums match.
- [ ] The archives hold no game data, logs, saves or local paths.
- [ ] The notes read well, name the known issues, and say if the update recompiles the game.
- [ ] Download both from the draft and start each once more, then press **Publish release**.
