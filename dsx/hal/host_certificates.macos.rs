//! The root certificates a user or an administrator added to the Mac, for the user's guest to
//! trust beside its own.
//!
//! macOS keeps whom it trusts in three trust settings domains: the system's (the roots Apple
//! ships, which nobody changes), the administrator's (what an administrator or a configuration
//! profile set for every user) and the user's own. The service runs as the user, so it reads the
//! administrator's domain and the user's with `SecTrustSettingsCopyCertificates`. A certificate
//! there counts when its trust settings make it a trusted root (no settings at all, or a setting
//! whose result is "trust root" or "trust as root") and none denies it; one that is also in the
//! system domain is left out, since that only changes how a shipped root is trusted.
//!
//! Whoever changes trust settings has securityd tell every program that asked to hear of it
//! (`kSecTrustSettingsChangedEvent`), which wakes the watcher. Security.framework gives that
//! event through its keychain callback alone, on the run loop of the thread that asked.

use std::ffi::c_void;
use std::sync::Arc;

use dsx_transport::{Closer, Stop};

use crate::host_certificates::{self, source, FoundCertificate, HostRootStore};

use dsx_base::security::{CFTypeRef, Cf};

/// The trust settings domains (`SecTrustSettingsDomain`).
const DOMAIN_USER: u32 = 0;
const DOMAIN_ADMIN: u32 = 1;
const DOMAIN_SYSTEM: u32 = 2;

/// `errSecNoTrustSettings`: the domain holds no certificate.
const NO_TRUST_SETTINGS: i32 = -25263;

/// The key of a trust setting's result. Security.framework's header defines
/// `kSecTrustSettingsResult` as a `CFSTR` macro of this text, not as an exported symbol, so the
/// key is made here from the same text.
const RESULT_KEY: &str = "kSecTrustSettingsResult";

/// The result values under that key.
const RESULT_TRUST_ROOT: i32 = 1;
const RESULT_TRUST_AS_ROOT: i32 = 2;
const RESULT_DENY: i32 = 3;

/// `kCFNumberSInt32Type`.
const SINT32: isize = 3;

/// `kSecTrustSettingsChangedEventMask`.
const TRUST_SETTINGS_CHANGED: u32 = 1 << 12;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTrustSettingsCopyCertificates(domain: u32, certificates: *mut CFTypeRef) -> i32;
    fn SecTrustSettingsCopyTrustSettings(
        certificate: CFTypeRef,
        domain: u32,
        settings: *mut CFTypeRef,
    ) -> i32;
    fn SecCertificateCopyData(certificate: CFTypeRef) -> CFTypeRef;
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecKeychainAddCallback(
        callback: extern "C" fn(u32, *mut c_void, *mut c_void) -> i32,
        events: u32,
        context: *mut c_void,
    ) -> i32;
    fn SecKeychainRemoveCallback(
        callback: extern "C" fn(u32, *mut c_void, *mut c_void) -> i32,
    ) -> i32;
}

/// `CFRunLoopSourceContext`, with only what a source signalled by hand needs.
#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    unused: [*const c_void; 7],
    perform: extern "C" fn(*mut c_void),
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: CFTypeRef;
    fn CFRetain(object: CFTypeRef) -> CFTypeRef;
    fn CFRunLoopGetCurrent() -> CFTypeRef;
    fn CFRunLoopRun();
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source: u8) -> i32;
    fn CFRunLoopStop(run_loop: CFTypeRef);
    fn CFRunLoopWakeUp(run_loop: CFTypeRef);
    fn CFRunLoopAddSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRemoveSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopSourceCreate(
        allocator: CFTypeRef,
        order: isize,
        context: *mut SourceContext,
    ) -> CFTypeRef;
    fn CFRunLoopSourceSignal(source: CFTypeRef);
}

/// Ends the run loop's wait on the thread it is called on.
extern "C" fn end_wait(_info: *mut c_void) {
    // SAFETY: this thread's run loop, which runs this.
    unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) };
}

/// Called on the run loop of the thread that asked, when trust settings changed.
extern "C" fn trust_settings_changed(_: u32, _: *mut c_void, _: *mut c_void) -> i32 {
    end_wait(std::ptr::null_mut());
    0
}

/// What ends the wait of the following thread's run loop, from any thread.
struct Wake {
    run_loop: Cf,
    source: Cf,
}

// SAFETY: a run loop and its source are signalled from any thread, and are reference counted
// safely across threads.
unsafe impl Send for Wake {}
// SAFETY: as above.
unsafe impl Sync for Wake {}

impl Wake {
    /// A signal before the run loop waits stays pending, so none is missed.
    fn wake(&self) {
        // SAFETY: objects this value keeps.
        unsafe {
            CFRunLoopSourceSignal(self.source.get());
            CFRunLoopWakeUp(self.run_loop.get());
        }
    }
}

/// The administrator's and the user's trust settings.
#[derive(Default)]
pub struct MacRootStore;

impl HostRootStore for MacRootStore {
    fn added_roots(&self) -> Result<Vec<FoundCertificate>, String> {
        let system: std::collections::HashSet<Vec<u8>> = certificates_of(DOMAIN_SYSTEM)
            .unwrap_or_default()
            .into_iter()
            .map(|(der, _)| der)
            .collect();
        let mut found = Vec::new();
        for (domain, source, location) in [
            (DOMAIN_ADMIN, source::ADMIN, "administrator trust settings"),
            (DOMAIN_USER, source::USER, "user trust settings"),
        ] {
            for (der, trusted) in certificates_of(domain)? {
                if trusted {
                    found.push(FoundCertificate::new(der, source, location));
                }
            }
        }
        Ok(host_certificates::added_roots(found, |certificate| {
            system.contains(&certificate.der)
        }))
    }

    fn follow(&self, stop: &Stop, changed: &mut dyn FnMut()) -> Result<(), String> {
        let mut context = SourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            unused: [std::ptr::null(); 7],
            perform: end_wait,
        };
        // SAFETY: this thread's run loop, retained for this value; the context is copied.
        let wake = Arc::new(unsafe {
            Wake {
                run_loop: Cf::owned(CFRetain(CFRunLoopGetCurrent())),
                source: Cf::owned(CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context)),
            }
        });
        if wake.source.is_null() {
            return Err("no source to stop the wait".into());
        }
        // SAFETY: this thread's run loop and a live source; the callback is this program's own.
        let status = unsafe {
            CFRunLoopAddSource(
                wake.run_loop.get(),
                wake.source.get(),
                kCFRunLoopDefaultMode,
            );
            SecKeychainAddCallback(
                trust_settings_changed,
                TRUST_SETTINGS_CHANGED,
                std::ptr::null_mut(),
            )
        };
        let followed = if status == 0 {
            // Security.framework gives a thread its events only once its run loop has run.
            // SAFETY: this thread's run loop, which returns once what is due is done.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, 0) };
            let stopper = Arc::clone(&wake);
            let _stopping = stop.close_on_stop(Closer::new(move || stopper.wake()));
            while !stop.is_stopped() {
                changed();
                // An event that came meanwhile waits in the run loop, and ends this at once.
                // SAFETY: this thread's run loop, which holds the source added above.
                unsafe { CFRunLoopRun() };
            }
            // SAFETY: the callback added above.
            unsafe { SecKeychainRemoveCallback(trust_settings_changed) };
            Ok(())
        } else {
            Err(format!(
                "macOS does not tell of its trust settings: {}",
                dsx_base::security::status_message(status)
            ))
        };
        // SAFETY: the source added above.
        unsafe {
            CFRunLoopRemoveSource(
                wake.run_loop.get(),
                wake.source.get(),
                kCFRunLoopDefaultMode,
            )
        };
        followed
    }
}

/// Each certificate of `domain`, DER-encoded, with whether its settings there make it a trusted
/// root.
fn certificates_of(domain: u32) -> Result<Vec<(Vec<u8>, bool)>, String> {
    let mut array: CFTypeRef = std::ptr::null();
    // SAFETY: Security.framework hands back an array this code then owns.
    let status = unsafe { SecTrustSettingsCopyCertificates(domain, &mut array) };
    // SAFETY: the array the call made, or null.
    let array = unsafe { Cf::owned(array) };
    if status == NO_TRUST_SETTINGS {
        return Ok(Vec::new());
    }
    if status != 0 || array.is_null() {
        return Err(format!(
            "the trust settings cannot be read: {}",
            dsx_base::security::status_message(status)
        ));
    }
    // SAFETY: a CFArray of SecCertificates, which it owns.
    let count = unsafe { CFArrayGetCount(array.get()) };
    let mut found = Vec::new();
    for index in 0..count {
        // SAFETY: an index within the array; the certificate is the array's.
        let certificate = unsafe { CFArrayGetValueAtIndex(array.get(), index) };
        // SAFETY: a SecCertificate; the data is a copy this code owns.
        let data = unsafe { Cf::owned(SecCertificateCopyData(certificate)) };
        let Some(der) = data.bytes() else {
            continue;
        };
        found.push((der, trusted_root(certificate, domain)));
    }
    Ok(found)
}

/// Whether a certificate's trust settings in `domain` make it a trusted root: no settings at
/// all (trusted as a root for everything), or one that trusts it as a root, and none that
/// denies it.
fn trusted_root(certificate: CFTypeRef, domain: u32) -> bool {
    let mut settings: CFTypeRef = std::ptr::null();
    // SAFETY: a SecCertificate; the settings are an array this code then owns.
    let status = unsafe { SecTrustSettingsCopyTrustSettings(certificate, domain, &mut settings) };
    // SAFETY: the array the call made, or null.
    let settings = unsafe { Cf::owned(settings) };
    if status != 0 || settings.is_null() {
        return false;
    }
    // SAFETY: a CFArray of CFDictionaries, which it owns.
    let count = unsafe { CFArrayGetCount(settings.get()) };
    if count == 0 {
        return true;
    }
    let result_key = Cf::string(RESULT_KEY);
    let mut trusted = false;
    for index in 0..count {
        // SAFETY: an index within the array; the dictionary and its number are the array's.
        let result = unsafe {
            let setting = CFArrayGetValueAtIndex(settings.get(), index);
            let number = CFDictionaryGetValue(setting, result_key.get());
            let mut value: i32 = RESULT_TRUST_ROOT;
            if !number.is_null() {
                CFNumberGetValue(number, SINT32, (&mut value as *mut i32).cast());
            }
            value
        };
        match result {
            RESULT_DENY => return false,
            RESULT_TRUST_ROOT | RESULT_TRUST_AS_ROOT => trusted = true,
            _ => {}
        }
    }
    trusted
}
