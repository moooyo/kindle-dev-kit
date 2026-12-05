use std::{collections::HashMap, path::PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ui_kit_dir = manifest_dir.join("../../ui");
    println!("cargo:rerun-if-changed={}", ui_kit_dir.display());
    println!("cargo:rerun-if-changed=ui/smoke.slint");

    let config = slint_build::CompilerConfiguration::new()
        .with_library_paths(HashMap::from([("kindle-ui".into(), ui_kit_dir)]));
    slint_build::compile_with_config("ui/smoke.slint", config)
        .expect("Compile @kindle-ui smoke window");
}
