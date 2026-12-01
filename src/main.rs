mod network;
mod ui;

use std::thread;
use tokio::runtime::Builder;
use tracing_subscriber::EnvFilter;

fn main() -> eframe::Result {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    // Keep Tokio alive on its own worker thread while eframe owns the UI thread.
    let (runtime_handle_tx, runtime_handle_rx) = std::sync::mpsc::sync_channel(1);
    thread::Builder::new()
        .name("mudforge-runtime".into())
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
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "MUDforge",
        options,
        Box::new(move |cc| Ok(Box::new(ui::MudForgeApp::new(cc, runtime)))),
    )
}
