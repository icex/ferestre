//! Builds the library that notes what a game asks of the graphics card, which the
//! program then has in itself: so it is there wherever the program is, and of its version.

use std::path::Path;

const SOURCE: &str = "../../native/card-notes/card_notes.c";

fn main() {
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-changed=build.rs");
    let out = std::env::var_os("OUT_DIR").expect("cargo says where");
    // As native/card-notes/build.sh does.
    let status = cc::Build::new()
        .get_compiler()
        .to_command()
        .args(["-std=gnu11", "-O2", "-g0", "-fPIC", "-shared", "-s"])
        .args(["-fvisibility=hidden", "-Wl,-soname,ferestre-card-notes.so"])
        .args([
            "-Wl,-z,defs",
            "-Wl,-z,now",
            "-Wl,-z,relro",
            "-Wl,-z,nodelete",
        ])
        .arg("-o")
        .arg(Path::new(&out).join("ferestre-card-notes.so"))
        .arg(SOURCE)
        .status()
        .expect("a C compiler, which ring needs too");
    assert!(status.success(), "{SOURCE} does not build");
}
