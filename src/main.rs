// Release builds on Windows are a GUI app: no console window, and starting
// it from a terminal does not tie it to that terminal. Debug builds keep the
// console so log messages show while developing. No effect on Linux.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use eframe::egui;
use std::thread;
use tokio::runtime::Builder;
use tracing_subscriber::EnvFilter;

/// Usage: `muddy [host [port]]`. With a host, connects on startup
/// (port defaults to 23).
fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    let connect_to = args
        .next()
        .map(|host| (host, args.next().unwrap_or_else(|| "23".into())));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    // Keep Tokio alive on its own worker thread while eframe owns the UI thread.
    let (runtime_handle_tx, runtime_handle_rx) = std::sync::mpsc::sync_channel(1);
    thread::Builder::new()
        .name("muddy-runtime".into())
        .spawn(move || {
            let runtime = Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("create Tokio runtime");
            runtime_handle_tx
                .send(runtime.handle().clone())
                .expect("send Tokio handle");
            runtime.block_on(std::future::pending::<()>());
        })
        .expect("spawn Tokio runtime thread");

    let runtime = runtime_handle_rx
        .recv()
        .expect("receive Tokio runtime handle");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Muddy")
            .with_inner_size([1000.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Muddy",
        options,
        Box::new(move |cc| Ok(Box::new(ui::MuddyApp::new(cc, runtime, connect_to)))),
    )
}
