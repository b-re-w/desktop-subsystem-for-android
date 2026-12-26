//! The macOS part of the screenshot: the picture encoded as PNG, put on the pasteboard and saved
//! where the user's screenshots go.

use std::path::{Path, PathBuf};

use objc2::msg_send;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::AnyObject;

use super::{free_path, screenshot_folder, LocalTime, Shot};
use crate::objc::{bytes_of, class, ns_data, ns_string, on_main, string_of};
use crate::program_names::names;
use dsx_base::hour_format::is_24_hour_pattern as is_24_hour;
use dsx_base::ui_language::UiLanguage;

/// `NSBitmapImageFileTypePNG`.
const FILE_TYPE_PNG: usize = 4;

/// Saves `shot` and puts it on the pasteboard, on a thread of its own. What went wrong
/// goes to the log.
pub fn take(shot: Shot) {
    let spawned = std::thread::Builder::new()
        .name(names().thread("screenshot"))
        .spawn(move || {
            if let Err(why) = autoreleasepool(|_| shoot(&shot)) {
                names().log(&format!("the screenshot was not taken: {why}"));
            }
        });
    if let Err(e) = spawned {
        names().log(&format!("could not start the screenshot: {e}"));
    }
}

fn shoot(shot: &Shot) -> Result<(), String> {
    let png = png(shot)?;
    // The pasteboard first: a folder that cannot be written still leaves the picture to
    // paste.
    let pasted = png.clone();
    on_main(move || {
        if let Err(why) = put_on_pasteboard(&pasted) {
            names().log(&format!("the screenshot is not on the pasteboard: {why}"));
        }
    });
    let (lang, twenty_four_hour, location) = unsafe { preferences() };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("the home folder is not known")?;
    let folder = screenshot_folder(location.as_deref(), &home, Path::is_dir);
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("could not make {}: {e}", folder.display()))?;
    let path = free_path(&folder, lang, twenty_four_hour, &local_now(), |p| {
        p.exists()
    });
    std::fs::write(&path, &png).map_err(|e| format!("could not save {}: {e}", path.display()))
}

/// The PNG of `shot`, for the menu's Screenshot and the pictures the window manager asks for.
pub fn png(shot: &Shot) -> Result<Vec<u8>, String> {
    autoreleasepool(|_| unsafe { encode_png(shot) })
}

/// The user's language, clock and screenshot folder setting.
unsafe fn preferences() -> (UiLanguage, bool, Option<String>) {
    let lang = dsx_base::ui_language::host::user_language();
    let mut twenty_four_hour = false;
    if let Ok(locale_class) = class(c"NSLocale") {
        let locale: *mut AnyObject = msg_send![locale_class, autoupdatingCurrentLocale];
        if let Ok(formatter) = class(c"NSDateFormatter") {
            let format: *mut AnyObject = msg_send![
                formatter,
                dateFormatFromTemplate: &*ns_string("j"),
                options: 0usize,
                locale: locale
            ];
            twenty_four_hour = is_24_hour(&string_of(format));
        }
    }
    let mut location = None;
    if let Ok(defaults_class) = class(c"NSUserDefaults") {
        let allocated: Allocated<AnyObject> = msg_send![defaults_class, alloc];
        let suite = ns_string("com.apple.screencapture");
        let defaults: Option<Retained<AnyObject>> =
            msg_send![allocated, initWithSuiteName: &*suite];
        if let Some(defaults) = defaults {
            let value: *mut AnyObject =
                msg_send![&*defaults, stringForKey: &*ns_string("location")];
            if !value.is_null() {
                location = Some(string_of(value));
            }
        }
    }
    (lang, twenty_four_hour, location)
}

fn local_now() -> LocalTime {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        LocalTime {
            year: (tm.tm_year + 1900).clamp(0, 9999) as u16,
            month: (tm.tm_mon + 1).clamp(1, 12) as u16,
            day: tm.tm_mday.clamp(1, 31) as u16,
            hour: tm.tm_hour.clamp(0, 23) as u16,
            minute: tm.tm_min.clamp(0, 59) as u16,
            second: tm.tm_sec.clamp(0, 60) as u16,
        }
    }
}

/// The PNG of `shot`, in sRGB, as the guest draws.
unsafe fn encode_png(shot: &Shot) -> Result<Vec<u8>, String> {
    let rep_class = class(c"NSBitmapImageRep")?;
    let allocated: Allocated<AnyObject> = msg_send![rep_class, alloc];
    let row = shot.width as usize * 4;
    let color_space = ns_string("NSDeviceRGBColorSpace");
    let rep: Option<Retained<AnyObject>> = msg_send![
        allocated,
        initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
        pixelsWide: shot.width as isize,
        pixelsHigh: shot.height as isize,
        bitsPerSample: 8isize,
        samplesPerPixel: 4isize,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: &*color_space,
        bytesPerRow: row as isize,
        bitsPerPixel: 32isize
    ];
    let rep = rep.ok_or("no picture could be made for the screenshot")?;
    let data: *mut u8 = msg_send![&*rep, bitmapData];
    if data.is_null() || shot.rgba.len() < row * shot.height as usize {
        return Err("the screenshot's picture has no pixels".into());
    }
    std::ptr::copy_nonoverlapping(shot.rgba.as_ptr(), data, row * shot.height as usize);
    let srgb: *mut AnyObject = msg_send![class(c"NSColorSpace")?, sRGBColorSpace];
    let tagged: *mut AnyObject = msg_send![&*rep, bitmapImageRepByRetaggingWithColorSpace: srgb];
    let source: *const AnyObject = if tagged.is_null() {
        Retained::as_ptr(&rep)
    } else {
        tagged
    };
    let properties: *mut AnyObject = msg_send![class(c"NSDictionary")?, dictionary];
    let png: *mut AnyObject = msg_send![
        source,
        representationUsingType: FILE_TYPE_PNG,
        properties: properties
    ];
    let png = bytes_of(png);
    if png.is_empty() {
        return Err("the screenshot could not be made a PNG".into());
    }
    Ok(png)
}

/// Puts `png` on the general pasteboard as an image. On the main thread.
fn put_on_pasteboard(png: &[u8]) -> Result<(), String> {
    unsafe {
        let board: *mut AnyObject = msg_send![class(c"NSPasteboard")?, generalPasteboard];
        if board.is_null() {
            return Err("there is no general pasteboard".into());
        }
        let data = ns_data(png)?;
        let _: isize = msg_send![board, clearContents];
        let ok: bool = msg_send![
            board,
            setData: &*data,
            forType: &*ns_string("public.png")
        ];
        if ok {
            Ok(())
        } else {
            Err("the pasteboard did not take the picture".into())
        }
    }
}
