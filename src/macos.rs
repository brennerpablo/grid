//! "Open with grid" from Finder, the Dock or `open -a`.
//!
//! macOS delivers those files as an `odoc` Apple Event, which AppKit turns
//! into `-[NSApplicationDelegate application:openURLs:]`. winit's delegate
//! does not implement it, so we add the method to the delegate's class at
//! `applicationWillFinishLaunching`, before the event is dispatched.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, ffi, sel};
use objc2_app_kit::{NSApplication, NSApplicationWillFinishLaunchingNotification};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSURL};

static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Files received since the last call.
pub fn take_pending() -> Vec<PathBuf> {
    PENDING.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

pub fn install_open_handler() {
    let block = RcBlock::new(|_note: NonNull<NSNotification>| {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let app = NSApplication::sharedApplication(mtm);
        let Some(delegate) = app.delegate() else { return };
        let object: &AnyObject = AsRef::<AnyObject>::as_ref(&*delegate);
        let class: &AnyClass = object.class();
        type OpenUrls = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut NSArray<NSURL>);
        let imp: Imp = unsafe { std::mem::transmute::<OpenUrls, Imp>(open_urls) };
        // SAFETY: the signature matches `v@:@@`; adding a method AppKit looks
        // up dynamically. If the class already has it, this is a no-op.
        unsafe {
            ffi::class_addMethod(
                class as *const AnyClass as *mut AnyClass,
                sel!(application:openURLs:),
                imp,
                c"v@:@@".as_ptr(),
            );
        }
    });
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: the notification name is a valid static NSString.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationWillFinishLaunchingNotification),
            None,
            None,
            &block,
        )
    };
    // Keep observing for the life of the process.
    std::mem::forget(observer);
}

unsafe extern "C-unwind" fn open_urls(
    _this: *mut AnyObject,
    _cmd: Sel,
    _app: *mut AnyObject,
    urls: *mut NSArray<NSURL>,
) {
    // SAFETY: AppKit passes a valid NSArray<NSURL> (or nil).
    let Some(urls) = (unsafe { urls.as_ref() }) else { return };
    let mut paths = Vec::new();
    for i in 0..urls.count() {
        if let Some(path) = urls.objectAtIndex(i).path() {
            paths.push(PathBuf::from(path.to_string()));
        }
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.extend(paths);
    }
    crate::app::wake();
}
