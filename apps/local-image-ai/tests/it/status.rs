//! The status bar against the li-ai mock ComfyUI. The bar's thread follows `li_ai::service()`, a
//! process-wide address, so these tests take turns and point it at their own mock.

use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::comfy::FriendlyError;
use li_ai::mock::MockComfy;
use local_image_ai::App;
use local_image_ai::app::Running;
use local_image_ai::jobs::JobKind;
use local_image_ai::status::Engine;

static SERVICE: Mutex<()> = Mutex::new(());

/// Holds the shared address on `host` until dropped.
pub(crate) struct Service {
    _turn: MutexGuard<'static, ()>,
}

impl Service {
    pub(crate) fn point_at(host: &str) -> Self {
        let guard = SERVICE.lock().unwrap_or_else(PoisonError::into_inner);
        li_ai::set_service_override(Some(host.to_owned()));
        Self { _turn: guard }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        li_ai::set_service_override(None);
    }
}

/// The mock's node and file list without the files whose names contain one of `parts`.
pub(crate) fn info_without(parts: &[&str]) -> serde_json::Value {
    let mut info = li_ai::mock::object_info();
    for (class, input) in [("UNETLoader", "unet_name"), ("CLIPLoader", "clip_name"), ("VAELoader", "vae_name")] {
        let files = info[class]["input"]["required"][input][0].as_array_mut().unwrap();
        files.retain(|name| !parts.iter().any(|part| name.as_str().unwrap().contains(part)));
    }
    info
}

/// Steps the window until `done` holds; the bar's thread answers within a few seconds.
pub(crate) fn until<S>(h: &mut Harness<'_, S>, what: &str, done: impl Fn(&Harness<'_, S>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !done(h) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
}

/// The bar and, with no image open, the start screen's engine panel both say so.
fn ready(h: &Harness<'_, App>) -> bool {
    h.query_all_by_label("ComfyUI ready").count() == 2
}

pub(crate) fn free_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

#[test]
fn the_bar_follows_comfyui_from_off_to_ready_to_unreachable_and_ejects() {
    let address = free_address();
    let _service = Service::point_at(&address);
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    until(&mut h, "ComfyUI off", |h| h.query_by_label("ComfyUI off").is_some());
    assert_eq!(h.state().state.status.engine(), Engine::Off);
    assert!(h.query_by_label_contains("GPU memory in use (all apps) n/a").is_some());

    let mock = MockComfy::start_on(&address).unwrap();
    h.get_by_label("Check again").click();
    until(&mut h, "ComfyUI ready", ready);
    assert!(h.query_by_label_contains("GPU memory in use (all apps) 4.0 / 32 GB").is_some(), "the mock's 28 of 32 GiB free");

    h.get_by_label("Eject").click();
    until(&mut h, "the unload", |h| h.query_by_label("Models unloaded.").is_some());
    assert_eq!(mock.frees(), 1);

    drop(mock);
    until(&mut h, "ComfyUI unreachable", |h| h.query_by_label("ComfyUI unreachable").is_some());
}

#[test]
fn out_of_gpu_memory_says_where_and_unload_and_retry_reruns_the_job_in_its_workspace() {
    let mock = MockComfy::start().unwrap();
    let _service = Service::point_at(mock.host());
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    until(&mut h, "ComfyUI ready", ready);

    let (fail, wait_for_fail) = mpsc::channel::<()>();
    let ctx = h.ctx.clone();
    h.state_mut().state.running = Some(Running::spawn(&ctx, "AI Remove".into(), move |control| {
        control.set_step(9, 28);
        wait_for_fail.recv()?;
        Err(FriendlyError { code: "OutOfMemory".into(), message: "The GPU ran out of memory.".into(), ..FriendlyError::default() }.into())
    }));
    until(&mut h, "the running step", |h| h.query_by_label("Running - step 9 of 28").is_some());
    h.get_by_label("Upscale").click();
    fail.send(()).unwrap();
    until(&mut h, "the failure", |h| h.query_by_label("Failed - out of GPU memory at step 9 of 28.").is_some());

    h.get_by_label("Unload and retry").click();
    until(&mut h, "the rerun", |h| h.state().state.last.as_ref().is_some_and(|f| f.label == JobKind::Remove.label()));
    assert_eq!(mock.frees(), 1, "the models were unloaded first");
    assert_eq!(h.state().state.job, JobKind::Remove, "the retry went back to the workspace that ran the job");
}

#[test]
fn stop_ends_the_running_job_and_says_the_image_is_unchanged() {
    let mock = MockComfy::start().unwrap();
    let _service = Service::point_at(mock.host());
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    // The first probe changes the readings' width, which moves Stop; click after it lands.
    until(&mut h, "ComfyUI ready", ready);
    let ctx = h.ctx.clone();
    h.state_mut().state.running = Some(Running::spawn(&ctx, "AI Remove".into(), |control| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            control.check()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        anyhow::bail!("Stop never reached the job")
    }));
    h.step();
    h.get_by_label("Stop").click();
    until(&mut h, "the job to end", |h| h.state().state.running.is_none());
    h.step();
    assert!(h.query_by_label("Stopped. The image is unchanged.").is_some());
    assert!(h.state().state.last.is_none(), "a stop is not a failure");
}

#[test]
fn a_failure_that_was_not_the_watched_job_offers_no_retry() {
    let mock = MockComfy::start().unwrap();
    let _service = Service::point_at(mock.host());
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    let ctx = h.ctx.clone();
    let (fail, wait_for_fail) = mpsc::channel::<()>();
    h.state_mut().state.running = Some(Running::spawn(&ctx, "AI Remove".into(), move |_| {
        wait_for_fail.recv()?;
        anyhow::bail!("the sampler gave up")
    }));
    h.step();
    fail.send(()).unwrap();
    until(&mut h, "the failure", |h| h.query_by_label("AI Remove failed.").is_some());
    assert!(h.query_by_label("Try again").is_some(), "the watched job's own failure can be retried");
    // The card's first frame only sizes it; click where it settles.
    h.step();
    h.get_by_label("Dismiss").click();
    until(&mut h, "the dismissal", |h| h.state().state.last.is_none());

    h.get_by_label("Upscale").click();
    until(&mut h, "the Upscale workspace", |h| h.state().state.job == JobKind::Upscale);
    h.state_mut().state.run_requested = true;
    until(&mut h, "Upscale refusing to start", |h| h.query_by_label("Upscale failed.").is_some());
    assert!(h.query_by_label("Try again").is_none(), "a job that never ran has nothing to retry");
    assert_eq!(h.state().state.job, JobKind::Upscale);
}
