#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod cache;
mod config;
mod lyrics;
mod models;
mod smtc;
mod spotify;
mod theme;
mod ui;
mod updater;
mod wave;

use anyhow::Result;
use std::sync::Arc;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "spotik=info,warn".into()),
        )
        .init();

    let paths = config::AppPaths::resolve()?;
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?,
    );

    let icon = load_app_icon();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Spotik")
        .with_inner_size([1180.0, 740.0])
        .with_min_inner_size([860.0, 560.0]);
    if let Some(icon_data) = icon {
        viewport = viewport.with_icon(icon_data);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Spotik",
        native_options,
        Box::new(move |cc| Ok(Box::new(app::SpotikApp::new(cc, Arc::clone(&rt), paths)))),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;

    Ok(())
}

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/spotik_256.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}
