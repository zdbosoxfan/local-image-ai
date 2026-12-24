//! The status bar's background thread: it asks ComfyUI how it is every few seconds and whether it
//! can run Qwen Image 2.1, and runs the bar's Eject and Start ComfyUI clicks, so the UI thread never
//! waits on the network.

use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use li_ai::family::FileSpec;
use li_ai::{AiSettings, ComfyClient, ModelId, catalog};

/// Bytes in use and in total.
pub type Usage = Option<(u64, u64)>;

/// One look at ComfyUI and the machine; `None` is a reading nobody could give.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    pub host: String,
    /// `/system_stats` answered.
    pub answered: bool,
    /// Something is running or waiting in ComfyUI's queue, ours or another app's.
    pub queue_busy: bool,
    /// The ComfyUI this app started is still alive.
    pub child_alive: bool,
    /// GPU load in percent, from `nvidia-smi`; only for a ComfyUI on this machine.
    pub gpu_load: Option<u32>,
    /// GPU memory in use by every app, as ComfyUI's device reports it.
    pub vram: Usage,
    /// RAM on the machine ComfyUI runs on.
    pub ram: Usage,
    /// The installed files Qwen Image 2.1 runs with, or why it cannot; `None` until ComfyUI has
    /// listed its files.
    pub qwen: Option<Result<Vec<FileSpec>, String>>,
}

/// What a click led to.
#[derive(Debug, PartialEq, Eq)]
pub enum Done {
    Unloaded { retry: bool },
    Started(String),
    Failed(String),
}

pub struct Report {
    pub probe: Probe,
    pub done: Option<Done>,
}

enum Command {
    Check,
    Eject { retry: bool },
    Start,
}

pub struct Worker {
    commands: Sender<Command>,
    reports: Receiver<Report>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Worker {
    /// Starts the thread; it probes at once, then every few seconds, and ends with the `Worker`.
    pub fn spawn(ctx: &egui::Context) -> Self {
        let (commands, inbox) = mpsc::channel();
        let (outbox, reports) = mpsc::channel();
        let child = Arc::new(Mutex::new(None));
        let (ctx, thread_child) = (ctx.clone(), child.clone());
        if let Err(e) = std::thread::Builder::new().name("ai-status".into()).spawn(move || run(&ctx, &inbox, &outbox, &thread_child)) {
            log::warn!("Could not start the AI status thread: {e}");
        }
        Self { commands, reports, child }
    }

    pub fn check(&self) {
        self.send(Command::Check);
    }

    pub fn eject(&self, retry: bool) {
        self.send(Command::Eject { retry });
    }

    pub fn start(&self) {
        self.send(Command::Start);
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            log::warn!("The AI status thread has stopped");
        }
    }

    pub fn try_report(&self) -> Option<Report> {
        self.reports.try_recv().ok()
    }
}

impl Drop for Worker {
    /// Stops the ComfyUI this app started, so it does not hold tens of GB after the window closes.
    /// A ComfyUI the user started is left alone.
    fn drop(&mut self) {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut child) = slot.take()
            && let Err(e) = child.kill().and_then(|()| child.wait().map(drop))
        {
            log::warn!("Could not stop the ComfyUI this app started: {e}");
        }
    }
}

fn run(ctx: &egui::Context, inbox: &Receiver<Command>, outbox: &Sender<Report>, child: &Mutex<Option<Child>>) {
    let mut last: Option<Probe> = None;
    let mut tell = |probe: Probe, done: Option<Done>| {
        if done.is_none() && last.as_ref() == Some(&probe) {
            return true;
        }
        last = Some(probe.clone());
        let heard = outbox.send(Report { probe, done }).is_ok();
        ctx.request_repaint();
        heard
    };
    let mut listed: Option<Listed> = None;
    let mut list_again = false;
    let mut wait = Duration::ZERO;
    loop {
        let done = match inbox.recv_timeout(wait) {
            Ok(Command::Check) => {
                list_again = true;
                None
            }
            Err(RecvTimeoutError::Timeout) => None,
            Ok(Command::Eject { retry }) => Some(match li_ai::service().client.free_memory() {
                Ok(()) => Done::Unloaded { retry },
                Err(e) => Done::Failed(format!("{e:#}")),
            }),
            Ok(Command::Start) => Some(start(child)),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let service = li_ai::service();
        let mut probe = probe(&service.client, alive(child));
        listed = listed.filter(|l| probe.answered && l.host == probe.host);
        probe.qwen = listed.as_ref().map(|l| l.qwen.clone());
        wait = Duration::from_secs(match (probe.answered, probe.child_alive) {
            (true, _) => 2,
            (false, true) => 1,
            (false, false) => 3,
        });
        let list = probe.answered && listed.as_ref().is_none_or(|l| list_again || l.outdated(probe.queue_busy));
        if !tell(probe.clone(), done) {
            return;
        }
        if list {
            let now = Listed { host: probe.host.clone(), installs: crate::models::installs(), at: Instant::now(), qwen: qwen_files(&service.client) };
            probe.qwen = Some(now.qwen.clone());
            listed = Some(now);
            list_again = false;
            if !tell(probe, None) {
                return;
            }
        }
    }
}

/// What ComfyUI's list of its nodes and files said. The list is megabytes, so it is not read on
/// every probe.
struct Listed {
    host: String,
    /// [`crate::models::installs`] before it was read.
    installs: u64,
    at: Instant,
    qwen: Result<Vec<FileSpec>, String>,
}

impl Listed {
    /// A download has finished since, or files may have been added by hand to a server that
    /// lacked them.
    fn outdated(&self, queue_busy: bool) -> bool {
        self.installs != crate::models::installs() || self.qwen.is_err() && !queue_busy && self.at.elapsed() > Duration::from_secs(60)
    }
}

/// The installed files Qwen Image 2.1 runs with, or why it cannot run.
fn qwen_files(client: &ComfyClient) -> Result<Vec<FileSpec>, String> {
    let (preset, ready) = client.object_info().and_then(|info| catalog::ready_preset(ModelId::Qwen, &info)).map_err(|e| format!("{e:#}"))?;
    let installed = |f: &FileSpec| {
        let name = ready.files.get(&f.role).and_then(|n| n.rsplit(['/', '\\']).next()).unwrap_or(&f.name).to_owned();
        catalog::usable(ModelId::Qwen, f, |f| f.name == name).unwrap_or_else(|| FileSpec {
            role: f.role,
            folder: f.folder.clone(),
            name,
            ..FileSpec::default()
        })
    };
    Ok(preset.files.iter().map(installed).collect())
}

/// Reads ComfyUI's `/system_stats` and `/queue`, and the GPU load when ComfyUI is on this machine.
fn probe(client: &ComfyClient, child_alive: bool) -> Probe {
    let host = client.host().to_owned();
    let local = li_ai::resources::local(&host);
    let gpu_load = if local { li_ai::setup::gpus_from_nvidia_smi().first().and_then(|g| g.utilization) } else { None };
    let Ok(stats) = client.system_stats() else { return Probe { host, child_alive, gpu_load, ..Probe::default() } };
    let sample = client.queue_state().ok().and_then(|queue| li_ai::resources::parse(&host, &stats, &queue));
    let system = &stats["system"];
    let ram = system["ram_total"].as_u64().zip(system["ram_free"].as_u64()).map(|(total, free)| (total.saturating_sub(free), total));
    Probe {
        host,
        answered: true,
        queue_busy: sample.is_some_and(|s| s.busy),
        child_alive,
        gpu_load,
        vram: sample.map(|s| (s.total - s.free, s.total)),
        ram,
        qwen: None,
    }
}

fn alive(child: &Mutex<Option<Child>>) -> bool {
    let mut slot = child.lock().unwrap_or_else(PoisonError::into_inner);
    match slot.as_mut().map(Child::try_wait) {
        Some(Ok(None)) => true,
        // It exited, or its state cannot be read: either way it no longer serves.
        Some(_) => {
            *slot = None;
            false
        }
        None => false,
    }
}

/// Starts the configured or first detected ComfyUI installation, as Local Image does.
fn start(child: &Mutex<Option<Child>>) -> Done {
    if alive(child) {
        return Done::Started("ComfyUI".into());
    }
    let settings = AiSettings::load();
    let Some(installation) = li_ai::setup::detect(&settings).into_iter().next() else {
        return Done::Failed(
            li_i18n::tl!("No ComfyUI installation found. Start ComfyUI yourself, or choose its folder in Local Image's AI settings, then Check again.").into(),
        );
    };
    // Held across the spawn so a window closing meanwhile waits and then stops the new process.
    let mut slot = child.lock().unwrap_or_else(PoisonError::into_inner);
    match li_ai::setup::start(&installation, &settings) {
        Ok(process) => {
            *slot = Some(process);
            Done::Started(installation.label())
        }
        Err(e) => Done::Failed(format!("{e:#}")),
    }
}
