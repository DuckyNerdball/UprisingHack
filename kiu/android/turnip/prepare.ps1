# Run from kiu/android with the NDK, Ninja and CMake available.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$revision = '8fae8ce254dfc1344527e05301e43f37dea2df80'
$archive = 'build/turnip15.zip'
$digest = 'b1c473f9ed922e3ceaa58f05ec242310bdf3dc759dbe0d210ffbcc2218157180'
$out = 'build/turnipDriverJni/arm64-v8a'
New-Item -Type Directory -Force $out | Out-Null
if (!(Test-Path build/adrenotools)) {
    git clone --no-checkout https://github.com/bylaws/libadrenotools.git build/adrenotools
    git -C build/adrenotools checkout --detach $revision
    git -C build/adrenotools submodule update --init --recursive
}
if ((git -C build/adrenotools rev-parse HEAD) -ne $revision -or (git -C build/adrenotools status --porcelain)) {
    throw 'Expected clean pinned libadrenotools checkout'
}
if (!(Test-Path $archive)) {
    Invoke-WebRequest https://github.com/faux123/turnip-faux123-driver/releases/download/v1.3.1/turnip_faux123_v1.3.1-turbo.adpkg.zip -OutFile $archive
}
if ((Get-FileHash $archive).Hash -ne $digest) { throw 'Unexpected Turnip package' }
Expand-Archive $archive build/turnip15 -Force
$ndk = $env:ANDROID_NDK_HOME.Replace('\','/')
cmake -S turnip -B build/turnip-cmake -G Ninja "-DCMAKE_TOOLCHAIN_FILE=$ndk/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-30 -DANDROID_STL=c++_static -DCMAKE_BUILD_TYPE=Release
if ($LASTEXITCODE) { throw 'CMake configuration failed' }
cmake --build build/turnip-cmake --target kiu_turnip
if ($LASTEXITCODE) { throw 'Driver bridge build failed' }
Copy-Item build/turnip-cmake/libkiu_turnip.so,build/turnip-cmake/adrenotools/src/hook/libmain_hook.so,build/turnip-cmake/adrenotools/src/hook/libhook_impl.so,build/turnip15/libvulkan_freedreno.so -Destination $out
