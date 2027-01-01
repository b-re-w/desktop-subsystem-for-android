//! A picture of an app whose window is minimized reads the frame that came for the window, which
//! the window manager never presented: a minimized window shows none. Reading the frame presented
//! last instead gives the app as it was before its window was minimized.
#![cfg(windows)]

use std::sync::Arc;

use dsa_host_core::compositor::surface_calls::{
    assemble_read, SURFACE_OP_PRESENT_FRAME, SURFACE_OP_READ_FRAME,
};
use dsa_host_windows::compositor::present::Gpu;
use dsa_host_windows::compositor::surfaces::WindowSurfaces;
use dsa_protocol::window_host::types::SurfaceCall;

const SIZE: (u32, u32) = (16, 8);

/// A frame of `SIZE` in one colour.
fn frame(colour: [u8; 4]) -> Vec<u8> {
    colour.repeat((SIZE.0 * SIZE.1) as usize)
}

fn call(op: u32, texture_id: u64) -> SurfaceCall {
    SurfaceCall {
        window_id: 1,
        call_id: 1,
        op,
        texture_id,
        width: SIZE.0,
        height: SIZE.1,
        buffer_count: 2,
        ..Default::default()
    }
}

#[test]
fn fr45_a_minimized_windows_picture_is_its_newest_frame_and_not_the_last_one_presented() {
    let gpu = match Gpu::new(None) {
        Ok(gpu) => gpu,
        Err(why) => {
            eprintln!("skipping: no Direct3D 11 device here ({why})");
            return;
        }
    };
    let mut surfaces =
        WindowSurfaces::new(1, Arc::clone(&gpu), None, &dsa_host_core::DISPLAY_MODEL)
            .expect("the surfaces");
    let place = |_handle: isize| -> Option<u64> { Some(1) };
    let textures: Vec<_> = [[10, 20, 30, 255], [40, 50, 60, 255]]
        .into_iter()
        .map(|colour| {
            let texture = gpu.shared_texture(SIZE.0, SIZE.1).expect("a frame texture");
            texture.upload(&frame(colour), SIZE).expect("the frame");
            Arc::new(texture)
        })
        .collect();
    let shown = (Arc::clone(&textures[0]), 1);
    let came = (Arc::clone(&textures[1]), 2);

    let presented = surfaces.call(
        &call(SURFACE_OP_PRESENT_FRAME, 1),
        Some(shown.clone()),
        &place,
    );
    assert!(presented[0].error.is_empty(), "{}", presented[0].error);
    // Minimized: the next frame came and was not presented.
    let read = surfaces.call(&call(SURFACE_OP_READ_FRAME, 2), Some(came.clone()), &place);
    let read = assemble_read(&read).expect("read").expect("a frame");
    assert_eq!((read.width, read.height), SIZE);
    assert_eq!(read.rgba, frame([40, 50, 60, 255]));
    // A window that is shown is read as it shows: the frame presented last.
    let read = surfaces.call(&call(SURFACE_OP_READ_FRAME, 0), Some(came), &place);
    let read = assemble_read(&read).expect("read").expect("a frame");
    assert_eq!(read.rgba, frame([10, 20, 30, 255]));
    // A texture the window no longer has gives no other frame in its place.
    let read = surfaces.call(&call(SURFACE_OP_READ_FRAME, 9), Some(shown), &place);
    assert!(assemble_read(&read).is_err());
}
