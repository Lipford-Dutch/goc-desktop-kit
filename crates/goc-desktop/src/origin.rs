//! Server addresses: which ones may be saved, and how they are written.

use url::{Host, Url};

/// Which servers an app may reach over plain `http://`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpPolicy {
    /// `localhost`, `127.0.0.1` and `[::1]` only.
    ThisComputer,
    /// Also private networks (RFC 1918, RFC 4193) and Tailscale
    /// (`100.64.0.0/10`, `*.ts.net`). The launcher asks the person to confirm
    /// that the connection is not encrypted.
    PrivateNetworks,
}

impl HttpPolicy {
    fn allows(self, host: &Host<&str>) -> bool {
        let private = self == Self::PrivateNetworks;
        match host {
            Host::Domain("localhost") => true,
            Host::Domain(name) => {
                private
                    && name
                        .strip_suffix(".ts.net")
                        .is_some_and(|n| !n.is_empty() && !n.starts_with('.') && !n.ends_with('.'))
            }
            Host::Ipv4(ip) if !private => ip.octets() == [127, 0, 0, 1],
            Host::Ipv4(ip) => {
                let [a, b, ..] = ip.octets();
                ip.is_loopback() || ip.is_private() || (a == 100 && b & 0b1100_0000 == 64)
            }
            // `::1` alone is loopback here, not the ways to write an IPv4
            // address as an IPv6 one.
            Host::Ipv6(ip) => ip.is_loopback() || (private && ip.segments()[0] & 0xfe00 == 0xfc00),
        }
    }

    fn refusal(self) -> &'static str {
        match self {
            Self::ThisComputer => {
                "Remote servers must use https:// (http:// is only allowed for localhost, 127.0.0.1 or [::1])."
            }
            Self::PrivateNetworks => {
                "Public servers must use https:// (http:// is only allowed for localhost, private networks and Tailscale)."
            }
        }
    }
}

/// The full stops the parser takes for an ordinary one. Some keyboards, such as
/// Japanese and Chinese ones, type them.
const OTHER_FULL_STOPS: [char; 3] = ['。', '．', '｡'];
const FULL_STOP_HINT: &str = "Use a period (.) between the parts of the server name.";

/// Checks a server address a person typed or a file held, and returns it as
/// `scheme://host[:port]`.
///
/// - `https://`, or `http://` where `policy` allows it.
/// - The origin only: no user name, password, path, query or fragment.
/// - Written plainly: nothing the URL parser would tidy away (`/admin/..`,
///   backslashes, control characters, `%65xample.org`, `127.1`). Upper case,
///   international names and bracketed IPv6 addresses are plain enough.
/// - Never `tauri.localhost`, which is the app's own page.
pub fn validate_and_normalize_origin(raw: &str, policy: HttpPolicy) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a server address starting with https://.".into());
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| "Enter a full server address starting with https://.".to_string())?;

    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(policy.refusal().into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Do not include a username or password in the server address. Sign in on the server's own page instead."
                .into(),
        );
    }
    let host = parsed
        .host()
        .ok_or("The server address must include a hostname.")?;
    let host_str = parsed.host_str().unwrap_or_default();
    if is_reserved_host(&parsed) {
        return Err("This hostname is reserved for the desktop app.".into());
    }
    if scheme == "http" && !policy.allows(&host) {
        return Err(policy.refusal().into());
    }
    if !matches!(parsed.path(), "" | "/") || parsed.query().is_some() || parsed.fragment().is_some()
    {
        return Err("Enter the server address only, without a path or anything after it.".into());
    }

    // The checks above read what the parser made of the address; this one
    // reads it as typed, since the parser folds away dot segments, control
    // characters and empty credentials, and takes a backslash for a slash.
    let typed = trimmed
        .split_once("://")
        .map(|(_, rest)| rest.strip_suffix('/').unwrap_or(rest))
        .unwrap_or_default();
    if typed.contains(OTHER_FULL_STOPS) {
        return Err(FULL_STOP_HINT.into());
    }
    if typed.is_empty()
        || typed.contains(['/', '\\', '@'])
        || trimmed.contains(char::is_control)
        || disguised_host(typed, &host)
    {
        return Err("Enter the server address only, written out in full.".into());
    }

    Ok(join_origin(scheme, host_str, parsed.port()))
}

/// Whether the parser read `host` out of another spelling of it. `typed` is
/// `host[:port]` as the person wrote it.
fn disguised_host(typed: &str, host: &Host<&str>) -> bool {
    let typed_host = typed.split(':').next().unwrap_or_default();
    match host {
        // The parser also takes 127.1, 0x7f000001 and 2130706433.
        Host::Ipv4(ip) => typed_host != ip.to_string(),
        // Only upper case may differ, except in an international label, which
        // the parser turns into its xn-- form.
        Host::Domain(name) if typed_host.is_ascii() => !typed_host.eq_ignore_ascii_case(name),
        Host::Domain(_) => typed_host.contains('%') || typed_host.chars().any(stands_for_ascii),
        Host::Ipv6(_) => false,
    }
}

/// Whether the parser takes `c` for plain ASCII characters or drops it: a
/// full-width letter, a ligature, a soft hyphen, another kind of full stop.
/// A letter of an international name makes its label an xn-- one instead.
fn stands_for_ascii(c: char) -> bool {
    !c.is_ascii()
        && Url::parse(&format!("https://a{c}a"))
            .is_ok_and(|url| url.host_str().is_some_and(|host| !host.starts_with("xn--")))
}

fn join_origin(scheme: &str, host: &str, port: Option<u16>) -> String {
    match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

/// The `scheme://host[:port]` of an http(s) address without a user name or
/// password; `None` for anything else.
pub fn canonical_http_origin(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(join_origin(url.scheme(), url.host_str()?, url.port()))
}

/// The address Tauri serves the bundled page at on this system. The other
/// system's is an ordinary address here, which any program could answer.
const LAUNCHER: (&str, &str) = if cfg!(windows) {
    ("http", "tauri.localhost")
} else {
    ("tauri", "localhost")
};

pub fn launcher_url() -> Url {
    let (scheme, host) = LAUNCHER;
    Url::parse(&format!("{scheme}://{host}/index.html")).expect("a valid address")
}

/// Whether `url` is the app's own bundled page, which never has a port or
/// credentials.
pub fn is_bundled_ui_url(url: &Url) -> bool {
    (url.scheme(), url.host_str().unwrap_or_default()) == LAUNCHER
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

/// Whether `url` has the host name Tauri keeps for itself. No server may have
/// it, and nothing opens it, whichever system this is.
pub fn is_reserved_host(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| host.trim_end_matches('.') == "tauri.localhost")
}

#[cfg(test)]
mod tests {
    use super::*;
    use HttpPolicy::{PrivateNetworks, ThisComputer};

    fn check(raw: &str) -> Result<String, String> {
        validate_and_normalize_origin(raw, ThisComputer)
    }

    #[test]
    fn plain_addresses_are_accepted_and_normalized() {
        for (input, origin) in [
            ("https://app.example.org", "https://app.example.org"),
            ("  HTTPS://App.Example.ORG/  ", "https://app.example.org"),
            ("https://app.example.org:443/", "https://app.example.org"),
            (
                "https://app.example.org:8443/",
                "https://app.example.org:8443",
            ),
            ("https://app.example.org.", "https://app.example.org."),
            ("http://localhost:3000/", "http://localhost:3000"),
            ("http://LOCALHOST:80", "http://localhost"),
            ("http://127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("https://192.168.1.50", "https://192.168.1.50"),
            (
                "https://BÜCHER.example:8443",
                "https://xn--bcher-kva.example:8443",
            ),
            (
                "https://xn--bcher-kva.example",
                "https://xn--bcher-kva.example",
            ),
            (
                "https://App.BÜCHER.Example",
                "https://app.xn--bcher-kva.example",
            ),
            ("https://straße.example", "https://xn--strae-oqa.example"),
            (
                "https://bu\u{308}cher.example",
                "https://xn--bcher-kva.example",
            ),
            ("https://例え.テスト", "https://xn--r8jz45g.xn--zckzah"),
            ("https://[2001:DB8::1]:8443/", "https://[2001:db8::1]:8443"),
        ] {
            assert_eq!(check(input).as_deref(), Ok(origin), "{input}");
        }
    }

    #[test]
    fn unsafe_or_incomplete_addresses_are_refused_by_both_policies() {
        for input in [
            "",
            "   ",
            "app.example.org",
            "http://app.example.org",
            "http://8.8.8.8",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "ftp://app.example.org",
            "tauri://localhost",
            "https://user:pass@app.example.org",
            "https://user@app.example.org",
            "https://@app.example.org",
            "https://app.example.org/projects",
            "https://app.example.org/?next=/admin",
            "https://app.example.org/#section",
            "http://localhost:3000/projects",
            "http://127.0.0.1:3000?a=1",
            // The app's own page.
            "https://tauri.localhost",
            "http://tauri.localhost",
            "https://TAURI.localhost./",
            "https://tauri.localhost:8443",
            // Spellings the URL parser tidies into a bare origin.
            "https://app.example.org/admin/..",
            "https://app.example.org/.",
            "https:/app.example.org",
            "https:app.example.org",
            "https:///app.example.org",
            "https:\\\\app.example.org",
            "https://app.example.org\\",
            "https://app\n.example.org",
            "https://app.\texample.org",
        ] {
            for policy in [ThisComputer, PrivateNetworks] {
                assert!(
                    validate_and_normalize_origin(input, policy).is_err(),
                    "{input:?} was accepted by {policy:?}"
                );
            }
        }
    }

    #[test]
    fn disguised_hosts_are_refused_over_http_and_https() {
        for host in [
            "127.1",
            "127.0.1:8443",
            "0x7f000001",
            "0x7f.0.0.1",
            "0177.0.0.1",
            "2130706433",
            "127.0.0.1.",
            "%31%32%37.0.0.1",
            "１２７.0.0.1",
            "%6cocalhost",
            "ｌocalhost",
            "%61pp.example.org",
            "app%2Eexample.org",
            "ａpp.example.org",
            "ap\u{ad}p.example.org",
            // Beside a genuine international label, or inside one.
            "ａpp.bücher.example",
            "ap\u{ad}p.bücher.example",
            "bücher.ａpp.example",
            "%61pp.bücher.example",
            "ａpp-bücher.example",
            "bü\u{ad}cher.example",
            "bücher。example",
        ] {
            for scheme in ["http", "https"] {
                for policy in [ThisComputer, PrivateNetworks] {
                    let input = format!("{scheme}://{host}");
                    assert!(
                        validate_and_normalize_origin(&input, policy).is_err(),
                        "{input} was accepted by {policy:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn another_kind_of_full_stop_is_refused_with_a_hint() {
        for host in ["例え。jp", "例え．jp:8443", "例え｡jp/", "app。example.org"] {
            for policy in [ThisComputer, PrivateNetworks] {
                assert_eq!(
                    validate_and_normalize_origin(&format!("https://{host}"), policy),
                    Err(FULL_STOP_HINT.into()),
                    "{host}"
                );
            }
        }
        // Not for what else is wrong with an address.
        for input in ["https://ａpp.example.org", "https://例え.jp/a。b"] {
            assert_ne!(check(input), Err(FULL_STOP_HINT.into()), "{input}");
        }
    }

    #[test]
    fn the_hint_knows_every_full_stop_the_parser_does() {
        let all: Vec<char> = ('\u{80}'..=char::MAX)
            .filter(|c| {
                Url::parse(&format!("https://a{c}b")).is_ok_and(|u| u.host_str() == Some("a.b"))
            })
            .collect();
        assert_eq!(all, OTHER_FULL_STOPS);
    }

    #[test]
    fn plain_http_takes_the_ipv6_loopback_address_and_no_other() {
        for (input, want) in [
            ("http://[::1]", "http://[::1]"),
            ("http://[::1]:8377/", "http://[::1]:8377"),
            ("http://[0:0:0:0:0:0:0:1]:8377", "http://[::1]:8377"),
            (
                "http://[0000:0000:0000:0000:0000:0000:0000:0001]",
                "http://[::1]",
            ),
        ] {
            assert_eq!(check(input).as_deref(), Ok(want), "{input}");
        }
        for input in [
            "http://[::ffff:127.0.0.1]:8377", // IPv4-mapped
            "http://[::ffff:7f00:1]",         // the same, in hex
            "http://[::127.0.0.1]",           // IPv4-compatible
            "http://[::]:8377",               // unspecified
            "http://[::2]",
            "http://[fe80::1]:8377", // link-local
            "http://[fc00::1]",      // unique-local
            "http://[fd12:3456:789a::1]:8377",
            "http://[2001:db8::1]:8377",
        ] {
            assert_eq!(check(input), Err(ThisComputer.refusal().into()), "{input}");
        }
        for input in [
            "http://[::1]:8377/workflows",
            "http://user@[::1]:8377",
            "http://[::1%25lo]",
        ] {
            assert!(check(input).is_err(), "{input}");
        }
    }

    #[test]
    fn private_http_needs_the_wider_policy() {
        for input in [
            "http://127.0.0.2",
            "http://10.1.2.3",
            "http://172.16.0.1",
            "http://192.168.1.50:3000",
            "http://100.64.0.1",
            "http://100.127.255.254",
            "http://[fd00::1]",
            "http://box.tail1234.ts.net",
        ] {
            assert!(check(input).is_err(), "{input}");
            assert_eq!(
                validate_and_normalize_origin(input, PrivateNetworks).as_deref(),
                Ok(input)
            );
        }
        for input in [
            "http://172.32.0.1",
            "http://192.169.0.1",
            "http://100.63.0.1",
            "http://100.128.0.1",
            "http://169.254.169.254",
            "http://[2001:db8::1]",
            "http://[::]",
            "http://[fe80::1]",
            "http://[::ffff:192.168.1.50]",
            "http://ts.net",
            "http://.ts.net",
            "http://box.ts.net.evil.example",
            "http://evilts.net",
        ] {
            assert!(
                validate_and_normalize_origin(input, PrivateNetworks).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn only_the_address_this_system_serves_the_launcher_at_is_the_bundled_page() {
        let windows = cfg!(windows);
        for (url, bundled) in [
            ("tauri://localhost/index.html", !windows),
            ("http://tauri.localhost/index.html", windows),
            // An ordinary address, which another program could answer.
            ("https://tauri.localhost/index.html", false),
            ("http://tauri.localhost:8080/index.html", false),
            ("http://user@tauri.localhost/", false),
            ("http://user:pw@tauri.localhost/", false),
            ("tauri://localhost:1/", false),
            ("tauri://user@localhost/", false),
            ("tauri://other/", false),
            ("https://localhost/", false),
            ("https://tauri.localhost.evil.example/", false),
            ("about:blank", false),
        ] {
            assert_eq!(
                is_bundled_ui_url(&Url::parse(url).unwrap()),
                bundled,
                "{url}"
            );
        }
    }
}
