//! Whether anything in the window may move. The system has a setting for those whom motion disturbs.

use std::time::Duration;

/// A working agent breathes this slowly.
const BREATH: Duration = Duration::from_millis(2800);
/// So often its mark is drawn anew: enough for something this slow, and little work for the computer.
pub const STEP: Duration = Duration::from_millis(100);

/// How strongly the mark shines after so many steps. It never goes out.
pub(crate) fn breath(steps: u32) -> f32 {
    const FAINTEST: f32 = 0.35;
    let part = (STEP * steps).as_secs_f32() / BREATH.as_secs_f32();
    let wave = (part * std::f32::consts::TAU).cos().midpoint(1.0);
    FAINTEST + (1.0 - FAINTEST) * wave
}

/// Does the user want less motion? Asks the system, which can take a moment.
#[cfg(target_os = "macos")]
pub fn is_unwanted() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Does the user want less motion? Asks the system, which can take a moment.
#[cfg(not(target_os = "macos"))]
pub fn is_unwanted() -> bool {
    use std::io::{BufRead, BufReader, Read};
    use std::process::{Command, Stdio};

    const PATIENCE: Duration = Duration::from_secs(2);
    let mut command = Command::new("gsettings");
    command.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
    let command = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // Other desktops do not have it, and then nobody has asked for less.
    let Ok(mut child) = command.spawn() else { return false };
    let Some(output) = child.stdout.take() else { return false };
    let (sender, answer) = std::sync::mpsc::channel();
    // Something else can hold the output open for longer than the program lives.
    std::thread::spawn(move || {
        let mut line = String::new();
        let is_read = BufReader::new(output.take(100)).read_line(&mut line).is_ok();
        // Nobody listens any more when it took too long.
        let _ = sender.send(is_read && line.trim() == "false");
    });
    let is_unwanted = answer.recv_timeout(PATIENCE).unwrap_or(false);
    // It has ended by now, or is not waited for any longer.
    let _ = child.kill();
    let _ = child.wait();
    is_unwanted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_one_breath_when_going_through_it_then_it_fades_and_comes_back_without_going_out() {
        // Given
        let steps = [0, 7, 14, 21, 28];

        // When
        let shines = steps.map(|step| (breath(step) * 1000.0).round() / 1000.0);

        // Then
        assert!(shines == [1.0, 0.675, 0.35, 0.675, 1.0], "{shines:?}");
    }
}
