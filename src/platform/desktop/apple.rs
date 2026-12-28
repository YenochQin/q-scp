//! Append to winit's application menu. Leave Hide and Quit (including Dock
//! requests) with AppKit and CPUI. Never borrow the browser from a callback.
use super::{Command, items as menu_items};
use crate::language::Language;
use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags as Flags, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString};
use std::cell::Cell;

struct Mailbox {
    choice: Cell<Option<Command>>,
    wake: cpui::Waker,
}

declare_class!(
    struct Target;

    // SAFETY: the main-thread-only NSObject owns all its Rust ivars. AppKit
    // invokes the action with its originating NSMenuItem on that thread.
    unsafe impl ClassType for Target {
        type Super=NSObject;
        type Mutability=mutability::MainThreadOnly;
        const NAME:&'static str="QSCPMenuTarget";
    }
    impl DeclaredClass for Target {type Ivars=Mailbox;}
    unsafe impl NSObjectProtocol for Target {}
    unsafe impl Target {
        #[method(qscpChoose:)]
        fn choose(&self, sender:&NSMenuItem) {
            // SAFETY: these items are installed below with integer tags.
            let index=unsafe {sender.tag()} as usize;
            if let Some(&(command,_))=menu_items().get(index) {
                self.ivars().choice.set(Some(command));
                self.ivars().wake.wake();
            }
        }
    }
);

pub(super) struct NativeMenu {
    // NSMenuItem does not retain its target.
    language: Cell<Language>,
    heading: Retained<NSMenuItem>,
    menu: Retained<NSMenu>,
    target: Retained<Target>,
    items: Vec<Retained<NSMenuItem>>,
}

impl NativeMenu {
    pub fn install(wake: cpui::Waker) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: the application is up and the current thread owns the menu.
        let bar = unsafe { app.mainMenu() }?;
        let object = mtm.alloc().set_ivars(Mailbox {
            choice: Cell::new(None),
            wake,
        });
        // SAFETY: NSObject's designated initializer after setting all ivars.
        let target: Retained<Target> = unsafe { msg_send_id![super(object), init] };
        let heading = NSMenuItem::new(mtm);
        let title = NSString::from_str(tr!("文件", "File"));
        // SAFETY: all AppKit objects are allocated and used on the main thread.
        let menu = unsafe { NSMenu::initWithTitle(mtm.alloc(), &title) };
        unsafe {
            heading.setTitle(&title);
            menu.setAutoenablesItems(false);
        }
        let mut items = Vec::new();
        for (index, (command, label)) in menu_items().into_iter().enumerate() {
            if matches!(command, Command::Home | Command::Upload) {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            // Let CPUI route Command+A to the focused text input or file table.
            let shortcut = command.shortcut().filter(|_| command != Command::SelectAll);
            let key = match shortcut.map(|s| s.key) {
                Some(cpui::KeyCode::Char(c)) => c.to_string(),
                _ => String::new(),
            };
            // SAFETY: qscpChoose: has the one-argument action signature. The
            // target outlives the items, which use non-retaining references.
            let item = unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(label),
                    Some(sel!(qscpChoose:)),
                    &NSString::from_str(&key),
                );
                item.setTag(index as isize);
                item.setTarget(Some(&target));
                item
            };
            if shortcut.is_some_and(|s| s.mods.shift) {
                item.setKeyEquivalentModifierMask(
                    Flags::NSEventModifierFlagCommand | Flags::NSEventModifierFlagShift,
                );
            }
            menu.addItem(&item);
            items.push(item);
        }
        heading.setSubmenu(Some(&menu));
        bar.addItem(&heading);
        if std::env::var_os("CPUI_TRACE").is_some() {
            eprintln!("q-scp: AppKit menu pid={}", std::process::id());
        }
        Some(Self {
            language: Cell::new(Language::current()),
            heading,
            menu,
            target,
            items,
        })
    }

    pub fn poll(&self, enabled: impl Fn(Command) -> bool) -> Option<Command> {
        let language = Language::current();
        let changed = self.language.replace(language) != language;
        if changed {
            let title = NSString::from_str(tr!("文件", "File"));
            // SAFETY: these retained menu objects belong to this main thread.
            unsafe {
                self.heading.setTitle(&title);
                self.menu.setTitle(&title);
            }
        }
        for (item, (cmd, label)) in self.items.iter().zip(menu_items()) {
            // SAFETY: the owning CPUI frame runs on the AppKit main thread.
            unsafe {
                if changed {
                    item.setTitle(&NSString::from_str(label));
                }
                let on = enabled(cmd);
                if item.isEnabled() != on {
                    item.setEnabled(on);
                }
            }
        }
        self.target
            .ivars()
            .choice
            .take()
            .filter(|&cmd| enabled(cmd))
    }
}

impl Drop for NativeMenu {
    fn drop(&mut self) {
        for item in &self.items {
            // SAFETY: disconnect weak targets before releasing the receiver.
            unsafe {
                item.setTarget(None);
                item.setEnabled(false);
            }
        }
    }
}
