//! Links the host process of a guest process so that it starts with few of the host's libraries
//! (link_guest_program.rs).

include!("link_guest_program.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=link_guest_program.rs");
    link_guest_program("dsx-process-host");
}
