//! Linker options that shrink the release binary, and the icon and manifest for Windows. They
//! apply to `strata` alone.

use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let var = |key: &str| env::var(key).unwrap_or_default();
    let root = PathBuf::from(var("CARGO_MANIFEST_DIR"));
    let release = var("PROFILE") == "release";
    let gnu = var("CARGO_CFG_TARGET_ENV") == "gnu";
    let link = |option: &str| println!("cargo::rustc-link-arg-bins={option}");
    match var("CARGO_CFG_TARGET_OS").as_str() {
        "windows" => {
            embed_resources(&root, gnu, release);
            if release && gnu {
                link("-fuse-ld=lld");
                link("-Wl,--icf=all,--gc-sections,-O2,--no-seh,--no-insert-timestamp");
            } else if release {
                link("/OPT:REF,ICF");
            }
        }
        "linux" if release && gnu => {
            let script = root.join("tools/no-unwind.ld");
            println!("cargo::rerun-if-changed={}", script.display());
            // Functions with the same machine code become one.
            link("-Wl,--icf=all,--gc-sections,-O2");
            // Needs glibc 2.36, from 2022.
            link("-Wl,-z,pack-relative-relocs,--no-eh-frame-hdr");
            link(&format!("-Wl,-T,{}", script.display()));
        }
        _ => {}
    }
}

fn embed_resources(root: &std::path::Path, gnu: bool, release: bool) {
    let folder = root.join("packaging/windows");
    println!("cargo::rerun-if-changed={}", folder.display());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let (program, object, arguments): (_, _, &[&str]) = if gnu {
        (
            "x86_64-w64-mingw32-windres",
            out.join("strata-resources.o"),
            &["-O", "coff", "-c", "65001", "-o"],
        )
    } else {
        ("rc.exe", out.join("strata.res"), &["/nologo", "/fo"])
    };
    let source = folder.join("strata.rc");
    let mut command = Command::new(env::var("STRATA_RC").unwrap_or(program.into()));
    command.current_dir(&folder);
    if gnu {
        command.arg(&source).args(arguments).arg(&object);
    } else {
        command.args(arguments).arg(&object).arg(&source);
    }
    match command.status() {
        Ok(status) if status.success() => {
            println!("cargo::rustc-link-arg-bins={}", object.display())
        }
        _ if release => panic!("Windows release requires the native resource compiler (STRATA_RC or rc.exe/windres)"),
        _ => println!("cargo::warning=No resource compiler: the app gets no icon and no manifest"),
    }
}
