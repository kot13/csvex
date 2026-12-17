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

pub fn run() {
    let app = application().with_assets(gpui_kit::assets::AllAssets);
    app.on_reopen(|cx| desktop::dispatch(desktop::Command::ShowWindow, cx));
    app.run(|cx| {
        rust_i18n::extend!(gpui_component);
        init(cx);

        desktop::init(cx);
    });
}
