use gpui_kit::{App, Global};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::NSObject;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSString};
use rust_i18n::t;

use super::{Command, dispatch};

const APP_NAME: &str = "CSV Explorer";
const COMMANDS: &[Command] = &[
    Command::ShowWindow,
    Command::OpenCsv,
    Command::ShowTables,
    Command::Preferences,
    Command::ToggleFullscreen,
    Command::Quit,
];

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = async_channel::Sender<Command>]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(runCsvExplorerCommand:))]
        fn run_command(&self, item: &NSMenuItem) {
            if let Some(command) = COMMANDS.get(item.tag() as usize) {
                let _ = self.ivars().try_send(command.clone());
            }
        }
    }
);

struct Tray {
    item: Retained<NSStatusItem>,
    target: Retained<MenuTarget>,
    main_thread: MainThreadMarker,
}

impl Global for Tray {}

impl Drop for Tray {
    fn drop(&mut self) {
        self.item.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

pub(super) fn install(cx: &mut App) {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let (sender, receiver) = async_channel::unbounded();
    let target: Allocated<MenuTarget> = MenuTarget::alloc(main_thread);
    // NSObject initialization retains the ivars set by objc2.
    let target: Retained<MenuTarget> = unsafe { msg_send![super(target.set_ivars(sender)), init] };
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(main_thread) {
        let name = NSString::from_str(APP_NAME);
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("tablecells"),
            Some(&name),
        ) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        } else {
            button.setTitle(&NSString::from_str("CSV"));
        }
        button.setToolTip(Some(&name));
    }
    let icon = NSData::with_bytes(include_bytes!("../../../../assets/csv-explorer.png"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &icon) {
        // AppKit sets the Dock icon on its main thread.
        unsafe {
            NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&icon))
        };
    }
    cx.set_global(Tray {
        item,
        target,
        main_thread,
    });
    cx.spawn(async move |cx| {
        while let Ok(command) = receiver.recv().await {
            cx.update(|cx| dispatch(command, cx));
        }
    })
    .detach();
}

pub(super) fn update_menu(cx: &App) {
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    let menu = NSMenu::initWithTitle(
        NSMenu::alloc(tray.main_thread),
        &NSString::from_str(APP_NAME),
    );
    let labels = [
        t!("app.show_window"),
        t!("app.open"),
        t!("library.title"),
        t!("app.settings_menu"),
        t!("app.toggle_fullscreen"),
        t!("app.quit"),
    ];
    for (index, label) in labels.iter().enumerate() {
        if index == 5 {
            menu.addItem(&NSMenuItem::separatorItem(tray.main_thread));
        }
        // The target outlives the menu and implements the action with the NSMenuItem signature.
        let item = unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(tray.main_thread),
                &NSString::from_str(label),
                Some(sel!(runCsvExplorerCommand:)),
                &NSString::from_str(""),
            );
            item.setTarget(Some(&tray.target));
            item
        };
        item.setTag(index as isize);
        menu.addItem(&item);
    }
    tray.item.setMenu(Some(&menu));
}
