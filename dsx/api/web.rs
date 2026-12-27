//! Reads what an address on the web holds, for a subsystem's updates and downloads and for a
//! document that something is decided by.
//!
//! It is the host's own `curl` that speaks to the server, which every host has: it checks the
//! server's certificate against the host's own store, and a check is never turned off here. No
//! settings file of the user's is read, which could turn it off. What curl cannot know is done
//! here, once for every host:
//!
//! - The host says which way each address is reached ([`dsx_proxy::host::ways`]), also the one a
//!   server sends on to. Every way it names is tried, the first choice first. A proxy that wants
//!   to know the user is told of the user as by the host's other programs. Where the host names
//!   no proxy, curl still follows the one of the environment.
//! - Whether a server may send on to another address is the caller's to say ([`Policy`]). Nobody
//!   is ever sent on from `https:` to `http:`.
//! - A download that was cut off goes on where it ended ([`Web::resume`]), if the server can.
//! - Parts of a file come over one connection ([`Remote`]).
//! - An answer is a body only with the status that says so, and no longer than the caller allows.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use dsx_proxy::Way;

use crate::update::download::{Fetch, FileFetch};

#[cfg_attr(windows, path = "web.mingw.rs")]
#[cfg_attr(target_os = "macos", path = "web.macos.rs")]
#[cfg_attr(not(any(windows, target_os = "macos")), path = "web.linux.rs")]
mod host;
mod parts;
mod reconnects;

pub use parts::Remote;
pub use reconnects::reconnects;

/// How often a server may send on to another address.
const MOST_REDIRECTS: usize = 10;

/// The longest beginning of an answer that is read.
const LONGEST_HEAD: usize = 64 << 10;

/// curl's exit code for an argument it does not know, among others.
const NOT_STARTED: i32 = 2;

/// curl's exit code for a step that took too long.
const TIMED_OUT: i32 = 28;

/// curl's exit codes for a server, or a proxy, that is not found or not reached, or whose connection ended:
/// nobody refused anything.
const AWAY: [i32; 8] = [5, 6, 7, TIMED_OUT, 35, 52, 55, 56];

/// How an address is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Whether only `https:` addresses are read.
    pub https_only: bool,
    /// Whether a server may send on to another address. When not, an answer that does is an
    /// error: only the document at that exact address counts.
    pub follow_redirects: bool,
    /// The most bytes the body may have; a longer one is an error.
    pub limit: Option<u64>,
    /// How long it may take to reach the server.
    pub connect: Duration,
    /// How long a server may send nothing.
    pub silence: Duration,
    /// How long all of it may take.
    pub whole: Option<Duration>,
    /// How often a server that is busy or took too long is asked again.
    pub again: u32,
}

impl Policy {
    /// For a file whose content is checked, whoever sends it.
    pub const DOWNLOAD: Policy = Policy {
        https_only: false,
        follow_redirects: true,
        limit: None,
        connect: Duration::from_secs(30),
        silence: Duration::from_secs(60),
        whole: None,
        again: 3,
    };

    /// For a document of at most `limit` bytes whose address vouches for it, which somebody
    /// waits for.
    pub const fn document(limit: u64) -> Policy {
        Policy {
            https_only: true,
            follow_redirects: false,
            limit: Some(limit),
            connect: Duration::from_secs(10),
            silence: Duration::from_secs(10),
            whole: Some(Duration::from_secs(20)),
            again: 0,
        }
    }
}

/// What of an address is asked for.
#[derive(Debug, Clone, Copy)]
enum What<'a> {
    /// All from this byte on.
    From(u64),
    /// These parts: those of each group in one answer, and the answers one after the other.
    Parts(&'a [&'a [Range<u64>]]),
}

impl What<'_> {
    /// Whether an answer of this status has it.
    fn is_in(&self, status: u16) -> bool {
        match self {
            What::From(0) => status == 200,
            What::From(_) => matches!(status, 200 | 206),
            What::Parts(_) => status == 206,
        }
    }
}

/// Something done to curl's command before its arguments, such as running it as a user.
pub type Prepare = Box<dyn Fn(&mut Command) + Send + Sync>;

/// Reads addresses in the name of a subsystem.
pub struct Web {
    agent: String,
    policy: Policy,
    prepare: Option<Prepare>,
}

impl Web {
    /// `agent` is what a server is told asks, such as `DSA/1.3.0`.
    pub fn new(agent: impl Into<String>) -> Web {
        Web {
            agent: agent.into(),
            policy: Policy::DOWNLOAD,
            prepare: None,
        }
    }

    /// Has [`Fetch`] read by `policy`.
    pub fn with_policy(mut self, policy: Policy) -> Web {
        self.policy = policy;
        self
    }

    /// Runs `prepare` on curl's command first.
    pub fn with_prepare(mut self, prepare: Prepare) -> Web {
        self.prepare = Some(prepare);
        self
    }

    /// Writes the body of `url` to `out` as `policy` says, and gives its length.
    pub fn get(&self, url: &str, policy: &Policy, out: &mut dyn Write) -> Result<u64, String> {
        self.get_as(url, None, policy, out)
    }

    fn get_as(
        &self,
        url: &str,
        agent: Option<&str>,
        policy: &Policy,
        out: &mut dyn Write,
    ) -> Result<u64, String> {
        let agent = agent.unwrap_or(&self.agent);
        let answer = self.ask(url, agent, policy, &What::From(0));
        let mut answer = answer.map_err(|refusal| refusal.why)?;
        copy(&mut answer, policy.limit, out)
    }

    /// Downloads `url`, which is `size` bytes long, to the file `to`. What the file has already
    /// is the beginning of it, from a download that was cut off, and only the rest is asked for.
    /// `progress` is told how much is there. Whoever calls this checks the content.
    pub fn resume(
        &self,
        url: &str,
        to: &Path,
        size: u64,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), String> {
        let at = |why: io::Error| format!("{}: {why}", to.display());
        let mut left = self.policy.again;
        loop {
            let mut have = std::fs::metadata(to).map_or(0, |file| file.len());
            if have > size {
                // It is the beginning of something else.
                std::fs::remove_file(to).map_err(at)?;
                have = 0;
            }
            if have == size {
                return Ok(());
            }
            let answer = self.ask(url, &self.agent, &self.policy, &What::From(have));
            let mut answer = answer.map_err(|refusal| refusal.why)?;
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(to)
                .map_err(at)?;
            if have > 0 && !answer.goes_on {
                // The server sends all of it again.
                file.set_len(0).map_err(at)?;
                have = 0;
            }
            file.seek(SeekFrom::Start(have)).map_err(at)?;
            let mut counted = Counted {
                file: &mut file,
                have,
                progress: &mut *progress,
            };
            let copied = copy(&mut answer, Some(size - have), &mut counted);
            let now = counted.have;
            match copied {
                Ok(_) if now == size => return Ok(()),
                Ok(_) => return Err(format!("{url} is {now} bytes and not {size}")),
                // What came is kept, and one that came nowhere is not asked for ever.
                Err(why) if answer.was_cut_off && now > have && left > 0 => {
                    left -= 1;
                    eprintln!("{why}; going on from {now} bytes");
                }
                Err(why) => return Err(why),
            }
        }
    }

    /// Asks for `what` of `url`, and gives the answer that has the body.
    fn ask(
        &self,
        url: &str,
        agent: &str,
        policy: &Policy,
        what: &What<'_>,
    ) -> Result<Answer, Refusal> {
        let mut waited = Duration::from_secs(1);
        let mut left = policy.again;
        loop {
            match self.go(url, agent, policy, what) {
                Ok(answer) => return Ok(answer),
                Err(refusal) if refusal.may_pass && left > 0 => {
                    left -= 1;
                    // A server that is busy is given time, each time more.
                    std::thread::sleep(waited);
                    waited *= 2;
                }
                Err(refusal) => return Err(refusal),
            }
        }
    }

    /// [`Web::ask`], once: to `url` and to where servers send on to.
    fn go(
        &self,
        url: &str,
        agent: &str,
        policy: &Policy,
        what: &What<'_>,
    ) -> Result<Answer, Refusal> {
        let mut at = url.to_owned();
        for _ in 0..=MOST_REDIRECTS {
            check_scheme(&at, policy)?;
            let answer = self.over_ways(&at, agent, policy, what)?;
            match answer.head.status {
                status if what.is_in(status) => return Ok(answer),
                200 => {
                    return Err(Refusal::last(format!(
                        "{at}: the server gives all of it and no parts"
                    )))
                }
                300..=399 if !policy.follow_redirects => {
                    return Err(Refusal::last(format!(
                        "{at}: the server answered HTTP {}, a redirect, which is not followed: \
                         only the document at that exact address counts",
                        answer.head.status
                    )))
                }
                301 | 302 | 303 | 307 | 308 => {
                    let to = answer.head.location.as_deref();
                    let next = to.map(|to| join(&at, to)).ok_or_else(|| {
                        Refusal::last(format!("{at}: the server sends on to no address"))
                    })?;
                    if is_https(&at) && !is_https(&next) {
                        return Err(Refusal::last(format!(
                            "{at}: the server sends on to {next}, which is not https"
                        )));
                    }
                    at = next;
                }
                status => {
                    return Err(Refusal {
                        why: format!("{at}: the server answered HTTP {status}"),
                        may_pass: Refusal::passes(status),
                        code: None,
                    })
                }
            }
        }
        Err(Refusal::last(format!("{url}: the server sends on forever")))
    }

    /// Asks one address, over the first way the host names that leads there.
    fn over_ways(
        &self,
        url: &str,
        agent: &str,
        policy: &Policy,
        what: &What<'_>,
    ) -> Result<Answer, Refusal> {
        let mut last = Err(Refusal::last(format!("{url}: the host names no way there")));
        for way in dsx_proxy::host::ways(url) {
            let signed_in = signs_in(&way, url, &|name| std::env::var(name).ok());
            let way = (!signed_in).then_some(&way);
            match self.start(url, agent, policy, what, way) {
                // It is the proxy that says so, and another way may lead there.
                Ok(answer) if matches!(answer.head.status, 407 | 502 | 504) => last = Ok(answer),
                Ok(answer) => return Ok(answer),
                Err(why) if last.is_err() => last = Err(why),
                Err(_) => {}
            }
        }
        last
    }

    /// Runs curl, up to the end of the answer's head. One too old for the host's own arguments
    /// is run without them.
    fn start(
        &self,
        url: &str,
        agent: &str,
        policy: &Policy,
        what: &What<'_>,
        way: Option<&Way>,
    ) -> Result<Answer, Refusal> {
        if !host::ARGUMENTS.is_empty() {
            match self.run(
                url,
                &questions(url, agent, policy, what, way, host::ARGUMENTS),
            ) {
                Err(refusal) if refusal.code == Some(NOT_STARTED) => {}
                other => return other,
            }
        }
        self.run(url, &questions(url, agent, policy, what, way, &[]))
    }

    /// Runs curl with these questions. Several are more than a command line has room for, so curl reads
    /// them from this program.
    fn run(&self, url: &str, questions: &[Vec<String>]) -> Result<Answer, Refusal> {
        let curl = host::program();
        let mut command = Command::new(&curl);
        if let Some(prepare) = &self.prepare {
            prepare(&mut command);
        }
        host::prepare(&mut command);
        let several = match questions {
            [one] => {
                command.args(one).stdin(Stdio::null());
                None
            }
            // No settings file of the user's, which only the first argument can say.
            several => {
                command.args(["--disable", "--config", "-"]);
                command.stdin(Stdio::piped());
                Some(settings(several).map_err(Refusal::last)?)
            }
        };
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|why| match why.kind() {
                io::ErrorKind::NotFound => {
                    Refusal::last("curl is not installed, so nothing can be downloaded".into())
                }
                _ => Refusal::last(format!("{}: {why}", curl.display())),
            })?;
        let output = child.stdout.take().expect("the output is a pipe");
        if let (Some(text), Some(mut input)) = (several, child.stdin.take()) {
            // curl reads all of it before it asks anybody. One that ended already says why below.
            let _ = input.write_all(text.as_bytes());
        }
        let mut answer = Answer {
            url: url.to_owned(),
            child,
            body: BufReader::with_capacity(64 << 10, output),
            head: Head::default(),
            goes_on: false,
            was_cut_off: false,
        };
        match Head::read(&mut answer.body) {
            Ok(Some(head)) => {
                answer.goes_on = head.status == 206;
                answer.head = head;
                Ok(answer)
            }
            // It ended before a server said anything: curl says why.
            Ok(None) => Err(answer
                .end()
                .err()
                .unwrap_or_else(|| Refusal::last(format!("{url}: the server gave no answer")))),
            Err(why) => Err(Refusal::last(format!("{url}: {why}"))),
        }
    }
}

impl Fetch for Web {
    /// Reads what is no address on the web as a file, for a mirror on a local or network drive.
    fn fetch(&self, url: &str, out: &mut dyn Write) -> Result<u64, String> {
        self.fetch_as(url, None, out)
    }

    fn fetch_as(
        &self,
        url: &str,
        user_agent: Option<&str>,
        out: &mut dyn Write,
    ) -> Result<u64, String> {
        if scheme(url).is_none_or(|scheme| scheme.eq_ignore_ascii_case("file")) {
            return FileFetch.fetch(url, out);
        }
        self.get_as(url, user_agent, &self.policy, out)
    }
}

/// Why there is no answer.
#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    why: String,
    /// The same question may have an answer a little later.
    may_pass: bool,
    /// What curl ended with, when it is curl that says why.
    code: Option<i32>,
}

impl Refusal {
    /// Whether a server that answers this may answer otherwise a little later.
    fn passes(status: u16) -> bool {
        matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
    }

    /// Whether nobody answered, as when the computer has no connection.
    fn is_away(&self) -> bool {
        self.code.is_some_and(|code| AWAY.contains(&code))
    }

    fn last(why: String) -> Refusal {
        Refusal {
            why,
            may_pass: false,
            code: None,
        }
    }
}

/// A server's answer, whose body is still to be read.
struct Answer {
    url: String,
    child: Child,
    body: BufReader<std::process::ChildStdout>,
    head: Head,
    /// The body begins where was asked, and not at the beginning.
    goes_on: bool,
    /// The connection ended before the body did.
    was_cut_off: bool,
}

impl Answer {
    /// Waits for curl, once its output ended.
    fn end(&mut self) -> Result<(), Refusal> {
        let mut said = String::new();
        if let Some(stderr) = self.child.stderr.take() {
            let _ = stderr.take(4096).read_to_string(&mut said);
        }
        let ended = self.child.wait();
        let status = ended.map_err(|why| Refusal::last(format!("waiting for curl: {why}")))?;
        if status.success() {
            return Ok(());
        }
        Err(Refusal {
            why: match said.trim() {
                "" => format!("{}: curl ended with {status}", self.url),
                said => format!("{}: {said}", self.url),
            },
            may_pass: status.code() == Some(TIMED_OUT),
            code: status.code(),
        })
    }
}

impl Drop for Answer {
    /// One whose body nobody reads to its end is not downloaded any further.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Copies the body of `answer`, of at most `limit` bytes, to `out`.
fn copy(answer: &mut Answer, limit: Option<u64>, out: &mut dyn Write) -> Result<u64, String> {
    let mut total = 0u64;
    loop {
        let read = match answer.body.fill_buf() {
            Ok(bytes) => {
                total += bytes.len() as u64;
                if limit.is_some_and(|limit| total > limit) {
                    return Err(format!(
                        "{}: it is larger than {} bytes, the most that is read",
                        answer.url,
                        limit.unwrap_or_default()
                    ));
                }
                out.write_all(bytes)
                    .map_err(|why| format!("{}: writing the download: {why}", answer.url))?;
                bytes.len()
            }
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(why) => return Err(format!("{}: {why}", answer.url)),
        };
        if read == 0 {
            break;
        }
        answer.body.consume(read);
    }
    answer.end().map_err(|refusal| {
        answer.was_cut_off = true;
        refusal.why
    })?;
    Ok(total)
}

/// A file that tells how much it has.
struct Counted<'a> {
    file: &'a mut File,
    have: u64,
    progress: &'a mut dyn FnMut(u64),
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.have += written as u64;
        (self.progress)(self.have);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The arguments of each of curl's questions for `what`, with the host's `own` among them.
fn questions(
    url: &str,
    agent: &str,
    policy: &Policy,
    what: &What<'_>,
    way: Option<&Way>,
    own: &[&str],
) -> Vec<Vec<String>> {
    let question = |range: Option<String>| {
        let mut words = arguments(url, agent, policy, range, way);
        // Right behind the first, which has to stay the first.
        words.splice(1..1, own.iter().map(|word| (*word).to_owned()));
        words
    };
    match what {
        What::From(0) => vec![question(None)],
        What::From(from) => vec![question(Some(format!("{from}-")))],
        What::Parts(groups) => (groups.iter())
            .map(|group| {
                let parts = group.iter();
                let parts = parts.map(|part| format!("{}-{}", part.start, part.end - 1));
                question(Some(parts.collect::<Vec<_>>().join(",")))
            })
            .collect(),
    }
}

/// Several of curl's questions as a file of its settings has them.
fn settings(questions: &[Vec<String>]) -> Result<String, String> {
    // The first question that fails is the last: what comes after it would be taken for its answer.
    let mut text = String::from("fail-early\n");
    for (index, words) in questions.iter().enumerate() {
        if index > 0 {
            text.push_str("next\n");
        }
        // Not `--disable`, which was said, and `--` stands before the address.
        let mut words = words.iter().skip(1).peekable();
        while let Some(word) = words.next() {
            let name = match word.as_str() {
                "--" => "url",
                word => word.trim_start_matches('-'),
            };
            text.push_str(name);
            // An address may begin as an option does, and only it follows `--`.
            if let Some(value) = words.next_if(|value| name == "url" || !value.starts_with("--")) {
                if value.contains(char::is_control) {
                    return Err(format!("{value:?} is nothing to ask a server with"));
                }
                let value = value.replace('\\', "\\\\").replace('"', "\\\"");
                text.push_str(&format!(" = \"{value}\""));
            }
            text.push('\n');
        }
    }
    Ok(text)
}

/// curl's arguments. It is told a way unless it is to follow the environment's proxy.
fn arguments(
    url: &str,
    agent: &str,
    policy: &Policy,
    range: Option<String>,
    way: Option<&Way>,
) -> Vec<String> {
    // No settings file of the user's, which only the first argument can say.
    let mut words: Vec<String> = [
        "--disable",
        "--silent",
        "--show-error",
        // The answer's head comes before its body, and a proxy's own does not.
        "--include",
        "--suppress-connect-headers",
        // An address means itself, also with brackets in it.
        "--globoff",
        "--proto",
        if is_https(url) { "=https" } else { "=http" },
        "--speed-limit",
        "1",
    ]
    .map(str::to_owned)
    .into();
    let mut say = |name: &str, value: String| words.extend([name.to_owned(), value]);
    say("--speed-time", policy.silence.as_secs().to_string());
    say("--connect-timeout", policy.connect.as_secs().to_string());
    if let Some(whole) = policy.whole {
        say("--max-time", whole.as_secs().to_string());
    }
    if let Some(range) = range {
        say("--range", range);
    }
    say("--user-agent", agent.to_owned());
    match way {
        Some(Way::Http(name, port)) => {
            say("--proxy", format!("http://{}:{port}", in_url(name)));
            // The host's user, as its other programs say it, to a proxy that asks.
            say("--proxy-user", ":".to_owned());
            words.push("--proxy-anyauth".to_owned());
        }
        Some(Way::Socks(name, port)) => {
            say("--proxy", format!("socks5h://{}:{port}", in_url(name)))
        }
        Some(Way::Direct) | None => {}
    }
    // What follows is never an option.
    words.extend(["--".to_owned(), url.to_owned()]);
    words
}

/// An address of the sixth version of the protocol stands in brackets in a URL.
fn in_url(name: &str) -> String {
    if name.contains(':') && !name.starts_with('[') {
        format!("[{name}]")
    } else {
        name.to_owned()
    }
}

/// Whether `way` is the proxy that the environment names together with a name and a password.
/// curl reads those there itself, and no other user sees them among its arguments.
fn signs_in(way: &Way, url: &str, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let (Way::Http(name, port) | Way::Socks(name, port)) = way else {
        return false;
    };
    let names: &[&str] = if is_https(url) {
        &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
    } else {
        &["http_proxy", "all_proxy", "ALL_PROXY"]
    };
    let Some(named) = names.iter().find_map(|name| env(name)) else {
        return false;
    };
    let named = named.split_once("://").map_or(&*named, |(_, rest)| rest);
    let authority = named.split('/').next().unwrap_or_default();
    authority
        .rsplit_once('@')
        .is_some_and(|(_, at)| at.eq_ignore_ascii_case(&format!("{}:{port}", in_url(name))))
}

/// What an address begins with before `://`. A path of a file has nothing there.
fn scheme(url: &str) -> Option<&str> {
    url.split_once("://").map(|(scheme, _)| scheme)
}

fn is_https(url: &str) -> bool {
    scheme(url).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"))
}

fn check_scheme(url: &str, policy: &Policy) -> Result<(), Refusal> {
    let is_http = scheme(url).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http"));
    if is_https(url) || (is_http && !policy.https_only) {
        return Ok(());
    }
    Err(Refusal::last(if policy.https_only {
        format!("{url:?} is not an https address, and only https is read here")
    } else {
        format!("{url:?} is neither https nor http")
    }))
}

/// Where `to`, which the server at `from` names, is.
fn join(from: &str, to: &str) -> String {
    let to = to.split('#').next().unwrap_or_default();
    if scheme(to).is_some_and(|scheme| !scheme.contains(['/', '?'])) {
        return to.to_owned();
    }
    let (scheme, rest) = from.split_once("://").unwrap_or(("https", from));
    if to.starts_with("//") {
        return format!("{scheme}:{to}");
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (server, path) = rest.split_at(end);
    let path = path.split('?').next().unwrap_or_default();
    match to.chars().next() {
        None => format!("{scheme}://{rest}"),
        Some('/') => format!("{scheme}://{server}{to}"),
        Some('?') => format!("{scheme}://{server}{path}{to}"),
        // curl takes the dots of a path away itself.
        Some(_) => {
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
            format!("{scheme}://{server}{folder}/{to}")
        }
    }
}

/// What an answer says before its body.
#[derive(Debug, Default, PartialEq, Eq)]
struct Head {
    status: u16,
    location: Option<String>,
    /// The first byte of the part that it has of a file, and the one after its last.
    part: Option<(u64, u64)>,
    /// What stands between the parts, when it has several.
    boundary: Option<String>,
}

impl Head {
    /// Reads the last head of `output`, up to its body. A server may say first that it goes on,
    /// and a proxy that it wants to know the user, which curl answers. `None` when nothing was
    /// said.
    fn read(output: &mut impl BufRead) -> Result<Option<Head>, String> {
        let mut left = LONGEST_HEAD;
        let mut last = None;
        loop {
            let Some(head) = Head::read_one(output, &mut left)? else {
                return Ok(last);
            };
            let is_first = head.status < 200 || matches!(head.status, 401 | 407);
            if !is_first {
                return Ok(Some(head));
            }
            last = Some(head);
            // The body of one that curl answered is not there, so another head may come next.
            let next = output.fill_buf().map_err(|why| why.to_string())?;
            if !next.starts_with(b"HTTP/") {
                return Ok(last);
            }
        }
    }

    fn read_one(output: &mut impl BufRead, left: &mut usize) -> Result<Option<Head>, String> {
        let mut line = || -> Result<Vec<u8>, String> {
            let mut line = Vec::new();
            let read = (&mut *output)
                .take(*left as u64)
                .read_until(b'\n', &mut line)
                .map_err(|why| why.to_string())?;
            *left -= read;
            if read > 0 && line.last() != Some(&b'\n') {
                return Err("the server's answer has no end of its head".into());
            }
            Ok(line)
        };
        let first = line()?;
        if first.is_empty() {
            return Ok(None);
        }
        let first = String::from_utf8_lossy(&first);
        let status = first
            .strip_prefix("HTTP/")
            .and_then(|rest| rest.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .ok_or("the server gave no status")?;
        let mut head = Head {
            status,
            ..Head::default()
        };
        loop {
            let field = line()?;
            if field.is_empty() {
                return Err("the server's answer ended in its head".into());
            }
            let field = String::from_utf8_lossy(&field);
            let field = field.trim();
            if field.is_empty() {
                return Ok(Some(head));
            }
            if let Some((name, value)) = field.split_once(':') {
                if name.eq_ignore_ascii_case("location") {
                    head.location = Some(value.trim().to_owned());
                }
                if name.eq_ignore_ascii_case("content-range") {
                    head.part = part_of(value.trim());
                }
                if name.eq_ignore_ascii_case("content-type") {
                    head.boundary = boundary_of(value.trim());
                }
            }
        }
    }
}

/// What `multipart/byteranges; boundary=it` says stands between the parts.
fn boundary_of(value: &str) -> Option<String> {
    let mut words = value.split(';').map(str::trim);
    let kind = words.next()?;
    if !kind.eq_ignore_ascii_case("multipart/byteranges") {
        return None;
    }
    words.find_map(|word| {
        let (name, value) = word.split_once('=')?;
        let is_it = name.eq_ignore_ascii_case("boundary");
        is_it.then(|| value.trim_matches('"').to_owned())
    })
}

/// The part that `bytes 0-9/20` says.
fn part_of(value: &str) -> Option<(u64, u64)> {
    let part = value.strip_prefix("bytes")?.split('/').next()?.trim();
    let (first, last) = part.split_once('-')?;
    Some((
        first.parse().ok()?,
        last.parse::<u64>().ok()?.checked_add(1)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "https://dsx.invalid/releases/file";

    fn has(words: &[String], pair: [&str; 2]) -> bool {
        words.windows(2).any(|two| two == pair)
    }

    #[test]
    fn fr14_a_download_goes_the_way_the_host_says_and_checks_who_answers() {
        let policy = Policy::DOWNLOAD;
        let direct = arguments(FILE, "DSX/1", &policy, None, Some(&Way::Direct));
        assert_eq!(direct[0], "--disable", "only the first word can say it");
        assert!(has(&direct, ["--proto", "=https"]));
        assert!(has(&direct, ["--user-agent", "DSX/1"]));
        assert!(has(&direct, ["--", FILE]));
        for never in ["--insecure", "-k", "--location", "-L", "--proxy", "--range"] {
            assert!(!direct.iter().any(|word| word == never), "{never}");
        }

        let proxy = Way::Http("proxy.example".into(), 8080);
        let through = arguments(FILE, "DSX/1", &policy, Some("7-".into()), Some(&proxy));
        assert!(has(&through, ["--proxy", "http://proxy.example:8080"]));
        assert!(has(&through, ["--proxy-user", ":"]));
        assert!(through.contains(&"--proxy-anyauth".to_owned()));
        assert!(has(&through, ["--range", "7-"]));
        let socks = Way::Socks("fd00::1".into(), 1080);
        let through = arguments(FILE, "DSX/1", &policy, None, Some(&socks));
        assert!(has(&through, ["--proxy", "socks5h://[fd00::1]:1080"]));
    }

    #[test]
    fn fr36_a_document_is_read_over_https_from_its_address_alone_and_in_time() {
        let policy = Policy::document(1024);
        assert!(policy.https_only && !policy.follow_redirects);
        assert_eq!((policy.limit, policy.again), (Some(1024), 0));
        let words = arguments(FILE, "DSX/1", &policy, None, None);
        assert!(has(&words, ["--max-time", "20"]));
        assert!(has(&words, ["--connect-timeout", "10"]));
        for refused in ["http://bank.example/a.json", "/etc/passwd", "ftp://a/b"] {
            let why = Web::new("DSX/1")
                .get(refused, &policy, &mut Vec::new())
                .unwrap_err();
            assert!(why.contains("not an https address"), "{why}");
        }
    }

    #[test]
    fn fr14_a_url_that_looks_like_an_option_is_never_one() {
        let words = arguments("--output=/a", "DSX/1", &Policy::DOWNLOAD, None, None);
        assert_eq!(words[words.len() - 2..], ["--", "--output=/a"]);
        let mut out = Vec::new();
        assert!(Web::new("DSX/1").fetch("--output=/a", &mut out).is_err());
        assert!(Web::new("DSX/1").fetch("ftp://a/b", &mut out).is_err());
    }

    #[test]
    fn x_fr36_several_parts_are_asked_for_by_one_curl() {
        let proxy = Way::Http("proxy.example".into(), 8080);
        let what = What::Parts(&[&[0..10, 40..50], &[20..21, 30..32]]);
        let url = "https://dsx.invalid/a\"b\\c";
        let asked = questions(
            url,
            "DSX/1",
            &Policy::DOWNLOAD,
            &what,
            Some(&proxy),
            &["--own"],
        );
        let text = settings(&asked).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[..2], ["fail-early", "own"]);
        let next = lines.iter().position(|line| *line == "next").unwrap();
        let (first, second) = (&lines[..next], &lines[next + 1..]);
        assert!(
            first.contains(&"range = \"0-9,40-49\"") && second.contains(&"range = \"20-20,30-31\"")
        );
        for each in [first, second] {
            for line in [
                "url = \"https://dsx.invalid/a\\\"b\\\\c\"",
                "proto = \"=https\"",
                "proxy = \"http://proxy.example:8080\"",
                "proxy-user = \":\"",
                "include",
                "silent",
            ] {
                assert!(each.contains(&line), "{line} in {each:?}");
            }
        }
        let broken = questions(
            "https://a/\nurl = b",
            "DSX/1",
            &Policy::DOWNLOAD,
            &what,
            None,
            &[],
        );
        assert!(settings(&broken).is_err());
    }

    #[test]
    fn fr14_a_proxys_password_in_the_environment_stays_there() {
        let env = |name: &str| {
            (name == "https_proxy").then(|| "http://ana:secret@proxy.example:8080/".to_owned())
        };
        let proxy = Way::Http("proxy.example".into(), 8080);
        assert!(signs_in(&proxy, FILE, &env));
        assert!(!signs_in(&proxy, "http://dsx.invalid/", &env));
        assert!(!signs_in(&Way::Http("proxy.example".into(), 1), FILE, &env));
        assert!(!signs_in(&Way::Direct, FILE, &env));
        let plain = |_: &str| Some("http://proxy.example:8080".to_owned());
        assert!(!signs_in(&proxy, FILE, &plain));
    }

    #[test]
    fn fr14_the_address_a_server_sends_on_to_is_found() {
        let from = "https://a.example/one/two?x=1";
        for (to, at) in [
            (
                "https://b.example/f?u=http://c/#top",
                "https://b.example/f?u=http://c/",
            ),
            ("//b.example/f", "https://b.example/f"),
            ("/f?u=http://c/", "https://a.example/f?u=http://c/"),
            ("f", "https://a.example/one/f"),
            ("?y=2", "https://a.example/one/two?y=2"),
        ] {
            assert_eq!(join(from, to), at, "{to}");
        }
        assert_eq!(join("https://a.example", "f"), "https://a.example/f");
    }

    #[test]
    fn fr14_the_head_of_an_answer_ends_where_its_body_begins() {
        let read = |mut text: &[u8]| {
            let head = Head::read(&mut text);
            (head, text.to_vec())
        };
        let ok = Head {
            status: 200,
            ..Head::default()
        };
        let (head, body) = read(b"HTTP/1.1 200 OK\r\nA: b\r\n\r\nHTTP/ body");
        assert_eq!((head, &*body), (Ok(Some(ok)), &b"HTTP/ body"[..]));
        // A proxy that asked for the user, and a server that said to go on.
        let (head, body) = read(
            b"HTTP/1.1 407 Who\r\n\r\nHTTP/1.1 100 Continue\r\n\r\nHTTP/2 302 \r\nLocation: /f \r\n\r\n",
        );
        let moved = Head {
            status: 302,
            location: Some("/f".into()),
            ..Head::default()
        };
        assert_eq!((head, &*body), (Ok(Some(moved)), &b""[..]));
        let (head, body) = read(b"HTTP/1.1 407 Who\r\n\r\nwho are you");
        assert_eq!(head.unwrap().unwrap().status, 407);
        assert_eq!(body, b"who are you");
        let (head, _) =
            read(b"HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 5-9/20\r\n\r\n");
        assert_eq!(head.unwrap().unwrap().part, Some((5, 10)));
        for broken in ["bytes */20", "bytes 5", "5-9", "bytes 5-x/20", ""] {
            assert_eq!(part_of(broken), None, "{broken}");
        }
        assert_eq!(read(b"").0, Ok(None));
        assert!(read(b"<html>").0.is_err());
        assert!(read(b"HTTP/1.1 200 OK\r\nA: b\r\n").0.is_err());
        assert!(
            read(&[b"HTTP/1.1 200 ".to_vec(), vec![b'x'; LONGEST_HEAD]].concat())
                .0
                .is_err()
        );
    }
}
