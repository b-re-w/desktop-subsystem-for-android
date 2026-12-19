//! What a desktop's proxy settings say, and the way they give each destination.
//!
//! A host with no service of its own that answers for each destination (as Windows has one)
//! reads its desktop's settings: proxies set by hand for each kind of destination, the
//! destinations that go around them, or a script that says the way for each one. They are read
//! into [`Settings`], which answers for a destination the same way whichever desktop they came
//! from. Each desktop's own rules stay as the desktop has them: which proxy a kind of
//! destination takes, and which destinations go around it, are what its own programs do.
//!
//! Reading the settings where the host keeps them is the host's own (`host.linux.rs`); what
//! they say once read is here.

use super::Way;
use std::collections::BTreeMap;
use std::net::IpAddr;

/// What the settings say of every destination.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    pub mode: Mode,
    /// The destinations that go around the proxies.
    pub bypass: Bypass,
}

/// How a destination's way is found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Mode {
    /// Every destination is reached directly.
    #[default]
    Direct,
    /// Proxies set by hand: the ways to a destination that the program reaches by plain HTTP,
    /// and to one it makes a connection of its own to (HTTPS), the first choice first. None is
    /// the direct way.
    Manual { http: Vec<Way>, https: Vec<Way> },
    /// A script that says the way to each destination, at this address. An empty one is the
    /// script that the network names (WPAD).
    Script(String),
}

/// The destinations that go around the proxies, as one desktop's rules say.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bypass {
    pub rules: Rules,
    pub entries: Vec<String>,
    /// The entries are the only destinations that go through the proxies (KDE's "use the
    /// proxy only for").
    pub reversed: bool,
}

/// Whose rules an entry of [`Bypass`] is read by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rules {
    /// GLib's, which GNOME and the desktops built on it use: a name, `.name` or `*.name` for the
    /// name and every name under it, an address, a range of addresses (`10.0.0.0/8`), each
    /// with `:port` for that port alone. A name is never an address.
    #[default]
    Gnome,
    /// KDE's: each entry is the end of the names it holds for, `<local>` holds for every name
    /// without a dot, and an address or a range holds for a name whose address is in it.
    Kde,
    /// The environment's (`no_proxy`): as GLib's, and `*` alone holds for every destination.
    Environment,
}

/// What the settings say of one destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The ways there, the first choice first.
    Ways(Vec<Way>),
    /// The script at this address says it ([`Mode::Script`]).
    Script(String),
}

impl Settings {
    /// What the settings say of `url`, as [`crate::host::ways`] is given it. `resolve` gives a
    /// name's address, for rules that hold for a name by its address.
    pub fn answer(&self, url: &str, resolve: &dyn Fn(&str) -> Option<IpAddr>) -> Answer {
        let direct = || Answer::Ways(vec![Way::Direct]);
        let Some((scheme, host, port)) = destination(url) else {
            return direct();
        };
        if self.mode != Mode::Direct && self.bypass.goes_around(&host, port, resolve) {
            return direct();
        }
        match &self.mode {
            Mode::Direct => direct(),
            Mode::Manual { http, https } => {
                let ways = if scheme == "http" { http } else { https };
                match ways.is_empty() {
                    true => direct(),
                    false => Answer::Ways(ways.clone()),
                }
            }
            Mode::Script(script) => Answer::Script(script.clone()),
        }
    }

    /// Whether connections go through a proxy, for some destinations or for all. `None` when
    /// that depends on whether the network names a script.
    pub fn proxies(&self) -> Option<bool> {
        match &self.mode {
            Mode::Direct => Some(false),
            Mode::Manual { http, https } => {
                Some((http.iter().chain(https)).any(|way| *way != Way::Direct))
            }
            Mode::Script(script) if script.is_empty() => None,
            Mode::Script(_) => Some(true),
        }
    }

    /// GNOME's settings, as `gsettings list-recursively org.gnome.system.proxy` prints them:
    /// one line for each key, with the schema, the key and the value in GVariant's text form.
    /// `None` when they do not say the mode, as where the schema is not installed.
    pub fn from_gsettings(listing: &str) -> Option<Self> {
        const SCHEMA: &str = "org.gnome.system.proxy";
        let mut values = BTreeMap::new();
        for line in listing.lines() {
            let mut parts = line.trim().splitn(3, ' ');
            let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Some(child) = schema.strip_prefix(SCHEMA) else {
                continue;
            };
            values.insert((child.to_owned(), key.to_owned()), value.trim().to_owned());
        }
        let value = |child: &str, key: &str| values.get(&(child.to_owned(), key.to_owned()));
        let text = |child: &str, key: &str| value(child, key).and_then(|it| gvariant_string(it));
        let proxy = |child: &str| {
            let host = text(child, "host").filter(|host| !host.trim().is_empty())?;
            let port = value(child, "port").and_then(|it| gvariant_number(it))?;
            let port = u16::try_from(port).ok().filter(|port| *port != 0)?;
            Some((host.trim().trim_matches(['[', ']']).to_owned(), port))
        };
        let mode = text("", "mode")?;
        let bypass = Bypass {
            rules: Rules::Gnome,
            entries: value("", "ignore-hosts")
                .and_then(|it| gvariant_strings(it))
                .unwrap_or_default(),
            reversed: false,
        };
        let mode = match mode.as_str() {
            "manual" => {
                let http = proxy(".http").map(|(host, port)| Way::Http(host, port));
                let https = proxy(".https").map(|(host, port)| Way::Http(host, port));
                let socks = proxy(".socks").map(|(host, port)| Way::Socks(host, port));
                // GLib's: what has no proxy of its kind takes the SOCKS proxy, or the HTTP
                // proxy when the settings say to use it for everything.
                let same = value("", "use-same-proxy").is_none_or(|it| it.trim() == "true");
                let other = socks.or_else(|| http.clone().filter(|_| same));
                let https = https.or_else(|| http.clone()).or_else(|| other.clone());
                let http = http.or(other);
                Mode::Manual {
                    http: http.into_iter().collect(),
                    https: https.into_iter().collect(),
                }
            }
            "auto" => Mode::Script(text("", "autoconfig-url").unwrap_or_default()),
            _ => Mode::Direct,
        };
        Some(Self { mode, bypass })
    }

    /// KDE's settings, from the `kioslaverc` files of the system's folders and the user's, the
    /// least important first, as KDE reads them over each other. `env` gives the environment's
    /// values, which the settings may name. `None` when there is no such file.
    pub fn from_kioslaverc(files: &[&str], env: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        if files.is_empty() {
            return None;
        }
        let mut entries = BTreeMap::new();
        for file in files {
            entries.extend(kconfig_group(file, "Proxy Settings", env));
        }
        let get = |key: &str| {
            entries
                .get(key)
                .map(|it| it.trim())
                .filter(|it| !it.is_empty())
        };
        // A proxy as KDE writes it: `http://host 8080`, or `http://host:8080` as older ones did.
        let proxy_for = |key: &str| {
            let value = get(key)?;
            match value.rsplit_once(' ') {
                Some((proxy, port))
                    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    Some(format!("{}:{port}", proxy.trim()))
                }
                Some(_) => None,
                None => Some(value.to_owned()),
            }
        };
        let bypass = |entries: Option<String>, reversed: bool| Bypass {
            rules: Rules::Kde,
            entries: (entries.unwrap_or_default().split([',', ' ']))
                .map(str::trim)
                .filter(|it| !it.is_empty())
                .map(str::to_owned)
                .collect(),
            reversed,
        };
        // Each kind's own proxy, then the SOCKS proxy, as KDE's programs try them.
        let manual = |http: Option<String>, https: Option<String>, socks: Option<String>| {
            let socks = socks.and_then(|it| socks_of(&it));
            let list = |own: Option<String>| -> Vec<Way> {
                (own.and_then(|it| way_of(&it)).into_iter())
                    .chain(socks.clone())
                    .collect()
            };
            Mode::Manual {
                http: list(http),
                https: list(https),
            }
        };
        let settings = match get("ProxyType").and_then(|it| it.parse::<u32>().ok()) {
            Some(1) => Self {
                mode: manual(
                    proxy_for("httpProxy"),
                    proxy_for("httpsProxy"),
                    proxy_for("socksProxy"),
                ),
                bypass: bypass(
                    get("NoProxyFor").map(str::to_owned),
                    get("ReversedException") == Some("true"),
                ),
            },
            Some(2) => Self {
                mode: get("Proxy Config Script")
                    .map_or(Mode::Direct, |it| Mode::Script(it.to_owned())),
                bypass: Bypass::default(),
            },
            Some(3) => Self {
                mode: Mode::Script(String::new()),
                bypass: Bypass::default(),
            },
            // The settings name the environment's values that hold the proxies.
            Some(4) => {
                let named = |key: &str| proxy_for(key).and_then(|name| env(&name));
                Self {
                    mode: manual(named("httpProxy"), named("httpsProxy"), named("socksProxy")),
                    bypass: bypass(get("NoProxyFor").and_then(env), false),
                }
            }
            _ => Self::default(),
        };
        Some(settings)
    }

    /// The environment's settings (`http_proxy`, `https_proxy`, `all_proxy`, `no_proxy`, each
    /// in small letters or in capitals), as `env` gives them. `None` when they name no proxy.
    pub fn from_environment(env: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let get = |name: &str| {
            (env(name).or_else(|| env(&name.to_ascii_uppercase())))
                .filter(|it| !it.trim().is_empty())
        };
        let all = get("all_proxy").and_then(|it| way_of(&it));
        let http = get("http_proxy").and_then(|it| way_of(&it)).or(all.clone());
        let https = get("https_proxy").and_then(|it| way_of(&it)).or(all);
        if http.is_none() && https.is_none() {
            return None;
        }
        Some(Self {
            mode: Mode::Manual {
                http: http.into_iter().collect(),
                https: https.into_iter().collect(),
            },
            bypass: Bypass {
                rules: Rules::Environment,
                entries: (get("no_proxy").unwrap_or_default().split(','))
                    .map(str::trim)
                    .filter(|it| !it.is_empty())
                    .map(str::to_owned)
                    .collect(),
                reversed: false,
            },
        })
    }

    /// The settings as one line for each thing they say, which [`Settings::from_text`] reads.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        let mut line = |word: &str, rest: &str| {
            text.push_str(word);
            text.push(' ');
            text.push_str(rest);
            text.push('\n');
        };
        match &self.mode {
            Mode::Direct => line("mode", "direct"),
            Mode::Manual { http, https } => {
                line("mode", "manual");
                for way in http {
                    line("http", &url_of(way));
                }
                for way in https {
                    line("https", &url_of(way));
                }
            }
            Mode::Script(script) => line("script", script),
        }
        line(
            "rules",
            match self.bypass.rules {
                Rules::Gnome => "gnome",
                Rules::Kde => "kde",
                Rules::Environment => "environment",
            },
        );
        if self.bypass.reversed {
            line("reversed", "");
        }
        for entry in &self.bypass.entries {
            line("bypass", entry);
        }
        text
    }

    /// The settings that [`Settings::to_text`] wrote. What it does not know is left out.
    pub fn from_text(text: &str) -> Self {
        let mut settings = Self::default();
        let (mut http, mut https) = (Vec::new(), Vec::new());
        let mut manual = false;
        for line in text.lines() {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "mode" => manual = rest == "manual",
                "script" => settings.mode = Mode::Script(rest.to_owned()),
                "http" => http.extend(way_of(rest)),
                "https" => https.extend(way_of(rest)),
                "rules" => {
                    settings.bypass.rules = match rest {
                        "kde" => Rules::Kde,
                        "environment" => Rules::Environment,
                        _ => Rules::Gnome,
                    }
                }
                "reversed" => settings.bypass.reversed = true,
                "bypass" => settings.bypass.entries.push(rest.to_owned()),
                _ => {}
            }
        }
        if manual {
            settings.mode = Mode::Manual { http, https };
        }
        settings
    }
}

impl Bypass {
    /// Whether the destination `host` (in small letters, without brackets), at `port`, goes
    /// around the proxies.
    pub fn goes_around(
        &self,
        host: &str,
        port: u16,
        resolve: &dyn Fn(&str) -> Option<IpAddr>,
    ) -> bool {
        match self.rules {
            Rules::Gnome => (self.entries.iter()).any(|entry| named(entry, host, port)),
            Rules::Environment => {
                (self.entries.iter()).any(|entry| entry.trim() == "*" || named(entry, host, port))
            }
            Rules::Kde => kde_named(&self.entries, host, port, resolve) != self.reversed,
        }
    }
}

/// The scheme, the host (in small letters, without brackets) and the port of `url`, as
/// [`crate::host::ways`] is given it: `http://host:80/path` or `https://[::1]:443/`.
pub fn destination(url: &str) -> Option<(String, String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let authority = authority.rsplit('@').next()?;
    let (host, port) = host_and_port(authority);
    let port = match port {
        Some(port) => port,
        None if scheme == "http" => 80,
        None if scheme == "https" => 443,
        None => return None,
    };
    if host.is_empty() || host.contains(':') && host.parse::<IpAddr>().is_err() {
        return None;
    }
    Some((scheme, host.to_ascii_lowercase(), port))
}

/// A way as a script's engine, or a setting, says it: `DIRECT` or `direct://`, `PROXY host:port`
/// or `http://host:port`, `SOCKS host:port` or `socks://host:port` (`socks5://`, `socks5h://`),
/// or `host:port` alone for an HTTP proxy. `None` for a proxy that this cannot speak to.
pub fn way_of(text: &str) -> Option<Way> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("direct") {
        return Some(Way::Direct);
    }
    if let Some((word, rest)) = text.split_once(char::is_whitespace) {
        return match word.to_ascii_uppercase().as_str() {
            "PROXY" | "HTTP" => proxy(rest.trim(), false),
            "SOCKS" | "SOCKS5" => proxy(rest.trim(), true),
            _ => None,
        };
    }
    let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
    match scheme.to_ascii_lowercase().as_str() {
        "direct" => Some(Way::Direct),
        "http" => proxy(rest, false),
        "socks" | "socks5" | "socks5h" => proxy(rest, true),
        _ => None,
    }
}

/// A SOCKS proxy, whatever scheme the setting says it with, as KDE takes its SOCKS setting.
fn socks_of(text: &str) -> Option<Way> {
    let text = text.trim();
    proxy(text.split_once("://").map_or(text, |(_, rest)| rest), true)
}

fn proxy(authority: &str, socks: bool) -> Option<Way> {
    let authority = authority.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = host_and_port(authority);
    if host.is_empty() {
        return None;
    }
    let port = port.unwrap_or(if socks { 1080 } else { 80 });
    if port == 0 {
        return None;
    }
    Some(match socks {
        true => Way::Socks(host.to_owned(), port),
        false => Way::Http(host.to_owned(), port),
    })
}

/// The way as [`way_of`] reads it.
fn url_of(way: &Way) -> String {
    let named = |host: &str| match host.contains(':') {
        true => format!("[{host}]"),
        false => host.to_owned(),
    };
    match way {
        Way::Direct => "direct://".to_owned(),
        Way::Http(host, port) => format!("http://{}:{port}", named(host)),
        Way::Socks(host, port) => format!("socks://{}:{port}", named(host)),
    }
}

/// A host and its port: `host:port`, `[v6]:port`, an IPv6 address alone, or a host alone.
fn host_and_port(text: &str) -> (&str, Option<u16>) {
    if let Some(rest) = text.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            return (host, after.strip_prefix(':').and_then(|it| it.parse().ok()));
        }
    }
    match text.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => match port.parse() {
            Ok(port) => (host, Some(port)),
            Err(_) => (text, None),
        },
        _ => (text, None),
    }
}

/// Whether `address` is in the range `range` (`address/bits`), or is the address `range` when
/// it has no bits. `None` when `range` is no address.
fn in_range(range: &str, address: IpAddr) -> Option<bool> {
    let (base, bits) = match range.split_once('/') {
        Some((base, bits)) => (base, Some(bits.trim().parse::<u32>().ok()?)),
        None => (range, None),
    };
    let base: IpAddr = base.trim().trim_matches(['[', ']']).parse().ok()?;
    let plain = |address: IpAddr| match address {
        IpAddr::V6(it) => it.to_ipv4_mapped().map_or(IpAddr::V6(it), IpAddr::V4),
        it => it,
    };
    let (wide, base, address) = match (plain(base), plain(address)) {
        (IpAddr::V4(base), IpAddr::V4(address)) => {
            (32, u32::from(base).into(), u32::from(address).into())
        }
        (IpAddr::V6(base), IpAddr::V6(address)) => (128, u128::from(base), u128::from(address)),
        _ => return Some(false),
    };
    let bits = bits.unwrap_or(wide).min(wide);
    let mask = match bits {
        0 => 0,
        bits => u128::MAX << (128 - bits) >> (128 - wide),
    };
    Some(base & mask == address & mask)
}

/// Whether an entry of GLib's rules holds for `host` at `port`.
fn named(entry: &str, host: &str, port: u16) -> bool {
    let entry = entry.trim().to_ascii_lowercase();
    let (name, wanted) = host_and_port(&entry);
    if wanted.is_some_and(|wanted| wanted != port) {
        return false;
    }
    if let Ok(address) = host.parse::<IpAddr>() {
        return in_range(name, address).unwrap_or(false);
    }
    if name.contains('/') || name.parse::<IpAddr>().is_ok() {
        return false;
    }
    let name = name.trim_start_matches("*.").trim_start_matches('.');
    !name.is_empty()
        && (host == name || host.strip_suffix(name).is_some_and(|it| it.ends_with('.')))
}

/// Whether KDE's entries hold for `host` at `port`.
fn kde_named(
    entries: &[String],
    host: &str,
    port: u16,
    resolve: &dyn Fn(&str) -> Option<IpAddr>,
) -> bool {
    let (ranges, names): (Vec<String>, Vec<String>) = (entries.iter())
        .map(|it| it.trim().to_ascii_lowercase())
        .filter(|it| !it.is_empty())
        .partition(|it| kde_range(it).is_some());
    // An entry is the end of the names it holds for, and may be written as a URL.
    let ends = |host: &str| {
        (names.iter()).any(|name| {
            host.ends_with(name.as_str())
                || name
                    .strip_suffix(host)
                    .is_some_and(|before| before.ends_with('/'))
        })
    };
    if !host.is_empty()
        && (ends(host) || ends(&format!("{host}:{port}")) || !host.contains('.') && ends("<local>"))
    {
        return true;
    }
    if ranges.is_empty() || host.is_empty() {
        return false;
    }
    let Some(address) = host.parse().ok().or_else(|| resolve(host)) else {
        return false;
    };
    (ranges.iter())
        .any(|range| kde_range(range).and_then(|it| in_range(&it, address)) == Some(true))
}

/// A range as KDE takes it, which may give fewer than four parts of an IPv4 address for a range
/// of them all (`192.168` is `192.168.0.0/16`). `None` for no range.
fn kde_range(entry: &str) -> Option<String> {
    let probe = IpAddr::from([0, 0, 0, 0]);
    if in_range(entry, probe).is_some() {
        return Some(entry.to_owned());
    }
    let parts: Vec<&str> = entry.trim_end_matches('.').split('.').collect();
    if parts.is_empty() || parts.len() > 3 || !parts.iter().all(|it| it.parse::<u8>().is_ok()) {
        return None;
    }
    let mut octets = parts.iter().map(|it| it.to_string()).collect::<Vec<_>>();
    let bits = octets.len() * 8;
    octets.resize(4, "0".into());
    Some(format!("{}/{bits}", octets.join(".")))
}

/// The keys and values of `group` in a KDE configuration file. A value marked `[$e]` takes the
/// environment's values it names, from `env`.
fn kconfig_group(
    text: &str,
    group: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            inside = line == format!("[{group}]");
            continue;
        }
        if !inside {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        // Options and a language come after the key, in brackets; one for a language is not
        // the value every language has.
        let (key, options) = match key.find('[') {
            Some(at) => (&key[..at], &key[at..]),
            None => (key, ""),
        };
        let marks: Vec<&str> = (options.split(['[', ']']))
            .filter(|it| !it.is_empty())
            .collect();
        if marks.iter().any(|it| !it.starts_with('$')) {
            continue;
        }
        let mut value = kconfig_unescape(value.trim());
        if marks.iter().any(|it| it.contains('e')) {
            value = expand(&value, env);
        }
        found.insert(key.trim().to_owned(), value);
    }
    found
}

fn kconfig_unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// `$NAME` and `${NAME}` in `text` as the environment has them.
fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let (name, after) = match rest.strip_prefix('{') {
            Some(inner) => match inner.split_once('}') {
                Some((name, after)) => (name, after),
                None => (inner, ""),
            },
            None => {
                let end = (rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')))
                    .unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            }
        };
        if name.is_empty() {
            out.push('$');
        } else {
            out.push_str(&env(name).unwrap_or_default());
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A string in GVariant's text form: `'text'` or `"text"`, with backslash escapes, and the text
/// after it.
fn gvariant_quoted(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|it| *it == '\'' || *it == '"')?;
    let mut out = String::new();
    let mut chars = text[1..].char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                let (_, next) = chars.next()?;
                match next {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'u' | 'U' => {
                        let length = if next == 'u' { 4 } else { 8 };
                        let digits: String = (0..length)
                            .filter_map(|_| chars.next())
                            .map(|(_, it)| it)
                            .collect();
                        out.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
                    }
                    other => out.push(other),
                }
            }
            c if c == quote => return Some((out, &text[1 + at + 1..])),
            c => out.push(c),
        }
    }
    None
}

/// A string value as `gsettings` prints it.
fn gvariant_string(text: &str) -> Option<String> {
    gvariant_quoted(text).map(|(it, _)| it)
}

/// A number value as `gsettings` prints it: `8080`, or with its type before it.
fn gvariant_number(text: &str) -> Option<i64> {
    text.split_whitespace().last()?.parse().ok()
}

/// A list of strings as `gsettings` prints it: `['a', 'b']`, or `@as []` when it is empty.
fn gvariant_strings(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    let text = text.strip_prefix("@as").unwrap_or(text).trim();
    let mut rest = text.strip_prefix('[')?.trim_start();
    let mut found = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix(']') {
            return after.trim().is_empty().then_some(found);
        }
        let (item, after) = gvariant_quoted(rest)?;
        found.push(item);
        rest = after.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nowhere(_: &str) -> Option<IpAddr> {
        None
    }

    fn ways(settings: &Settings, url: &str) -> Answer {
        settings.answer(url, &nowhere)
    }

    fn http(host: &str, port: u16) -> Way {
        Way::Http(host.into(), port)
    }

    fn socks(host: &str, port: u16) -> Way {
        Way::Socks(host.into(), port)
    }

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            (pairs.iter())
                .find(|(it, _)| *it == name)
                .map(|(_, value)| value.to_string())
        }
    }

    const GNOME_MANUAL: &str = "\
org.gnome.system.proxy autoconfig-url ''
org.gnome.system.proxy ignore-hosts ['localhost', '127.0.0.0/8', '::1', '*.corp.example', 'intra.example:8080']
org.gnome.system.proxy mode 'manual'
org.gnome.system.proxy use-same-proxy true
org.gnome.system.proxy.ftp host ''
org.gnome.system.proxy.ftp port 0
org.gnome.system.proxy.http authentication-password ''
org.gnome.system.proxy.http authentication-user ''
org.gnome.system.proxy.http enabled false
org.gnome.system.proxy.http host 'proxy.example'
org.gnome.system.proxy.http port 3128
org.gnome.system.proxy.http use-authentication false
org.gnome.system.proxy.https host ''
org.gnome.system.proxy.https port 0
org.gnome.system.proxy.socks host ''
org.gnome.system.proxy.socks port 0
";

    #[test]
    fn fr28_gnomes_settings_give_each_destination_its_proxy() {
        let settings = Settings::from_gsettings(GNOME_MANUAL).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![http("proxy.example", 3128)])
        );
        // No proxy of its own: the HTTP proxy, as GLib has it.
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Ways(vec![http("proxy.example", 3128)])
        );
        let direct = Answer::Ways(vec![Way::Direct]);
        assert_eq!(ways(&settings, "http://localhost:80/"), direct);
        assert_eq!(ways(&settings, "https://127.10.0.1:443/"), direct);
        assert_eq!(ways(&settings, "https://[::1]:443/"), direct);
        assert_eq!(ways(&settings, "https://a.corp.example:443/"), direct);
        assert_eq!(ways(&settings, "https://corp.example:443/"), direct);
        assert_eq!(ways(&settings, "http://intra.example:8080/"), direct);
        assert_ne!(ways(&settings, "http://intra.example:80/"), direct);
        assert_ne!(ways(&settings, "https://notcorp.example:443/"), direct);
    }

    #[test]
    fn fr28_gnomes_socks_proxy_takes_what_has_no_proxy_of_its_kind() {
        let listing = "\
org.gnome.system.proxy mode 'manual'
org.gnome.system.proxy ignore-hosts @as []
org.gnome.system.proxy use-same-proxy false
org.gnome.system.proxy.http host ''
org.gnome.system.proxy.http port 8080
org.gnome.system.proxy.https host 'secure.example'
org.gnome.system.proxy.https port 8443
org.gnome.system.proxy.socks host 'socks.example'
org.gnome.system.proxy.socks port 1080
";
        let settings = Settings::from_gsettings(listing).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![socks("socks.example", 1080)])
        );
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Ways(vec![http("secure.example", 8443)])
        );
        assert!(settings.bypass.entries.is_empty());
    }

    #[test]
    fn fr28_gnomes_script_and_its_absence_are_read() {
        let auto = "org.gnome.system.proxy mode 'auto'\n\
                    org.gnome.system.proxy autoconfig-url 'http://wpad.example/proxy.pac'\n";
        let settings = Settings::from_gsettings(auto).unwrap();
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Script("http://wpad.example/proxy.pac".into())
        );
        assert_eq!(settings.proxies(), Some(true));
        let detect =
            "org.gnome.system.proxy mode 'auto'\norg.gnome.system.proxy autoconfig-url ''\n";
        let settings = Settings::from_gsettings(detect).unwrap();
        assert_eq!(settings.mode, Mode::Script(String::new()));
        assert_eq!(settings.proxies(), None);
        let none = Settings::from_gsettings("org.gnome.system.proxy mode 'none'\n").unwrap();
        assert_eq!(
            ways(&none, "https://example.com:443/"),
            Answer::Ways(vec![Way::Direct])
        );
        assert_eq!(none.proxies(), Some(false));
        // No schema, no settings: the desktop says nothing.
        assert_eq!(Settings::from_gsettings(""), None);
    }

    const KDE_MANUAL: &str = "\
[Cache]
CacheEnabled=true

[Proxy Settings]
NoProxyFor=localhost,.kde.example,10.0.0.0/8,<local>,192.168
Proxy Config Script=
ProxyType=1
ReversedException=false
httpProxy=http://proxy.example 3128
httpsProxy=http://secure.example:8443
socksProxy=socks://socks.example 1080
";

    #[test]
    fn fr28_kdes_settings_give_each_destination_its_proxies() {
        let settings = Settings::from_kioslaverc(&[KDE_MANUAL], &|_| None).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![
                http("proxy.example", 3128),
                socks("socks.example", 1080)
            ])
        );
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Ways(vec![
                http("secure.example", 8443),
                socks("socks.example", 1080)
            ])
        );
        let direct = Answer::Ways(vec![Way::Direct]);
        assert_eq!(ways(&settings, "http://localhost:80/"), direct);
        assert_eq!(ways(&settings, "https://bugs.kde.example:443/"), direct);
        assert_eq!(ways(&settings, "https://printer:443/"), direct);
        assert_eq!(ways(&settings, "https://10.1.2.3:443/"), direct);
        assert_eq!(ways(&settings, "https://192.168.7.1:443/"), direct);
        // A name whose address is in a range goes around too.
        let inside = |_: &str| Some(IpAddr::from([10, 9, 9, 9]));
        assert_eq!(
            settings.answer("https://build.lan.example:443/", &inside),
            direct
        );
        assert_ne!(ways(&settings, "https://build.lan.example:443/"), direct);
    }

    #[test]
    fn fr28_kdes_reversed_list_is_the_only_one_that_goes_through_the_proxy() {
        let text = "[Proxy Settings]\nProxyType=1\nReversedException=true\n\
                    NoProxyFor=intra.example\nhttpProxy=http://proxy.example 3128\n";
        let settings = Settings::from_kioslaverc(&[text], &|_| None).unwrap();
        assert_eq!(
            ways(&settings, "http://www.intra.example:80/"),
            Answer::Ways(vec![http("proxy.example", 3128)])
        );
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![Way::Direct])
        );
        // No proxy for HTTPS, and no SOCKS proxy: directly, as KDE has it.
        assert_eq!(
            ways(&settings, "https://www.intra.example:443/"),
            Answer::Ways(vec![Way::Direct])
        );
    }

    #[test]
    fn fr28_kdes_script_detection_and_environment_are_read() {
        let script =
            "[Proxy Settings]\nProxyType=2\nProxy Config Script=http://pac.example/p.pac\n";
        let settings = Settings::from_kioslaverc(&[script], &|_| None).unwrap();
        assert_eq!(
            settings.mode,
            Mode::Script("http://pac.example/p.pac".into())
        );
        let detect = "[Proxy Settings]\nProxyType=3\n";
        let settings = Settings::from_kioslaverc(&[detect], &|_| None).unwrap();
        assert_eq!(settings.mode, Mode::Script(String::new()));
        // The settings name the environment's values.
        let named = "[Proxy Settings]\nProxyType=4\nhttpProxy=http_proxy\nhttpsProxy=https_proxy\n\
                     socksProxy=\nNoProxyFor=no_proxy\n";
        let env = env_of(&[
            ("http_proxy", "http://env.example:3128"),
            ("no_proxy", "local.example"),
        ]);
        let settings = Settings::from_kioslaverc(&[named], &env).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![http("env.example", 3128)])
        );
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Ways(vec![Way::Direct])
        );
        assert_eq!(
            ways(&settings, "http://www.local.example:80/"),
            Answer::Ways(vec![Way::Direct])
        );
        // The user's file over the system's.
        let system = "[Proxy Settings]\nProxyType=1\nhttpProxy=http://system.example 1\n";
        let user = "[Proxy Settings]\nProxyType=0\n";
        let settings = Settings::from_kioslaverc(&[system, user], &|_| None).unwrap();
        assert_eq!(settings.mode, Mode::Direct);
        assert_eq!(Settings::from_kioslaverc(&[], &|_| None), None);
        // Options after a key, and the environment it names.
        let marked = "[Proxy Settings]\nProxyType[$e]=1\nhttpProxy[$e]=http://$HOST 3128\n";
        let env = env_of(&[("HOST", "marked.example")]);
        let settings = Settings::from_kioslaverc(&[marked], &env).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![http("marked.example", 3128)])
        );
    }

    #[test]
    fn fr28_the_environment_gives_each_destination_its_proxy() {
        let env = env_of(&[
            ("HTTP_PROXY", "proxy.example:3128"),
            ("https_proxy", "http://user:secret@secure.example:8443/"),
            ("NO_PROXY", "localhost, .intra.example,10.0.0.0/8"),
        ]);
        let settings = Settings::from_environment(&env).unwrap();
        assert_eq!(
            ways(&settings, "http://example.com:80/"),
            Answer::Ways(vec![http("proxy.example", 3128)])
        );
        assert_eq!(
            ways(&settings, "https://example.com:443/"),
            Answer::Ways(vec![http("secure.example", 8443)])
        );
        let direct = Answer::Ways(vec![Way::Direct]);
        assert_eq!(ways(&settings, "https://a.intra.example:443/"), direct);
        assert_eq!(ways(&settings, "https://intra.example:443/"), direct);
        assert_eq!(ways(&settings, "https://10.0.0.1:443/"), direct);
        let all = env_of(&[("all_proxy", "socks5h://socks.example"), ("no_proxy", "*")]);
        let settings = Settings::from_environment(&all).unwrap();
        assert_eq!(
            settings.mode,
            Mode::Manual {
                http: vec![socks("socks.example", 1080)],
                https: vec![socks("socks.example", 1080)],
            }
        );
        assert_eq!(ways(&settings, "https://example.com:443/"), direct);
        assert_eq!(Settings::from_environment(&|_| None), None);
    }

    #[test]
    fn fr28_an_engines_answer_is_read_as_ways() {
        assert_eq!(way_of("DIRECT"), Some(Way::Direct));
        assert_eq!(way_of("direct://"), Some(Way::Direct));
        assert_eq!(
            way_of("PROXY proxy.example:3128"),
            Some(http("proxy.example", 3128))
        );
        assert_eq!(
            way_of("SOCKS5 socks.example:1081"),
            Some(socks("socks.example", 1081))
        );
        assert_eq!(
            way_of("http://[2001:db8::1]:8080"),
            Some(http("2001:db8::1", 8080))
        );
        assert_eq!(
            way_of("socks://socks.example"),
            Some(socks("socks.example", 1080))
        );
        assert_eq!(way_of("socks4://socks.example:1080"), None);
        assert_eq!(way_of("https://tls.example:443"), None);
    }

    #[test]
    fn fr28_the_settings_cross_to_a_container_unchanged() {
        for settings in [
            Settings::from_gsettings(GNOME_MANUAL).unwrap(),
            Settings::from_kioslaverc(&[KDE_MANUAL], &|_| None).unwrap(),
            Settings::from_gsettings("org.gnome.system.proxy mode 'auto'\n").unwrap(),
            Settings {
                mode: Mode::Manual {
                    http: vec![http("::1", 3128)],
                    https: Vec::new(),
                },
                bypass: Bypass {
                    rules: Rules::Kde,
                    entries: vec!["<local>".into()],
                    reversed: true,
                },
            },
            Settings::default(),
        ] {
            assert_eq!(Settings::from_text(&settings.to_text()), settings);
        }
    }

    #[test]
    fn fr28_a_destination_is_read_from_what_a_host_is_asked() {
        assert_eq!(
            destination("http://Example.COM:8080/a?b"),
            Some(("http".into(), "example.com".into(), 8080))
        );
        assert_eq!(
            destination("https://[::1]:443/"),
            Some(("https".into(), "::1".into(), 443))
        );
        assert_eq!(destination("no address"), None);
        let settings = Settings::from_gsettings(GNOME_MANUAL).unwrap();
        assert_eq!(
            ways(&settings, "no address"),
            Answer::Ways(vec![Way::Direct])
        );
    }
}
