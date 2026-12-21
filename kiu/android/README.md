# Android display preview

Build a debug APK for Android 8 or later. On first launch, check for a
positive cycle count. Choose **Import game file** and select your
decrypted USA, European, Japanese or homuhomu Undub dump (3DS, CIA or
CXI, up to 4 GiB). Check the edition shown after import. Allow space for a
private copy alongside any previous import. The default APK checks the title
ID and RomFS and prepares the process without executing game code.
To run precompiled code in the standard APK without baking game code into
the package, export an ARM64 library on desktop with:

```sh
UprisingHack --export-android /path/to/dump.3ds --output UprisingHack-arm64.so
```

This embeds the dump's SHA-256 inside the `.so` (using `ANDROID_NDK_HOME` if
set, or desktop's Zig / Clang+LLD with no NDK required). Copy the `.so` to
your phone and choose **Import compiled code (.so)** after importing the
matching dump. Choose **Start preview** to start a fresh session. Back ends
the preview.

### Controls

Pair a Bluetooth controller in Android or plug in a USB gamepad. The preview
uses the most recent device to send input. Open **Controls** before launch
to remap buttons, adjust aim sensitivity and the stick dead zone, enable
phone gyro aiming or hide the touch overlay. Changes are saved immediately.

| Input | Default |
| --- | --- |
| Left / right stick | Move / aim |
| A / B | Confirm / back |
| RT / LT | Attack / use power |
| D-pad | Navigate, left and right cycle powers |
| L1 / R1 | Dodge / R |
| X / Y | Change view / Y |
| Start / Select | Pause or skip / Select |

On touchscreens, drag the two circles for movement and aiming. Tap the
game image for menu input. With both panels visible, tap the lower panel
in portrait or the right panel in landscape. With an
external display the phone remains the touch panel. Hide the overlay if
it covers a menu control. The phone gyro is off by default. When enabled,
**Invert vertical gyro aim** defaults on. Clear it for the previous direction.

### Performance

**Frame rate** defaults to variable timing up to 120 FPS, limited by the
display modes at the current resolution. The Android system decides which
refresh rate to grant. Choose 60 or 90 to lower the target, or **Original
timing** for the console clock. If the game code does not match the
variable-step patch, the preview automatically keeps original timing.

Keep **3D resolution** at 1× for the lowest rendering cost. The 2× and
3× options increase Vulkan rendering resolution on supported devices.
**Show performance** displays the active renderer and updates every second.
Native percentage measures guest instructions executed as recompiled code.
Core includes game execution and graphics commands. Output includes audio
delivery, screen copies, presentation and any waits in those steps. These
are elapsed times per frame, not separate CPU and GPU utilization counters.
Rebuilds counts skipped Vulkan presentations during swapchain changes.
FPS tracks submitted frames, not unique game pictures.

**Game sound** is on by default. The preview streams stereo 16-bit PCM
from the emulated DSP to Android's media output at the game's sample rate.
The setting is remembered. Playback pauses on temporary audio focus loss
and stops when the preview closes. Slow emulation can cause audio gaps.
For diagnostics, check `adb logcat -s ZakuroPreview` for the first
non-silent sample and the playback counters when exiting the preview.

### Display

**Top aspect ratio** offers 5:3, 16:9, 21:9 and Fit display (default).
Fit uses the available width from 5:3 to 32:9. On an external display
Fit uses the native 5:3 ratio. Explicit widescreen options still apply.

**Phone layout** offers the port's single-screen HUD, narration, pause, Cauldron
and menu hooks. Unfinished menus can show the lower screen beside the top
screen. If hooks are unavailable, both screens stay visible. Select **Both
screens · Auto** before launch for both panels, or **Large top + small touch
panel** for a smaller touch panel at the lower right. The app
follows the phone's orientation sensor even with auto-rotate disabled.
Auto stacks the panels in portrait and places them side by side in landscape.

Connect an Android presentation display to send the upper screen there
and keep the lower screen on the phone. Disconnecting restores the selected
layout during play. A mirrored output or a folding panel exposed as one
logical display counts as one screen. The external panel uses a frame copy,
which can reduce performance.

**Use Vulkan hardware rendering** is enabled by default. The 3D renderer
needs Vulkan 1.3 and a supported depth format. Devices without hardware
depth clamping use a vertex shader approximation for CPU-placed triangles.
Triangles crossing the depth limits may render differently. Devices without
push descriptors use ordinary descriptor sets. When the renderer and
presenter share a device, the presenter can sample the game screens
directly on the Android surface. Panels without a GPU image are uploaded
from memory. The display can still use Vulkan when 3D runs in software.

**Shade vertices on the GPU** is off by default. On an Adreno 660 it ran
about 25 times slower than shading on the CPU (3 FPS against 70 FPS).
Turn it on to compare. Private ARM64 builds also bundle the Turnip driver for
Adreno GPUs, see `turnip/README.md`.

If **Show performance** says **Software 3D**, read the reason on the same
line. The Vulkan version shown is the one the driver exposes to the app.
When the driver exposes less than 1.3, changing the resolution cannot
enable GPU rendering. For a disabled renderer, enable **Use Vulkan hardware
rendering** before starting the preview.

The startup message reports the renderer, display and CPU separately.
Check `adb logcat -s ZakuroPreview` for the device name and whether each
screen uses a direct GPU image. SwiftShader and llvmpipe run on the CPU.
Switch Vulkan off before
launch to use software 3D and the Android canvas.

For an x86-64 Android Studio emulator, install the Rust target with
`rustup target add x86_64-linux-android` and build with
`gradle assembleDebug -PemulatorPreview`. This variant has a separate
`.preview` application ID and skips the ARM64 compiler sample.

The build host runs 3dsrecomp on a two-instruction synthetic ARM program
and links the generated C with NDK Clang. The app calls the packaged
sample on startup. Expect **Recompiled ARM test passed (42)**. This
checks the return address and instruction budget as well as the result.
Recompilation runs on the build host, never on the phone.

## Private recompiled builds

From this directory, use `gradle assembleDebug "-PlocalDump=/absolute/path/to/dump.3ds"`
to build a separate app with the `.local` application ID suffix. Keep that
APK private. It contains native code generated from your dump. Import the
same file on the device. A SHA-256 mismatch stops the import before the
native library is opened. A matching dump gets one scheduler step with
a 4096-cycle deadline. Success requires native instructions beyond interpreter
fallbacks. The preview rechecks the file and uses the same library for
continuous execution. Untranslated instructions use the interpreter.
The Android app reports native and interpreted instruction counts every
120 frames in `adb logcat -s ZakuroPreview`. Native counts exclude interpreter
fallbacks inside compiled code.

To use the x86-64 emulator instead, add `-PemulatorPreview` to the same
Gradle command. This replaces the standard emulator preview, keeping its
imported file. A different dump requires a new private build. Compiling a
full dump can take several minutes and several GB of build space.

Run `gradle assembleDebug` without the property to return to the standard
APK. Both configurations use the same Gradle output path.

### Reproduce the synthetic startup test

On a Linux host with Clang, after building the default APK, run

```sh
clang -fPIC -shared build/sample/c/*.c -lm -o build/host-sample.so
SAMPLE_HOST_LIBRARY="$PWD/build/host-sample.so" cargo test --locked -p uprising-android -- --include-ignored
gradle assembleDebug -PlocalDump=build/startup-test.cxi
python3 test_sample.py build/outputs/apk/debug/*.apk build/startup-test.cxi
```

The Python test needs Unicorn 2.1.4 and pyelftools 0.33. The synthetic
file uses the USA title ID to exercise the import check. It contains
only a test program. On a device, install the local APK, import
`startup-test.cxi` and check for **Recompiled startup test passed**.
Importing `changed-test.cxi` should report a mismatch and preserve
the saved copy. These checks are separate from the automatic 42 test.

### Standalone cross-compilation

To exercise the host compiler separately, run
`cargo run --locked -p uprising-android --example recompile` from here.
An optional input path after `--` selects a local dump instead of the sample.
That standalone output stays under `build/recompile-arm64/libuprising_code.so`.
The x86-64 build uses `build/recompile/libuprising_code.so`.
Only an explicit localDump build packages it. This experimental path uses generic
code generation without the desktop hot profiles or custom hooks.
Keep any game-derived output private.

Reopen the app to check that the saved copy loads again. Try replacing
it with a text file and verify the error, then restart to confirm the
original still loads. Clearing app storage removes the private copy.

Use JDK 17, Gradle 8.9, Rust stable and the Android SDK. Install platform
35, build tools 35.0.0 and NDK 28.2.13676358. Set ANDROID_HOME to the SDK
directory and ANDROID_NDK_HOME to the installed NDK directory.

From this directory run

```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk --version 4.1.2 --locked
gradle assembleDebug
adb install -r build/outputs/apk/debug/*.apk
adb shell am start -n io.github.patricksmill.uprising/.MainActivity
```

The Android ARM64 core probe workflow also builds the APK and checks its
signature, architecture and JNI export. Launch on an ARM64 device to check
initialization. The debug signing key can change between CI runs.
