#![forbid(unsafe_code)]
// Fedora installations may provide the versioned XKB runtime without its
// unversioned development symlink. Keep any linker alias local to Cargo.
fn main() -> std::io::Result<()> {
    use std::{env, path::PathBuf};
    println!("cargo:rerun-if-changed=build.rs");
    if cfg!(feature = "gui") && env::var_os("HOST") == env::var_os("TARGET") {
        let lib = PathBuf::from("/usr/lib64/libxkbcommon-x11.so.0");
        if lib.exists() && !lib.with_extension("").exists() {
            let out = PathBuf::from(env::var_os("OUT_DIR").ok_or(std::io::ErrorKind::NotFound)?);
            let alias = out.join("libxkbcommon-x11.so");
            if !alias.try_exists()? {
                std::os::unix::fs::symlink(lib, alias)?;
            }
            println!("cargo:rustc-link-search=native={}", out.display());
        }
    }
    Ok(())
}
