//! Run on the build host. Only the generated C targets Android.
use recomp3ds::{build, compile};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let input = env::args_os().nth(1);
    let sample = input.is_none();
    let emulator = !sample && env::var_os("UPRISING_X86_PREVIEW").is_some();
    let root = project.join(if sample {
        "build/sample"
    } else if emulator {
        "build/recompile"
    } else {
        "build/recompile-arm64"
    });
    fs::create_dir_all(&root)?;
    let rom = match input {
        Some(path) => PathBuf::from(path),
        None => {
            // ARM: mov r0, #42; bx lr. A standalone compiler test with no game data.
            let path = root.join("sample.cxi");
            let mut code = vec![0; 4096];
            code[..8].copy_from_slice(&[42, 0, 160, 227, 30, 255, 47, 225]);
            fs::write(&path, zakuro_fs::testing::ncch(1, Some(&code), &[]))?;
            path
        }
    };
    let digest = || -> std::io::Result<String> {
        let mut hash = Sha256::new();
        std::io::copy(&mut fs::File::open(&rom)?, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    };
    let before = digest()?;
    let generated = build::generate(
        &rom,
        |_| root.join("c"),
        None,
        &[],
        Default::default(),
        &|_| {},
    )?;
    let host = match env::consts::OS {
        "windows" => "windows-x86_64",
        "linux" => "linux-x86_64",
        "macos" => "darwin-x86_64",
        _ => return Err("Unsupported NDK host".into()),
    };
    let clang = PathBuf::from(env::var_os("ANDROID_NDK_HOME").ok_or("Set ANDROID_NDK_HOME")?)
        .join("toolchains/llvm/prebuilt")
        .join(host)
        .join("bin")
        .join(format!("clang{}", env::consts::EXE_SUFFIX))
        .canonicalize()?;
    let target = if emulator {
        "--target=x86_64-linux-android26"
    } else {
        "--target=aarch64-linux-android26"
    };
    let mut compiler = compile::Compiler::new(&clang, &[target, "-fPIC", "-fvisibility=hidden"]);
    if !emulator {
        compiler = compiler.optimizing(compile::Optimization::O1);
    }
    let objects = compile::objects(
        &compiler,
        &generated.dir,
        &generated.sources,
        &|n, total| {
            eprintln!("Compiled {n}/{total}");
            true
        },
        compile::Pace::Full,
    )?;
    // Use a response file to stay below the Windows command line limit.
    let mut list = String::new();
    for object in objects {
        list.push_str(&format!(
            "\"{}\"\n",
            object.display().to_string().replace('\\', "/")
        ));
    }
    let response = root.join("objects.rsp");
    fs::write(&response, list)?;
    let mut link = Command::new(clang);
    let library = if sample {
        link.arg("-fPIC")
            .arg("-I")
            .arg(&generated.dir)
            .arg(project.join("sample.c"));
        root.join("libuprising_sample.so")
    } else {
        root.join("libuprising_code.so")
    };
    let result = link
        .args([target, "-shared", "-Wl,-z,defs,-z,max-page-size=16384"])
        .arg(format!("@{}", response.display()))
        .args(["-lm", "-o"])
        .arg(&library)
        .status()?;
    if !result.success() {
        return Err("Android link failed".into());
    }
    if before != digest()? {
        return Err("Input changed during recompilation".into());
    }
    fs::write(root.join("dump.sha256"), before)?;
    println!("Built {}", library.display());
    Ok(())
}
