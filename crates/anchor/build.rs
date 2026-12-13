use std::path::Path;

/// Publishes the engine workspace root so a project's scaffolded manifest can point its
/// dependency back at this engine, wherever it was checked out.
fn main() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = crates.parent().expect("anchor sits under crates/");
    println!("cargo:rustc-env=ANCHOR_ENGINE_ROOT={}", root.display());
    println!("cargo:rerun-if-changed=build.rs");
}
