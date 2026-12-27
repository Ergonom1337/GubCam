use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=resources/gubcam.rc");
    println!("cargo:rerun-if-changed=../../assets/gubcam.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let rc_file = manifest_dir.join("resources").join("gubcam.rc");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res_file = out_dir.join("gubcam.res");

    // Locate portable llvm-rc.exe inside .local_env first, then PATH.
    let local_llvm_rc = manifest_dir
        .join("..")
        .join("..")
        .join(".local_env")
        .join("tools")
        .join("llvm")
        .join("bin")
        .join("llvm-rc.exe");
    let rc_bin = if local_llvm_rc.exists() {
        local_llvm_rc
    } else {
        PathBuf::from("llvm-rc.exe")
    };

    let status = Command::new(&rc_bin)
        .args([
            "/fo",
            res_file.to_str().unwrap(),
            rc_file.to_str().unwrap(),
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
        Ok(s) => {
            println!("cargo:warning=llvm-rc failed with status {s}; EXE will use default icon");
        }
        Err(e) => {
            println!("cargo:warning=llvm-rc unavailable ({e}); EXE will use default icon");
        }
    }
}
