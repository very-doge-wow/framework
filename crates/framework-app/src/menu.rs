//! Application menus, defined once: drawn inside the window on Windows and
//! Linux, and as the native menu bar on macOS.
use crate::ui::{TimelineCommand, UiAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Ui(UiAction),
    Timeline(TimelineCommand),
    Export,
    ProjectSettings,
}

/// A keyboard shortcut as shown in menus (`command` is Cmd on macOS, Ctrl elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: &'static str,
}

impl Shortcut {
    const fn new(command: bool, shift: bool, alt: bool, key: &'static str) -> Self {
        Self {
            command,
            shift,
            alt,
            key,
        }
    }

    pub fn label(&self) -> String {
        let mac = cfg!(target_os = "macos");
        let mut parts = Vec::new();
        if self.command {
            parts.push(if mac { "Cmd" } else { "Ctrl" });
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push(if mac { "Opt" } else { "Alt" });
        }
        parts.push(self.key);
        parts.join(" ")
    }
}

pub struct MenuItem {
    pub label: &'static str,
    pub action: MenuAction,
    pub shortcut: Option<Shortcut>,
}

pub enum Entry {
    Item(MenuItem),
    Separator,
}

pub struct Menu {
    pub title: &'static str,
    pub entries: Vec<Entry>,
}

fn item(label: &'static str, action: MenuAction, shortcut: Option<Shortcut>) -> Entry {
    Entry::Item(MenuItem {
        label,
        action,
        shortcut,
    })
}

/// The menu bar. Quit lives in the app menu on macOS and in File elsewhere.
pub fn menus() -> Vec<Menu> {
    use MenuAction::{Export, ProjectSettings, Timeline as T, Ui};
    use TimelineCommand as C;
    let cmd = |key| Some(Shortcut::new(true, false, false, key));
    let plain = |key| Some(Shortcut::new(false, false, false, key));
    let mut file = vec![
        item("New project", Ui(UiAction::New), None),
        item("Open…", Ui(UiAction::Open), cmd("O")),
        Entry::Separator,
        item("Save", Ui(UiAction::Save), cmd("S")),
        item("Save as…", Ui(UiAction::SaveAs), None),
        item("Collect and save…", Ui(UiAction::CollectAndSave), None),
        Entry::Separator,
        item("Import media…", Ui(UiAction::Import), cmd("I")),
        item("Project settings…", ProjectSettings, None),
        item("Export…", Export, None),
    ];
    if !cfg!(target_os = "macos") {
        file.extend([Entry::Separator, item("Quit", Ui(UiAction::Quit), None)]);
    }
    let edit = vec![
        item("Undo", T(C::Undo), cmd("Z")),
        item(
            "Redo",
            T(C::Redo),
            Some(Shortcut::new(true, true, false, "Z")),
        ),
        Entry::Separator,
        item("Cut", T(C::Cut), cmd("X")),
        item("Copy", T(C::Copy), cmd("C")),
        item("Paste", T(C::Paste), cmd("V")),
        item("Duplicate", T(C::Duplicate), cmd("D")),
        Entry::Separator,
        item("Split at playhead", T(C::Split), plain("S")),
        item("Trim start to playhead", T(C::TrimStart), plain("Q")),
        item("Trim end to playhead", T(C::TrimEnd), plain("W")),
        Entry::Separator,
        item("Fade in to playhead", T(C::FadeIn), None),
        item("Fade out from playhead", T(C::FadeOut), None),
        item("Remove fades", T(C::RemoveFades), None),
        item(
            "Add default transition",
            T(C::AddDefaultTransition),
            cmd("T"),
        ),
        item("Remove transitions", T(C::RemoveTransitions), None),
        Entry::Separator,
        item("Delete", T(C::Delete), plain("Del")),
        item(
            "Delete, keep linked clips",
            T(C::DeleteOnly),
            Some(Shortcut::new(false, false, true, "Del")),
        ),
        item(
            "Ripple delete",
            T(C::RippleDelete),
            Some(Shortcut::new(false, true, false, "Del")),
        ),
        Entry::Separator,
        item("Group", T(C::Group), cmd("G")),
        item(
            "Ungroup",
            T(C::Ungroup),
            Some(Shortcut::new(true, true, false, "G")),
        ),
        item(
            "Remove from group",
            T(C::RemoveFromGroup),
            Some(Shortcut::new(true, false, true, "G")),
        ),
        Entry::Separator,
        item("Select all", T(C::SelectAll), cmd("A")),
        item("Select all clips in group", T(C::SelectGroups), None),
    ];
    let timeline = vec![
        item(
            "Add video lane",
            T(C::AddLane(framework_core::TrackKind::Video)),
            None,
        ),
        item(
            "Add audio lane",
            T(C::AddLane(framework_core::TrackKind::Audio)),
            None,
        ),
        item("Rename lane", T(C::RenameLane(None)), cmd("R")),
        Entry::Separator,
        item("Set clip duration…", T(C::SetDuration(None)), None),
        Entry::Separator,
        item(
            "Remove all keyframes from all media",
            T(C::RemoveKeyframesEverywhere),
            None,
        ),
    ];
    vec![
        Menu {
            title: "File",
            entries: file,
        },
        Menu {
            title: "Edit",
            entries: edit,
        },
        Menu {
            title: "Timeline",
            entries: timeline,
        },
    ]
}

/// The menus as the macOS menu bar. Only Cmd shortcuts become native key
/// equivalents: plain keys (S, Q, W, Del) must keep reaching text fields.
#[cfg(target_os = "macos")]
pub struct NativeMenu {
    _menu: muda::Menu,
    ids: Vec<(muda::MenuId, MenuAction)>,
    events: std::sync::mpsc::Receiver<muda::MenuId>,
}

#[cfg(target_os = "macos")]
impl NativeMenu {
    /// Installs the menu bar; call on the main thread once the app runs.
    /// Menu clicks wake `ctx`, so they are handled even while the app idles.
    pub fn install(ctx: egui::Context) -> Option<Self> {
        use muda::{PredefinedMenuItem, Submenu};
        let menu = muda::Menu::new();
        let mut ids = Vec::new();
        let app = Submenu::new("Framework", true);
        for predefined in [
            PredefinedMenuItem::about(None, None),
            PredefinedMenuItem::separator(),
            PredefinedMenuItem::hide(None),
            PredefinedMenuItem::hide_others(None),
            PredefinedMenuItem::show_all(None),
            PredefinedMenuItem::separator(),
        ] {
            app.append(&predefined).ok()?;
        }
        // Our own Quit, so unsaved changes are still offered for saving.
        let quit = muda::MenuItem::new(
            "Quit Framework",
            true,
            accelerator(Shortcut::new(true, false, false, "Q")),
        );
        app.append(&quit).ok()?;
        ids.push((quit.id().clone(), MenuAction::Ui(UiAction::Quit)));
        menu.append(&app).ok()?;
        for m in menus() {
            let sub = Submenu::new(m.title, true);
            for entry in m.entries {
                match entry {
                    Entry::Separator => sub.append(&PredefinedMenuItem::separator()).ok()?,
                    Entry::Item(i) => {
                        let key = i.shortcut.filter(|s| s.command).and_then(accelerator);
                        let native = muda::MenuItem::new(i.label, true, key);
                        sub.append(&native).ok()?;
                        ids.push((native.id().clone(), i.action));
                    }
                }
            }
            menu.append(&sub).ok()?;
        }
        menu.init_for_nsapp();
        let (tx, events) = std::sync::mpsc::channel();
        muda::MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: muda::MenuEvent| {
            let _ = tx.send(e.id);
            ctx.request_repaint();
        })));
        Some(Self {
            _menu: menu,
            ids,
            events,
        })
    }

    /// Menu actions chosen since the last call.
    pub fn poll(&self) -> Vec<MenuAction> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let Some((_, action)) = self.ids.iter().find(|(id, _)| *id == event) {
                out.push(*action);
            }
        }
        out
    }
}

#[cfg(target_os = "macos")]
fn accelerator(s: Shortcut) -> Option<muda::accelerator::Accelerator> {
    use muda::accelerator::{Accelerator, Code, Modifiers};
    let code = match s.key {
        "A" => Code::KeyA,
        "C" => Code::KeyC,
        "D" => Code::KeyD,
        "G" => Code::KeyG,
        "I" => Code::KeyI,
        "O" => Code::KeyO,
        "Q" => Code::KeyQ,
        "R" => Code::KeyR,
        "S" => Code::KeyS,
        "T" => Code::KeyT,
        "V" => Code::KeyV,
        "X" => Code::KeyX,
        "Z" => Code::KeyZ,
        _ => return None,
    };
    let mut mods = Modifiers::META;
    if s.shift {
        mods |= Modifiers::SHIFT;
    }
    if s.alt {
        mods |= Modifiers::ALT;
    }
    Some(Accelerator::new(mods, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_cover_the_editing_commands() {
        let all: Vec<MenuAction> = menus()
            .into_iter()
            .flat_map(|m| m.entries)
            .filter_map(|e| match e {
                Entry::Item(i) => Some(i.action),
                Entry::Separator => None,
            })
            .collect();
        for action in [
            MenuAction::Ui(UiAction::Save),
            MenuAction::Export,
            MenuAction::ProjectSettings,
            MenuAction::Timeline(TimelineCommand::Undo),
            MenuAction::Timeline(TimelineCommand::RemoveFromGroup),
            MenuAction::Timeline(TimelineCommand::SelectGroups),
            MenuAction::Timeline(TimelineCommand::Cut),
            MenuAction::Timeline(TimelineCommand::Copy),
            MenuAction::Timeline(TimelineCommand::Paste),
            MenuAction::Timeline(TimelineCommand::Duplicate),
        ] {
            assert!(all.contains(&action), "{action:?}");
        }
        // The clipboard entries show their shortcuts, and on macOS those
        // become native key equivalents (every Cmd shortcut needs a `Code`).
        let shortcuts: Vec<Shortcut> = menus()
            .into_iter()
            .flat_map(|m| m.entries)
            .filter_map(|e| match e {
                Entry::Item(i) => i.shortcut,
                Entry::Separator => None,
            })
            .collect();
        for key in ["C", "X", "V", "D"] {
            assert!(
                shortcuts.iter().any(|s| s.command && s.key == key),
                "Cmd {key}"
            );
        }
        #[cfg(target_os = "macos")]
        for s in shortcuts.iter().filter(|s| s.command) {
            assert!(accelerator(*s).is_some(), "no key code for {}", s.key);
        }
        let quit = all.contains(&MenuAction::Ui(UiAction::Quit));
        assert_eq!(quit, !cfg!(target_os = "macos"));
        let label = Shortcut::new(true, true, true, "G").label();
        assert_eq!(label.split(' ').count(), 4);
        assert!(label.ends_with('G'));
    }
}
