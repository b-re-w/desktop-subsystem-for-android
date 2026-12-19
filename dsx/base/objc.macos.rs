//! The small part of the Objective-C runtime the hosts on macOS use: classes by name, strings,
//! data, the geometry structures the frameworks pass by value, and libdispatch.
//!
//! Every framework class is looked up at run time by name. A class that is missing (an older
//! macOS) is an error the caller reports, never a crash.

use std::ffi::{c_char, c_void, CStr, CString};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

// libdispatch and pthread, in libSystem. Every libdispatch function more than one part of the
// hosts calls is declared here, once: two declarations of one C function with different Rust
// types clash.
extern "C" {
    /// The main queue, which `dispatch_get_main_queue()` returns.
    pub static _dispatch_main_q: c_void;
    /// A global queue (`dispatch_queue_t`) of the quality of service `identifier`.
    pub fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
    pub fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    /// Releases a dispatch object (a queue, a source) the caller made.
    pub fn dispatch_release(object: *mut c_void);
    fn pthread_main_np() -> i32;
}

/// A point, in the frameworks' points.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

/// A size, in the frameworks' points.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

/// A rectangle: its origin (bottom left in AppKit) and its size.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

/// A range of UTF-16 code units, as `NSRange`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NSRange {
    pub location: usize,
    pub length: usize,
}

/// `NSNotFound`, the location of a range that is no range.
pub const NOT_FOUND: usize = isize::MAX as usize;

unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl RefEncode for CGPoint {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl RefEncode for CGSize {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}
unsafe impl RefEncode for CGRect {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
unsafe impl Encode for NSRange {
    const ENCODING: Encoding = Encoding::Struct("_NSRange", &[usize::ENCODING, usize::ENCODING]);
}
unsafe impl RefEncode for NSRange {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// The class named `name`, or why it cannot be used.
pub fn class(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| {
        format!(
            "this macOS has no {} class, which the host needs",
            name.to_string_lossy()
        )
    })
}

/// An `NSString` holding `text`. A NUL in `text`, which `NSString` cannot take from a C
/// string, becomes U+FFFD.
pub fn ns_string(text: &str) -> Retained<AnyObject> {
    let text = CString::new(text.replace('\0', "\u{fffd}")).unwrap_or_default();
    let class = class(c"NSString").expect("Foundation always has NSString");
    let string: Option<Retained<AnyObject>> =
        unsafe { msg_send![class, stringWithUTF8String: text.as_ptr()] };
    string.expect("an NSString from valid UTF-8")
}

/// The text of an `NSString`, or of an `NSAttributedString` (its `string`). Empty for nil.
// The pointer is an Objective-C object Cocoa handed to a callback, or nil, which is checked;
// messaging it is how every caller reads it, so the callers are not made unsafe.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn string_of(object: *mut AnyObject) -> String {
    if object.is_null() {
        return String::new();
    }
    unsafe {
        let attributed = class(c"NSAttributedString").ok();
        let object: *mut AnyObject = match attributed {
            Some(attributed) if msg_send![object, isKindOfClass: attributed] => {
                msg_send![object, string]
            }
            _ => object,
        };
        if object.is_null() {
            return String::new();
        }
        let utf8: *const c_char = msg_send![object, UTF8String];
        if utf8.is_null() {
            return String::new();
        }
        CStr::from_ptr(utf8).to_string_lossy().into_owned()
    }
}

/// An `NSURL` for a file path.
pub fn file_url(path: &std::path::Path) -> Result<Retained<AnyObject>, String> {
    let class = class(c"NSURL")?;
    let path = ns_string(&path.to_string_lossy());
    let url: Option<Retained<AnyObject>> = unsafe { msg_send![class, fileURLWithPath: &*path] };
    url.ok_or_else(|| "the path does not make a file URL".to_string())
}

/// An `NSData` holding a copy of `bytes`.
pub fn ns_data(bytes: &[u8]) -> Result<Retained<AnyObject>, String> {
    let class = class(c"NSData")?;
    let data: Option<Retained<AnyObject>> = unsafe {
        msg_send![class, dataWithBytes: bytes.as_ptr() as *const c_void, length: bytes.len()]
    };
    data.ok_or_else(|| "out of memory for a copy of the data".to_string())
}

/// An `NSData` over `bytes` where they lie, without a copy: the caller keeps them unchanged and
/// mapped for as long as the `NSData` lives.
pub fn ns_data_in_place(bytes: &[u8]) -> Result<Retained<AnyObject>, String> {
    let class = class(c"NSData")?;
    let data: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            class,
            dataWithBytesNoCopy: bytes.as_ptr() as *mut c_void,
            length: bytes.len(),
            freeWhenDone: objc2::runtime::Bool::NO
        ]
    };
    data.ok_or_else(|| "the document could not be read in place".to_string())
}

/// The bytes an `NSData` holds.
// The pointer is an Objective-C object Cocoa handed to a callback, or nil, which is checked;
// messaging it is how every caller reads it, so the callers are not made unsafe.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn bytes_of(data: *mut AnyObject) -> Vec<u8> {
    if data.is_null() {
        return Vec::new();
    }
    unsafe {
        let length: usize = msg_send![data, length];
        let bytes: *const c_void = msg_send![data, bytes];
        if bytes.is_null() || length == 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(bytes as *const u8, length).to_vec()
    }
}

/// A way to run work on the process's main thread, whose run loop delivers what AppKit,
/// GameController and CoreLocation call back with. The program that runs that run loop owns
/// it, and hands it to the parts of the core that need the main thread.
pub type OnMain = fn(Box<dyn FnOnce() + Send>);

extern "C" fn run_boxed(context: *mut c_void) {
    let work = unsafe { Box::from_raw(context as *mut Box<dyn FnOnce() + Send>) };
    // A panic in one piece of work must not unwind into the run loop and take the whole
    // program down; it is reported and the run loop goes on.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        eprintln!("a piece of work for the main thread failed and was skipped");
    }
}

/// Runs `work` on the main thread: now if this is the main thread, otherwise on its next turn
/// of the run loop.
pub fn on_main(work: impl FnOnce() + Send + 'static) {
    if is_main_thread() {
        work();
        return;
    }
    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(work));
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            Box::into_raw(boxed) as *mut c_void,
            run_boxed,
        );
    }
}

/// [`on_main`] as the parts that are handed a way to the main thread take it ([`OnMain`]).
pub const ON_MAIN: OnMain = on_main_boxed;

fn on_main_boxed(work: Box<dyn FnOnce() + Send>) {
    on_main(work);
}

/// Whether this is the process's main thread, the only one AppKit may be used from.
pub fn is_main_thread() -> bool {
    unsafe { pthread_main_np() == 1 }
}
