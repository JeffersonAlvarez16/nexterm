//! Tao 0.34.6 registers `applicationWillTerminate:` but not the preflight
//! selector. Native AppKit termination otherwise reaches LoopDestroyed without
//! a cancellable Tauri ExitRequested. Extend the *running* delegate's class.

use super::Termination;
use crate::{commands::app, state::AppState};
use objc2::{
    ffi,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel, Encode, MainThreadMarker,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
use std::{
    ffi::CString,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::OnceLock,
};
use tauri::{AppHandle, Manager};

type TerminateImp = extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> Reply;

static HOST: OnceLock<AppHandle> = OnceLock::new();
static INSTALLED: OnceLock<Result<(), &'static str>> = OnceLock::new();

pub(crate) fn install(app: &AppHandle) {
    let Some(main) = MainThreadMarker::new() else {
        tracing::warn!("Cannot install macOS termination preflight off the main thread");
        return;
    };
    let result = INSTALLED.get_or_init(|| {
        let application = NSApplication::sharedApplication(main);
        let delegate = application
            .delegate()
            .ok_or("No current application delegate")?;
        let object: &AnyObject = delegate.as_ref();
        HOST.set(app.clone())
            .map_err(|_| "Termination host already registered")?;
        install_selector(object.class())?;
        // Refresh AppKit's delegate registrations/optional-method cache. Both
        // calls are on the main thread, and we retain the *same* delegate (and
        // with it all Tao ivars and notification handlers) throughout.
        application.setDelegate(None);
        application.setDelegate(Some(&delegate));
        Ok(())
    });
    if let Err(reason) = result {
        tracing::warn!(%reason, "Could not install macOS termination preflight");
    }
}

pub(super) fn install_selector(class: &AnyClass) -> Result<(), &'static str> {
    let selector = sel!(applicationShouldTerminate:);
    // Never replace an upstream implementation, including an inherited one.
    if class.instance_method(selector).is_some() {
        return Err("Termination selector already exists");
    }
    let types =
        CString::new(format!("{}@:@", Reply::ENCODING)).map_err(|_| "Invalid method encoding")?;
    // SAFETY: AppKit declares this exact selector with the encoded NSUInteger
    // reply, hidden self/_cmd, and one NSApplication* argument. The Rust IMP is
    // static and uses the same ABI. objc's runtime owns and synchronizes class
    // metadata; no Rust value is mutated via the shared class reference. This
    // only adds a missing method; the runtime refuses a duplicate atomically.
    let added = unsafe {
        let imp = std::mem::transmute::<TerminateImp, Imp>(should_terminate);
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            imp,
            types.as_ptr(),
        )
    };
    added
        .as_bool()
        .then_some(())
        .ok_or("Objective-C runtime rejected the method")
}

extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: &NSApplication) -> Reply {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(app) = HOST.get().filter(|_| MainThreadMarker::new().is_some()) else {
            return Reply::TerminateCancel;
        };
        let state = app.state::<AppState>();
        match state.exit.terminate(|| app::seal_clean(&state)) {
            Termination::Now => Reply::TerminateNow,
            Termination::Review => {
                app::request_quit(app);
                Reply::TerminateCancel
            }
        }
    }));
    match result {
        Ok(reply) => reply,
        Err(payload) => {
            // Fail closed and do not run a potentially panicking payload
            // destructor across the AppKit callback boundary.
            std::mem::forget(payload);
            Reply::TerminateCancel
        }
    }
}
