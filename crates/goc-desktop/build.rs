/// The commands the launcher page may call. Each gets a permission, so a page
/// that is not the launcher (a server's own pages) is refused all of them.
const COMMANDS: &[&str] = &[
    "get_state",
    "connect",
    "retry",
    "add_server",
    "update_server",
    "remove_server",
    "open_switcher",
    "return_to_active",
    "submit_form",
    "close_form",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS).build();
}
