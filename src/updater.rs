use std::cell::OnceCell;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSBundle, NSObject, NSString};
use rune::AppHandle;

use crate::state::AppState;

thread_local! {
    static UPDATER: OnceCell<Updater> = const { OnceCell::new() };
}

struct Updater {
    controller: Retained<AnyObject>,
    _delegate: Retained<UpdateDelegate>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppHandle<AppState>]
    struct UpdateDelegate;

    impl UpdateDelegate {
        #[unsafe(method(supportsGentleScheduledUpdateReminders))]
        fn supports_gentle_reminders(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(standardUserDriverShouldHandleShowingScheduledUpdate:andInImmediateFocus:))]
        fn show_scheduled_dialog(&self, _update: &AnyObject, _immediate: Bool) -> Bool {
            Bool::NO
        }

        #[unsafe(method(standardUserDriverWillHandleShowingUpdate:forUpdate:state:))]
        fn show_reminder(&self, _show_dialog: Bool, _update: &AnyObject, _state: &AnyObject) {
            self.ivars().update(|s, _| s.update_available = true);
        }

        #[unsafe(method(updater:userDidMakeChoice:forUpdate:state:))]
        fn update_choice(&self, _updater: &AnyObject, choice: isize, _update: &AnyObject, _state: &AnyObject) {
            // SPUUserUpdateChoiceSkip. Keep the reminder after Remind Me Later.
            if choice == 0 {
                self.ivars().update(|s, _| s.update_available = false);
            }
        }

        #[unsafe(method(updaterDidNotFindUpdate:error:))]
        fn no_update(&self, _updater: &AnyObject, _error: &AnyObject) {
            self.ivars().update(|s, _| s.update_available = false);
        }
    }
);

pub fn configured() -> bool {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("SUFeedURL"))
        .is_some()
}

pub fn start(handle: AppHandle<AppState>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    UPDATER.with(|cell| {
        if let Some(updater) = load(handle, mtm) {
            let _ = cell.set(updater);
        } else {
            eprintln!("GitSquid could not start Sparkle");
        }
    });
}

fn load(handle: AppHandle<AppState>, mtm: MainThreadMarker) -> Option<Updater> {
    let frameworks = NSBundle::mainBundle().privateFrameworksPath()?;
    let path = NSString::from_str(&format!("{frameworks}/Sparkle.framework"));
    let framework = NSBundle::bundleWithPath(&path)?;
    // SAFETY: Load the Sparkle framework embedded and signed alongside this application.
    if let Err(error) = unsafe { framework.loadAndReturnError() } {
        eprintln!("Failed to load Sparkle: {error}");
        return None;
    }

    let class = AnyClass::get(c"SPUStandardUpdaterController")?;
    // SAFETY: These selectors and argument types match Sparkle's public Objective-C headers.
    // The controller and both weak delegates are used and retained on the AppKit main thread.
    unsafe {
        let delegate: Retained<UpdateDelegate> = msg_send![
            super(UpdateDelegate::alloc(mtm).set_ivars(handle)),
            init
        ];
        let allocated: Allocated<AnyObject> = msg_send![class, alloc];
        let controller: Option<Retained<AnyObject>> = msg_send![
            allocated,
            initWithStartingUpdater: Bool::YES,
            updaterDelegate: &*delegate,
            userDriverDelegate: &*delegate
        ];
        Some(Updater {
            controller: controller?,
            _delegate: delegate,
        })
    }
}

pub fn check(state: &mut AppState) {
    if state.is_op_busy() {
        state.notify(
            "Wait for the Git operation to finish before updating.",
            false,
        );
        return;
    }
    let started = UPDATER.with(|cell| {
        let Some(updater) = cell.get() else {
            return false;
        };
        // SAFETY: The controller is used on the main thread. The sender may be nil.
        unsafe {
            let _: () = msg_send![&*updater.controller, checkForUpdates: None::<&AnyObject>];
        }
        true
    });
    if !started {
        state.notify("The updater could not start.", true);
    }
}
