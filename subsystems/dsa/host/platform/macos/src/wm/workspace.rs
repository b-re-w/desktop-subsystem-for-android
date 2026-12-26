//! What the Mac's shared workspace says of the apps that run: one came to the front, went from it
//! or ended. The notices arrive on the window manager's main thread, which runs AppKit.

use std::ffi::CStr;

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;

use crate::objc::class;

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSWorkspaceDidActivateApplicationNotification: *const AnyObject;
    static NSWorkspaceDidDeactivateApplicationNotification: *const AnyObject;
    static NSWorkspaceDidTerminateApplicationNotification: *const AnyObject;
    static NSWorkspaceApplicationKey: *const AnyObject;
}

/// What is heard of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    Activated,
    Deactivated,
    Terminated,
}

impl News {
    fn name(self) -> *const AnyObject {
        // SAFETY: AppKit's own constants, which nothing changes.
        unsafe {
            match self {
                News::Activated => NSWorkspaceDidActivateApplicationNotification,
                News::Deactivated => NSWorkspaceDidDeactivateApplicationNotification,
                News::Terminated => NSWorkspaceDidTerminateApplicationNotification,
            }
        }
    }
}

/// An observer, removed when this is dropped.
pub struct Observer {
    center: Retained<AnyObject>,
    token: Retained<AnyObject>,
}

// SAFETY: a notification center may be used, and an observer removed, from any thread.
unsafe impl Send for Observer {}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: the token this center gave.
        unsafe {
            let _: () = msg_send![&*self.center, removeObserver: &*self.token];
        }
    }
}

/// Calls `heard` on the posting thread (the main thread) for each `news` of an app, with the
/// app's bundle identifier when it has one.
pub fn observe(news: News, heard: impl Fn(Option<&str>) + 'static) -> Result<Observer, String> {
    // SAFETY: AppKit's shared workspace and its center; the block is copied by the center and
    // kept until the observer is removed.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class(c"NSWorkspace")?, sharedWorkspace];
        if workspace.is_null() {
            return Err("there is no shared workspace".into());
        }
        let center: Option<Retained<AnyObject>> = msg_send![workspace, notificationCenter];
        let center = center.ok_or("the workspace has no notification center")?;
        let block = RcBlock::new(move |note: *mut AnyObject| heard(bundle_of(note).as_deref()));
        let token: Option<Retained<AnyObject>> = msg_send![
            &*center,
            addObserverForName: news.name(),
            object: std::ptr::null::<AnyObject>(),
            queue: std::ptr::null::<AnyObject>(),
            usingBlock: &*block
        ];
        let token = token.ok_or("the workspace did not take the observer")?;
        Ok(Observer { center, token })
    }
}

/// The bundle identifier of the app that the workspace's notice `note` is about.
fn bundle_of(note: *mut AnyObject) -> Option<String> {
    // SAFETY: a notice of the workspace has the app under the key as an NSRunningApplication, and
    // each message to nil answers nil. The bytes are copied while the string is there.
    unsafe {
        let info: *mut AnyObject = msg_send![note, userInfo];
        let app: *mut AnyObject = msg_send![info, objectForKey: NSWorkspaceApplicationKey];
        let identifier: *mut AnyObject = msg_send![app, bundleIdentifier];
        if identifier.is_null() {
            return None;
        }
        let bytes: *const std::ffi::c_char = msg_send![identifier, UTF8String];
        if bytes.is_null() {
            return None;
        }
        Some(CStr::from_ptr(bytes).to_string_lossy().into_owned())
    }
}
