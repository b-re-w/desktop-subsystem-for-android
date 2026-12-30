//! Web links that apps in the guest open, which the host opens in the user's default browser. The check, the limit on
//! many at once and each host's way to open one are the core's ([`dsx_window::links`]).
//!
//! Only `http` and `https` links cross. Anything else is refused at each step (the agent, the
//! session and the window manager each check again), because the host hands the link to the
//! shell, and a shell given a file path or another scheme would run a program on the host.

use std::time::Duration;

use dsa_transport::{Connector, Stop};
pub use dsx_base::web_link::checked as web_url;
pub use dsx_window::links::{HostBrowser, LinkGate, LinkOpener, LINKS_PER_WINDOW, LINK_WINDOW};

use crate::follower::{Reconnect, ServiceStarts};
use crate::host_api::{HostApiClient, UNTIL_CLOSED};

/// The arguments that open DSA's settings on the Apps page with `package`'s row in view.
pub fn app_page_arguments(package: &str) -> [String; 4] {
    [
        "--page".into(),
        "apps".into(),
        "--app".into(),
        package.into(),
    ]
}

/// The argument that names the widget whose stack the widget the user picks joins.
pub const STACK_WITH_ARGUMENT: &str = "--stack-with";

/// The arguments that open DSA's settings on the Widgets page as the picker of a widget that
/// joins the stack of widget `stack_with`, as a widget's Create widget stack does.
pub fn widget_picker_arguments(stack_with: i32) -> [String; 4] {
    [
        "--page".into(),
        "widgets".into(),
        STACK_WITH_ARGUMENT.into(),
        stack_with.to_string(),
    ]
}

/// The widget `--stack-with` names in `args`: above 0, else None.
pub fn stack_with_of(args: &[String]) -> Option<i32> {
    let at = args.iter().position(|arg| arg == STACK_WITH_ARGUMENT)?;
    args.get(at + 1)?.parse().ok().filter(|id: &i32| *id > 0)
}

/// Starts the settings app `program` as the picker of a widget that joins the stack of widget
/// `stack_with` ([`widget_picker_arguments`]). It is not waited for; its process ID is returned.
pub fn open_widget_picker_with(program: &std::path::Path, stack_with: i32) -> Result<u32, String> {
    std::process::Command::new(program)
        .args(widget_picker_arguments(stack_with))
        .spawn()
        .map(|child| child.id())
        .map_err(|e| format!("could not start {}: {e}", program.display()))
}

/// Starts the settings app `program` on its Apps page with `package`'s row in view
/// ([`app_page_arguments`]). The program is the host's own; it is not waited for; its
/// process ID is returned.
pub fn open_app_page_with(program: &std::path::Path, package: &str) -> Result<u32, String> {
    std::process::Command::new(program)
        .args(app_page_arguments(package))
        .spawn()
        .map(|child| child.id())
        .map_err(|e| format!("could not start {}: {e}", program.display()))
}

/// How long a connection to the service may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Checks one link from Android and hands it to `opener`. A link that fails the check is
/// dropped and logged.
pub fn open_link(url: &str, opener: &mut dyn LinkOpener, log: &dyn Fn(&str)) {
    match web_url(url) {
        Ok(url) => {
            if let Err(why) = opener.open(url) {
                log(&format!("links: {why}"));
            }
        }
        Err(why) => log(&format!("links: dropped a link from Android: {why}")),
    }
}

/// Watches the links of the user's Android through `connector` and opens each with `opener`,
/// until `stop` is set. A lost connection is made again as [`Reconnect`] says, so a service
/// that is away wakes nothing until `starts` says it listens; a link that fails the check is
/// dropped and logged. Not being able to watch yet is logged once until a watch succeeds, so
/// an Android that is down does not fill the log.
pub fn follow(
    connector: &mut dyn Connector,
    starts: &mut dyn ServiceStarts,
    build: &str,
    opener: &mut dyn LinkOpener,
    stop: &Stop,
    log: &dyn Fn(&str),
) {
    let mut warned = false;
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let stream = HostApiClient::connect(connector, build, CONNECT_TIMEOUT)
            .and_then(|client| client.watch_links());
        let watched = stream.and_then(|stream| stream.closer().map(|closer| (stream, closer)));
        let (mut stream, closer) = match watched {
            Ok(watched) => {
                warned = false;
                watched
            }
            Err(why) => {
                if !warned {
                    log(&format!("links: cannot watch Android's links yet: {why}"));
                    warned = true;
                }
                continue;
            }
        };
        // The watch waits for the next link with no time limit; the stop ends it at once.
        let _closing = stop.close_on_stop(closer);
        loop {
            match stream.next(UNTIL_CLOSED) {
                Ok(None) => {}
                Ok(Some(url)) => open_link(&url, opener, log),
                Err(why) => {
                    if !stop.is_stopped() {
                        log(&format!("links: the watch of Android's links ended: {why}"));
                    }
                    break;
                }
            }
        }
        reach.ended();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr22_app_info_opens_the_settings_at_the_apps_page() {
        let package = "org.mozilla.firefox";
        assert_eq!(
            app_page_arguments(package),
            ["--page", "apps", "--app", package].map(String::from)
        );
    }

    #[test]
    fn fr12_create_widget_stack_opens_the_widget_picker_for_the_stack() {
        let args = widget_picker_arguments(42);
        assert_eq!(args, ["--page", "widgets", "--stack-with", "42"]);
        assert_eq!(stack_with_of(&args), Some(42));
        let bad =
            |args: &[&str]| stack_with_of(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(bad(&["--page", "widgets"]), None);
        assert_eq!(bad(&["--stack-with"]), None);
        assert_eq!(bad(&["--stack-with", "0"]), None);
        assert_eq!(bad(&["--stack-with", "-3"]), None);
        assert_eq!(bad(&["--stack-with", "x"]), None);
    }

    struct Recorder(Vec<String>, bool);

    impl LinkOpener for Recorder {
        fn open(&mut self, url: &str) -> Result<(), String> {
            self.0.push(url.to_string());
            if self.1 {
                Err("no browser".into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn fr9_a_link_is_checked_before_the_opener_sees_it() {
        let mut opener = Recorder(Vec::new(), false);
        let logged = std::cell::RefCell::new(Vec::new());
        let log = |line: &str| logged.borrow_mut().push(line.to_string());
        open_link(" https://example.com/a ", &mut opener, &log);
        open_link("file:///etc/passwd", &mut opener, &log);
        assert_eq!(opener.0, ["https://example.com/a"]);
        let logged = logged.into_inner();
        assert_eq!(logged.len(), 1);
        assert!(logged[0].starts_with("links: dropped a link from Android"));
    }

    #[test]
    fn fr9_an_opener_that_fails_is_logged_and_the_watch_goes_on() {
        let mut opener = Recorder(Vec::new(), true);
        let logged = std::cell::RefCell::new(Vec::new());
        let log = |line: &str| logged.borrow_mut().push(line.to_string());
        open_link("https://example.com/", &mut opener, &log);
        assert_eq!(logged.into_inner(), ["links: no browser"]);
    }

    #[test]
    fn fr9_a_settings_app_that_cannot_start_is_reported_with_its_path() {
        let missing = std::path::Path::new("/dsa-test/no-such-settings-app");
        let why = open_app_page_with(missing, "com.example.chat").unwrap_err();
        assert!(why.contains("no-such-settings-app"), "{why}");
    }
}
