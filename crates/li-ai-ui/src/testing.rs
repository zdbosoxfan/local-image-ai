//! A stand-in app for the panels' tests: the engine status each test sets, and the requests the
//! panels make of the app.

use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard};

use crate::{EngineStatus, Removal, Services};

thread_local! {
    static STATUS: RefCell<EngineStatus> = RefCell::new(EngineStatus::default());
    static SET_UP: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Serialises the tests that share the registered services' recordings.
static LOCK: Mutex<()> = Mutex::new(());

struct TestApp;

impl Services for TestApp {
    fn status(&self) -> EngineStatus {
        STATUS.with(|s| s.borrow().clone())
    }
    fn refresh(&self) {}
    fn models_installed(&self) {}
    fn ask_remove(&self, _: String, _: Removal) {}
    fn set_up(&self, key: &str) {
        SET_UP.with(|s| s.borrow_mut().push(key.to_owned()));
    }
}

/// Registers the stand-in app on `status`, with no requests recorded yet.
pub(crate) fn engine(status: EngineStatus) -> MutexGuard<'static, ()> {
    let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::set_services(&TestApp);
    STATUS.with(|s| *s.borrow_mut() = status);
    SET_UP.with(|s| s.borrow_mut().clear());
    lock
}

/// The keys model setup was asked to open, in order.
pub(crate) fn set_up_calls() -> Vec<String> {
    SET_UP.with(|s| s.borrow().clone())
}

/// The editor's fonts and the Studio theme the panels' tests draw with.
pub(crate) fn setup(ctx: &egui::Context) {
    li_ui_kit::fonts::install_editor(ctx);
    li_ui_kit::theme::apply(ctx, li_ui_kit::theme::ThemeKind::Studio);
}
