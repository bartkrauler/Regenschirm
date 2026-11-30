//! Stages the GSettings schema so `cargo run` works without a system-wide
//! install. The Flatpak build installs the schema itself and never needs this.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=data/io.github.bartkrauler.Regenschirm.gschema.xml");

    let manifest = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is always set"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is always set")).join("schemas");
    let source = manifest.join("data/io.github.bartkrauler.Regenschirm.gschema.xml");
    let staged = out.join("io.github.bartkrauler.Regenschirm.gschema.xml");

    if std::fs::create_dir_all(&out).is_err() || std::fs::copy(&source, &staged).is_err() {
        println!("cargo:warning=could not stage the GSettings schema for development builds");
        return;
    }

    match Command::new("glib-compile-schemas").arg("--strict").arg(&out).status() {
        Ok(status) if status.success() => {}
        Ok(status) => println!("cargo:warning=glib-compile-schemas failed with status {status}"),
        Err(error) => println!("cargo:warning=could not run glib-compile-schemas: {error}"),
    }

    println!("cargo:rustc-env=REGENSCHIRM_DEV_SCHEMA_DIR={}", out.display());
}
