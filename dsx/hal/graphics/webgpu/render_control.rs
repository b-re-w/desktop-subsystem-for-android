//! The calls beside Vulkan: the ColorBuffers the guest's processes share, the composition of
//! a task's layers, and the displays that show them.
//!
//! The opcodes follow the order of gfxstream's renderControl.in. A scalar lies as it is in the
//! guest's memory; a pointer is the size of what it points at, followed by it when the guest
//! sends it, and by nothing when the host fills it.

use crate::wire::{Reader, WireError, Writer};

pub const FIRST: u32 = 10000;
pub const LAST: u32 = 10069;

pub const GL_VENDOR: u32 = 0x1f00;
pub const GL_RENDERER: u32 = 0x1f01;
pub const GL_VERSION: u32 = 0x1f02;
pub const GL_EXTENSIONS: u32 = 0x1f03;

/// What the guest may use, in the names its driver and its hwcomposer look for.
///
/// Left out on purpose: the names for GL drawing, for memory the host shares with the guest
/// (the page and the guest's memory are two, so what a mapping holds crosses in the stream),
/// and for fences the host signals, since a browser runs everything on one queue in order.
pub const EXTENSIONS: &[&str] = &[
    "ANDROID_EMU_host_composition_v1",
    "ANDROID_EMU_host_composition_v2",
    "ANDROID_EMU_vulkan",
    "ANDROID_EMU_deferred_vulkan_commands",
    "ANDROID_EMU_vulkan_null_optional_strings",
    "ANDROID_EMU_vulkan_create_resources_with_requirements",
    "ANDROID_EMU_vulkan_ignored_handles",
    "ANDROID_EMU_vulkan_free_memory_sync",
    "ANDROID_EMU_vulkan_shader_float16_int8",
    "ANDROID_EMU_vulkan_async_queue_submit",
    "ANDROID_EMU_vulkan_queue_submit_with_commands",
    "ANDROID_EMU_vulkan_batched_descriptor_set_update",
    "ANDROID_EMU_sync_buffer_data",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    RendererVersion,
    EglVersion,
    Text(Question),
    ConfigCount,
    ScreenParam(i32),
    CreateColorBuffer {
        width: u32,
        height: u32,
        /// GL's name of the format.
        format: u32,
        /// The number the guest chose; `None` when the host is to choose it and answer.
        handle: Option<u32>,
    },
    OpenColorBuffer {
        handle: u32,
        /// Whether the guest waits to hear that it is there.
        answers: bool,
    },
    CloseColorBuffer(u32),
    FlushColorBuffer,
    ReadColorBuffer {
        handle: u32,
        region: Region,
        format: u32,
        kind: u32,
        room: u32,
    },
    UpdateColorBuffer {
        handle: u32,
        region: Region,
        format: u32,
        kind: u32,
        pixels: Vec<u8>,
    },
    SetPuid(u64),
    Compose {
        request: Vec<u8>,
        /// Whether the guest waits to hear that it was composed.
        answers: bool,
    },
    CreateDisplay(u32),
    DestroyDisplay(u32),
    /// The ColorBuffer is the display's next frame.
    ShowColorBuffer {
        display: u32,
        handle: u32,
    },
    PlaceDisplay {
        display: u32,
        width: u32,
        height: u32,
    },
    /// Which of GL and Vulkan uses a ColorBuffer. Here it is always Vulkan.
    SetVulkanMode,
    CreateBuffer(u64),
    CloseBuffer(u32),
    /// Something about the process that only a log would hold: its name, its traces.
    Told,
}

/// A text the guest asks for, and how much of it it has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    Egl { name: u32, room: u32 },
    Gl { name: u32, room: u32 },
    Extensions { room: u32 },
}

fn region(r: &mut Reader<'_>) -> Result<Region, WireError> {
    Ok(Region {
        x: r.i32()?,
        y: r.i32()?,
        width: r.i32()?,
        height: r.i32()?,
    })
}

fn sent(r: &mut Reader<'_>) -> Result<Vec<u8>, WireError> {
    let size = r.u32()? as usize;
    Ok(r.bytes(size)?.to_vec())
}

impl Control {
    pub fn read(opcode: u32, r: &mut Reader<'_>) -> Result<Control, WireError> {
        Ok(match opcode - FIRST {
            0 => Control::RendererVersion,
            1 => Control::EglVersion,
            2 => Control::Text(Question::Egl {
                name: r.u32()?,
                room: r.u32()?,
            }),
            3 => Control::Text(Question::Gl {
                name: r.u32()?,
                room: r.u32()?,
            }),
            4 => Control::ConfigCount,
            7 => Control::ScreenParam(r.i32()?),
            12 => Control::CreateColorBuffer {
                width: r.u32()?,
                height: r.u32()?,
                format: r.u32()?,
                handle: None,
            },
            which @ (13 | 25) => Control::OpenColorBuffer {
                handle: r.u32()?,
                answers: which == 25,
            },
            14 => Control::CloseColorBuffer(r.u32()?),
            22 => Control::FlushColorBuffer,
            23 => Control::ReadColorBuffer {
                handle: r.u32()?,
                region: region(r)?,
                format: r.u32()?,
                kind: r.u32()?,
                room: r.u32()?,
            },
            24 => Control::UpdateColorBuffer {
                handle: r.u32()?,
                region: region(r)?,
                format: r.u32()?,
                kind: r.u32()?,
                pixels: sent(r)?,
            },
            28 | 56 | 68 => Control::Told,
            33 => Control::SetPuid(r.u64()?),
            which @ (37 | 58 | 60 | 61) => {
                r.u32()?;
                Control::Compose {
                    request: sent(r)?,
                    answers: matches!(which, 37 | 60),
                }
            }
            39 => Control::DestroyDisplay(r.u32()?),
            40 => Control::ShowColorBuffer {
                display: r.u32()?,
                handle: r.u32()?,
            },
            44 | 63 => {
                let display = r.u32()?;
                let place = region(r)?;
                Control::PlaceDisplay {
                    display,
                    width: place.width.max(0) as u32,
                    height: place.height.max(0) as u32,
                }
            }
            45 | 51 => Control::SetVulkanMode,
            48 => Control::CreateColorBuffer {
                width: r.u32()?,
                height: r.u32()?,
                format: r.u32()?,
                handle: Some(r.u32()?),
            },
            49 => Control::CreateBuffer(r.u32()? as u64),
            50 => Control::CloseBuffer(r.u32()?),
            53 => Control::CreateBuffer(r.u64()?),
            62 => Control::CreateDisplay(r.u32()?),
            69 => {
                let room = r.u32()?;
                Control::Text(Question::Extensions { room })
            }
            // GL's own calls, and memory the host shares: nothing said the guest may use them.
            _ => return Err(WireError::Call(opcode)),
        })
    }
}

/// The answer to a call that gives a number back.
pub fn number(value: i32) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

/// The answer to a [`Question`]: as much room as the guest has, filled with the text and its
/// end, and the text's length. A room that is too small is left empty and the length is less
/// than zero, which has the guest ask again with that much.
pub fn text(question: Question, renderer: &str) -> Vec<u8> {
    let (text, room) = match question {
        Question::Egl { room, .. } => (String::new(), room),
        Question::Extensions { room } => (EXTENSIONS.join(" "), room),
        Question::Gl { name, room } => {
            let text = match name {
                GL_EXTENSIONS => EXTENSIONS.join(" "),
                GL_RENDERER => renderer.to_string(),
                GL_VENDOR => "DSX".to_string(),
                GL_VERSION => "OpenGL ES 2.0".to_string(),
                _ => String::new(),
            };
            (text, room)
        }
    };
    let length = text.len() as i32 + 1;
    let fits = length <= room as i32;
    let mut w = Writer::new();
    w.bytes_of(if fits { text.as_bytes() } else { &[] }, room as usize);
    w.i32(if fits { length } else { -length });
    w.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_a_text_that_has_no_room_says_how_much_it_needs() {
        let ask = |room| {
            let name = GL_VENDOR;
            text(Question::Gl { name, room }, "a GPU")
        };
        assert_eq!(ask(3), [0, 0, 0, 0xfc, 0xff, 0xff, 0xff]);
        assert_eq!(ask(5), *b"DSX\0\0\x04\0\0\0");
    }

    #[test]
    fn fr50_a_call_the_guest_was_not_told_of_is_refused() {
        let gl = FIRST + 5;
        assert_eq!(
            Control::read(gl, &mut Reader::new(&[0; 64])),
            Err(WireError::Call(gl))
        );
    }
}
