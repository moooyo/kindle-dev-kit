use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn make_cc_cmd(is_arm_cross: bool, target: &str) -> Command {
    if let Ok(cc) = env::var("CC") {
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
    }
}

fn make_ar_cmd(is_arm_cross: bool) -> Command {
    if let Ok(ar) = env::var("AR") {
        Command::new(ar)
    } else if is_arm_cross && env::var("CC").is_err() {
        let mut cmd = Command::new("zig");
        cmd.arg("ar");
        cmd
    } else {
        Command::new("ar")
    }
}

fn build_c_neon(manifest_dir: &Path, out_dir: &Path, is_arm_cross: bool, target: &str) {
    let neon_dir = manifest_dir.join("../../c/imaging_neon");
    let src_c = neon_dir.join("kindle_imaging_neon.c");
    let hdr_h = neon_dir.join("kindle_imaging_neon.h");
    println!("cargo:rerun-if-changed={}", src_c.display());
    println!("cargo:rerun-if-changed={}", hdr_h.display());

    let obj_path = out_dir.join("kindle_imaging_neon.o");
    let lib_path = out_dir.join("libkindle_imaging_neon.a");

    let status = make_cc_cmd(is_arm_cross, target)
        .args(["-std=c11", "-O3", "-fPIC", "-Wall", "-Wextra", "-Werror", "-c"])
        .arg(&src_c)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("failed to invoke C compiler for kindle_imaging_neon.c");
    assert!(
        status.success(),
        "C compiler failed building kindle_imaging_neon.c (status={status})"
    );

    let ar_status = make_ar_cmd(is_arm_cross)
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

fn build_turbo_jpeg(manifest_dir: &Path, out_dir: &Path, is_arm_cross: bool, target: &str) {
    let root = manifest_dir.join("../../vendor/libjpeg-turbo-3.1.0");
    let adapter = manifest_dir.join("../../c/imaging_neon/kindle_turbo_jpeg.c");
    let obj_dir = out_dir.join("turbo_jpeg_objs");
    std::fs::create_dir_all(&obj_dir).expect("create turbo_jpeg_objs dir");

    let dec_sources = [
        "src/jcomapi.c",
        "src/jdapimin.c",
        "src/jdapistd.c",
        "src/jdarith.c",
        "src/jdatasrc.c",
        "src/jdcoefct.c",
        "src/jdcolor.c",
        "src/jddctmgr.c",
        "src/jdhuff.c",
        "src/jdinput.c",
        "src/jdmainct.c",
        "src/jdmarker.c",
        "src/jdmaster.c",
        "src/jdmerge.c",
        "src/jdphuff.c",
        "src/jdpostct.c",
        "src/jdsample.c",
        "src/jerror.c",
        "src/jidctflt.c",
        "src/jidctfst.c",
        "src/jidctint.c",
        "src/jidctred.c",
        "src/jmemmgr.c",
        "src/jmemnobs.c",
        "src/jpeg_nbits.c",
        "src/jquant1.c",
        "src/jquant2.c",
        "src/jutils.c",
        "src/jaricom.c",
    ];
    let neon_sources = [
        "simd/arm/jdcolor-neon.c",
        "simd/arm/jdmerge-neon.c",
        "simd/arm/jdsample-neon.c",
        "simd/arm/jidctfst-neon.c",
        "simd/arm/jidctint-neon.c",
        "simd/arm/jidctred-neon.c",
    ];

    println!("cargo:rerun-if-changed={}", adapter.display());
    for hdr in ["jconfig.h", "jconfigint.h", "jversion.h", "neon-compat.h"] {
        println!(
            "cargo:rerun-if-changed={}",
            root.join("config").join(hdr).display()
        );
    }

    let arm_neon = target.starts_with("armv7") && target.contains("linux");
    let mut sources: Vec<PathBuf> = dec_sources.iter().map(|rel| root.join(rel)).collect();
    if arm_neon {
        sources.extend(neon_sources.iter().map(|rel| root.join(rel)));
    }
    sources.push(adapter);

    let mut objs = Vec::with_capacity(sources.len());
    for (idx, src) in sources.iter().enumerate() {
        println!("cargo:rerun-if-changed={}", src.display());
        let obj = obj_dir.join(format!("obj_{idx:02}.o"));
        let mut cmd = make_cc_cmd(is_arm_cross, target);
        cmd.arg("-O3")
            .arg("-fPIC")
            .arg("-w")
            .arg("-DBITS_IN_JSAMPLE=8")
            .arg("-DNO_GETENV")
            .arg("-I")
            .arg(root.join("config"))
            .arg("-I")
            .arg(root.join("src"))
            .arg("-I")
            .arg(root.join("simd"))
            .arg("-I")
            .arg(root.join("simd/arm"))
            .arg("-I")
            .arg(&root);
        if arm_neon {
            cmd.arg("-DKINDLE_LJT_NEON=1")
                .arg("-DWITH_SIMD=1")
                .arg("-DNEON_INTRINSICS")
                .args(["-Xclang", "-target-feature", "-Xclang", "+d32"])
                .args(["-Xclang", "-target-feature", "-Xclang", "+neon"]);
        }
        let status = cmd
            .arg("-c")
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .status()
            .expect("failed to invoke C compiler for libjpeg-turbo");
        assert!(
            status.success(),
            "C compiler failed building {} (status={status})",
            src.display()
        );
        objs.push(obj);
    }

    let lib_path = out_dir.join("libkindle_turbo_jpeg.a");
    let mut ar = make_ar_cmd(is_arm_cross);
    ar.arg("rcs").arg(&lib_path);
    for obj in &objs {
        ar.arg(obj);
    }
    let ar_status = ar
        .status()
        .expect("failed to invoke archiver for libkindle_turbo_jpeg.a");
    assert!(
        ar_status.success(),
        "archiver failed creating libkindle_turbo_jpeg.a (status={ar_status})"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=kindle_turbo_jpeg");
}

fn main() {
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=AR");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let target = env::var("TARGET").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let is_arm_cross = target != host && target.starts_with("armv7");

    if env::var_os("CARGO_FEATURE_C_NEON").is_some() {
        build_c_neon(&manifest_dir, &out_dir, is_arm_cross, &target);
    }
    if env::var_os("CARGO_FEATURE_TURBO_JPEG").is_some() {
        build_turbo_jpeg(&manifest_dir, &out_dir, is_arm_cross, &target);
    }
}
