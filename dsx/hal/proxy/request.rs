//! The beginning of a request to a proxy.

/// A request for a destination: for a connection to it (`CONNECT`), or for something it has.
pub(crate) struct Request<'a> {
    /// The program wants a connection, and says itself what goes over it.
    pub(crate) tunnel: bool,
    /// What a host is asked the way for.
    pub(crate) url: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    method: &'a str,
    target: &'a str,
    /// What the destination is asked for.
    path: &'a str,
    version: &'a str,
    fields: Vec<(&'a str, &'a str)>,
}

impl<'a> Request<'a> {
    /// `None` for what is no request to a proxy.
    pub(crate) fn read(head: &'a [u8]) -> Option<Self> {
        let mut lines = std::str::from_utf8(head).ok()?.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target, version) = (first.next()?, first.next()?, first.next()?);
        if first.next().is_some() || !version.starts_with("HTTP/1.") || method.is_empty() {
            return None;
        }
        let fields = (lines.take_while(|line| !line.is_empty()))
            .map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name, value.trim()))
            })
            .collect::<Option<Vec<_>>>()?;
        let tunnel = method == "CONNECT";
        let (authority, path, port) = if tunnel {
            (target, "", None)
        } else {
            let scheme = target.get(..7)?;
            if !scheme.eq_ignore_ascii_case("http://") {
                return None;
            }
            let rest = &target[7..];
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            (&rest[..end], &rest[end..], Some(80))
        };
        // Who it is for the destination is no part of where that is.
        let authority = authority.rsplit('@').next()?;
        let (host, port) = split(authority, port)?;
        let named = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Some(Self {
            tunnel,
            url: if tunnel {
                format!("https://{named}:{port}/")
            } else {
                format!("http://{named}:{port}{}", with_root(path))
            },
            host: host.to_string(),
            port,
            method,
            target,
            path,
            version,
            fields,
        })
    }

    /// The request as a proxy has it.
    pub(crate) fn for_proxy(&self) -> Vec<u8> {
        self.written(self.target, |_| true)
    }

    /// The request as the destination itself has it.
    pub(crate) fn for_origin(&self) -> Vec<u8> {
        let path = with_root(self.path);
        self.written(&path, |name| {
            !name.eq_ignore_ascii_case("Proxy-Authorization")
        })
    }

    /// One connection goes to one destination, so the next request, which may be for another, is
    /// to come over the next connection: whoever answers closes this one then. Not so a tunnel,
    /// nor one that becomes something else than HTTP.
    fn written(&self, target: &str, keeps: impl Fn(&str) -> bool) -> Vec<u8> {
        let is = |name: &str, other: &str| name.eq_ignore_ascii_case(other);
        let stays = self.tunnel || self.fields.iter().any(|(name, _)| is(name, "Upgrade"));
        let mut head = format!("{} {target} {}\r\n", self.method, self.version);
        for (name, value) in &self.fields {
            let about_staying =
                is(name, "Connection") || is(name, "Proxy-Connection") || is(name, "Keep-Alive");
            if keeps(name) && (stays || !about_staying) {
                head.extend([name, ": ", value, "\r\n"]);
            }
        }
        if !stays {
            head.push_str("Connection: close\r\n");
        }
        head.push_str("\r\n");
        head.into_bytes()
    }
}

/// The path with the root that it may be written without, and without what is the program's own
/// to look for in the answer.
fn with_root(path: &str) -> String {
    let path = path.split('#').next().unwrap_or_default();
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    }
}

/// The host and the port of an authority, `port` when it has none.
fn split(authority: &str, port: Option<u16>) -> Option<(&str, u16)> {
    let (host, rest) = match authority.strip_prefix('[') {
        Some(inside) => inside.split_once(']')?,
        None => authority.split_at(authority.find(':').unwrap_or(authority.len())),
    };
    let port = match rest.strip_prefix(':') {
        Some(said) if !said.is_empty() => said.parse().ok()?,
        _ => port?,
    };
    (!host.is_empty() && port != 0).then_some((host, port))
}
