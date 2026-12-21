#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// The surfaces are stubs until their ports land, so most of what they draw
// with is unused for now. Remove this with the last surface port.
#![allow(dead_code, reason = "U2 stub: the seven surface ports use the rest")]

mod app;
mod audio;
mod bindings;
mod brand;
mod channel_drop;
mod dsp;
mod file_dialog;
mod file_transfer;
mod hotkey;
mod icons;
mod image_preview;
mod keys;
mod net;
mod preview;
mod ptt;
#[cfg(test)]
mod readme;
mod resample;
mod rgba;
mod screen;
mod settings;
mod shell;
mod sounds;
mod theme;
mod update;
mod watch;

/// Wakes the UI from another thread, so it looks at what changed.
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();

    // Separate settings per profile, e.g. to run two clients on one machine.
    let profile = std::env::var("T7_PROFILE").ok().filter(|p| !p.trim().is_empty());
    let (store, settings, notice) = settings::Store::open(profile.as_deref().map(str::trim));
    let launch = parse_args();

    let mut app = app::App::new(settings, launch);
    app.keep_settings_in(store);
    if let Some(notice) = notice {
        app.tell(notice);
    }
    shell::run(app);
}

/// `t7-client [ADDRESS] [--nick NAME]`: optionally connect right away.
fn parse_args() -> Option<app::Launch> {
    let mut args = std::env::args().skip(1);
    let mut launch = app::Launch::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--nick" | "-n" => launch.nickname = args.next(),
            _ => launch.address = arg,
        }
    }
    (!launch.address.is_empty()).then_some(launch)
}
