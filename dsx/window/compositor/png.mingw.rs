//! PNG images decoded by the Windows Imaging Component, as premultiplied or straight BGRA rows.

use std::cell::OnceCell;

use windows::core::GUID;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA,
    IWICBitmapSource, IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// Decodes on the thread that has it. The imaging component is loaded with the first image: a program
/// that may show one but has none yet does without it.
#[derive(Default)]
pub struct Decoder {
    factory: OnceCell<IWICImagingFactory>,
}

/// Runs `f` with COM entered on this thread, as the imaging component needs, and leaves
/// it as it was. A thread already in COM, in either apartment, stays in it.
pub fn with_com<T>(f: impl FnOnce() -> T) -> T {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    // SAFETY: enters COM for this thread; undone below only when this call entered it.
    let entered = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = f();
    if entered {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

pub use dsx_base::png::size;

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    fn factory(&self) -> Result<&IWICImagingFactory, String> {
        if self.factory.get().is_none() {
            // SAFETY: COM is entered on this thread.
            let made: IWICImagingFactory =
                unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| format!("the imaging component is not there: {e}"))?;
            let _ = self.factory.set(made);
        }
        Ok(self.factory.get().expect("made above"))
    }

    /// The PNG image `png`, scaled to `width` by `height`, as premultiplied BGRA rows.
    pub fn decode(&self, png: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        self.decode_as(png, width, height, &GUID_WICPixelFormat32bppPBGRA)
    }

    /// The same with straight alpha, as an icon's colour bitmap takes it.
    pub fn decode_straight(&self, png: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        self.decode_as(png, width, height, &GUID_WICPixelFormat32bppBGRA)
    }

    fn decode_as(
        &self,
        png: &[u8],
        width: u32,
        height: u32,
        format: &GUID,
    ) -> Result<Vec<u8>, String> {
        let factory = self.factory()?;
        let fail = |what: &str, e: windows::core::Error| format!("{what}: {e}");
        // SAFETY: COM calls on interfaces this thread made, with buffers that outlive them.
        unsafe {
            let stream = factory
                .CreateStream()
                .map_err(|e| fail("reading the image", e))?;
            stream
                .InitializeFromMemory(png)
                .map_err(|e| fail("reading the image", e))?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(|e| fail("the image is not a PNG", e))?;
            let frame = decoder
                .GetFrame(0)
                .map_err(|e| fail("the image has no frame", e))?;
            let converter = factory
                .CreateFormatConverter()
                .map_err(|e| fail("converting the image", e))?;
            converter
                .Initialize(
                    &frame,
                    format,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|e| fail("converting the image", e))?;
            let scaler = factory
                .CreateBitmapScaler()
                .map_err(|e| fail("scaling the image", e))?;
            scaler
                .Initialize(&converter, width, height, WICBitmapInterpolationModeFant)
                .map_err(|e| fail("scaling the image", e))?;
            let source: IWICBitmapSource = scaler.into();
            let stride = width * 4;
            let mut pixels = vec![0u8; (stride * height) as usize];
            source
                .CopyPixels(std::ptr::null(), stride, &mut pixels)
                .map_err(|e| fail("copying the image", e))?;
            Ok(pixels)
        }
    }
}
