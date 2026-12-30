//! Which downloads are under way on Windows, with every try of each.
//!
//! WebView2 tries again by itself after a lost connection. Each try is a new
//! object, and only the last one says how it ended, and only if the others are
//! held until then. An object does not say which earlier one it follows. So with
//! two downloads of one address all their tries are held until both have ended.

use std::path::{Path, PathBuf};

pub struct Tries<T> {
    addresses: Vec<Address<T>>,
}

struct Address<T> {
    url: String,
    /// How many downloads of it have not ended.
    under_way: usize,
    /// Where the only one goes, if there is one only.
    file: Option<PathBuf>,
    tries: Vec<(T, PathBuf)>,
}

impl<T> Default for Tries<T> {
    fn default() -> Self {
        Self { addresses: vec![] }
    }
}

impl<T: PartialEq> Tries<T> {
    fn at(&mut self, url: &str) -> Option<usize> {
        self.addresses.iter().position(|a| a.url == url)
    }

    /// Where the download went that is now tried again, if that is known.
    pub fn first_file(&mut self, url: &str) -> Option<PathBuf> {
        let at = self.at(url)?;
        self.addresses[at].file.clone()
    }

    /// `again` if it is another try and not another download.
    pub fn begun(&mut self, url: &str, this: T, file: &Path, again: bool) {
        let at = self.at(url).unwrap_or_else(|| {
            self.addresses.push(Address {
                url: url.into(),
                under_way: 0,
                file: None,
                tries: vec![],
            });
            self.addresses.len() - 1
        });
        let address = &mut self.addresses[at];
        if !again || address.under_way == 0 {
            address.under_way += 1;
        }
        address.file = (address.under_way == 1).then(|| file.into());
        address.tries.push((this, file.into()));
    }

    /// Where the one that has ended went, and the names nothing goes to any more.
    pub fn ended(&mut self, this: &T) -> Option<(PathBuf, Vec<PathBuf>)> {
        let is = |(try_, _): &(T, PathBuf)| try_ == this;
        let mut addresses = self.addresses.iter_mut().enumerate();
        let (at, file) = addresses.find_map(|(at, address)| {
            let found = address.tries.iter().position(is)?;
            Some((at, address.tries.remove(found).1))
        })?;
        Some((file, self.one_less(at)))
    }

    /// The next try of one was refused, so it will never end. These names are
    /// not used any more.
    pub fn refused(&mut self, url: &str) -> Vec<PathBuf> {
        self.at(url).map_or(vec![], |at| self.one_less(at))
    }

    fn one_less(&mut self, at: usize) -> Vec<PathBuf> {
        self.addresses[at].under_way -= 1;
        // With two there were, it is not known which of the names is the other's.
        self.addresses[at].file = None;
        if self.addresses[at].under_way > 0 {
            return vec![];
        }
        let done = self.addresses.remove(at);
        done.tries.into_iter().map(|(_, file)| file).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn a_download_is_followed_through_its_tries() {
        let mut tries = Tries::default();
        assert_eq!(tries.first_file("/a"), None);
        tries.begun("/a", 1, Path::new("x"), false);
        assert_eq!(tries.first_file("/a"), Some("x".into()));
        tries.begun("/a", 2, Path::new("x"), true);
        tries.begun("/b", 3, Path::new("y"), false);
        assert_eq!(tries.addresses[0].tries.len(), 2, "both are held");
        assert_eq!(tries.ended(&2), Some(("x".into(), files(&["x"]))));
        assert_eq!(tries.ended(&2), None);
        assert_eq!(tries.ended(&3), Some(("y".into(), vec![])));
        assert!(tries.addresses.is_empty());
    }

    #[test]
    fn two_of_one_address_are_held_until_both_have_ended() {
        let mut tries = Tries::default();
        tries.begun("/a", 1, Path::new("x"), false);
        tries.begun("/a", 2, Path::new("x (1)"), false);
        // Which of them it is that is tried again is not known.
        assert_eq!(tries.first_file("/a"), None);
        tries.begun("/a", 3, Path::new("x (2)"), true);
        tries.begun("/a", 4, Path::new("x (3)"), true);
        assert_eq!(tries.ended(&3), Some(("x (2)".into(), vec![])));
        assert_eq!(tries.first_file("/a"), None);
        // One is left, so from its next try on it is known.
        tries.begun("/a", 5, Path::new("x (4)"), true);
        assert_eq!(tries.first_file("/a"), Some("x (4)".into()));
        let names = files(&["x", "x (1)", "x (3)"]);
        assert_eq!(tries.ended(&5), Some(("x (4)".into(), names)));
        assert!(tries.addresses.is_empty());
    }

    #[test]
    fn a_try_that_is_refused_ends_its_download() {
        let mut tries = Tries::default();
        assert!(tries.refused("/a").is_empty());
        tries.begun("/a", 1, Path::new("x"), false);
        assert_eq!(tries.refused("/a"), files(&["x"]));
        tries.begun("/a", 1, Path::new("x"), false);
        tries.begun("/a", 2, Path::new("y"), false);
        assert!(tries.refused("/a").is_empty());
        assert_eq!(tries.ended(&2), Some(("y".into(), files(&["x"]))));
        assert!(tries.addresses.is_empty());
    }
}
