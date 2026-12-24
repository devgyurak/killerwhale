use std::process::ExitCode;

/// Prints the errors of the libraries that draw the window. Without them a window that stays black tells nothing.
struct Drawing;

impl log::Log for Drawing {
    fn enabled(&self, about: &log::Metadata<'_>) -> bool {
        about.level() == log::Level::Error && ["gpui", "wgpu", "naga"].iter().any(|own| about.target().starts_with(own))
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("killerwhale: {}: {}", record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> ExitCode {
    if log::set_logger(&Drawing).is_ok() {
        log::set_max_level(log::LevelFilter::Error);
    }
    match kw_gui::app::run(true, |_| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("killerwhale: {why}");
            ExitCode::FAILURE
        }
    }
}
