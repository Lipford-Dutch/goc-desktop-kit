//! The saved servers: `server-profiles.json` in the app's config folder. Its
//! fields and their names are the ones the apps have always written, so an
//! app that moves to this crate reads the file it already has, and an older
//! version still reads a file this one wrote.

use crate::files::{create_private_dir, random_hex, write_private};
use crate::origin::{validate_and_normalize_origin, HttpPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use url::Url;

pub const FILE_NAME: &str = "server-profiles.json";
pub const LOCAL_ID: &str = "local";
pub const LOCAL_NAME: &str = "Local workspace";
const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerMode {
    Local,
    Remote,
}

/// A server the person can choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerProfile {
    pub id: String,
    pub name: String,
    pub mode: ServerMode,
    pub url: Option<String>,
}

impl ServerProfile {
    pub fn local() -> Self {
        Self {
            id: LOCAL_ID.into(),
            name: LOCAL_NAME.into(),
            mode: ServerMode::Local,
            url: None,
        }
    }
}

/// A remote server as the file holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRecord {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Fields this version does not know. They are written back as they were.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl From<&RemoteRecord> for ServerProfile {
    fn from(rec: &RemoteRecord) -> Self {
        Self {
            id: rec.id.clone(),
            name: rec.name.clone(),
            mode: ServerMode::Remote,
            url: Some(rec.url.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default = "local_id")]
    pub active_profile_id: String,
    #[serde(default)]
    pub remote_profiles: Vec<RemoteRecord>,
    /// Saved servers whose address is no longer accepted. They are kept and
    /// listed, never connected to, so their owner can edit or remove them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected_profiles: Vec<RemoteRecord>,
    /// The server in use became one of them and its owner has not chosen
    /// another yet. Only choosing one ends the wait, not a restart.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choice_pending: bool,
    /// Fields this version does not know, such as OnQ's `tray_notice_shown`.
    /// They are written back as they were.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

fn version() -> u32 {
    VERSION
}

fn local_id() -> String {
    LOCAL_ID.into()
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: VERSION,
            active_profile_id: local_id(),
            remote_profiles: Vec::new(),
            rejected_profiles: Vec::new(),
            choice_pending: false,
            other: Map::new(),
        }
    }
}

fn tidy_name(raw: &str, address: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        return trimmed.into();
    }
    Url::parse(address)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?;
            Some(match u.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        })
        .unwrap_or_else(|| address.into())
}

impl Store {
    /// Puts right what an older version or a hand edit left: refused addresses
    /// are set aside, repeated servers and unusable ids dropped, and the
    /// server in use is one that exists.
    fn sanitize(mut self, policy: HttpPolicy) -> Self {
        let mut ids = HashSet::new();
        let mut id_for_url: HashMap<String, String> = HashMap::new();
        let saved = std::mem::take(&mut self.remote_profiles);
        let set_aside = std::mem::take(&mut self.rejected_profiles);
        for mut rec in saved.into_iter().chain(set_aside) {
            rec.id = rec.id.trim().to_string();
            if rec.id.is_empty() || rec.id == LOCAL_ID || !ids.insert(rec.id.clone()) {
                continue;
            }
            let Ok(url) = validate_and_normalize_origin(&rec.url, policy) else {
                rec.name = tidy_name(&rec.name, &rec.url);
                self.choice_pending |= rec.id == self.active_profile_id;
                self.rejected_profiles.push(rec);
                continue;
            };
            if let Some(kept) = id_for_url.get(&url) {
                // The same server twice: use the one that is kept.
                if self.active_profile_id == rec.id {
                    self.active_profile_id = kept.clone();
                }
                continue;
            }
            id_for_url.insert(url.clone(), rec.id.clone());
            rec.name = tidy_name(&rec.name, &url);
            rec.url = url;
            self.remote_profiles.push(rec);
        }
        if self.find(&self.active_profile_id).is_none() {
            self.active_profile_id = local_id();
        }
        self
    }

    pub fn profiles(&self) -> Vec<ServerProfile> {
        let mut list = vec![ServerProfile::local()];
        list.extend(self.remote_profiles.iter().map(ServerProfile::from));
        list
    }

    pub fn find(&self, id: &str) -> Option<ServerProfile> {
        if id == LOCAL_ID {
            return Some(ServerProfile::local());
        }
        self.remote_profiles
            .iter()
            .find(|p| p.id == id)
            .map(ServerProfile::from)
    }

    pub fn active(&self) -> ServerProfile {
        self.find(&self.active_profile_id)
            .unwrap_or_else(ServerProfile::local)
    }

    /// The server to open without being asked, as when the app starts, or
    /// `None` while its owner has still to choose one.
    pub fn startup(&self) -> Option<ServerProfile> {
        (!self.choice_pending).then(|| self.active())
    }

    pub fn select(&mut self, id: &str) -> Result<ServerProfile, String> {
        let profile = self
            .find(id)
            .ok_or("That server is no longer in the list.")?;
        self.active_profile_id = profile.id.clone();
        self.choice_pending = false;
        Ok(profile)
    }

    pub fn add(&mut self, name: &str, raw_url: &str, policy: HttpPolicy) -> Result<String, String> {
        let url = validate_and_normalize_origin(raw_url, policy)?;
        if self.remote_profiles.iter().any(|p| p.url == url) {
            return Err(format!("{url} is already in the list."));
        }
        let id = format!("remote-{}", random_hex(8));
        self.remote_profiles.push(RemoteRecord {
            id: id.clone(),
            name: tidy_name(name, &url),
            url,
            other: Map::new(),
        });
        Ok(id)
    }

    /// Changes a server. A refused one with an accepted address is an ordinary
    /// server again. True when its address changed.
    pub fn update(
        &mut self,
        id: &str,
        name: &str,
        raw_url: &str,
        policy: HttpPolicy,
    ) -> Result<bool, String> {
        let url = validate_and_normalize_origin(raw_url, policy)?;
        if self
            .remote_profiles
            .iter()
            .any(|p| p.id != id && p.url == url)
        {
            return Err(format!("Another server in the list already uses {url}."));
        }
        if let Some(i) = self.rejected_profiles.iter().position(|p| p.id == id) {
            self.remote_profiles.push(self.rejected_profiles.remove(i));
        }
        let rec = self
            .remote_profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("That server is no longer in the list.")?;
        rec.name = tidy_name(name, &url);
        let moved = rec.url != url;
        rec.url = url;
        Ok(moved)
    }

    /// Removes a server. True when it was the one in use, which is then the
    /// local workspace.
    pub fn remove(&mut self, id: &str) -> Result<bool, String> {
        let count = |s: &Self| s.remote_profiles.len() + s.rejected_profiles.len();
        let before = count(self);
        self.remote_profiles.retain(|p| p.id != id);
        self.rejected_profiles.retain(|p| p.id != id);
        if count(self) == before {
            return Err("That server is no longer in the list.".into());
        }
        let was_active = self.active_profile_id == id;
        if was_active {
            self.active_profile_id = local_id();
        }
        Ok(was_active)
    }
}

/// The store and its file. Every change is saved first and takes effect only
/// if that worked, so the app never goes on with something the file does not
/// have.
pub struct SavedServers {
    path: PathBuf,
    policy: HttpPolicy,
    store: Store,
    /// Something about the file its owner should know.
    pub notice: Option<String>,
    /// The file is there but could not be read: nothing may be saved over it.
    blocked: bool,
}

impl SavedServers {
    pub fn load(path: &Path, policy: HttpPolicy) -> Self {
        let mut this = Self {
            path: path.to_path_buf(),
            policy,
            store: Store::default(),
            notice: None,
            blocked: false,
        };
        match fs::read(path) {
            Ok(raw) => match serde_json::from_slice::<Store>(&raw) {
                Ok(store) => this.store = store.sanitize(policy),
                Err(_) => this.set_damaged_file_aside(&raw),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => this.block(&e.to_string()),
        }
        this
    }

    /// Keeps a copy of a file that does not parse: the next save would write
    /// over the servers in it.
    fn set_damaged_file_aside(&mut self, raw: &[u8]) {
        let copy = self.path.with_extension("json.bad");
        match write_private(&copy, raw) {
            Ok(()) => {
                self.notice = Some(format!(
                    "The list of saved servers was damaged, so it starts empty. The old file is kept at {}.",
                    copy.display()
                ));
            }
            Err(e) => self.block(&e.to_string()),
        }
    }

    fn block(&mut self, why: &str) {
        self.blocked = true;
        self.notice = Some(format!(
            "The saved servers could not be read ({why}). Changes cannot be saved until {} can be read again and the app is restarted.",
            self.path.display()
        ));
    }

    pub fn get(&self) -> &Store {
        &self.store
    }

    pub fn edit<T>(
        &mut self,
        change: impl FnOnce(&mut Store, HttpPolicy) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut next = self.store.clone();
        let result = change(&mut next, self.policy)?;
        if self.blocked {
            return Err(self.notice.clone().unwrap_or_default());
        }
        let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            create_private_dir(dir)
                .map_err(|e| format!("Could not prepare {}: {e}", dir.display()))?;
        }
        write_private(&self.path, &json).map_err(|e| format!("Could not save the servers: {e}"))?;
        self.store = next;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;
    use serde_json::json;

    const POLICY: HttpPolicy = HttpPolicy::ThisComputer;

    fn load(dir: &TempDir) -> SavedServers {
        SavedServers::load(&dir.0.join(FILE_NAME), POLICY)
    }

    fn with_file(contents: &str) -> (TempDir, SavedServers) {
        let dir = TempDir::new();
        fs::write(dir.0.join(FILE_NAME), contents).unwrap();
        let servers = load(&dir);
        (dir, servers)
    }

    fn on_disk(dir: &TempDir) -> Value {
        serde_json::from_slice(&fs::read(dir.0.join(FILE_NAME)).unwrap()).unwrap()
    }

    /// A list saved by a version that accepted `https://127.1`, in use.
    fn with_a_refused_server() -> (TempDir, SavedServers) {
        with_file(
            r#"{"version": 1, "active_profile_id": "remote-old", "remote_profiles": [
                {"id": "remote-ok", "name": "Good", "url": "https://good.example.org"},
                {"id": "remote-old", "name": "Shop", "url": "https://127.1"}
            ]}"#,
        )
    }

    #[test]
    fn no_file_means_the_local_workspace_and_no_notice() {
        let dir = TempDir::new();
        let servers = load(&dir);
        assert_eq!(servers.get().active(), ServerProfile::local());
        assert_eq!(servers.get().profiles().len(), 1);
        assert!(servers.notice.is_none());
        assert!(!dir.0.join(FILE_NAME).exists(), "loading writes nothing");
    }

    #[test]
    fn servers_can_be_added_chosen_changed_and_removed() {
        let dir = TempDir::new();
        let mut s = load(&dir);
        let id = s
            .edit(|s, p| s.add("Shop", "https://shop.example.org/", p))
            .unwrap();
        assert!(s
            .edit(|s, p| s.add("Again", "https://SHOP.example.org", p))
            .is_err());
        let dev = s
            .edit(|s, p| s.add("  ", "http://localhost:3000", p))
            .unwrap();
        assert_eq!(s.get().find(&dev).unwrap().name, "localhost:3000");
        s.edit(|s, _| s.select(&id)).unwrap();

        let mut s = load(&dir);
        assert_eq!(s.get().active().id, id);
        let change = |s: &mut SavedServers, id: &str, url: &str| {
            s.edit(|s, p| s.update(id, "Renamed", url, p))
        };
        assert_eq!(change(&mut s, &id, "https://shop.example.org"), Ok(false));
        assert_eq!(change(&mut s, &id, "https://new.example.org"), Ok(true));
        assert!(change(&mut s, &id, "http://localhost:3000").is_err());
        assert!(change(&mut s, LOCAL_ID, "https://x.example.org").is_err());
        assert!(s.edit(|s, _| s.remove(LOCAL_ID)).is_err());
        assert_eq!(s.edit(|s, _| s.remove(&id)), Ok(true));
        assert_eq!(load(&dir).get().active(), ServerProfile::local());
        assert_eq!(load(&dir).get().profiles().len(), 2);
    }

    #[test]
    fn fields_this_version_does_not_know_are_kept() {
        let (dir, mut s) = with_file(
            r#"{"version": 1, "active_profile_id": "remote-a", "tray_notice_shown": true,
                "remote_profiles": [{"id": "remote-a", "name": "A", "url": "https://a.example", "colour": "red"}]}"#,
        );
        s.edit(|s, _| s.select(LOCAL_ID)).unwrap();
        assert_eq!(
            on_disk(&dir),
            json!({
                "version": 1, "active_profile_id": "local", "tray_notice_shown": true,
                "remote_profiles": [{"id": "remote-a", "name": "A", "url": "https://a.example", "colour": "red"}]
            })
        );
    }

    #[test]
    fn a_list_an_app_saved_before_the_kit_loads_and_saves_unchanged() {
        // As the apps' own shells write it: field order, spacing, addresses.
        let saved = r#"{
  "version": 1,
  "active_profile_id": "remote-0000000000000002",
  "remote_profiles": [
    {
      "id": "remote-0000000000000001",
      "name": "Team",
      "url": "https://app.example.org"
    },
    {
      "id": "remote-0000000000000002",
      "name": "Port",
      "url": "https://app.example.org:8443"
    },
    {
      "id": "remote-0000000000000003",
      "name": "Dot",
      "url": "https://app.example.org."
    },
    {
      "id": "remote-0000000000000004",
      "name": "International",
      "url": "https://xn--bcher-kva.example"
    },
    {
      "id": "remote-0000000000000005",
      "name": "IPv4",
      "url": "https://192.168.1.50"
    },
    {
      "id": "remote-0000000000000006",
      "name": "IPv6",
      "url": "https://[2001:db8::1]:8443"
    },
    {
      "id": "remote-0000000000000007",
      "name": "Dev",
      "url": "http://localhost:3000"
    },
    {
      "id": "remote-0000000000000008",
      "name": "Dev by number",
      "url": "http://127.0.0.1"
    }
  ]
}"#;
        let (dir, mut s) = with_file(saved);
        assert_eq!(s.get().startup().unwrap().id, "remote-0000000000000002");
        s.edit(|_, _| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(dir.0.join(FILE_NAME)).unwrap(), saved);
    }

    #[test]
    fn a_refused_server_stays_listed_until_its_owner_edits_or_removes_it() {
        let (dir, mut s) = with_a_refused_server();
        s.edit(|s, _| s.select("remote-ok")).unwrap();
        let mut s = load(&dir);
        assert_eq!(s.get().rejected_profiles[0].name, "Shop");
        assert_eq!(s.get().rejected_profiles[0].url, "https://127.1");
        assert!(s.edit(|s, _| s.select("remote-old")).is_err());
        assert!(s
            .edit(|s, p| s.update("remote-old", "Shop", "https://tauri.localhost", p))
            .is_err());
        assert_eq!(s.get().rejected_profiles.len(), 1);

        s.edit(|s, p| s.update("remote-old", "Shop", "https://shop.example.org", p))
            .unwrap();
        assert!(s.get().rejected_profiles.is_empty());
        s.edit(|s, _| s.select("remote-old")).unwrap();
        s.edit(|s, _| s.remove("remote-old")).unwrap();
        assert_eq!(load(&dir).get().profiles().len(), 2);
    }

    #[test]
    fn a_disguised_address_is_not_added_edited_to_or_loaded() {
        for bad in [
            "https://127.1",
            "https://ａpp.bücher.example",
            "https://ap\u{ad}p.bücher.example",
        ] {
            let list = json!({"active_profile_id": "remote-a", "remote_profiles": [
                {"id": "remote-a", "name": "A", "url": bad},
                {"id": "remote-b", "name": "B", "url": "https://b.example"}
            ]});
            let (_dir, mut s) = with_file(&list.to_string());
            assert_eq!(s.get().startup(), None, "{bad}");
            assert_eq!(s.get().rejected_profiles[0].url, bad);
            assert!(s.edit(|s, p| s.add("New", bad, p)).is_err(), "{bad}");
            assert!(s.edit(|s, p| s.update("remote-b", "B", bad, p)).is_err());
            assert_eq!(s.get().remote_profiles.len(), 1);
            assert_eq!(s.get().remote_profiles[0].url, "https://b.example");
        }
    }

    #[test]
    fn only_choosing_a_server_ends_the_wait_for_a_choice() {
        type Change = fn(&mut Store, HttpPolicy) -> Result<(), String>;
        let changes: [Change; 4] = [
            |s, p| s.add("New", "https://new.example.org", p).map(drop),
            |s, p| {
                s.update("remote-ok", "Renamed", "https://good.example.org", p)
                    .map(drop)
            },
            |s, p| {
                s.update("remote-old", "Shop", "https://shop.example.org", p)
                    .map(drop)
            },
            |s, _| s.remove("remote-old").map(drop),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let (dir, mut s) = with_a_refused_server();
            assert_eq!(s.get().startup(), None);
            s.edit(change).unwrap();
            let mut s = load(&dir);
            assert_eq!(s.get().startup(), None, "change {n}");
            s.edit(|s, _| s.select(LOCAL_ID)).unwrap();
            assert_eq!(load(&dir).get().startup(), Some(ServerProfile::local()));
        }
    }

    #[test]
    fn repeated_and_unusable_entries_are_tidied() {
        let (_dir, s) = with_file(
            r#"{"active_profile_id": "remote-b", "remote_profiles": [
                {"id": "remote-a", "name": "A", "url": "https://a.example"},
                {"id": "remote-b", "name": "B", "url": "https://A.example/"},
                {"id": "remote-a", "name": "C", "url": "https://c.example"},
                {"id": "local", "name": "D", "url": "https://d.example"},
                {"id": " ", "name": "E", "url": "https://e.example"}
            ]}"#,
        );
        assert_eq!(s.get().profiles().len(), 2);
        assert_eq!(
            s.get().active().id,
            "remote-a",
            "the same server, kept once"
        );

        let (_dir, s) = with_file(r#"{"active_profile_id": "gone"}"#);
        assert_eq!(s.get().active(), ServerProfile::local());
        assert!(s.get().startup().is_some());
    }

    #[test]
    fn a_damaged_file_is_copied_before_anything_is_saved() {
        for damaged in [&b"{ not json"[..], b"\xff\xfe\x00", b"[]", b""] {
            let dir = TempDir::new();
            let path = dir.0.join(FILE_NAME);
            fs::write(&path, damaged).unwrap();
            let mut s = load(&dir);
            assert!(s.notice.as_deref().unwrap().contains("json.bad"));
            s.edit(|s, p| s.add("New", "https://new.example", p))
                .unwrap();
            assert_eq!(fs::read(path.with_extension("json.bad")).unwrap(), damaged);
            assert_eq!(load(&dir).get().profiles().len(), 2);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let dir = TempDir::new();
        // A folder in its place cannot be read as a file.
        fs::create_dir_all(dir.0.join(FILE_NAME).join("keep")).unwrap();
        let mut s = load(&dir);
        assert!(s.notice.is_some());
        assert!(s
            .edit(|s, p| s.add("New", "https://new.example", p))
            .is_err());
        assert_eq!(s.get().profiles().len(), 1);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn a_change_that_cannot_be_saved_does_not_take_effect() {
        let dir = TempDir::new();
        let mut s = load(&dir);
        let id = s
            .edit(|s, p| s.add("Shop", "https://shop.example", p))
            .unwrap();
        let path = dir.0.join(FILE_NAME);
        fs::remove_file(&path).unwrap();
        fs::create_dir_all(path.join("keep")).unwrap();
        assert!(s.edit(|s, _| s.remove(&id)).is_err());
        assert!(s.get().find(&id).is_some());
    }
}
