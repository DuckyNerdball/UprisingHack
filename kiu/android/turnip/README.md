# Bundled Turnip driver

Private ARM64 builds (`-PlocalDump=...`) bundle Mesa Turnip for Adreno GPUs.
Gradle runs `./turnip/prepare.ps1` when the driver libraries are missing, which
needs the NDK, CMake and Ninja on PATH. Pass `-PnoTurnip` to leave the driver out.

The preparation script pins [libadrenotools](https://github.com/bylaws/libadrenotools/tree/8fae8ce254dfc1344527e05301e43f37dea2df80)
and checks the SHA-256 of the [faux123 1.3.1 turbo release](https://github.com/faux123/turnip-faux123-driver/releases/tag/v1.3.1).
The driver is the upstream binary. The app packages its own hooks and
driver in the extracted native library directory, without modifying Android.

On Android 11 and newer the app opens Turnip at startup and probes it for a
Vulkan 1.3 device. If the loader or probe fails, as on a Mali GPU, the app
uses the stock driver. **Use bundled Turnip driver on Adreno** on the main
screen turns it off at the next start, and the line under it says what
happened this launch. Renderer failure still falls back to software 3D.
Run `adb logcat -s ZakuroPreview` and check the loader and 3D backend lines.
