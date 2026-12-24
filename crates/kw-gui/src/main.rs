use std::process::ExitCode;

fn main() -> ExitCode {
    match kw_gui::app::run(true, |_| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("killerwhale: {why}");
            ExitCode::FAILURE
        }
    }
}
