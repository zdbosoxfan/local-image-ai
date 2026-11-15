//! The app driven through its window, without a GPU.

mod cutout;
mod edit;
mod generate;
mod io;
mod models;
mod onboarding;
mod remove;
mod select;
mod shell;
mod status;

/// Steps the app until its running job ends, for at most `limit`.
fn step_while_running(h: &mut egui_kittest::Harness<'_, local_image_ai::App>, limit: std::time::Duration) {
    let deadline = std::time::Instant::now() + limit;
    while h.state().state.running.is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
}
