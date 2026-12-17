use std::path::PathBuf;

// Track translation edits in incremental builds.
const _: &str = include_str!("../locales/ui.yml");
rust_i18n::i18n!("locales", fallback = "en");

mod app;
mod atomic;
mod dashboards;
mod delimited;
mod desktop;
mod i18n;
mod session;
pub mod settings;
mod sql_completion;
mod sql_console;
mod views;
mod virtual_table;

use gpui_kit::component as gpui_component;
use gpui_kit::*;

pub use app::Workspace;

pub fn run(initial_files: Vec<PathBuf>) {
    let (open_tx, open_rx) = async_channel::unbounded::<Vec<PathBuf>>();
    let activation_endpoint = csvx_ipc::activation_endpoint(&csvx_ipc::data_dir());
    let sender = open_tx.clone();
    let activation = match csvx_ipc::ActivationServer::start(&activation_endpoint, move |paths| {
        let _ = sender.try_send(paths);
    }) {
        Ok(server) => Some(server),
        Err(error) => {
            tracing::warn!("could not start file-open listener: {error}");
            None
        }
    };

    let app = application().with_assets(gpui_kit::assets::AllAssets);
    let urls_sender = open_tx;
    app.on_open_urls(move |urls| {
        let paths = desktop::paths_from_file_urls(urls);
        if !paths.is_empty() {
            let _ = urls_sender.try_send(paths);
        }
    });
    app.on_reopen(|cx| desktop::dispatch(desktop::Command::ShowWindow, cx));
    app.run(|cx| {
        rust_i18n::extend!(gpui_component);
        init(cx);

        let mut startup_files = initial_files;
        while let Ok(paths) = open_rx.try_recv() {
            startup_files.extend(paths);
        }
        desktop::init(cx, startup_files);
        cx.spawn(async move |cx| {
            while let Ok(paths) = open_rx.recv().await {
                cx.update(|cx| {
                    desktop::dispatch(desktop::Command::OpenFiles(paths), cx);
                });
            }
        })
        .detach();
    });
    drop(activation);
}
