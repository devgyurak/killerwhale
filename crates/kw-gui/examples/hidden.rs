//! Starts the application as a user would, but shows nothing on the screen, and quits after some seconds.
//!
//! `KILLERWHALE_HOME=<temporary folder> cargo run -p kw-gui --example hidden`

#![allow(clippy::print_stdout, reason = "a tool for developers")]

use std::time::Duration;

fn main() {
    let ran = kw_gui::app::run(false, |cx| {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            cx.update(|cx| {
                println!("windows: {}, active: {}", cx.windows().len(), cx.active_window().is_some());
                cx.quit();
            });
        })
        .detach();
    });
    println!("{ran:?}");
}
