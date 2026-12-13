//! The host process of one guest process.

fn main() {
    #[cfg(windows)]
    std::process::exit(dsx_process::guest::main(std::env::args().skip(1)));
    #[cfg(not(windows))]
    {
        eprintln!("this host runs a guest process without a host process of its own");
        std::process::exit(1);
    }
}
