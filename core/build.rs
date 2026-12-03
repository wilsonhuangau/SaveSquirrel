// Host builds (tests, CLI) compile the POSIX host ABI here. The Switch build links host/host.c
// from the sysmodule's Makefile instead.
fn main() {
    println!("cargo:rerun-if-changed=host/host.c");
    println!("cargo:rerun-if-changed=host/host.h");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("horizon") {
        cc::Build::new().file("host/host.c").warnings(true).compile("savesync_host");
    }
}
