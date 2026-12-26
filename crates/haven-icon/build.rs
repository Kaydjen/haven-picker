//! Builds `assets/icon.svg` or `assets/icon.png`, whichever is there, into the program.

use std::path::PathBuf;
use std::{env, fs, process};

mod check {
    include!("src/check.rs");
}

fn main() {
    if let Err(why) = picture() {
        eprintln!("\n{why}\n");
        process::exit(1);
    }
}

fn picture() -> Result<(), String> {
    let folder = |name| env::var_os(name).map(PathBuf::from).ok_or("run this with cargo");
    let assets = folder("CARGO_MANIFEST_DIR")?.join("../../assets");
    // The folder as a whole: a file that comes, goes or changes there runs this again.
    println!("cargo::rerun-if-changed={}", assets.display());
    println!("cargo::rerun-if-changed=src/check.rs");
    let has = |name| assets.join(name).is_file();
    let name = check::choose(has("icon.svg"), has("icon.png"))?;
    let path = assets.join(name);
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    if name == "icon.png" {
        check::check_png(&fs::read(&path).map_err(failed)?)?;
    }
    let full = fs::canonicalize(&path).map_err(failed)?;
    let full = full.to_str().ok_or("the path of the app picture is not UTF-8")?;
    fs::write(
        folder("OUT_DIR")?.join("picture.rs"),
        format!("const PICTURE: &[u8] = include_bytes!(r#\"{full}\"#);\n"),
    )
    .map_err(|e| e.to_string())
}
