//! Linker options that shrink the release binary, and the icon and manifest for Windows. They
//! apply to `strata` alone.

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=Cargo.toml");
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
    println!("cargo::rerun-if-env-changed=STRATA_RC");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // Keep all four VERSIONINFO fields tied to the package version; never
    // maintain a second release version in the checked-in RC file.
    let package_version = env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    let version_component = |key| {
        env::var(key).expect("Cargo version component").parse::<u16>()
            .expect("Windows VERSIONINFO version components must fit in 16 bits")
    };
    let major = version_component("CARGO_PKG_VERSION_MAJOR");
    let minor = version_component("CARGO_PKG_VERSION_MINOR");
    let patch = version_component("CARGO_PKG_VERSION_PATCH");
    fs::write(
        out.join("strata-version.h"),
        format!("#define STRATA_VERSION_NUM {major},{minor},{patch},0\n#define STRATA_VERSION_TEXT \"{package_version}\"\n"),
    ).expect("write Windows version resource header");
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
        command.arg("-I").arg(&out).arg(&source).args(arguments).arg(&object);
    } else {
        command.arg("/I").arg(&out).args(arguments).arg(&object).arg(&source);
    }
    match command.status() {
        Ok(status) if status.success() => {
            println!("cargo::rustc-link-arg-bins={}", object.display())
        }
        _ if release => panic!("Windows release requires the native resource compiler (STRATA_RC or rc.exe/windres)"),
        _ => println!("cargo::warning=No resource compiler: the app gets no icon and no manifest"),
    }
}
