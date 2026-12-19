//! Embeds the Windows resources: icon, version information and application manifest.
//!
//! * `assets/app.rc.in` is a hand-written UTF-8 resource script; the version and the absolute
//!   paths of `assets/app.ico` / `assets/app.manifest` are filled in here and the result is
//!   compiled with `embed-resource` (windres on windows-gnu, rc.exe on msvc).
//! * windows-gnu only: gcc links MinGW's `default-manifest.o` into every exe, which would give
//!   the exe a second RT_MANIFEST resource next to ours ("multiple non-default manifests", and
//!   Windows picks one of them at random). An empty object of the same name is put into a
//!   folder that is searched first (`-B<dir>/`), so only our manifest remains
//!   (research/gui-stack/NOTES.md, section 7 and its verification).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc.in");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");

    let assets = manifest_dir.join("assets");
    let template = fs::read_to_string(assets.join("app.rc.in")).expect("assets/app.rc.in is readable");
    let script = template
        .replace("@ICON@", &rc_path(&assets.join("app.ico")))
        .replace("@MANIFEST@", &rc_path(&assets.join("app.manifest")))
        .replace("@VERSION_COMMAS@", &version_commas(&version))
        .replace("@VERSION@", &version);
    assert!(!script.contains('@'), "app.rc.in has an unknown @placeholder@");
    let rc = out_dir.join("app.rc");
    fs::write(&rc, script).expect("OUT_DIR is writable");

    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("the Windows resources (icon, version, manifest) compile");

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let dir = out_dir.join("no-default-manifest");
        fs::create_dir_all(&dir).expect("OUT_DIR is writable");
        fs::write(dir.join("default-manifest.o"), empty_coff_object()).expect("OUT_DIR is writable");
        // gcc looks up `default-manifest.o` in its startfile prefixes; -B puts ours first.
        println!("cargo:rustc-link-arg-bins=-B{}/", dir.display().to_string().replace('\\', "/"));
    }
}

/// A path as a string literal body for the resource compiler: forward slashes need no escaping.
fn rc_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// "0.1.0" -> "0,1,0,0" (FILEVERSION wants four numbers; pre-release suffixes are dropped).
fn version_commas(version: &str) -> String {
    let mut parts: Vec<u16> = version.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(4, 0);
    parts.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
}

/// An x86-64 COFF object with no sections and no symbols (just the 20-byte file header).
fn empty_coff_object() -> Vec<u8> {
    let mut o = Vec::with_capacity(20);
    o.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine: AMD64
    o.extend_from_slice(&0u16.to_le_bytes()); // NumberOfSections
    o.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    o.extend_from_slice(&0u32.to_le_bytes()); // PointerToSymbolTable
    o.extend_from_slice(&0u32.to_le_bytes()); // NumberOfSymbols
    o.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    o.extend_from_slice(&0u16.to_le_bytes()); // Characteristics
    o
}
