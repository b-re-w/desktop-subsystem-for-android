//! The DNS servers the Mac's resolver asks first.
//!
//! configd keeps those of the network in use (`State:/Network/Global/DNS`) and says when they
//! change (`SCDynamicStore`), on a queue of this one's: no thread waits for it.

use objc2::runtime::AnyObject;
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::{Error, Result};
use std::net::IpAddr;

type CFTypeRef = *const c_void;
type Changed = Box<dyn Fn() + Send + Sync>;

#[repr(C)]
struct SCDynamicStoreContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> CFTypeRef>,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFRelease(object: CFTypeRef);
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(
        allocator: CFTypeRef,
        text: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFStringGetCString(string: CFTypeRef, buffer: *mut c_char, size: isize, encoding: u32)
        -> u8;
    fn CFArrayCreate(
        allocator: CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
}

#[link(name = "SystemConfiguration", kind = "framework")]
extern "C" {
    fn SCDynamicStoreCreate(
        allocator: CFTypeRef,
        name: CFTypeRef,
        callback: Option<extern "C" fn(CFTypeRef, CFTypeRef, *mut c_void)>,
        context: *mut SCDynamicStoreContext,
    ) -> CFTypeRef;
    fn SCDynamicStoreCopyValue(store: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn SCDynamicStoreSetNotificationKeys(
        store: CFTypeRef,
        keys: CFTypeRef,
        patterns: CFTypeRef,
    ) -> u8;
    fn SCDynamicStoreSetDispatchQueue(store: CFTypeRef, queue: *mut c_void) -> u8;
}

extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut AnyObject;
    fn dispatch_release(object: *mut c_void);
    fn dispatch_sync_f(queue: *mut c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

/// `kCFStringEncodingUTF8`.
const UTF8: u32 = 0x0800_0100;
const KEY: &str = "State:/Network/Global/DNS";

/// A Core Foundation object this holds once, and releases when dropped.
struct Owned(CFTypeRef);

impl Owned {
    fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the object was made or copied for this, once.
        unsafe { CFRelease(self.0) };
    }
}

fn cf_string(text: &str) -> Option<Owned> {
    let text = CString::new(text).ok()?;
    // SAFETY: a C string that lives across the call.
    Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
}

/// The address a string object writes.
fn address(object: CFTypeRef) -> Option<IpAddr> {
    // SAFETY: the type is asked before the object is read as a string.
    if object.is_null() || unsafe { CFGetTypeID(object) != CFStringGetTypeID() } {
        return None;
    }
    // Longer than any address with an interface's name.
    let mut buffer = [0 as c_char; 128];
    // SAFETY: the buffer's length is given.
    if unsafe { CFStringGetCString(object, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) } == 0
    {
        return None;
    }
    // SAFETY: the call wrote a terminated string.
    let text = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_str().ok()?;
    text.split('%').next()?.parse().ok()
}

fn store(
    callback: Option<extern "C" fn(CFTypeRef, CFTypeRef, *mut c_void)>,
    context: *mut SCDynamicStoreContext,
) -> Result<Owned> {
    let name = cf_string("org.thisisthepy.dsx.dns").ok_or(Error::other("no name"))?;
    // SAFETY: a live name; the context is copied by the call, or there is none.
    Owned::new(unsafe { SCDynamicStoreCreate(std::ptr::null(), name.0, callback, context) })
        .ok_or(Error::other("configd cannot be reached"))
}

pub(super) fn now() -> Result<Vec<IpAddr>> {
    let store = store(None, std::ptr::null_mut())?;
    let key = cf_string(KEY).ok_or(Error::other("no key"))?;
    // SAFETY: live objects.
    let Some(found) = Owned::new(unsafe { SCDynamicStoreCopyValue(store.0, key.0) }) else {
        // Without a network there is no such key.
        return Ok(Vec::new());
    };
    let name = cf_string("ServerAddresses").ok_or(Error::other("no name"))?;
    // SAFETY: each type is asked before the object is read as that; nothing is kept.
    unsafe {
        if CFGetTypeID(found.0) != CFDictionaryGetTypeID() {
            return Ok(Vec::new());
        }
        let servers = CFDictionaryGetValue(found.0, name.0);
        if servers.is_null() || CFGetTypeID(servers) != CFArrayGetTypeID() {
            return Ok(Vec::new());
        }
        Ok((0..CFArrayGetCount(servers))
            .filter_map(|index| address(CFArrayGetValueAtIndex(servers, index)))
            .collect())
    }
}

extern "C" fn servers_changed(_store: CFTypeRef, _keys: CFTypeRef, info: *mut c_void) {
    // SAFETY: the hook the watch owns until its queue has run its last.
    let changed = unsafe { &*info.cast::<Changed>() };
    changed();
}

extern "C" fn nothing(_: *mut c_void) {}

/// configd's word of each change, on a queue of its own.
pub(super) struct Watch {
    store: Owned,
    queue: *mut c_void,
    changed: *mut Changed,
}

// SAFETY: the store and the queue may be used from any thread, and the hook is `Send`.
unsafe impl Send for Watch {}

impl Watch {
    pub(super) fn new(changed: Changed) -> Result<Self> {
        let changed = Box::into_raw(Box::new(changed));
        let mut context = SCDynamicStoreContext {
            version: 0,
            info: changed.cast(),
            retain: None,
            release: None,
            copy_description: None,
        };
        let store = match store(Some(servers_changed), &mut context) {
            Ok(store) => store,
            Err(why) => {
                // SAFETY: made above, and nobody calls it.
                drop(unsafe { Box::from_raw(changed) });
                return Err(why);
            }
        };
        // SAFETY: a name that ends with a zero; the queue runs one block at a time.
        let queue = unsafe {
            dispatch_queue_create(c"org.thisisthepy.dsx.dns".as_ptr(), std::ptr::null()).cast()
        };
        // From here on the watch's drop lets go of everything.
        let watch = Self {
            store,
            queue,
            changed,
        };
        let key = cf_string(KEY).ok_or(Error::other("no key"))?;
        // SAFETY: live objects; the array keeps the key.
        let told = unsafe {
            let keys = Owned::new(CFArrayCreate(
                std::ptr::null(),
                &key.0,
                1,
                std::ptr::addr_of!(kCFTypeArrayCallBacks),
            ))
            .ok_or(Error::other("no list of keys"))?;
            SCDynamicStoreSetNotificationKeys(watch.store.0, keys.0, std::ptr::null()) != 0
                && SCDynamicStoreSetDispatchQueue(watch.store.0, queue) != 0
        };
        if !told {
            return Err(Error::other("configd does not tell of the DNS servers"));
        }
        Ok(watch)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the store and the queue are this one's. Once the store has no queue and what
        // was on it has run, nobody calls the hook any more.
        unsafe {
            SCDynamicStoreSetDispatchQueue(self.store.0, std::ptr::null_mut());
            dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.changed));
        }
    }
}
