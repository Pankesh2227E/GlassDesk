use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/glassdesk.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let rc_path = manifest_dir.join("assets").join("app.rc");
    let ico_path = manifest_dir.join("assets").join("glassdesk.ico");
    if !rc_path.exists() || !ico_path.exists() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "msvc" {
        let out_res = out_dir.join("app_res.res");
        if let Some(rc) = find_msvc_rc() {
            let status = Command::new(rc)
                .arg("/nologo")
                .arg("/DINCLUDE_MANIFEST")
                .arg("/fo")
                .arg(&out_res)
                .arg(&rc_path)
                .status();
            if status.map(|s| s.success()).unwrap_or(false) {
                println!("cargo:rustc-link-arg-bins={}", out_res.display());
            }
        }
        return;
    }

    let out_obj = out_dir.join("app_res.o");
    if let Some(windres) = find_gnu_windres() {
        let status = Command::new(windres)
            .arg("-I")
            .arg(manifest_dir.join("assets"))
            .arg("-i")
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&out_obj)
            .status();
        if status.map(|s| s.success()).unwrap_or(false) {
            println!("cargo:rustc-link-arg-bins={}", out_obj.display());
        } else {
            println!("cargo:warning=windres failed; building without embedded icon resource");
        }
    } else {
        println!("cargo:warning=windres not found; building without embedded icon resource");
    }
}

fn find_gnu_windres() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let dstr = dir.to_string_lossy().to_ascii_lowercase();
            // Skip broken legacy C:\MinGW\bin if present
            if dstr == r"c:\mingw\bin" {
                continue;
            }
            let cand = dir.join("windres.exe");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let winlibs = Path::new(&local).join(
            r"Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin\windres.exe",
        );
        if winlibs.exists() {
            return Some(winlibs);
        }
    }
    None
}

fn find_msvc_rc() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits) {
        let mut versions: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
        versions.sort();
        for v in versions.into_iter().rev() {
            let cand = v.join("x64").join("rc.exe");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
}
