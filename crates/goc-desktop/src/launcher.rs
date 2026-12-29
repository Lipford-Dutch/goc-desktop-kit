//! The page the window shows when it is not showing a server: starting, what
//! went wrong, and the list of servers. It is part of this crate, so a fix to
//! it reaches an app the same way a fix to the Rust code does.

use serde::Serialize;
use std::borrow::Cow;
use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
use tauri::{Assets, Wry};

/// What an app's launcher says and looks like.
pub struct Look {
    /// The app's name, as in "Starting Penciled…".
    pub name: &'static str,
    /// An inline SVG, 32 pixels high. Its colours may use the theme's.
    pub logo_svg: &'static str,
    /// CSS that sets the custom properties listed in `launcher/theme.css`,
    /// for light and dark.
    pub theme_css: &'static str,
    /// Below the "Servers" heading.
    pub intro: &'static str,
    pub example_url: &'static str,
    pub example_name: &'static str,
}

#[derive(Serialize)]
struct PageCopy {
    name: &'static str,
}

/// Serves the launcher's files with the app's name, logo and colours in them.
pub(crate) struct Launcher {
    files: Vec<(&'static str, String)>,
}

impl Launcher {
    pub fn new(look: &Look) -> Self {
        let copy = serde_json::to_string(&PageCopy { name: look.name })
            .unwrap_or_default()
            .replace('<', "\\u003c");
        let mut page = include_str!("../launcher/index.html").to_string();
        for (slot, value) in [
            ("{{name}}", escape(look.name)),
            ("{{intro}}", escape(look.intro)),
            ("{{example_url}}", escape(look.example_url)),
            ("{{example_name}}", escape(look.example_name)),
            ("{{logo}}", look.logo_svg.to_string()),
            ("{{copy}}", copy),
        ] {
            page = page.replace(slot, &value);
        }
        Self {
            files: vec![
                ("/index.html", page),
                (
                    "/launcher.css",
                    include_str!("../launcher/launcher.css").into(),
                ),
                (
                    "/theme.css",
                    format!(
                        "{}\n{}",
                        include_str!("../launcher/theme.css"),
                        look.theme_css
                    ),
                ),
                (
                    "/launcher.js",
                    include_str!("../launcher/launcher.js").into(),
                ),
            ],
        }
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl Assets<Wry> for Launcher {
    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        self.files
            .iter()
            .find(|(name, _)| *name == key.as_ref())
            .map(|(_, body)| Cow::Borrowed(body.as_bytes()))
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        Box::new(
            self.files
                .iter()
                .map(|(name, body)| (Cow::Borrowed(*name), Cow::Borrowed(body.as_bytes()))),
        )
    }

    fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        Box::new(std::iter::empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> String {
        let launcher = Launcher::new(&Look {
            name: "A & <b>",
            logo_svg: "<svg id=\"logo\"></svg>",
            theme_css: ":root { --brand: red; }",
            intro: "Say \"hi\"",
            example_url: "https://example.org",
            example_name: "Shop",
        });
        let get = |name: &str| {
            let body = launcher.get(&AssetKey::from(name)).unwrap();
            String::from_utf8(body.into_owned()).unwrap()
        };
        assert!(get("theme.css").trim_end().ends_with("--brand: red; }"));
        assert!(!get("launcher.js").is_empty());
        assert!(launcher.get(&AssetKey::from("other.html")).is_none());
        get("index.html")
    }

    #[test]
    fn the_app_s_words_are_text_and_every_slot_is_filled() {
        let page = page();
        assert!(!page.contains("{{"), "an empty slot is left");
        assert!(page.contains("<title>A &amp; &lt;b&gt;</title>"));
        assert!(page.contains("Say &quot;hi&quot;"));
        assert!(page.contains(r#"{"name":"A & \u003cb>"}"#));
        assert!(page.contains("<svg id=\"logo\"></svg>"));
    }

    // Two elements with one id share the first one's handlers, and the second
    // does nothing.
    #[test]
    fn every_id_in_the_page_is_used_once() {
        let page = page();
        let mut seen = std::collections::HashSet::new();
        for rest in page.split(" id=\"").skip(1) {
            let id = rest.split('"').next().unwrap();
            assert!(seen.insert(id), "two elements have the id {id}");
        }
    }

    #[test]
    fn the_page_runs_only_its_own_script() {
        let page = page();
        assert!(page.contains("default-src 'none'"));
        assert!(!page.contains("onclick"));
        assert_eq!(
            page.matches("<script").count(),
            2,
            "the copy and the script"
        );
    }
}
