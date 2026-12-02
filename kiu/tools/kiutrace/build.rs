//! the main thread runs the game's code, recompiled code too (KIUTRACE_LIB): its stack is 8 MiB on Linux and only 1 MiB
//! on Windows unless the program asks for more, as crates/zakuro/build.rs does for the frontend

fn main() {
    if std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|family| family == "windows") {
        let stack = 8 << 20;
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:{stack}"),
            _ => println!("cargo:rustc-link-arg-bins=-Wl,--stack,{stack}"),
        }
    }
}
