//! the main thread runs the game's code, its stack is 8 MiB on Linux and only 1 MiB on Windows unless the program asks for more;
//! and the 3dsrecomp the recompile uses, for the stamp on what it builds

fn main() {
    // the 3dsrecomp a recompiled build came from goes in its stamp, so a new one recompiles the game
    let lock = "../../Cargo.lock";
    println!("cargo:rerun-if-changed={lock}");
    let rev = std::fs::read_to_string(lock)
        .ok()
        .and_then(|lock| {
            let package = lock.split("[[package]]").find(|package| package.contains("name = \"recomp3ds\""))?.to_owned();
            let source = package.lines().find(|line| line.starts_with("source = "))?;
            Some(source.rsplit('#').next()?.trim_end_matches('"').to_owned())
        })
        .unwrap_or_else(|| "local".to_owned());
    println!("cargo:rustc-env=RECOMP3DS_REV={rev}");
    let windows = std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|family| family == "windows");
    if windows {
        let stack = 8 << 20;
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:{stack}"),
            _ => println!("cargo:rustc-link-arg-bins=-Wl,--stack,{stack}"),
        }
        // the exe's icon in Explorer and the taskbar, from kiu/branding
        let icon = "../../kiu/branding/icon.ico";
        println!("cargo:rerun-if-changed={icon}");
        winresource::WindowsResource::new()
            .set_icon(icon)
            .compile()
            .expect("embed the Windows icon");
    }
}
