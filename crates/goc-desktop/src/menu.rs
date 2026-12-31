//! The menu, with the items an app adds to it, and the forms those can open.

use crate::app::{main_window, AppState};
use crate::resources::Resources;
use serde::Serialize;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use tauri::menu::{
    Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use tauri::{AppHandle, Manager, Wry};

pub(crate) const MENU_SWITCH: &str = "goc_switch_server";
pub(crate) const MENU_RELOAD: &str = "goc_reload";
pub(crate) const MENU_QUIT: &str = "goc_quit";
/// Before the id an app gives its item, so it cannot be one of the above.
const ITEM_PREFIX: &str = "goc_item:";

/// The most one answer may be, and all of them together, in bytes.
const ANSWER_LIMIT: usize = 10_000;
const ANSWERS_LIMIT: usize = 40_000;

// What the shell itself can say in the error line of any app's form. The page
// has one more, for when the command fails in a way nobody meant. `SHELL.md`
// lists them all.
pub(crate) const NO_FORM: &str = "No form is open.";
pub(crate) const OTHER_FORM: &str =
    "This form is no longer the open one. Close it and open it again.";
pub(crate) const STARTING: &str = "The app is still starting.";
const NOT_A_FORM: &str = "This item has no form.";
const WRONG_FIELDS: &str = "These are not the fields of this form.";
const TOO_LONG: &str = "What you entered is too long. Shorten it and try again.";
const STILL_BUSY: &str = "The last one is still being worked on. Wait a moment and try again.";

/// An item of the app's own in the menu.
pub struct MenuItem {
    id: &'static str,
    text: String,
    place: Place,
    shown: bool,
    action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Workspace,
    Top,
}

/// What happens when a person chooses an item.
pub enum Action {
    /// The app's own code, on a thread of its own, so it may take its time.
    /// Choosing the item again while it runs does nothing.
    Run(Box<dyn Fn(&Desktop) + Send + Sync>),
    /// Asks for something first. The window shows the form in place of the
    /// server, and goes back to the page it was on.
    Form(Form),
}

pub type OnSubmit = Box<dyn Fn(&Desktop, &Answers) -> Result<String, String> + Send + Sync>;

/// A form the launcher draws. These are its words, but for a few sentences of
/// the shell's own about a form that cannot be sent, the same in every app.
pub struct Form {
    pub title: &'static str,
    /// Below the title; may be empty.
    pub text: &'static str,
    pub fields: Vec<Field>,
    pub submit: &'static str,
    /// In place of `submit` while the app works on it.
    pub busy: &'static str,
    pub cancel: &'static str,
    /// In place of `cancel` once it is done.
    pub close: &'static str,
    /// The app's own code, which checks the answers and does the work. It
    /// returns what to tell the person, when it is done or when it is not;
    /// what they typed goes nowhere else.
    pub on_submit: OnSubmit,
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Email,
    /// Not shown as it is typed, and emptied as it is sent, whatever comes of it.
    Password,
}

/// What a person typed: one text for every field of the form, none very long,
/// not trimmed or otherwise checked, and nothing else. Not `Debug`, so it does not end up in a log.
pub struct Answers(BTreeMap<String, String>);

impl Answers {
    /// Only if they are for exactly the fields of the form, and not too long.
    fn new(fields: &[Field], given: BTreeMap<String, String>) -> Result<Self, String> {
        let all = fields.iter().all(|field| given.contains_key(field.id));
        if !all || given.len() != fields.len() {
            return Err(WRONG_FIELDS.into());
        }
        let sizes = || given.values().map(String::len);
        if sizes().any(|size| size > ANSWER_LIMIT) || sizes().sum::<usize>() > ANSWERS_LIMIT {
            return Err(TOO_LONG.into());
        }
        Ok(Self(given))
    }

    /// Empty for a field the form does not have.
    pub fn get(&self, id: &str) -> &str {
        self.0.get(id).map(String::as_str).unwrap_or_default()
    }
}

impl MenuItem {
    /// In the Workspace menu, in a group below Reload, in the order the app
    /// gives them. `id` is the app's own name for it.
    pub fn new(id: &'static str, text: impl Into<String>, action: Action) -> Self {
        Self {
            id,
            text: text.into(),
            place: Place::Workspace,
            shown: true,
            action,
        }
    }

    /// For news about the app itself, such as an update: below About on a Mac,
    /// first in the Workspace menu elsewhere.
    pub fn at_top(mut self) -> Self {
        self.place = Place::Top;
        self
    }

    /// Not in the menu until [`Desktop::show_item`].
    pub fn hidden(mut self) -> Self {
        self.shown = false;
        self
    }
}

/// The running app, for an app's own code.
#[derive(Clone)]
pub struct Desktop {
    handle: AppHandle,
    state: AppState,
}

impl Desktop {
    /// `None` until the app has started.
    pub fn of(handle: &AppHandle) -> Option<Self> {
        Some(Self {
            handle: handle.clone(),
            state: handle.try_state::<AppState>()?.inner().clone(),
        })
    }

    pub fn app(&self) -> &AppHandle {
        &self.handle
    }

    pub fn resources(&self) -> Result<&Resources, String> {
        self.state.resources()
    }

    pub fn data_dir(&self) -> &Path {
        self.state.data_dir()
    }

    /// The port of the bundled server, while it is ready.
    pub fn local_port(&self) -> Option<u16> {
        self.state.local_port()
    }

    /// The selected remote server's name, or None for local or no selection.
    pub fn active_remote_name(&self) -> Option<String> {
        self.state.active_remote_name()
    }

    /// Puts an item in its place in the menu, or changes its text there.
    pub fn show_item(&self, id: &str, text: impl Into<String>) -> Result<(), String> {
        self.change_item(id, Some(text.into()))
    }

    pub fn hide_item(&self, id: &str) -> Result<(), String> {
        self.change_item(id, None)
    }

    fn change_item(&self, id: &str, text: Option<String>) -> Result<(), String> {
        let index = self.state.items().index(id)?;
        // The menu belongs to the main thread, and only that one ever locks it.
        let this = self.clone();
        self.handle
            .run_on_main_thread(move || {
                if let Err(e) = this.state.items().change(&this.handle, index, text) {
                    this.state.log(&format!("could not change the menu: {e}"));
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Does what choosing the item in the menu does, if it is there.
    pub fn choose_item(&self, id: &str) -> Result<(), String> {
        let index = self.state.items().index(id)?;
        let this = self.clone();
        self.handle
            .run_on_main_thread(move || this.choose(index))
            .map_err(|e| e.to_string())
    }

    fn choose(&self, index: usize) {
        let entry = &self.state.items().entries[index];
        if entry.in_menu.lock().unwrap().is_none() {
            return;
        }
        match entry.item.action {
            Action::Form(_) => self.state.open_form(&self.handle, index),
            Action::Run(_) => {
                let this = self.clone();
                thread::spawn(move || {
                    let entry = &this.state.items().entries[index];
                    if let (Action::Run(run), Some(_busy)) = (&entry.item.action, entry.begin()) {
                        run(&this);
                    }
                });
            }
        }
    }

    /// Hands what was typed in the form of item `index` to the app. `None` if
    /// the app's code panicked, so nobody knows what it did.
    pub(crate) fn submit(
        &self,
        index: usize,
        given: BTreeMap<String, String>,
    ) -> Option<Result<String, String>> {
        let entry = &self.state.items().entries[index];
        let Action::Form(form) = &entry.item.action else {
            return Some(Err(NOT_A_FORM.into()));
        };
        let answers = match Answers::new(&form.fields, given) {
            Ok(answers) => answers,
            Err(why) => return Some(Err(why)),
        };
        let Some(_busy) = entry.begin() else {
            return Some(Err(STILL_BUSY.into()));
        };
        // Not what it says of it: that could have an answer in it.
        catch_unwind(AssertUnwindSafe(|| (form.on_submit)(self, &answers)))
            .map_err(|_| {
                let id = entry.item.id;
                self.state
                    .log(&format!("the app's code for the form {id} panicked"));
            })
            .ok()
    }
}

/// The app's items, and the menus they are in.
pub(crate) struct Items {
    entries: Vec<Entry>,
    bar: Mutex<Option<Bar>>,
}

struct Entry {
    item: MenuItem,
    in_menu: Mutex<Option<tauri::menu::MenuItem<Wry>>>,
    busy: AtomicBool,
}

struct Bar {
    /// Where [`Place::Top`] is.
    top: Submenu<Wry>,
    workspace: Submenu<Wry>,
    /// Below the app's group, while it has any.
    line: Option<PredefinedMenuItem<Wry>>,
}

/// Says that an entry is being worked on until it is dropped, also by a panic.
struct Busy<'a>(&'a AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Entry {
    /// `None` if it already is.
    fn begin(&self) -> Option<Busy<'_>> {
        (!self.busy.swap(true, Ordering::SeqCst)).then_some(Busy(&self.busy))
    }
}

/// What the launcher draws a form from. `serial` is new each time one opens.
#[derive(Serialize)]
pub(crate) struct FormView {
    serial: u64,
    title: &'static str,
    text: &'static str,
    fields: Vec<Field>,
    submit: &'static str,
    busy: &'static str,
    cancel: &'static str,
    close: &'static str,
}

impl Items {
    pub fn new(items: Vec<MenuItem>) -> Result<Self, String> {
        for (i, item) in items.iter().enumerate() {
            if items[..i].iter().any(|other| other.id == item.id) {
                return Err(format!("two menu items have the id {}", item.id));
            }
            if let Action::Form(form) = &item.action {
                for (i, field) in form.fields.iter().enumerate() {
                    if form.fields[..i].iter().any(|other| other.id == field.id) {
                        return Err(format!("two fields of {} have one id", item.id));
                    }
                }
            }
        }
        let entry = |item| Entry {
            item,
            in_menu: Mutex::default(),
            busy: AtomicBool::new(false),
        };
        Ok(Self {
            entries: items.into_iter().map(entry).collect(),
            bar: Mutex::default(),
        })
    }

    fn index(&self, id: &str) -> Result<usize, String> {
        self.entries
            .iter()
            .position(|entry| entry.item.id == id)
            .ok_or_else(|| format!("no menu item has the id {id}"))
    }

    /// The app's item a menu event is about.
    fn of_event(&self, id: &str) -> Option<usize> {
        self.index(id.strip_prefix(ITEM_PREFIX)?).ok()
    }

    pub fn view(&self, index: usize, serial: u64) -> Option<FormView> {
        match &self.entries.get(index)?.item.action {
            Action::Run(_) => None,
            Action::Form(form) => Some(FormView {
                serial,
                title: form.title,
                text: form.text,
                fields: form.fields.clone(),
                submit: form.submit,
                busy: form.busy,
                cancel: form.cancel,
                close: form.close,
            }),
        }
    }

    /// Makes the menu, with the items that are shown from the start.
    pub fn build(&self, handle: &AppHandle, name: &str) -> tauri::Result<Menu<Wry>> {
        let (menu, bar) = build(handle, name)?;
        *self.bar.lock().unwrap() = Some(bar);
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.item.shown {
                self.change(handle, index, Some(entry.item.text.clone()))?;
            }
        }
        Ok(menu)
    }

    /// Shows an item with this text, or takes it away. On the main thread.
    fn change(&self, handle: &AppHandle, index: usize, text: Option<String>) -> tauri::Result<()> {
        let mut bar = self.bar.lock().unwrap();
        let Some(bar) = bar.as_mut() else {
            return Ok(());
        };
        let entry = &self.entries[index];
        let shown: Vec<_> = self
            .entries
            .iter()
            .map(|e| (e.item.place, e.in_menu.lock().unwrap().is_some()))
            .collect();
        let at = position(&shown, index, cfg!(target_os = "macos"));
        let menu = match entry.item.place {
            Place::Top => &bar.top,
            Place::Workspace => &bar.workspace,
        };
        let mut in_menu = entry.in_menu.lock().unwrap();
        match (text, in_menu.take()) {
            (Some(text), Some(item)) => {
                item.set_text(text)?;
                *in_menu = Some(item);
            }
            (Some(text), None) => {
                let id = format!("{ITEM_PREFIX}{}", entry.item.id);
                let item = MenuItemBuilder::with_id(id, text).build(handle)?;
                menu.insert(&item, at)?;
                *in_menu = Some(item);
                if entry.item.place == Place::Workspace && bar.line.is_none() {
                    let line = PredefinedMenuItem::separator(handle)?;
                    bar.workspace.insert(&line, at + 1)?;
                    bar.line = Some(line);
                }
            }
            (None, Some(item)) => {
                menu.remove(&item)?;
                let others = shown
                    .iter()
                    .enumerate()
                    .any(|(i, s)| i != index && *s == (Place::Workspace, true));
                if entry.item.place == Place::Workspace && !others {
                    if let Some(line) = bar.line.take() {
                        bar.workspace.remove(&line)?;
                    }
                }
            }
            (None, None) => {}
        }
        Ok(())
    }
}

/// Where item `index` belongs in its menu, given the place of every item and
/// whether it is shown.
fn position(items: &[(Place, bool)], index: usize, mac: bool) -> usize {
    let count = |items: &[(Place, bool)], place| {
        items.iter().filter(|item| **item == (place, true)).count()
    };
    let before = count(&items[..index], items[index].0);
    match items[index].0 {
        // Below About.
        Place::Top if mac => 1 + before,
        Place::Top => before,
        // Below Switch, Reload and a line. Elsewhere than on a Mac the items at
        // the top are in this menu too.
        Place::Workspace if mac => 3 + before,
        Place::Workspace => 3 + count(items, Place::Top) + before,
    }
}

fn build(handle: &AppHandle, name: &str) -> tauri::Result<(Menu<Wry>, Bar)> {
    let switch = MenuItemBuilder::with_id(MENU_SWITCH, "Switch Server / Workspace…")
        .accelerator("CmdOrCtrl+Shift+S")
        .build(handle)?;
    let reload = MenuItemBuilder::with_id(MENU_RELOAD, "Reload")
        .accelerator("CmdOrCtrl+R")
        .build(handle)?;
    // The app's own Quit: the system's ends a Mac app at once, before its
    // server has stopped.
    let label = if cfg!(target_os = "macos") {
        format!("Quit {name}")
    } else {
        "Quit".into()
    };
    let quit = MenuItemBuilder::with_id(MENU_QUIT, label)
        .accelerator("CmdOrCtrl+Q")
        .build(handle)?;
    let edit = SubmenuBuilder::new(handle, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let workspace = SubmenuBuilder::new(handle, "Workspace")
        .item(&switch)
        .item(&reload)
        .separator();

    let (menu, top, workspace) = if cfg!(target_os = "macos") {
        let app = SubmenuBuilder::new(handle, name)
            .about(None)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        let window = SubmenuBuilder::new(handle, "Window")
            .minimize()
            .maximize()
            .build()?;
        let workspace = workspace.close_window().build()?;
        let menu = MenuBuilder::new(handle)
            .items(&[&app, &workspace, &edit, &window])
            .build()?;
        (menu, app, workspace)
    } else {
        let workspace = workspace.item(&quit).build()?;
        let menu = MenuBuilder::new(handle)
            .items(&[&workspace, &edit])
            .build()?;
        (menu, workspace.clone(), workspace)
    };
    let bar = Bar {
        top,
        workspace,
        line: None,
    };
    Ok((menu, bar))
}

/// Does what an item says. The shell's own first.
pub(crate) fn on_menu(handle: &AppHandle, state: &AppState, id: &str) {
    match id {
        MENU_SWITCH => state.show_switcher(handle),
        MENU_RELOAD => {
            if let Some(win) = main_window(handle) {
                let _ = win.eval("window.location.reload();");
            }
        }
        MENU_QUIT => state.quit(handle),
        id => {
            if let Some(index) = state.items().of_event(id) {
                Desktop {
                    handle: handle.clone(),
                    state: state.clone(),
                }
                .choose(index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Place::{Top, Workspace};

    fn field(id: &'static str) -> Field {
        Field {
            id,
            label: "",
            kind: FieldKind::Password,
        }
    }

    fn given(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        let own = |(k, v): &(&str, &str)| (k.to_string(), v.to_string());
        pairs.iter().map(own).collect()
    }

    #[test]
    fn an_app_gets_the_fields_it_declared_and_no_others() {
        let fields = [field("email"), field("password")];
        let answers = Answers::new(&fields, given(&[("email", " a "), ("password", "")])).unwrap();
        assert_eq!((answers.get("email"), answers.get("password")), (" a ", ""));
        assert_eq!(answers.get("other"), "");
        for wrong in [
            &[][..],
            &[("email", "a")],
            &[("email", "a"), ("other", "b")],
            &[("email", "a"), ("password", "b"), ("path", "/etc")],
        ] {
            assert!(Answers::new(&fields, given(wrong)).is_err(), "{wrong:?}");
        }
        assert!(Answers::new(&[], given(&[])).is_ok());
    }

    #[test]
    fn an_answer_has_a_size_and_so_have_all_of_them() {
        let fields = ["a", "b", "c", "d", "e"].map(field);
        let sent = |size: usize, other: usize| {
            let (long, others) = ("x".repeat(size), "x".repeat(other));
            let texts = [&long, &others, &others, &others, &others];
            let pairs: Vec<_> = fields
                .iter()
                .map(|f| f.id)
                .zip(texts.map(|t| &**t))
                .collect();
            Answers::new(&fields, given(&pairs)).err()
        };
        assert_eq!(sent(ANSWER_LIMIT, 0), None);
        assert_eq!(sent(ANSWER_LIMIT + 1, 0).as_deref(), Some(TOO_LONG));
        assert_eq!(sent(8_000, 8_000), None);
        assert_eq!(sent(8_001, 8_000).as_deref(), Some(TOO_LONG));
    }

    #[test]
    fn an_item_has_one_place_whatever_else_is_shown() {
        let items = |shown: [bool; 5]| {
            let places = [Workspace, Top, Workspace, Workspace, Top];
            places.into_iter().zip(shown).collect::<Vec<_>>()
        };
        for (shown, index, mac, elsewhere) in [
            ([false; 5], 0, 3, 3),
            ([false; 5], 1, 1, 0),
            ([false; 5], 3, 3, 3),
            ([true, false, false, true, false], 2, 4, 4),
            ([true, false, true, true, false], 3, 5, 5),
            ([true, true, true, false, true], 3, 5, 7),
            ([true, true, true, true, false], 4, 2, 1),
            ([true, true, true, true, true], 0, 3, 5),
        ] {
            let items = items(shown);
            assert_eq!(position(&items, index, true), mac, "{items:?} {index}");
            assert_eq!(
                position(&items, index, false),
                elsewhere,
                "{items:?} {index}"
            );
        }
    }

    #[test]
    fn an_id_is_used_once_and_is_never_one_of_the_shells() {
        let run = |id| MenuItem::new(id, "", Action::Run(Box::new(|_| {})));
        assert!(Items::new(vec![run("a"), run("a")]).is_err());
        let items = Items::new(vec![run("a"), run(MENU_QUIT)]).unwrap();
        assert_eq!(items.of_event(MENU_QUIT), None);
        assert_eq!(items.of_event("a"), None);
        assert_eq!(
            items.of_event(&format!("{ITEM_PREFIX}{MENU_QUIT}")),
            Some(1)
        );
        assert!(items.index("b").is_err());
    }

    #[test]
    fn an_item_is_worked_on_once_at_a_time_and_a_panic_ends_that() {
        let items =
            Items::new(vec![MenuItem::new("a", "", Action::Run(Box::new(|_| {})))]).unwrap();
        let entry = &items.entries[0];
        let busy = entry.begin();
        assert!(busy.is_some() && entry.begin().is_none());
        drop(busy);
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _busy = entry.begin().unwrap();
            panic!("on purpose");
        }));
        assert!(ended.is_err() && entry.begin().is_some());
    }
}
