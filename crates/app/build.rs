//! Takes in the logo, if there is one yet, and describes the Windows program.
//!
//! Put the logo at `assets/logo.png` (square, at least 256 pixels). It then appears in
//! the sidebar, in the Windows program and in every installer. The sidebar and the README
//! use `assets/logo-dark.png` on light backgrounds, if there is one.

use std::{env, fs, path::Path};

fn main() {
    let out = env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let logo = Path::new("../../assets/logo.png");
    println!("cargo::rustc-check-cfg=cfg(has_logo)");
    println!("cargo::rerun-if-changed=../../assets");
    println!("cargo::rerun-if-changed=../../packaging/windows/trackcast.rc");
    let has_logo = logo.is_file();
    if has_logo {
        println!("cargo::rustc-cfg=has_logo");
        fs::copy(logo, out.join("logo.png")).unwrap();
        let dark = logo.with_file_name("logo-dark.png");
        let dark = if dark.is_file() { &dark } else { logo };
        fs::copy(dark, out.join("logo-dark.png")).unwrap();
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let part = |name: &str| env::var(format!("CARGO_PKG_VERSION_{name}")).unwrap();
    let mut macros = vec![
        format!("VER_MAJOR={}", part("MAJOR")),
        format!("VER_MINOR={}", part("MINOR")),
        format!("VER_PATCH={}", part("PATCH")),
        format!("VER_TEXT=\"{}\"", env::var("CARGO_PKG_VERSION").unwrap()),
    ];
    if has_logo {
        let icon = out.join("trackcast.ico");
        image::open(logo)
            .expect("assets/logo.png is not a picture")
            .resize_to_fill(256, 256, image::imageops::FilterType::Lanczos3)
            .to_rgba8()
            .save(&icon)
            .unwrap();
        let path = icon.display().to_string().replace('\\', "/");
        macros.push(format!("ICON_PATH=\"{path}\""));
    }
    embed_resource::compile("../../packaging/windows/trackcast.rc", &macros)
        .manifest_optional()
        .expect("could not embed the Windows resources");
}
