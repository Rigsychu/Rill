use std::{env, path::PathBuf, process::Command};

fn desktop_scripts() {
    println!("cargo:rerun-if-env-changed=RILL_MINIFY_UI");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=extension/themes.js");
    let minify = env::var("RILL_MINIFY_UI").as_deref() == Ok("1");
    let assets = if minify {
        println!("cargo:rerun-if-changed=scripts/minify-ui.cjs");
        println!("cargo:rerun-if-changed=package-lock.json");
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ui");
        let status = Command::new("node")
            .arg("scripts/minify-ui.cjs")
            .arg(&out)
            .status()
            .expect(
                "Install Node.js and run npm ci --ignore-scripts to build the compact desktop UI",
            );
        assert!(status.success(), "Desktop UI build failed");
        out
    } else {
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("ui")
    };
    println!("cargo:rustc-env=RILL_DESKTOP_UI={}", assets.display());
    let themes = if minify {
        assets
    } else {
        assets.with_file_name("extension")
    };
    println!(
        "cargo:rustc-env=RILL_THEMES={}",
        themes.join("themes.js").display()
    );
}

fn main() {
    // "1" isolates the portable preview, even if the executable is renamed.
    // "installed" labels a local upgrade that keeps the normal Rill profile.
    println!("cargo:rustc-check-cfg=cfg(rill_labs_preview)");
    println!("cargo:rerun-if-env-changed=RILL_LABS_PREVIEW");
    if env::var("RILL_LABS_PREVIEW").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=rill_labs_preview");
    }
    desktop_scripts();
    println!("cargo:rerun-if-changed=assets/rill.ico");
    println!("cargo:rerun-if-changed=assets/rill.manifest");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut resources = winresource::WindowsResource::new();
        if env::var("RILL_LABS_PREVIEW").as_deref() == Ok("installed") {
            resources.set(
                "ProductVersion",
                concat!(env!("CARGO_PKG_VERSION"), " Labs"),
            );
        }
        resources
            .set_icon("assets/rill.ico")
            .set_manifest_file("assets/rill.manifest")
            .set("FileDescription", "Rill download manager")
            .set("ProductName", "Rill")
            .set("InternalName", "Rill")
            .compile()
            .expect("Could not embed Windows application resources");
    }
}
