//! How the mouse's pointer and a pen look over the windows: a shape of the desktop's, a picture
//! the app drew, or nothing.
//!
//! The desktop asks for the look whenever the pointer or a pen comes over a window, and keeps it
//! until it is told another. An app of a desktop guest says its own
//! ([`WindowWord::Pointer`](crate::window_words::WindowWord::Pointer)); over any other window
//! it is the arrow.

use wayland_client::protocol::wl_shm::Format;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_tool_v2::ZwpTabletToolV2;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::shm::ShmBuffer;
use super::State;
use crate::compositor::toplevel::Toplevel;
use crate::window_words::{PointerImage, PointerLook, PointerShape};

/// An app's picture of the pointer, on a surface of its own.
pub(super) struct Picture {
    pub(super) surface: WlSurface,
    /// Its size on the desktop, where that is not a whole part of its pixels.
    viewport: Option<WpViewport>,
    /// What the surface shows now.
    _buffer: ShmBuffer,
}

impl Picture {
    /// Moves the picture by `by` of the desktop's units from the pointer.
    pub(super) fn shift(&self, by: (i32, i32)) {
        if self.surface.version() >= wl_surface::REQ_OFFSET_SINCE {
            self.surface.offset(by.0, by.1);
        } else {
            self.surface.attach(Some(&self._buffer.buffer), by.0, by.1);
        }
        self.surface.commit();
    }

    pub(super) fn destroy(self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
    }
}

/// The pen over a window, as its look needs it.
struct NearPen {
    tool: ZwpTabletToolV2,
    /// The serial it came with, which a look of it is given for.
    came: u32,
    shapes: Option<WpCursorShapeDeviceV1>,
}

/// The pictures shown now, and the pen that has a look.
#[derive(Default)]
pub(crate) struct Looks {
    pointer: Option<Picture>,
    pen_picture: Option<Picture>,
    pen: Option<NearPen>,
}

/// The desktop's own shape for one an app names. Both are numbered as the desktops of Linux
/// number them.
fn desktop_shape(shape: PointerShape) -> Shape {
    Shape::try_from(shape as u32).unwrap_or(Shape::Default)
}

/// The look a desktop's shape is.
fn look_of(shape: Shape) -> PointerLook {
    let index = (shape as usize).checked_sub(1);
    let shape = index.and_then(|index| PointerShape::ALL.get(index));
    PointerLook::Shape(shape.copied().unwrap_or_default())
}

impl State {
    /// Gives the pointer a shape of the desktop's.
    pub(crate) fn set_shape(&mut self, shape: Shape) {
        self.set_look(look_of(shape), None);
    }

    /// Gives the pointer this look, over the window of `task_id` when it is that app's.
    pub(crate) fn set_look(&mut self, look: PointerLook, task_id: Option<i32>) {
        if self.seat_state.look() == Some(&look) {
            return;
        }
        let came = self.seat_state.enter_serial;
        match &look {
            PointerLook::Shape(shape) => match &self.cursor_device {
                Some(device) => device.set_shape(came, desktop_shape(*shape)),
                None => self.show_arrow(),
            },
            PointerLook::Hidden => {
                if let Some(pointer) = &self.pointer {
                    pointer.set_cursor(came, None, 0, 0);
                }
            }
            PointerLook::Image(image) => {
                let Some(model) = task_id.and_then(|id| Some(&self.windows.get(&id)?.model)) else {
                    return;
                };
                let old = self.looks.pointer.take();
                match self.picture(old, image, model) {
                    Ok((picture, (x, y))) => {
                        if let Some(pointer) = &self.pointer {
                            pointer.set_cursor(came, Some(&picture.surface), x, y);
                        }
                        self.looks.pointer = Some(picture);
                    }
                    Err(why) => return no_picture(&why),
                }
            }
        }
        if !matches!(look, PointerLook::Image(_)) {
            if let Some(picture) = self.looks.pointer.take() {
                picture.destroy();
            }
        }
        self.seat_state.look_given(look);
    }

    /// The app of the task's window gives the pointer this look over it.
    pub(crate) fn window_look(&mut self, task_id: i32, look: PointerLook) {
        let Some(window) = self.windows.get_mut(&task_id) else {
            return;
        };
        window.look = look.clone();
        if self.locked_task().is_none() && self.seat_state.shows_app_look(task_id) {
            self.set_look(look, Some(task_id));
        }
        self.show_pen_look();
    }

    /// The pen `tool` came over a window, with this serial.
    pub(crate) fn pen_came(&mut self, tool: &ZwpTabletToolV2, came: u32, qh: &QueueHandle<Self>) {
        self.pen_gone();
        let shapes =
            (self.cursor_shapes.as_ref()).map(|shapes| shapes.get_tablet_tool_v2(tool, qh, ()));
        self.looks.pen = Some(NearPen {
            tool: tool.clone(),
            came,
            shapes,
        });
        self.show_pen_look();
    }

    /// The desktop no longer has the pen `tool`.
    pub(crate) fn pen_removed(&mut self, tool: &ZwpTabletToolV2) {
        if (self.looks.pen.as_ref()).is_some_and(|pen| pen.tool == *tool) {
            self.pen_gone();
        }
        tool.destroy();
    }

    fn pen_gone(&mut self) {
        if let Some(shapes) = self.looks.pen.take().and_then(|pen| pen.shapes) {
            shapes.destroy();
        }
        if let Some(picture) = self.looks.pen_picture.take() {
            picture.destroy();
        }
    }

    /// Gives the pen the look of what it is over. A guest whose apps say no look has the
    /// desktop's own for it.
    pub(crate) fn show_pen_look(&mut self) {
        if !super::desktop_names().guest_model.follows_windows {
            return;
        }
        let Some(NearPen { tool, came, shapes }) = &self.looks.pen else {
            return;
        };
        let over = (self.seat_state.pen_over())
            .filter(|(task_id, surface)| !self.is_caption(*task_id, surface))
            .and_then(|(task_id, _)| self.windows.get(&task_id));
        let look = over.map(|window| window.look.clone()).unwrap_or_default();
        match look {
            PointerLook::Shape(shape) => {
                if let Some(device) = shapes {
                    device.set_shape(*came, desktop_shape(shape));
                }
            }
            PointerLook::Hidden => tool.set_cursor(*came, None, 0, 0),
            PointerLook::Image(image) => {
                let Some(window) = over else { return };
                let (tool, came) = (tool.clone(), *came);
                let shown = self.picture(None, &image, &window.model);
                match shown {
                    Ok((picture, (x, y))) => {
                        tool.set_cursor(came, Some(&picture.surface), x, y);
                        if let Some(old) = self.looks.pen_picture.replace(picture) {
                            old.destroy();
                        }
                    }
                    Err(why) => no_picture(&why),
                }
            }
        }
    }

    /// `image` on a surface, the one of `old` when there is one, and where it points, in the
    /// desktop's units. The app drew it for the scale of its window.
    pub(super) fn picture(
        &self,
        old: Option<Picture>,
        image: &PointerImage,
        model: &Toplevel,
    ) -> std::io::Result<(Picture, (i32, i32))> {
        let size = (image.width, image.height);
        let mut buffer = ShmBuffer::with_format(&self.shm, &self.qh, size, Format::Argb8888)?;
        buffer.write(&image.premultiplied_bgra());
        let (surface, viewport, shown) = match old {
            Some(old) => (old.surface, old.viewport, Some(old._buffer)),
            None => {
                let surface = self.compositor.create_surface(&self.qh, -1);
                let viewport = (self.viewporter.as_ref())
                    .map(|viewporter| viewporter.get_viewport(&surface, &self.qh, ()));
                (surface, viewport, None)
            }
        };
        // The app's picture has any number of pixels, and a buffer that names a scale has a
        // multiple of it.
        if let Some(viewport) = &viewport {
            let (width, height) = model.to_logical(size);
            viewport.set_destination(width.max(1), height.max(1));
        } else if size.0 % model.whole_scale() == 0 && size.1 % model.whole_scale() == 0 {
            surface.set_buffer_scale(model.whole_scale() as i32);
        } else {
            surface.set_buffer_scale(1);
        }
        surface.attach(Some(&buffer.buffer), 0, 0);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.commit();
        // The desktop has the new one now.
        drop(shown);
        let picture = Picture {
            surface,
            viewport,
            _buffer: buffer,
        };
        let hot = model.place_to_logical((image.hot.0 as i32, image.hot.1 as i32));
        Ok((picture, hot))
    }
}

fn no_picture(why: &std::io::Error) {
    crate::program_names::names().log(&format!(
        "an app's picture of the pointer is not shown: no memory for it: {why}"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfr5_the_desktop_knows_every_cursor_the_guests_name() {
        for shape in PointerShape::ALL {
            let theirs = desktop_shape(shape);
            assert_eq!(theirs as u32, shape as u32);
            assert_eq!(look_of(theirs), PointerLook::Shape(shape));
        }
    }
}
