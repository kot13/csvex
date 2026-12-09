rust_i18n::i18n!("locales", fallback = "en");

mod app;
mod i18n;
mod session;
pub mod settings;
mod virtual_table;

use gpui_kit::component as gpui_component;
use gpui_kit::*;

pub use app::Workspace;
use settings::Settings;

pub fn run() {
    application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            rust_i18n::extend!(gpui_component);
            init(cx);

            let settings = Settings::load();
            settings.apply(cx);

            open_window(WindowOptions::default(), cx, move |window, cx| {
                window.set_window_title("CSV Explorer");
                cx.new(|cx| Workspace::new(settings.clone(), window, cx))
            })
            .detach_and_log_err(cx);
        });
}
