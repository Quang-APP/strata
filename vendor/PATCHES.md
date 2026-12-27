# Local patches to GPUI 0.3.0

The six crates come from crates.io (Apache-2.0, Zed Industries). Each change is marked
"Local patch (Strata)" in the code, apart from those for older compilers.

| Crate | Change | Why |
|---|---|---|
| gpui | `drop_guard.rs` stands in for `std::mem::DropGuard` | Unstable on Rust 1.97 |
| gpui | `svg` feature, off | Drops usvg, resvg and regex from the binary |
| gpui | Examples, tests and docs removed | Smaller source |
| gpui_platform_linux | `strip_prefix` for `trim_prefix` | Unstable on Rust 1.97 |
| gpui_platform_linux | `desktop-services` feature, off | Drops the D-Bus client: portals, keyring, notifications, power events, screen readers |
| gpui_renderer_wgpu | System fonts load the first time a character needs them | Faster start |
| gpui_renderer_wgpu | OpenGL only when no Vulkan driver is installed, or with `STRATA_GL=1` | Faster start, less memory |
| gpui | The `windows-manifest` feature does nothing | Strata brings its own manifest, and a program can hold only one |
| gpui_platform_windows | Direct3D 11 alone, and Direct Manipulation behind a feature | Smaller, and builds with mingw-w64 |
| gpui_platform_windows | No `icuuc.dll`, and font fallback without `GetFontSet` | Starts on systems that lack them |
| gpui_renderer_d3d11 | Shaders compiled ahead of time in `compiled/`, by `tools/compile_shaders.c` | No shader compiler at build time or at start |
| gpui_platform_macos | `map(..).unwrap_or_default()` for `map_or_default` | Unstable on Rust 1.97 |

To go back to the originals, remove `[patch.crates-io]` from `Cargo.toml` (needs a newer Rust).
