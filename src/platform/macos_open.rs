// SPDX-License-Identifier: GPL-3.0-only
//! macOS Finder file-open integration.
//!
//! Finder "Open With", double-clicking a document assigned to QuackTail, and
//! dropping files on the Dock icon all send the `kAEOpenDocuments` (`odoc`)
//! Apple Event to the application. AppKit turns that event into a call to the
//! application delegate's `application:openURLs:` method, and shows "cannot
//! open files in the ... format" when the delegate does not implement it.
//!
//! Winit owns the `NSApplicationDelegate` instance, so this module swizzles
//! `-[NSApplication setDelegate:]` before `eframe::run_native` starts the app:
//! whenever winit installs its delegate, `application:openURLs:` is added to
//! the delegate's class. The delegate method routes its URLs through the same
//! pending queue the single-instance forwarder uses, so files open as tabs in
//! the first window at launch or in the running window while already open.

use std::path::PathBuf;
use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, sel, MainThreadMarker};
use objc2_foundation::{NSArray, NSURL};

use crate::platform::{logging, single_instance};

type SetDelegateImp = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
type OpenUrlsImp =
    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut NSArray<NSURL>);

/// Original `-[NSApplication setDelegate:]` implementation, saved when the
/// hook is installed.
static ORIGINAL_SET_DELEGATE: OnceLock<SetDelegateImp> = OnceLock::new();

/// Installs the delegate hook. Must be called on the main thread before
/// `eframe::run_native` creates the winit event loop and delegate.
pub fn install_open_document_handler() {
    if MainThreadMarker::new().is_none() {
        logging::warn("macOS open-document handler can only be installed on the main thread");
        return;
    }
    let class = class!(NSApplication);
    let selector = sel!(setDelegate:);
    let Some(method) = class.instance_method(selector) else {
        logging::warn(
            "NSApplication does not implement setDelegate:; open-document events disabled",
        );
        return;
    };
    if ORIGINAL_SET_DELEGATE.get().is_some() {
        return;
    }
    let original = method.implementation();
    // SAFETY: `-[NSApplication setDelegate:]` has the signature
    // `(void)(id, SEL, id)`.
    let original_imp = unsafe { std::mem::transmute::<Imp, SetDelegateImp>(original) };
    let _ = ORIGINAL_SET_DELEGATE.set(original_imp);
    // SAFETY: `set_delegate_swizzled` has the same signature as the original
    // `-[NSApplication setDelegate:]` method.
    let replacement = unsafe { std::mem::transmute::<SetDelegateImp, Imp>(set_delegate_swizzled) };
    // SAFETY: The replacement forwards to the saved original implementation
    // after adding a method to the delegate's class.
    unsafe { method.set_implementation(replacement) };
}

unsafe extern "C-unwind" fn set_delegate_swizzled(
    application: *mut AnyObject,
    selector: Sel,
    delegate: *mut AnyObject,
) {
    if !delegate.is_null() {
        // SAFETY: AppKit passes a live delegate object or nil.
        let delegate_ref = unsafe { &*delegate };
        // SAFETY: Adding an Objective-C method to the delegate's class is
        // safe here and must happen before the app run loop starts.
        unsafe { add_open_urls_method(delegate_ref.class()) };
    }
    if let Some(original) = ORIGINAL_SET_DELEGATE.get() {
        // SAFETY: `application` is the NSApplication instance and `delegate`
        // is the argument passed to setDelegate:.
        unsafe { original(application, selector, delegate) };
    }
}

/// Adds `-application:openURLs:` to the winit application delegate class.
unsafe fn add_open_urls_method(class: &AnyClass) {
    let selector = sel!(application:openURLs:);
    if class.instance_method(selector).is_some() {
        return;
    }
    // SAFETY: `application_open_urls` has the Objective-C method signature
    // `(void)(id, SEL, id, NSArray<NSURL *> *)`.
    let implementation = unsafe { std::mem::transmute::<OpenUrlsImp, Imp>(application_open_urls) };
    let types = c"v@:@@";
    // SAFETY: The class is a live Objective-C class, the selector is not
    // already implemented (checked above), and the type encoding matches the
    // implementation's signature.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            implementation,
            types.as_ptr(),
        )
    };
    if !added.as_bool() {
        logging::warn("could not add application:openURLs: to the macOS app delegate");
    }
}

/// AppKit open-document callback added to the winit delegate class.
unsafe extern "C-unwind" fn application_open_urls(
    _self: *mut AnyObject,
    _selector: Sel,
    _application: *mut AnyObject,
    urls: *mut NSArray<NSURL>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if urls.is_null() {
            return;
        }
        // SAFETY: AppKit passes a live NSArray<NSURL> for the openURLs:
        // argument and keeps it valid for the duration of the call.
        let urls = unsafe { &*urls };
        let paths = paths_from_urls(urls);
        if paths.is_empty() {
            logging::warn("open-document event contained no usable file URLs");
            return;
        }
        logging::info(&format!("open-document event: {} path(s)", paths.len()));
        single_instance::push_pending(paths);
    }));
}

fn paths_from_urls(urls: &NSArray<NSURL>) -> Vec<PathBuf> {
    urls.to_vec()
        .iter()
        .filter_map(|url| path_from_url(url))
        .collect()
}

fn path_from_url(url: &NSURL) -> Option<PathBuf> {
    if !url.isFileURL() {
        return None;
    }
    let path = url.path()?;
    let path = path.to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSString;

    #[test]
    fn file_urls_convert_to_paths_in_order() {
        let spaced = "/tmp/QuackTail open 日志.log";
        let first = NSURL::fileURLWithPath(&NSString::from_str(spaced));
        let second = NSURL::fileURLWithPath(&NSString::from_str("/tmp/second session.qtsession"));
        let web = NSURL::URLWithString(&NSString::from_str("https://example.com/x")).unwrap();
        let urls = NSArray::from_retained_slice(&[first, second, web]);
        assert_eq!(
            paths_from_urls(&urls),
            vec![
                PathBuf::from(spaced),
                PathBuf::from("/tmp/second session.qtsession"),
            ]
        );
    }

    #[test]
    fn non_file_url_and_empty_array_yield_no_paths() {
        let web = NSURL::URLWithString(&NSString::from_str("https://example.com/x")).unwrap();
        let urls = NSArray::from_retained_slice(&[web]);
        assert!(paths_from_urls(&urls).is_empty());
        let empty = NSArray::<NSURL>::from_slice(&[]);
        assert!(paths_from_urls(&empty).is_empty());
    }
}
