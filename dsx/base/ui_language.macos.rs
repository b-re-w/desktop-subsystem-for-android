//! The language a Mac user reads, from the languages they put in order in System Settings
//! (General, Language & Region).
//!
//! `NSLocale.preferredLanguages` lists them most preferred first. The subsystem shows the first
//! of them it has a translation for, and English when it has none, as a Mac app with those
//! localizations does: a user who reads Dutch first and German second gets German.

use objc2::msg_send;
use objc2::runtime::AnyObject;

use super::UiLanguage;
use crate::objc::{class, string_of};

/// The language the user reads, from `NSLocale.preferredLanguages` as it is now, so a change in
/// System Settings shows in the next menu or question. English when macOS lists none.
pub fn user_language() -> UiLanguage {
    // SAFETY: `NSLocale.preferredLanguages` may be asked from any thread; it returns an array
    // of strings, read here before the autorelease pool drains.
    objc2::rc::autoreleasepool(|_| unsafe {
        let Ok(locale) = class(c"NSLocale") else {
            return UiLanguage::English;
        };
        let languages: *mut AnyObject = msg_send![locale, preferredLanguages];
        if languages.is_null() {
            return UiLanguage::English;
        }
        let count: usize = msg_send![languages, count];
        let tags: Vec<String> = (0..count)
            .map(|i| string_of(msg_send![languages, objectAtIndex: i]))
            .collect();
        UiLanguage::first_supported(tags.iter().map(String::as_str))
    })
}
