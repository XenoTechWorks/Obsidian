//! Logging for Obsidian.
//!
//! All crates log through `tracing`. The filter comes from `OBSIDIAN_LOG`
//! (same syntax as `RUST_LOG`, e.g. `OBSIDIAN_LOG=obsidian_render=debug`),
//! falling back to `info`. Panics are logged before the default hook runs so
//! they show up in log files too.

use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::prelude::*;

pub use tracing;

/// Environment variable read for the log filter.
pub const FILTER_ENV: &str = "OBSIDIAN_LOG";

/// Installs the global subscriber. `log_file`, if given, receives a copy of
/// every event without ANSI colours.
pub fn init(log_file: Option<&Path>) -> std::io::Result<()> {
    let filter = || EnvFilter::try_from_env(FILTER_ENV).unwrap_or_else(|_| EnvFilter::new("info"));

    let stderr = fmt::layer().with_writer(std::io::stderr).with_target(true).with_filter(filter());
    let file_layer = match log_file {
        Some(path) => {
            let file = File::create(path)?;
            Some(fmt::layer().with_writer(Mutex::new(file)).with_ansi(false).with_filter(filter()))
        }
        None => None,
    };

    // A second init (e.g. in tests) is harmless; keep the first subscriber.
    let _ = tracing_subscriber::registry().with(stderr).with(file_layer).try_init();

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(target: "panic", "{info}");
        default_hook(info);
    }));
    Ok(())
}
