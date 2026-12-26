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
    // Whoever asks for this does not want a window.
    if std::env::args_os().nth(1).is_some_and(|word| word == "--version") {
        println!("killerwhale {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if std::env::args_os().nth(1).is_some_and(|word| word == kw_gui::drawings::ARGUMENT) {
        return kw_gui::drawings::serve();
    }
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
