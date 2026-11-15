//! Local Image AI's window.

const APP_ID: &str = "io.github.zdbosoxfan.LocalImageAI";

fn main() -> eframe::Result {
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title("Local Image AI")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        centered: true,
        ..Default::default()
    };
    options.wgpu_options.wgpu_setup = li_canvas::wgpu_setup();
    eframe::run_native(
        "Local Image AI",
        options,
        Box::new(|cc| {
            li_ui_kit::dialog_filter::set_async_dialog_parent(rfd::AsyncFileDialog::new().set_parent(cc));
            let mut app = local_image_ai::App::new(cc);
            app.start_autosave();
            Ok(Box::new(app))
        }),
    )
}
