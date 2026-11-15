//! Local Image AI: one photo, five jobs (Remove, Cutout, Upscale, Generate, Edit) on local models.
//!
//! [`App`] owns the state. The shell lays out the window; each job, selection tool and panel draws
//! its own part through the traits in [`jobs`] and [`tools`], and results come back through
//! [`app::Running`].
#![forbid(unsafe_code)]

pub mod app;
pub mod firstrun;
pub mod io;
pub mod jobs;
pub mod models;
pub mod settings;
pub mod shell;
pub mod shortcuts;
pub mod status;
pub mod tools;

pub use app::App;
