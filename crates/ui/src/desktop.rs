use gpui_kit::component::input::ShowCompletions;
use gpui_kit::*;
use rust_i18n::t;
use std::path::PathBuf;
use url::Url;

use crate::{Workspace, settings::Settings};

#[cfg(target_os = "macos")]
mod macos;

actions!(
    csv_explorer,
    [OpenCsv, Preferences, ShowTables, ToggleFullscreen, Quit]
);

#[derive(Clone)]
pub(super) enum Command {
    ShowWindow,
    OpenCsv,
    Preferences,
    ShowTables,
    ToggleFullscreen,
    Quit,
    OpenFiles(Vec<PathBuf>),
}

#[derive(Default)]
struct Desktop {
    window: Option<(AnyWindowHandle, WeakEntity<Workspace>)>,
    opening: bool,
    pending: Vec<Command>,
    startup_files: Vec<PathBuf>,
}

impl Global for Desktop {}

/// Primary shortcut modifier as shown in tooltips.
pub(crate) fn primary_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    }
}

/// Label for the fullscreen shortcut shown in tooltips.
pub(crate) fn fullscreen_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌃⌘F"
    } else {
        "F11"
    }
}

/// Keystrokes for the workspace shortcuts.
///
/// `KeyBinding::new` parses these statically and does not resolve the
/// OS-dependent `secondary-` alias, so spell the platform modifier out.
const OPEN_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-o"
} else {
    "ctrl-o"
};
const PREFERENCES_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};
const FULLSCREEN_KEY: &str = if cfg!(target_os = "macos") {
    "ctrl-cmd-f"
} else {
    "f11"
};
const COMPLETIONS_KEY: &str = "ctrl-space";
const QUIT_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-q"
} else {
    "ctrl-q"
};
#[cfg(test)]
const SHORTCUTS: [&str; 5] = [
    OPEN_KEY,
    PREFERENCES_KEY,
    FULLSCREEN_KEY,
    COMPLETIONS_KEY,
    QUIT_KEY,
];

pub fn init(cx: &mut App, startup_files: Vec<PathBuf>) {
    Settings::load().apply(cx);
    cx.set_global(Desktop {
        startup_files,
        ..Desktop::default()
    });
    cx.bind_keys([
        KeyBinding::new(OPEN_KEY, OpenCsv, None),
        KeyBinding::new(PREFERENCES_KEY, Preferences, None),
        KeyBinding::new(FULLSCREEN_KEY, ToggleFullscreen, None),
        KeyBinding::new(COMPLETIONS_KEY, ShowCompletions, Some("mode == editor")),
        KeyBinding::new(QUIT_KEY, Quit, None),
    ]);
    cx.on_action(|_: &OpenCsv, cx| dispatch(Command::OpenCsv, cx));
    cx.on_action(|_: &Preferences, cx| dispatch(Command::Preferences, cx));
    cx.on_action(|_: &ShowTables, cx| dispatch(Command::ShowTables, cx));
    cx.on_action(|_: &ToggleFullscreen, cx| dispatch(Command::ToggleFullscreen, cx));
    cx.on_action(|_: &Quit, cx| dispatch(Command::Quit, cx));

    #[cfg(target_os = "macos")]
    macos::install(cx);
    update_menus(cx);
    dispatch(Command::ShowWindow, cx);
}

pub(super) fn update_menus(cx: &App) {
    cx.set_menus([
        Menu::new("CSV Explorer").items([
            MenuItem::action(t!("app.settings_menu").to_string(), Preferences),
            MenuItem::separator(),
            MenuItem::action(t!("app.quit").to_string(), Quit),
        ]),
        Menu::new(t!("app.file_menu").to_string()).items([
            MenuItem::action(t!("app.open").to_string(), OpenCsv),
            MenuItem::action(t!("library.title").to_string(), ShowTables),
        ]),
        Menu::new(t!("app.view_menu").to_string()).items([MenuItem::action(
            t!("app.toggle_fullscreen").to_string(),
            ToggleFullscreen,
        )]),
    ]);
    #[cfg(target_os = "macos")]
    macos::update_menu(cx);
}

/// Converts the file URLs delivered by the macOS open-files event into paths.
pub(crate) fn paths_from_file_urls(urls: Vec<String>) -> Vec<PathBuf> {
    urls.into_iter()
        .filter_map(|url| Url::parse(&url).ok())
        .filter_map(|url| url.to_file_path().ok())
        .collect()
}

pub(super) fn dispatch(command: Command, cx: &mut App) {
    cx.spawn(async move |cx| cx.update(|cx| deliver(command, cx)))
        .detach();
}

fn deliver(command: Command, cx: &mut App) {
    if matches!(&command, Command::Quit) {
        cx.quit();
        return;
    }

    let Some(desktop) = cx.try_global::<Desktop>() else {
        return;
    };
    if let Some((handle, workspace)) = desktop.window.clone()
        && let Some(workspace) = workspace.upgrade()
    {
        let command_for_window = command.clone();
        if handle
            .update(cx, |_, window, cx| {
                cx.activate(true);
                if !window.is_fullscreen() {
                    window.activate_window();
                }
                workspace.update(cx, |view, cx| {
                    view.desktop_command(command_for_window, window, cx)
                });
            })
            .is_ok()
        {
            return;
        }
    }

    let desktop = cx.global_mut::<Desktop>();
    desktop.pending.push(command);
    if desktop.opening {
        return;
    }
    desktop.opening = true;
    let settings = Settings::load();
    let startup_files = std::mem::take(&mut desktop.startup_files);
    let task = open_window(WindowOptions::default(), cx, move |window, cx| {
        window.set_window_title("CSV Explorer");
        cx.new(|cx| Workspace::new(settings, startup_files, window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = task.await;
        cx.update(|cx| {
            let desktop = cx.global_mut::<Desktop>();
            desktop.opening = false;
            match opened {
                Ok((window, workspace)) => {
                    desktop.window = Some((window, workspace.downgrade()));
                    let pending = std::mem::take(&mut desktop.pending);
                    for command in pending {
                        deliver(command, cx);
                    }
                }
                Err(error) => {
                    desktop.pending.clear();
                    tracing::error!("could not open CSV Explorer: {error}");
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{fullscreen_shortcut, paths_from_file_urls, primary_modifier};

    #[test]
    fn shortcut_bindings_parse_statically_on_the_host_platform() {
        for source in super::SHORTCUTS {
            assert!(
                gpui_kit::Keystroke::parse(source).is_ok(),
                "invalid static keystroke: {source}"
            );
        }
    }

    #[test]
    fn shortcut_labels_follow_the_platform() {
        let (modifier, fullscreen) = if cfg!(target_os = "macos") {
            ("⌘", "⌃⌘F")
        } else {
            ("Ctrl+", "F11")
        };
        assert_eq!(primary_modifier(), modifier);
        assert_eq!(fullscreen_shortcut(), fullscreen);
    }

    #[test]
    fn file_urls_become_paths_and_non_file_urls_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("table with spaces.tsv");
        let url = url::Url::from_file_path(&path)
            .expect("file URL")
            .to_string();
        assert_eq!(
            paths_from_file_urls(vec![url, "https://example.com/table.csv".to_string()]),
            vec![path]
        );
    }
}
