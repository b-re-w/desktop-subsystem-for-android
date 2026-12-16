//! The host process of one guest process.

fn main() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    std::process::exit(dsx_process::guest::main(std::io::stdin().lock()));
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        eprintln!("this host runs a guest process without a host process of its own");
        std::process::exit(1);
    }
}
