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
        let head = std::str::from_utf8(head).ok()?;
        let head = head.split("\r\n\r\n").next()?;
        // A line ends with both of its bytes, and has no other character that is no text.
        if (head.split("\r\n")).any(|line| line.contains(|it: char| it != '\t' && it.is_control()))
        {
            return None;
        }
        let mut lines = head.split("\r\n");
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
        self.written(self.method, self.target, |_| true, None, false)
    }

    /// The request as a proxy has it, with who the user is (`authorization`, the field's value)
    /// in place of what the program said. Unless it is the `last` step, the connection stays for
    /// the next.
    pub(crate) fn for_proxy_signed(&self, authorization: &str, last: bool) -> Vec<u8> {
        let keeps = |name: &str| !name.eq_ignore_ascii_case("Proxy-Authorization");
        self.written(self.method, self.target, keeps, Some(authorization), !last)
    }

    /// A request for the same with nothing after its head (`HEAD`), which goes in place of one
    /// that has something after it while the proxy hears who the user is: the program sends that
    /// over the connection itself, after its head, only once.
    pub(crate) fn stand_in(&self, authorization: &str) -> Vec<u8> {
        let keeps = |name: &str| {
            ![
                "Proxy-Authorization",
                "Content-Length",
                "Transfer-Encoding",
                "Expect",
            ]
            .iter()
            .any(|other| name.eq_ignore_ascii_case(other))
        };
        self.written("HEAD", self.target, keeps, Some(authorization), true)
    }

    /// The request as the destination itself has it.
    pub(crate) fn for_origin(&self) -> Vec<u8> {
        let path = with_root(self.path);
        let keeps = |name: &str| !name.eq_ignore_ascii_case("Proxy-Authorization");
        self.written(self.method, &path, keeps, None, false)
    }

    /// Whether the program says itself who it is to the proxy.
    pub(crate) fn signs(&self) -> bool {
        (self.fields.iter()).any(|(name, _)| name.eq_ignore_ascii_case("Proxy-Authorization"))
    }

    /// Whether something comes after the head, which the program sends itself.
    pub(crate) fn has_body(&self) -> bool {
        self.fields.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("Transfer-Encoding")
                || (name.eq_ignore_ascii_case("Content-Length") && value.trim() != "0")
        })
    }

    /// One connection goes to one destination, so the next request, which may be for another, is
    /// to come over the next connection: whoever answers closes this one then. Not so a tunnel,
    /// nor one that becomes something else than HTTP, nor one that `stays` for the next step of
    /// saying who the user is.
    fn written(
        &self,
        method: &str,
        target: &str,
        keeps: impl Fn(&str) -> bool,
        authorization: Option<&str>,
        stays: bool,
    ) -> Vec<u8> {
        let is = |name: &str, other: &str| name.eq_ignore_ascii_case(other);
        let upgrades = self.fields.iter().any(|(name, _)| is(name, "Upgrade"));
        let theirs = self.tunnel || upgrades;
        let mut head = format!("{method} {target} {}\r\n", self.version);
        for (name, value) in &self.fields {
            let about_staying =
                is(name, "Connection") || is(name, "Proxy-Connection") || is(name, "Keep-Alive");
            if keeps(name) && (theirs || !about_staying) {
                head.extend([name, ": ", value, "\r\n"]);
            }
        }
        if let Some(authorization) = authorization {
            head.extend(["Proxy-Authorization: ", authorization, "\r\n"]);
        }
        if stays && !theirs {
            head.push_str("Proxy-Connection: keep-alive\r\n");
        } else if !theirs {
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
