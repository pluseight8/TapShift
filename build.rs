//! Embed the native Windows icon, DPI policy and Comctl32 v6 manifest.
//! Linux builds don't invoke a resource compiler.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=packaging/windows");
    println!("cargo:rerun-if-env-changed=RC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let msvc = env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc";
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(if msvc {
        "tapshift.res"
    } else {
        "tapshift.o"
    });
    let tool = env::var_os("RC").map(PathBuf::from).unwrap_or_else(|| {
        if msvc {
            sdk_resource_compiler()
        } else {
            "x86_64-w64-mingw32-windres".into()
        }
    });
    let mut cmd = Command::new(tool);
    cmd.current_dir("packaging/windows");
    if msvc {
        cmd.arg("/nologo").arg("/fo").arg(&out).arg("tapshift.rc");
        println!("cargo:rustc-link-arg=/MANIFEST:NO");
    } else {
        cmd.args(["-i", "tapshift.rc", "-O", "coff", "-o"])
            .arg(&out);
    }
    assert!(
        cmd.status()
            .expect("Set RC to the Windows resource compiler")
            .success()
    );
    println!("cargo:rustc-link-arg={}", out.display());
}

fn sdk_resource_compiler() -> PathBuf {
    let kits = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default())
        .join("Windows Kits/10/bin");
    fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|dir| dir.file_name().to_string_lossy().starts_with("10."))
        .map(|dir| dir.path().join("x64/rc.exe"))
        .filter(|file| file.is_file())
        .max()
        .unwrap_or_else(|| "rc.exe".into())
}
