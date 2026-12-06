use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if env::var_os("CARGO_FEATURE_C_NEON").is_none() {
        return;
    }

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let neon_dir = manifest_dir.join("../../c/imaging_neon");
    let src_c = neon_dir.join("kindle_imaging_neon.c");
    let hdr_h = neon_dir.join("kindle_imaging_neon.h");
    println!("cargo:rerun-if-changed={}", src_c.display());
    println!("cargo:rerun-if-changed={}", hdr_h.display());
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=AR");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let obj_path = out_dir.join("kindle_imaging_neon.o");
    let lib_path = out_dir.join("libkindle_imaging_neon.a");

    let target = env::var("TARGET").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let is_arm_cross = target != host && target.starts_with("armv7");

    let mut cc_cmd = if let Ok(cc) = env::var("CC") {
        let mut cmd = Command::new(cc);
        if is_arm_cross {
            cmd.args(["-mcpu=cortex-a7", "-mfpu=neon"]);
        }
        cmd
    } else if is_arm_cross {
        let mut cmd = Command::new("zig");
        let zig_target = if target.contains("musleabihf") {
            "arm-linux-musleabihf"
        } else if target.contains("gnueabihf") {
            "arm-linux-gnueabihf"
        } else {
            "arm-linux-musleabi"
        };
        cmd.args([
            "cc",
            "-target",
            zig_target,
            "-mcpu=cortex_a7",
            "-mfpu=neon",
        ]);
        cmd
    } else {
        Command::new("cc")
    };

    let status = cc_cmd
        .args(["-std=c11", "-O3", "-Wall", "-Wextra", "-Werror", "-c"])
        .arg(&src_c)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("failed to invoke C compiler for kindle_imaging_neon.c");
    assert!(
        status.success(),
        "C compiler failed building kindle_imaging_neon.c (status={status})"
    );

    let mut ar_cmd = if let Ok(ar) = env::var("AR") {
        Command::new(ar)
    } else if is_arm_cross && env::var("CC").is_err() {
        let mut cmd = Command::new("zig");
        cmd.arg("ar");
        cmd
    } else {
        Command::new("ar")
    };

    let ar_status = ar_cmd
        .arg("rcs")
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("failed to invoke archiver for libkindle_imaging_neon.a");
    assert!(
        ar_status.success(),
        "archiver failed creating libkindle_imaging_neon.a (status={ar_status})"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=kindle_imaging_neon");
}
