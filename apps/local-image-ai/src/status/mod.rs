//! The status bar: Stop, Eject, the engine state and the GPU, memory and RAM readings, the same in
//! every workspace. A missing reading shows "n/a", never a guess. A failed job's message floats
//! just above the bar with one fix.

mod worker;

use std::time::{Duration, Instant};

use egui::text::LayoutJob;
use egui::{Align, Align2, Color32, Layout, TextFormat, vec2};
use li_ai::family::FileSpec;
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{disabled_reason_tooltip, primary_button, secondary_button};
use lightcraft_sysmem::Cancelled;

use crate::app::{AppState, Finished};
use crate::jobs::JobKind;
use worker::{Done, Probe, Usage, Worker};

/// ComfyUI as the status bar reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    /// Nothing answers at the configured address.
    #[default]
    Off,
    Starting,
    Ready,
    /// Running one of our jobs.
    Busy,
    /// Running another app's job (Local Image shares the server).
    BusyElsewhere,
    /// It answered before and has stopped answering.
    Unreachable,
}

#[derive(Default)]
pub struct Status {
    engine: Engine,
    /// The latest probe; `None` until the first one comes back.
    probe: Option<Probe>,
    /// ComfyUI answered at least once, which tells Unreachable from Off.
    answered_once: bool,
    /// What the last Eject, Start or Stop led to, at the left of the bar.
    note: Option<String>,
    /// What to know about the last result, until it is dismissed or another job starts.
    pub(crate) notice: Option<Notice>,
    /// The job running now or the one that just ended, for its failure message and retry button.
    run: Option<Watched>,
    worker: Option<Worker>,
}

/// Something to know about a result that was added all the same.
#[derive(Clone, Copy, Debug)]
pub struct Notice {
    pub title: &'static str,
    pub detail: &'static str,
}

struct Watched {
    started: Instant,
    /// The workspace that started it; a retry goes back there.
    kind: JobKind,
    label: String,
    /// The last sampling step it reported, to say where it failed.
    step: Option<(u32, u32)>,
    /// Set when it ends: how long its `Finished` says it took. With the label this tells its
    /// `Finished` apart from a later one in `state.last`, such as a file that would not open.
    ended: Option<Duration>,
}

impl Status {
    pub fn engine(&self) -> Engine {
        self.engine
    }

    /// The installed files Qwen Image 2.1 runs with on the connected ComfyUI, or why it cannot run.
    pub fn qwen(&self) -> Result<&[FileSpec], &str> {
        let Some(probe) = &self.probe else { return Err(tl!("Checking ComfyUI")) };
        if !probe.answered {
            return Err(tl!("Qwen Image 2.1 runs on ComfyUI, which does not answer. Start it, or pick another model."));
        }
        probe.qwen.as_ref().map_or(Err(tl!("Checking ComfyUI")), |qwen| qwen.as_deref().map_err(String::as_str))
    }

    fn apply(&mut self, probe: Probe, running: bool) {
        self.answered_once |= probe.answered;
        self.engine = match (probe.answered, probe.queue_busy) {
            (true, true) if running => Engine::Busy,
            (true, true) => Engine::BusyElsewhere,
            (true, false) => Engine::Ready,
            (false, _) if probe.child_alive => Engine::Starting,
            (false, _) if self.answered_once => Engine::Unreachable,
            (false, _) => Engine::Off,
        };
        self.probe = Some(probe);
    }
}

/// Draws the bar's left and middle (the shell adds the zoom controls on the right).
pub fn bar(ui: &mut egui::Ui, state: &mut AppState) {
    let worker = state.status.worker.get_or_insert_with(|| Worker::spawn(ui.ctx()));
    let reports: Vec<_> = std::iter::from_fn(|| worker.try_report()).collect();
    for report in reports {
        match report.done {
            Some(Done::Unloaded { retry }) => {
                if !(retry && rerun(state)) {
                    state.status.note = Some(tl!("Models unloaded.").into());
                }
            }
            Some(Done::Started(name)) => state.status.note = Some(li_i18n::fmt(tl!("Starting {name}..."), &[("name", &name)])),
            Some(Done::Failed(message)) => state.status.note = Some(message),
            None => {}
        }
        state.status.apply(report.probe, state.running.is_some());
    }
    watch_running(ui, state);

    let t = Tokens::get(ui.ctx());
    let failure = failure(state);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let probe = state.status.probe.clone().unwrap_or_default();
        ui.label(readings(&probe, &t));
        let status = &state.status;
        if matches!(status.engine, Engine::Off | Engine::Unreachable) && status.probe.is_some() {
            let check =
                secondary_button(ui, tl!("Check again"), 0.0).on_hover_text(li_i18n::fmt(tl!("Look for ComfyUI on {host} again"), &[("host", &probe.host)]));
            if check.clicked()
                && let Some(worker) = &status.worker
            {
                worker.check();
            }
            if li_ai::resources::local(&probe.host) && secondary_button(ui, tl!("Start ComfyUI"), 0.0).clicked() {
                state.status.note = Some(tl!("Starting ComfyUI...").into());
                if let Some(worker) = &state.status.worker {
                    worker.start();
                }
            }
        }
        if let Some(running) = &state.running {
            let elapsed = running.started.elapsed().as_secs();
            ui.label(egui::RichText::new(format!("{}:{:02}", elapsed / 60, elapsed % 60)).color(t.text_faint));
            let (rect, _) = ui.allocate_exact_size(vec2(72.0, 5.0), egui::Sense::hover());
            let progress = running.control.progress();
            li_ui_kit::progress::bar(ui, rect, progress.fraction().or_else(|| running.control.fraction()), &t);
            let text = match progress.step {
                Some((step, steps)) => li_i18n::fmt(tl!("Running - step {step} of {steps}"), &[("step", &step.to_string()), ("steps", &steps.to_string())]),
                None if progress.stage == li_ai::Stage::Loading => tl!("Loading model").into(),
                None => tl!(progress.stage.label()).into(),
            };
            engine_label(ui, &text, t.accent, false);
        } else if let Some(failure) = &failure {
            engine_label(ui, failure.short, t.danger, false);
        } else {
            let (text, dot, hollow) = match state.status.engine {
                _ if state.status.probe.is_none() => (tl!("Checking ComfyUI"), t.text_faint, true),
                Engine::Off => (tl!("ComfyUI off"), t.text_faint, true),
                Engine::Starting => (tl!("ComfyUI starting"), t.warning, false),
                Engine::Ready => (tl!("ComfyUI ready"), t.success, false),
                Engine::Busy => (tl!("ComfyUI busy"), t.success, false),
                Engine::BusyElsewhere => (tl!("ComfyUI busy with another app"), t.warning, false),
                Engine::Unreachable => (tl!("ComfyUI unreachable"), t.danger, false),
            };
            engine_label(ui, text, dot, hollow);
        }
        let ready = state.status.engine == Engine::Ready;
        let eject = ui.add_enabled_ui(ready, |ui| secondary_button(ui, tl!("Eject"), 0.0)).inner;
        let eject = if ready {
            eject.on_hover_text(tl!("Unload models from GPU memory"))
        } else {
            disabled_reason_tooltip(eject, tl!("Eject works while ComfyUI is ready and idle"))
        };
        if eject.clicked()
            && let Some(worker) = &state.status.worker
        {
            state.status.note = Some(tl!("Unloading models...").into());
            worker.eject(false);
        }
        let stoppable = state.running.as_ref().is_some_and(|r| !r.control.is_cancelled());
        let label = if state.running.is_some() && !stoppable { tl!("Stopping") } else { tl!("Stop") };
        let stop = ui.add_enabled_ui(stoppable, |ui| secondary_button(ui, label, 0.0)).inner;
        if disabled_reason_tooltip(stop, tl!("Nothing running")).clicked()
            && let Some(running) = &state.running
        {
            // The job's own ComfyUI client cancels only its prompt, never another app's.
            running.control.cancel();
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let hint = match &state.running {
                Some(running) => match running.control.progress().message {
                    message if message.is_empty() => running.label.clone(),
                    message => format!("{} - {}", running.label, tl!(&message)),
                },
                None => state.status.note.clone().unwrap_or_default(),
            };
            ui.add(egui::Label::new(egui::RichText::new(hint).color(t.text_faint)).truncate());
        });
    });
    if let Some(failure) = failure {
        failure_card(ui, state, &failure, &t);
    } else if let Some(notice) = state.status.notice {
        card(ui, &t, t.warning, notice.title, notice.detail, |ui| {
            if secondary_button(ui, tl!("Dismiss"), 0.0).clicked() {
                state.status.notice = None;
            }
        });
    }
}

/// Keeps track of the running job: which workspace started it, how far it got and how it ended.
fn watch_running(ui: &egui::Ui, state: &mut AppState) {
    let Some(running) = &state.running else {
        if let Some(watched) = &mut state.status.run
            && watched.ended.is_none()
        {
            // The app files a job's `Finished` the frame it ends, before the bar draws.
            match &state.last {
                Some(last) if last.label == watched.label => watched.ended = Some(last.elapsed),
                _ => state.status.run = None,
            }
        }
        return;
    };
    let step = running.control.progress().step;
    match &mut state.status.run {
        Some(watched) if watched.started == running.started => watched.step = step.or(watched.step),
        // A job just started from the active workspace.
        _ => state.status.run = Some(Watched { started: running.started, kind: state.job, label: running.label.clone(), step, ended: None }),
    }
    ui.ctx().request_repaint_after(Duration::from_millis(250));
}

/// The workspace to retry in when `state.last` is the watched job's own ending; a file that would
/// not open or a job that refused to start has nothing to retry.
fn retry_kind(state: &AppState) -> Option<JobKind> {
    let (watched, last) = (state.status.run.as_ref()?, state.last.as_ref()?);
    (watched.ended == Some(last.elapsed) && watched.label == last.label).then_some(watched.kind)
}

struct Failure {
    /// The engine slot's words.
    short: &'static str,
    title: String,
    detail: String,
    out_of_memory: bool,
}

/// The last job's failure in plain words; a stop is not a failure.
fn failure(state: &mut AppState) -> Option<Failure> {
    let Finished { label, error: Some(error), .. } = state.last.as_ref()? else { return None };
    if error.is::<Cancelled>() {
        state.status.note = Some(tl!("Stopped. The image is unchanged.").into());
        state.last = None;
        return None;
    }
    let friendly = li_ai::comfy::friendly_of(error);
    if friendly.is_some_and(|f| f.code == "OutOfMemory") {
        let step = state.status.run.as_ref().and_then(|r| r.step);
        let title = match step {
            Some((step, steps)) => {
                li_i18n::fmt(tl!("Failed - out of GPU memory at step {step} of {steps}."), &[("step", &step.to_string()), ("steps", &steps.to_string())])
            }
            None => tl!("Failed - out of GPU memory.").into(),
        };
        let in_use = usage(state.status.probe.as_ref().and_then(|p| p.vram), 1);
        let detail =
            li_i18n::fmt(tl!("GPU memory in use (all apps): {in_use}. Unload ComfyUI's models and run again; your selection is kept."), &[("in_use", &in_use)]);
        return Some(Failure { short: tl!("Failed - out of GPU memory"), title, detail, out_of_memory: true });
    }
    let detail = friendly.map_or_else(|| format!("{error:#}"), |f| f.message.clone());
    Some(Failure { short: tl!("Failed"), title: li_i18n::fmt(tl!("{job} failed."), &[("job", label)]), detail, out_of_memory: false })
}

/// The failure message with its one fix.
fn failure_card(ui: &egui::Ui, state: &mut AppState, failure: &Failure, t: &Tokens) {
    card(ui, t, t.danger, &failure.title, &failure.detail, |ui| {
        if secondary_button(ui, tl!("Dismiss"), 0.0).clicked() {
            state.last = None;
            state.status.run = None;
        }
        if retry_kind(state).is_none() {
            return;
        }
        if failure.out_of_memory {
            if primary_button(ui, tl!("Unload and retry"), 0.0).clicked()
                && let Some(worker) = &state.status.worker
            {
                state.status.note = Some(tl!("Unloading models...").into());
                worker.eject(true);
            }
        } else if primary_button(ui, tl!("Try again"), 0.0).clicked() {
            rerun(state);
        }
    });
}

/// A message floating over the canvas just above the bar, with its buttons at the right.
fn card(ui: &egui::Ui, t: &Tokens, edge: Color32, title: &str, detail: &str, buttons: impl FnOnce(&mut egui::Ui)) {
    let anchor = ui.max_rect().left_top() + vec2(150.0, -10.0);
    egui::Area::new(egui::Id::new("status-card")).order(egui::Order::Foreground).pivot(Align2::LEFT_BOTTOM).fixed_pos(anchor).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).fill(t.card).stroke(egui::Stroke::new(1.0, edge)).show(ui, |ui| {
            ui.set_width(560.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(330.0);
                    ui.label(egui::RichText::new(title).strong().color(t.text));
                    ui.label(egui::RichText::new(detail).color(t.text_dim));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), buttons);
            });
        });
    });
}

/// Runs the failed job again from its own workspace, on the selection it kept, if its failure is
/// still showing; says whether it did.
fn rerun(state: &mut AppState) -> bool {
    let Some(kind) = retry_kind(state) else { return false };
    state.job = kind;
    state.last = None;
    state.status.run = None;
    state.status.note = None;
    state.run_requested = true;
    true
}

/// The engine state: a dot (a ring when off) and its words.
fn engine_label(ui: &mut egui::Ui, text: &str, dot: Color32, hollow: bool) {
    ui.label(text);
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), egui::Sense::hover());
    if hollow {
        ui.painter().circle_stroke(rect.center(), 3.5, egui::Stroke::new(1.5, dot));
    } else {
        ui.painter().circle_filled(rect.center(), 4.2, dot);
    }
}

/// "GPU 2% | GPU memory in use (all apps) 4.1 / 32 GB | RAM 14 / 60 GB"; GPU memory turns to the
/// warning colour from three quarters full.
fn readings(probe: &Probe, t: &Tokens) -> LayoutJob {
    let mut job = LayoutJob::default();
    let plain = TextFormat { color: t.text_faint, ..TextFormat::default() };
    let gpu = probe.gpu_load.map_or_else(|| tl!("n/a").into(), |load| format!("{load}%"));
    job.append(&li_i18n::fmt(tl!("GPU {load} | GPU memory in use (all apps) "), &[("load", &gpu)]), 0.0, plain.clone());
    let full = probe.vram.is_some_and(|(used, total)| used.saturating_mul(4) >= total.saturating_mul(3));
    job.append(&usage(probe.vram, 1), 0.0, TextFormat { color: if full { t.warning } else { t.text_faint }, ..plain.clone() });
    job.append(&li_i18n::fmt(tl!(" | RAM {ram}"), &[("ram", &usage(probe.ram, 0))]), 0.0, plain);
    job
}

/// "4.1 / 32 GB" with `decimals` on the part in use, or "n/a". GB here are 2^30 bytes, the way
/// GPU memory is sold.
fn usage(usage: Usage, decimals: usize) -> String {
    const GB: f64 = (1u64 << 30) as f64;
    usage.map_or_else(|| tl!("n/a").into(), |(used, total)| format!("{:.decimals$} / {:.0} GB", used as f64 / GB, total as f64 / GB))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_say_na_for_what_nobody_measured() {
        let probe = Probe { vram: Some((4_402_341_478, 34_359_738_368)), ..Probe::default() };
        let text = readings(&probe, &Tokens::whitesur()).text;
        assert_eq!(text, "GPU n/a | GPU memory in use (all apps) 4.1 / 32 GB | RAM n/a");
    }

    #[test]
    fn a_server_that_stops_answering_is_unreachable_not_off() {
        let mut status = Status::default();
        status.apply(Probe::default(), false);
        assert_eq!(status.engine(), Engine::Off);
        status.apply(Probe { answered: true, ..Probe::default() }, false);
        assert_eq!(status.engine(), Engine::Ready);
        status.apply(Probe { answered: true, queue_busy: true, ..Probe::default() }, false);
        assert_eq!(status.engine(), Engine::BusyElsewhere);
        status.apply(Probe { answered: true, queue_busy: true, ..Probe::default() }, true);
        assert_eq!(status.engine(), Engine::Busy);
        status.apply(Probe::default(), false);
        assert_eq!(status.engine(), Engine::Unreachable);
        status.apply(Probe { child_alive: true, ..Probe::default() }, false);
        assert_eq!(status.engine(), Engine::Starting);
    }
}
