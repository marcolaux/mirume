//! Build script for `mirume-app`:
//! 1. Reads `packaging/version.env` (`MIRUME_BUILD_NUMBER`) and exposes it to
//!    `mirume-app` via `env!("MIRUME_BUILD_NUMBER")` on every platform.
//! 2. On Windows, compiles a Win32 `.rc` resource embedding
//!    `packaging/icons/mirume.ico` and full `VS_VERSION_INFO` metadata into
//!    `mirume.exe` using `rc.exe`, `llvm-rc`, or `windres` (zero extra crates).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();

    let version_env = repo_root.join("packaging").join("version.env");
    println!("cargo:rerun-if-changed={}", version_env.display());
    println!("cargo:rerun-if-env-changed=MIRUME_BUILD_NUMBER");

    let build_number = read_build_number(&version_env);
    println!("cargo:rustc-env=MIRUME_BUILD_NUMBER={build_number}");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        embed_windows_resources(&repo_root, &build_number);
    }
}

fn read_build_number(version_env: &Path) -> String {
    if let Ok(v) = env::var("MIRUME_BUILD_NUMBER") {
        let trimmed = v.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return trimmed.to_owned();
        }
    }
    if let Ok(text) = fs::read_to_string(version_env) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(val) = line.strip_prefix("MIRUME_BUILD_NUMBER=") {
                let val = val.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() && val.chars().all(|c| c.is_ascii_digit()) {
                    return val.to_owned();
                }
            }
        }
    }
    "10".to_owned()
}

fn embed_windows_resources(repo_root: &Path, build_number: &str) {
    let icon_path = repo_root.join("packaging").join("icons").join("mirume.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_owned());
    let mut parts = pkg_version.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = build_number.parse::<u16>().unwrap_or(0);

    let icon_line = if icon_path.is_file() {
        let escaped = icon_path.to_string_lossy().replace('\\', "\\\\");
        format!("1 ICON \"{escaped}\"\n")
    } else {
        String::new()
    };

    let rc_content = format!(
        r#"#pragma code_page(65001)
{icon_line}
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Marco Laux"
            VALUE "FileDescription", "Mirume — RAW & Video Darkroom"
            VALUE "FileVersion", "{pkg_version}.{build_number}"
            VALUE "InternalName", "mirume"
            VALUE "LegalCopyright", "Copyright (c) Marco Laux"
            VALUE "OriginalFilename", "mirume.exe"
            VALUE "ProductName", "Mirume"
            VALUE "ProductVersion", "{pkg_version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_file = out_dir.join("mirume.rc");
    if fs::write(&rc_file, rc_content).is_err() {
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let res_file = if target_env == "msvc" {
        out_dir.join("mirume.res")
    } else {
        out_dir.join("mirume_res.o")
    };

    let compiled = if target_env == "msvc" {
        try_compile_rc_msvc(&rc_file, &res_file)
    } else {
        try_compile_rc_gnu(&rc_file, &res_file)
    };

    if compiled && res_file.is_file() {
        println!("cargo:rustc-link-arg-bin=mirume={}", res_file.display());
    } else {
        println!("cargo:warning=mirume-app: Windows resource compiler (rc.exe/llvm-rc/windres) not found; skipping .ico/version resource");
    }
}

fn try_compile_rc_msvc(rc_file: &Path, res_file: &Path) -> bool {
    let fo_arg = format!("/fo{}", res_file.display());
    if Command::new("rc.exe")
        .args(["/nologo", &fo_arg])
        .arg(rc_file)
        .status()
        .is_ok_and(|s| s.success())
    {
        return true;
    }
    // Try finding rc.exe in Windows Kits SDK directories (common on GitHub Actions windows-latest).
    if let Some(rc_bin) = find_windows_kit_rc()
        && Command::new(rc_bin)
            .args(["/nologo", &fo_arg])
            .arg(rc_file)
            .status()
            .is_ok_and(|s| s.success())
    {
        return true;
    }
    Command::new("llvm-rc")
        .args(["/FO", &res_file.to_string_lossy()])
        .arg(rc_file)
        .status()
        .is_ok_and(|s| s.success())
}

fn try_compile_rc_gnu(rc_file: &Path, res_file: &Path) -> bool {
    for tool in ["windres", "x86_64-w64-mingw32-windres", "llvm-windres"] {
        if Command::new(tool)
            .arg(rc_file)
            .args(["-O", "coff", "-o"])
            .arg(res_file)
            .status()
            .is_ok_and(|s| s.success())
        {
            return true;
        }
    }
    false
}

fn find_windows_kit_rc() -> Option<PathBuf> {
    let pf86 = env::var_os("ProgramFiles(x86)")?;
    let bin_root = PathBuf::from(pf86).join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(&bin_root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    let arch = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64") {
        "arm64"
    } else {
        "x64"
    };
    for ver in versions {
        let candidate = ver.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
