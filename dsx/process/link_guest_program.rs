// How the program of a guest process is linked, so that it starts with few of the host's
// libraries. This package's build script and each subsystem's that ships its own program of a
// guest process include this file (include!), so the rule exists once.
//
// On Linux the program is also built static and position-independent, which is the whole
// compile's setting rather than a link argument:
// `cargo rustc --bin <the program> -- -C target-feature=+crt-static`.

/// Gives the program of a guest process `program` (its binary's name) its link arguments.
fn link_guest_program(program: &str) {
    /// What only some guest processes need: those that reach the network, ask for a name, send an
    /// echo request or go through a proxy, or that check who answers. The last one has the random
    /// numbers that the standard library's hash maps begin with. Each library a process has loaded
    /// costs it pages of its own, and there is a process for every one of the guest's, most of
    /// which never call these.
    /// tests/at_start holds what may be loaded at the start instead.
    const LATER: [&str; 9] = [
        "ws2_32.dll",
        "mswsock.dll",
        "advapi32.dll",
        "dnsapi.dll",
        "iphlpapi.dll",
        "winhttp.dll",
        "secur32.dll",
        "bcrypt.dll",
        "bcryptprimitives.dll",
    ];

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let argument = |argument: &str| {
        println!("cargo:rustc-link-arg-bin={program}={argument}");
    };
    for library in LATER {
        argument(&format!("/DELAYLOAD:{library}"));
    }
    argument("delayimp.lib");
    // A library that is loaded later is looked for among the system's only, as one loaded at
    // the start would be found there: never beside the program or where it was started.
    argument("/DEPENDENTLOADFLAG:0x800");
}
