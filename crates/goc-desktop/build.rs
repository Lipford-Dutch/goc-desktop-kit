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
    test_manifest();
}

/// On Windows a program with menus loads only with version 6 of the common
/// controls, which its manifest asks for. An app has that from `tauri-build`;
/// this gives it to the crate's own tests. An app does not get these.
fn test_manifest() {
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
