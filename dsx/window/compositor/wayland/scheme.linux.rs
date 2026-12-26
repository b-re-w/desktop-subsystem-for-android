//! Whether the user has a dark desktop, as the desktop's settings portal says it, for the title
//! bars this process draws.

use dsx_base::dbus::{proxy, PORTAL, PORTAL_PATH};
use zbus::zvariant::{OwnedValue, Value};

use super::{Event, Events, State};
use crate::program_names::names;

const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const SCHEME: &str = "color-scheme";

/// Whether the desktop's `color-scheme` is dark.
fn is_dark(value: &OwnedValue) -> bool {
    let number = |value: &Value<'_>| value.downcast_ref::<u32>().ok();
    // `Read` puts the value in a variant of its own.
    let inner = value.downcast_ref::<Value<'_>>().ok();
    number(value).or_else(|| number(&inner?)) == Some(1)
}

/// Says to `events` whether the desktop is dark, now and whenever that changes, until the portal
/// goes away.
fn follow(events: &Events) -> Result<(), String> {
    let connection = zbus::blocking::Connection::session().map_err(|error| error.to_string())?;
    let settings = proxy(&connection, PORTAL, PORTAL_PATH.into(), SETTINGS)?;
    // Asked before the first read, so no change is missed in between.
    let changes = settings
        .receive_signal_with_args("SettingChanged", &[(0, APPEARANCE), (1, SCHEME)])
        .map_err(|error| error.to_string())?;
    let now: OwnedValue = settings
        .call("Read", &(APPEARANCE, SCHEME))
        .map_err(|error| error.to_string())?;
    events.send(Event::Dark(is_dark(&now)));
    for change in changes {
        let body = change.body();
        if let Ok((_, _, value)) = body.deserialize::<(String, String, OwnedValue)>() {
            events.send(Event::Dark(is_dark(&value)));
        }
    }
    Ok(())
}

impl State {
    /// Has the title bars of desktop apps follow the desktop's light or dark, from the first one
    /// this process draws. A desktop without the portal's setting is taken to be light, as apps
    /// take it.
    pub(crate) fn follow_scheme(&mut self) {
        if std::mem::replace(&mut self.follows_scheme, true) {
            return;
        }
        let events = self.events.clone();
        let started = std::thread::Builder::new()
            .name("dsx-scheme".into())
            .spawn(move || {
                if let Err(why) = follow(&events) {
                    names().log(&format!("title bars are light: {why}"));
                }
            });
        if let Err(why) = started {
            names().log(&format!("title bars are light: {why}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfr4_the_portals_answer_is_read_in_a_variant_and_out_of_one() {
        let owned = |value: Value<'_>| value.try_to_owned().unwrap();
        let answer = |number: u32| owned(Value::Value(Box::new(Value::from(number))));
        assert!(is_dark(&answer(1)) && is_dark(&owned(Value::from(1u32))));
        // No preference, light, and what is no number.
        for value in [answer(0), answer(2), owned(Value::from("dark"))] {
            assert!(!is_dark(&value));
        }
    }
}
