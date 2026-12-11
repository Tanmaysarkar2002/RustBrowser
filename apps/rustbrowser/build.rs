//! Find libcef.so next to the executable on Linux (CEF's runtime files are
//! copied into the target directory beside the binary).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    }
}
