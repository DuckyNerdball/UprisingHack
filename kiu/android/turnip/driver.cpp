#include <jni.h>
#include <dlfcn.h>
#include <string>
#include <adrenotools/driver.h>

extern "C" JNIEXPORT jlong JNICALL
Java_io_github_patricksmill_uprising_TurnipApp_open(JNIEnv *env, jclass, jstring directory) {
    const char *utf = env->GetStringUTFChars(directory, nullptr);
    if (!utf) return 0;
    std::string path(utf);
    env->ReleaseStringUTFChars(directory, utf);
    // Only the immutable APK installation directory supplies libraries.
    // Keep the loader open for the entire lifetime of the ash dispatch tables.
    const auto driverDir = path + "/";
    void *loader = adrenotools_open_libvulkan(RTLD_NOW | RTLD_LOCAL,
        ADRENOTOOLS_DRIVER_CUSTOM, nullptr, path.c_str(), driverDir.c_str(),
        "libvulkan_freedreno.so", nullptr, nullptr);
    return loader ? reinterpret_cast<jlong>(dlsym(loader, "vkGetInstanceProcAddr")) : 0;
}
