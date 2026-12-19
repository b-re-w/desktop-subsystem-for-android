//! Links gfxstream's renderer into dsa-gfx and the tests that play it (see link_renderer.rs).

include!("../../../../../dsx/hal/graphics/renderer/sys/link_renderer.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rerun-if-changed=../../../../../dsx/hal/graphics/renderer/sys/link_renderer.rs"
    );
    link_renderer("dsa-gfx");
}
