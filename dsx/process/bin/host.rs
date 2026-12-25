//! The host process of one guest process, for this package's own tests. A subsystem ships its
//! own under its own name, around the same [`dsx_process::programs::guest`].

fn main() {
    std::process::exit(dsx_process::programs::guest());
}
