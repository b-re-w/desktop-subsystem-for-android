//! A window's frame drawn by the GPU from pictures in memory
//! ([`memory_frames`](crate::compositor::memory_frames)), for one that is not a single picture
//! shown as it is: several laid over each other, or one that is scaled or turned.
//!
//! Each picture has a texture of its own here, which gets only what changed in it, and Direct2D
//! draws them on the window manager's device into the window's texture, only where the texture
//! is behind. A window whose frames are single pictures has none of this.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::Arc;

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateDevice, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CREATION_PROPERTIES, D2D1_DEBUG_LEVEL_NONE,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_THREADING_MODE_MULTI_THREADED,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows_numerics::Matrix3x2;

use crate::compositor::frame_damage::{DamageRect, FrameDamage};
use crate::compositor::memory_frames::{MemoryFrame, MemoryLayer, PixelOrder, Upload};

use super::device_recovery::Held;
use super::gpu::{format_of, Devices};

fn failed(what: &str, error: windows::core::Error) -> String {
    format!("{what}: {error}")
}

/// A picture as the GPU has it.
struct Picture {
    texture: ID3D11Texture2D,
    bitmap: ID2D1Bitmap1,
    size: (u32, u32),
    order: PixelOrder,
    opaque: bool,
    /// What it lacks of the picture in memory.
    missing: FrameDamage,
}

/// What draws one window's frames, on the devices its textures are on.
pub(super) struct LayerCanvas {
    pictures: HashMap<u64, Picture>,
    drawing: ID2D1DeviceContext,
    /// After what was made on them.
    devices: Arc<Held<Devices>>,
}

// SAFETY: its objects are used only under the lock of the device's context, and were made on a
// device and by a factory that any thread may use.
unsafe impl Send for LayerCanvas {}

/// The Direct2D device on the window manager's own, which all its windows draw with.
///
/// # Safety
///
/// Called under the lock of the device's context.
pub(super) unsafe fn drawing_device(devices: &Devices) -> Result<ID2D1Device, String> {
    let properties = D2D1_CREATION_PROPERTIES {
        threadingMode: D2D1_THREADING_MODE_MULTI_THREADED,
        debugLevel: D2D1_DEBUG_LEVEL_NONE,
        options: D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    };
    let device: IDXGIDevice = devices
        .device
        .cast()
        .map_err(|e| failed("reaching the device the windows are drawn with", e))?;
    D2D1CreateDevice(&device, Some(&properties))
        .map_err(|e| failed("creating the device the windows are drawn with", e))
}

unsafe fn bitmap_of(
    drawing: &ID2D1DeviceContext,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    opaque: bool,
    options: D2D1_BITMAP_OPTIONS,
) -> Result<ID2D1Bitmap1, String> {
    let surface: IDXGISurface = texture
        .cast()
        .map_err(|e| failed("reaching the pixels of a picture", e))?;
    let properties = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format,
            alphaMode: if opaque {
                D2D1_ALPHA_MODE_IGNORE
            } else {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            },
        },
        // Direct2D's own units are pixels at this.
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: ManuallyDrop::new(None),
    };
    drawing
        .CreateBitmapFromDxgiSurface(&surface, Some(&properties))
        .map_err(|e| failed("drawing with a picture", e))
}

fn sides(rect: &DamageRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect[0] as f32,
        top: rect[1] as f32,
        right: rect[2] as f32,
        bottom: rect[3] as f32,
    }
}

/// Copies rows of memory into `texture` where `to` says.
///
/// # Safety
///
/// `to` is inside the texture, `from` is its first pixel in memory in the texture's own format,
/// and the rows of it that far apart are readable. Called under the lock of `context`.
pub(super) unsafe fn copy_rows(
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    to: &DamageRect,
    from: *const u8,
    stride: u32,
) {
    let place = D3D11_BOX {
        left: to[0] as u32,
        top: to[1] as u32,
        front: 0,
        right: to[2] as u32,
        bottom: to[3] as u32,
        back: 1,
    };
    context.UpdateSubresource(
        texture,
        0,
        Some(&place as *const D3D11_BOX),
        from.cast(),
        stride,
        0,
    );
}

impl Picture {
    unsafe fn new(
        devices: &Devices,
        drawing: &ID2D1DeviceContext,
        layer: &MemoryLayer,
    ) -> Result<Picture, String> {
        // No texture that is drawn from has two bytes a pixel: its rows are converted.
        let format = format_of(match layer.order {
            PixelOrder::Rgb565 => PixelOrder::Bgra,
            order => order,
        });
        let desc = D3D11_TEXTURE2D_DESC {
            Width: layer.size.0,
            Height: layer.size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        devices
            .device
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .map_err(|e| failed("creating the texture of a picture", e))?;
        let texture = texture.ok_or("creating the texture of a picture gave none")?;
        let bitmap = bitmap_of(
            drawing,
            &texture,
            format,
            layer.opaque,
            D2D1_BITMAP_OPTIONS_NONE,
        )?;
        Ok(Picture {
            texture,
            bitmap,
            size: layer.size,
            order: layer.order,
            opaque: layer.opaque,
            missing: FrameDamage::new(),
        })
    }

    /// Brings it up to what is in memory.
    unsafe fn follow(&mut self, context: &ID3D11DeviceContext, layer: &MemoryLayer) {
        self.missing.add(layer.changed);
        let Some(upload) = layer.upload(self.missing.take(layer.size)) else {
            return;
        };
        if layer.order == PixelOrder::Rgb565 {
            let rows = layer.converted(&upload);
            let stride = (upload.to[2] - upload.to[0]) as u32 * 4;
            copy_rows(context, &self.texture, &upload.to, rows.as_ptr(), stride);
        } else {
            let Upload { from, to } = upload;
            let from = layer.pixels.add(from);
            copy_rows(context, &self.texture, &to, from, layer.stride as u32);
        }
    }
}

impl LayerCanvas {
    pub(super) fn new(devices: Arc<Held<Devices>>) -> Result<LayerCanvas, String> {
        let drawing = {
            let context = devices.context.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: plain COM calls under the context's lock.
            let made = unsafe {
                devices.drawing_device().and_then(|device| {
                    device
                        .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                        .map_err(|e| failed("preparing to draw a window", e))
                })
            };
            drop(context);
            made?
        };
        Ok(LayerCanvas {
            pictures: HashMap::new(),
            drawing,
            devices,
        })
    }

    /// Whether it draws on `devices`.
    pub(super) fn is_on(&self, devices: &Arc<Held<Devices>>) -> bool {
        Arc::ptr_eq(&self.devices, devices)
    }

    /// Draws `frame` into `texture`, which has the pixel order `order`, where that lacks
    /// `stale` (`None`: everywhere).
    ///
    /// # Safety
    ///
    /// The frame's layers are readable, and `texture` is of this canvas's devices and at least
    /// as large as the frame.
    pub(super) unsafe fn draw(
        &mut self,
        texture: &ID3D11Texture2D,
        order: PixelOrder,
        frame: &MemoryFrame,
        stale: Option<DamageRect>,
    ) -> Result<(), String> {
        let devices = Arc::clone(&self.devices);
        // Direct2D uses the device's own context, so no copy of another window comes between.
        let context = devices.context.lock().unwrap_or_else(|e| e.into_inner());
        self.pictures
            .retain(|key, _| frame.layers.iter().any(|layer| layer.key == *key));
        for layer in frame.layers {
            let same = self.pictures.get(&layer.key).is_some_and(|picture| {
                picture.size == layer.size
                    && picture.order == layer.order
                    && picture.opaque == layer.opaque
            });
            if !same {
                self.pictures
                    .insert(layer.key, Picture::new(&devices, &self.drawing, layer)?);
            }
            if let Some(picture) = self.pictures.get_mut(&layer.key) {
                picture.follow(&context, layer);
            }
        }
        let stale = stale.unwrap_or([0, 0, frame.size.0 as i32, frame.size.1 as i32]);
        if stale[2] <= stale[0] || stale[3] <= stale[1] {
            return Ok(());
        }
        let target = bitmap_of(
            &self.drawing,
            texture,
            format_of(order),
            false,
            D2D1_BITMAP_OPTIONS_TARGET,
        )?;
        let drawing = &self.drawing;
        drawing.SetTarget(&target);
        drawing.BeginDraw();
        drawing.SetTransform(&Matrix3x2::identity());
        drawing.PushAxisAlignedClip(&sides(&stale), D2D1_ANTIALIAS_MODE_ALIASED);
        let [blue, green, red, alpha] = frame
            .background
            .to_le_bytes()
            .map(|channel| f32::from(channel) / 255.0);
        // Direct2D multiplies the colours by the alpha itself.
        let straight = |channel: f32| if alpha > 0.0 { channel / alpha } else { 0.0 };
        drawing.Clear(Some(&D2D1_COLOR_F {
            r: straight(red),
            g: straight(green),
            b: straight(blue),
            a: alpha,
        }));
        for layer in frame.layers {
            let Some(picture) = self.pictures.get(&layer.key) else {
                continue;
            };
            let [m11, m12, m21, m22, m31, m32] = layer.matrix();
            drawing.SetTransform(&Matrix3x2 {
                M11: m11,
                M12: m12,
                M21: m21,
                M22: m22,
                M31: m31,
                M32: m32,
            });
            let [left, top, right, bottom] = layer.crop;
            let shown = D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            };
            // Pixel for pixel, or turned only: no pixel is mixed with its neighbours.
            let exact = [m11, m12, m21, m22]
                .iter()
                .all(|part| part.abs() == 1.0 || *part == 0.0)
                && left.fract() == 0.0
                && top.fract() == 0.0;
            drawing.DrawBitmap(
                &picture.bitmap,
                Some(&shown),
                1.0,
                if exact {
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                } else {
                    D2D1_INTERPOLATION_MODE_LINEAR
                },
                Some(&shown),
                None,
            );
        }
        drawing.PopAxisAlignedClip();
        let drawn = drawing.EndDraw(None, None);
        // The texture is the window's again, and nothing here holds it once it is replaced.
        drawing.SetTarget(None);
        drawn.map_err(|e| failed("drawing a window's frame", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::gpu::{Gpu, SharedTexture};
    use crate::compositor::memory_frames::Turn;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_USAGE_STAGING,
    };

    const RED: [u8; 4] = [0, 0, 255, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const NOTHING: [u8; 4] = [0; 4];

    fn picture(key: u64, pixels: &[u8], size: (u32, u32)) -> MemoryLayer {
        MemoryLayer {
            key,
            pixels: pixels.as_ptr(),
            len: pixels.len(),
            stride: size.0 as usize * 4,
            size,
            order: PixelOrder::Bgra,
            crop: [0.0, 0.0, size.0 as f32, size.1 as f32],
            place: [0, 0, size.0 as i32, size.1 as i32],
            turn: Turn::default(),
            opaque: false,
            changed: None,
        }
    }

    fn of(colour: [u8; 4], pixels: usize) -> Vec<u8> {
        colour.repeat(pixels)
    }

    /// The texture's bytes, row by row, as they are.
    fn read(texture: &SharedTexture) -> Vec<[u8; 4]> {
        // SAFETY: plain COM calls on this test's own texture, and rows as long as it has them.
        unsafe {
            let source = texture.texture();
            let device = source.GetDevice().expect("a device");
            let context = device.GetImmediateContext().expect("a context");
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .expect("a texture to read");
            let staging = staging.expect("a texture to read");
            context.CopyResource(&staging, source);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("its pixels");
            let mut out = Vec::new();
            for y in 0..desc.Height as usize {
                let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                for x in 0..desc.Width as usize {
                    out.push(row.add(x * 4).cast::<[u8; 4]>().read());
                }
            }
            context.Unmap(&staging, 0);
            out
        }
    }

    fn write(
        texture: &SharedTexture,
        layers: &[MemoryLayer],
        stale: Option<DamageRect>,
        canvas: &mut Option<LayerCanvas>,
    ) {
        let frame = MemoryFrame {
            size: texture.size(),
            background: 0,
            layers,
            changed: None,
        };
        // SAFETY: the layers are pictures the tests hold.
        unsafe { texture.write(&frame, stale, canvas) }.expect("the frame is written");
    }

    #[test]
    fn l_fr4_one_picture_goes_into_the_texture_without_being_drawn() {
        let gpu = Gpu::new(None).expect("a device");
        let texture = (gpu.shared_texture_of(4, 2, PixelOrder::Bgra)).expect("a texture");
        let mut canvas = None;
        let red = of(RED, 8);
        write(&texture, &[picture(1, &red, (4, 2))], None, &mut canvas);
        assert_eq!(read(&texture), [RED; 8]);
        // The changed part alone is read.
        let green = of(GREEN, 8);
        let stale = Some([1, 0, 3, 1]);
        write(&texture, &[picture(1, &green, (4, 2))], stale, &mut canvas);
        assert_eq!(read(&texture), [RED, GREEN, GREEN, RED, RED, RED, RED, RED]);
        assert!(canvas.is_none(), "nothing was kept to draw with");
    }

    #[test]
    fn l_fr4_pictures_are_laid_over_each_other_where_the_texture_is_behind() {
        let gpu = Gpu::new(None).expect("a device");
        let texture = (gpu.shared_texture_of(4, 2, PixelOrder::Bgra)).expect("a texture");
        let mut canvas = None;
        let (red, green) = (of(RED, 8), of(GREEN, 2));
        let below = picture(1, &red, (4, 2));
        let mut above = picture(2, &green, (1, 2));
        above.place = [3, 0, 4, 2];
        write(&texture, &[below, above], None, &mut canvas);
        assert_eq!(read(&texture), [RED, RED, RED, GREEN].repeat(2));
        // A picture that lets all through hides nothing.
        let clear = of(NOTHING, 2);
        let mut above = picture(2, &clear, (1, 2));
        above.place = [3, 0, 4, 2];
        let stale = Some([0, 0, 4, 1]);
        write(&texture, &[below, above], stale, &mut canvas);
        assert_eq!(
            read(&texture),
            [RED, RED, RED, RED, RED, RED, RED, GREEN],
            "the second row was not behind"
        );
        // Single pictures again: what drew goes.
        write(&texture, &[below], None, &mut canvas);
        assert!(canvas.is_none());
    }

    #[test]
    fn l_fr4_a_picture_is_scaled_and_turned_into_its_place() {
        let gpu = Gpu::new(None).expect("a device");
        let texture = (gpu.shared_texture_of(4, 4, PixelOrder::Bgra)).expect("a texture");
        let mut canvas = None;
        let pixels = [RED, GREEN].concat();
        let mut one = picture(1, &pixels, (2, 1));
        one.place = [0, 0, 4, 4];
        one.turn.quarter = true;
        write(&texture, &[one], None, &mut canvas);
        let rows = read(&texture);
        // A quarter turn clockwise puts the left end at the top.
        assert_eq!(rows[..4], [RED; 4]);
        assert_eq!(rows[12..], [GREEN; 4]);
    }

    #[test]
    fn fr3_the_renderers_textures_keep_their_order() {
        let gpu = Gpu::new(None).expect("a device");
        let texture = gpu.shared_texture(2, 1).expect("a texture");
        assert_eq!(texture.order(), PixelOrder::Rgba);
        let pixels = [1u8, 2, 3, 4, 5, 6, 7, 8];
        texture.upload(&pixels, (2, 1)).expect("a read-back frame");
        assert_eq!(read(&texture), [[1, 2, 3, 4], [5, 6, 7, 8]]);
    }
}
