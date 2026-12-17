//! Links the host process of a guest process so that it starts with few of the host's libraries.

/// What only some guest processes need: those that reach the network or ask for a name, or that check who answers.
/// Each library a process has loaded costs it pages of its own, and there is a process for
/// every one of the guest's, most of which never call these.
const LATER: [&str; 4] = ["ws2_32.dll", "mswsock.dll", "advapi32.dll", "dnsapi.dll"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let argument = |argument: &str| {
        println!("cargo:rustc-link-arg-bin=dsx-process-host={argument}");
    };
    for library in LATER {
        argument(&format!("/DELAYLOAD:{library}"));
    }
    argument("delayimp.lib");
    // A library that is loaded later is looked for among the system's only, as one loaded at
    // the start would be found there: never beside the program or where it was started.
    argument("/DEPENDENTLOADFLAG:0x800");
}
