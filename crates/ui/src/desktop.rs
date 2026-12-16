use gpui_kit::component::input::ShowCompletions;
use gpui_kit::*;
use rust_i18n::t;

use crate::{Workspace, settings::Settings};

#[cfg(target_os = "macos")]
mod macos;

actions!(
    csv_explorer,
    [OpenCsv, Preferences, ShowTables, ToggleFullscreen, Quit]
);

#[derive(Clone, Copy)]
pub(super) enum Command {
    ShowWindow,
    OpenCsv,
    Preferences,
    ShowTables,
    ToggleFullscreen,
    Quit,
}

#[derive(Default)]
struct Desktop {
    window: Option<(AnyWindowHandle, WeakEntity<Workspace>)>,
    opening: bool,
    pending: Vec<Command>,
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

pub fn init(cx: &mut App) {
    Settings::load().apply(cx);
    cx.set_global(Desktop::default());
    let fullscreen = if cfg!(target_os = "macos") {
        "ctrl-cmd-f"
    } else {
        "f11"
    };
    cx.bind_keys([
        KeyBinding::new("secondary-o", OpenCsv, None),
        KeyBinding::new("secondary-,", Preferences, None),
        KeyBinding::new(fullscreen, ToggleFullscreen, None),
        KeyBinding::new("ctrl-space", ShowCompletions, Some("mode == editor")),
        KeyBinding::new("secondary-q", Quit, None),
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

pub(super) fn dispatch(command: Command, cx: &mut App) {
    cx.spawn(async move |cx| cx.update(|cx| deliver(command, cx)))
        .detach();
}

fn deliver(command: Command, cx: &mut App) {
    if matches!(command, Command::Quit) {
        cx.quit();
        return;
    }

    let Some(desktop) = cx.try_global::<Desktop>() else {
        return;
    };
    if let Some((handle, workspace)) = desktop.window.clone()
        && let Some(workspace) = workspace.upgrade()
        && handle
            .update(cx, |_, window, cx| {
                cx.activate(true);
                if !window.is_fullscreen() {
                    window.activate_window();
                }
                workspace.update(cx, |view, cx| view.desktop_command(command, window, cx));
            })
            .is_ok()
    {
        return;
    }

    let desktop = cx.global_mut::<Desktop>();
    desktop.pending.push(command);
    if desktop.opening {
        return;
    }
    desktop.opening = true;
    let settings = Settings::load();
    let task = open_window(WindowOptions::default(), cx, move |window, cx| {
        window.set_window_title("CSV Explorer");
        cx.new(|cx| Workspace::new(settings, window, cx))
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
    use super::{fullscreen_shortcut, primary_modifier};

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
}
