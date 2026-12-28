//! What the waiting window ([`super::boot_splash`]) says over the boot animation while Android's system is still on
//! its way to this computer: how much is left, how long that takes, and a button that gives the start up. When
//! nothing comes and nobody will say that it does again, another button has it tried once more.
//!
//! The window's size, its parts and when it opens and closes stay as they are. Without this it shows the animation
//! alone, as for every later start.
//!
//! What is said, where it is and what a press does is the same on every host. A host that draws the window itself
//! lays the pixels of a [`DrawnNote`] over its frame, and gives it the text as coverage from its own fonts. One with
//! controls of its desktop's puts those where [`layout`] says.

use dsa_transport::Connector;
use dsx_process::getting::{Away, Getting};
use dsx_window::widget_windows::paint::Canvas;
use std::time::Duration;

use super::caption::{scaled, CaptionPalette};
use crate::host_api::{GiveUp, HostApiClient};
use crate::ui_language::UiLanguage;
use crate::ui_text::starting_note::words;

/// What the user may choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The app is not opened. What came of Android stays.
    Cancel,
    /// What does not come is asked for once more.
    Retry,
}

/// Does what the user chose. Giving up ends the wait of this app alone, through `gives_up`: Android goes on starting
/// for whoever else waits for it. What is asked for once more is asked for through the service that `connect` reaches,
/// on a thread of its own, as the window waits for nobody's answer. `log` hears why that did not work.
pub fn answer(
    choice: Choice,
    gives_up: &GiveUp,
    connect: impl FnOnce() -> Box<dyn Connector> + Send + 'static,
    build: &'static str,
    log: fn(&str),
) {
    if choice == Choice::Cancel {
        return gives_up.give_up();
    }
    let asks = move || {
        let mut connector = connect();
        let client = HostApiClient::connect(&mut *connector, build, Duration::from_secs(5));
        if let Err(why) = client.and_then(|mut client| client.start_for_app()) {
            log(&format!(
                "the rest of Android's system is not asked for again: {why}"
            ));
        }
    };
    let asked = std::thread::Builder::new()
        .name("dsa-starting-again".into())
        .spawn(asks);
    if let Err(why) = asked {
        log(&format!(
            "the rest of Android's system is not asked for again: {why}"
        ));
    }
}

/// What is said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub line: String,
    /// The buttons, from left to right.
    pub choices: Vec<(Choice, &'static str)>,
}

fn size(bytes: u64) -> String {
    // Rounded up: something is still to come.
    match bytes.div_ceil(1 << 20) {
        mb @ 0..1024 => format!("{mb} MB"),
        mb => format!("{:.1} GB", mb as f64 / 1024.0),
    }
}

/// What is said of `getting`. `None` while nothing is known of how much is to come, and with nothing on its way.
pub fn note(getting: Option<Getting>, language: UiLanguage) -> Option<Note> {
    let getting = getting?;
    let words = words(language);
    let left = getting.left?;
    let time = getting.seconds.map(|seconds| match seconds {
        // No more exact than such a guess is.
        0..=50 => words
            .seconds
            .replace("{0}", &(seconds.div_ceil(10).max(1) * 10).to_string()),
        _ => words
            .minutes
            .replace("{0}", &seconds.div_ceil(60).to_string()),
    });
    let line = match (getting.away, time) {
        (None, None) => words.coming.to_owned(),
        (None, Some(time)) => words.coming_in.replace("{1}", &time),
        (Some(Away::Connection), _) => words.no_connection.to_owned(),
        (Some(Away::Server), _) => words.no_server.to_owned(),
        (Some(Away::Room), _) => words.no_room.to_owned(),
    };
    let mut choices = vec![(Choice::Cancel, words.cancel)];
    // With a connection again it goes on by itself.
    if matches!(getting.away, Some(Away::Server | Away::Room)) {
        choices.insert(0, (Choice::Retry, words.retry));
    }
    Some(Note {
        line: line.replace("{0}", &size(left)),
        choices,
    })
}

impl Note {
    /// What a screen reader says of it in a window that has no controls of its desktop's: with the keys that choose.
    pub fn accessible_name(&self) -> String {
        let key = |choice| match choice {
            Choice::Cancel => "Esc",
            Choice::Retry => "Enter",
        };
        let named = |(choice, name): &(Choice, &str)| format!("{name} ({})", key(*choice));
        let choices: Vec<String> = self.choices.iter().map(named).collect();
        format!("{}. {}", self.line, choices.join(", "))
    }

    /// What the key for giving up or for trying again chooses, where the button is there.
    pub fn by_key(&self, choice: Choice) -> Option<Choice> {
        self.choices
            .iter()
            .any(|(one, _)| *one == choice)
            .then_some(choice)
    }
}

/// A rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Place {
    fn has(&self, (x, y): (i32, i32)) -> bool {
        let is_in = |at: i32, start: u32, long: u32| {
            u32::try_from(at).is_ok_and(|at| (start..start + long).contains(&at))
        };
        is_in(x, self.x, self.width) && is_in(y, self.y, self.height)
    }
}

/// Where the parts are in a window, in its pixels: under the middle of the animation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteLayout {
    /// What is behind the text and the buttons, so that both can be read over any part of the animation.
    pub panel: Place,
    pub line: Place,
    pub buttons: Vec<(Choice, Place)>,
}

/// In DIPs: the panel, its distance from the window's bottom, the line's height, and the buttons.
const PANEL: (u32, u32) = (440, 76);
const UNDER: u32 = 14;
const LINE: u32 = 28;
const BUTTON: (u32, u32) = (132, 30);
const BETWEEN: u32 = 8;

/// The layout in a window of `window` pixels on a monitor of `dpi`.
pub fn layout(window: (u32, u32), dpi: u32, note: &Note) -> NoteLayout {
    let px = |dip: u32| scaled(dip, dpi);
    let width = px(PANEL.0).min(window.0);
    let panel = Place {
        x: (window.0 - width) / 2,
        y: window.1.saturating_sub(px(PANEL.1 + UNDER)),
        width,
        height: px(PANEL.1).min(window.1),
    };
    let inside = px(BETWEEN);
    let count = note.choices.len() as u32;
    let all = count * px(BUTTON.0) + count.saturating_sub(1) * inside;
    let mut x = panel.x + panel.width.saturating_sub(all) / 2;
    let y = (panel.y + panel.height).saturating_sub(px(BUTTON.1) + inside);
    let buttons = note.choices.iter().map(|(choice, _)| {
        let place = Place {
            x,
            y,
            width: px(BUTTON.0),
            height: px(BUTTON.1),
        };
        x += place.width + inside;
        (*choice, place)
    });
    NoteLayout {
        buttons: buttons.collect(),
        line: Place {
            x: panel.x + inside,
            y: panel.y + px(4),
            width: panel.width.saturating_sub(2 * inside),
            height: px(LINE),
        },
        panel,
    }
}

/// What the pixels were made from.
#[derive(Debug, Clone, PartialEq)]
struct Made {
    layout: NoteLayout,
    dpi: u32,
    background: [u8; 3],
    palette: CaptionPalette,
    hovered: Option<Choice>,
    pressed: Option<Choice>,
}

/// The text `text` as coverage in a box of so many pixels, one byte for each, from its left edge and in the middle of
/// its height.
pub type Mask<'a> = &'a mut dyn FnMut(&str, (u32, u32)) -> Option<Vec<u8>>;

/// What is said, as a window that draws itself shows it, and what the pointer does with it.
#[derive(Debug, Default)]
pub struct DrawnNote {
    note: Option<Note>,
    layout: Option<NoteLayout>,
    hovered: Option<Choice>,
    pressed: Option<Choice>,
    made: Option<Made>,
    pixels: Vec<u8>,
    generation: u64,
}

impl DrawnNote {
    /// Says `note` from now on. Whether that is another than before.
    pub fn say(&mut self, note: Option<Note>) -> bool {
        if self.note == note {
            return false;
        }
        self.note = note;
        self.made = None;
        self.layout = None;
        true
    }

    pub fn note(&self) -> Option<&Note> {
        self.note.as_ref()
    }

    /// The button at a point of the window.
    pub fn at(&self, point: (i32, i32)) -> Option<Choice> {
        let buttons = &self.layout.as_ref()?.buttons;
        let found = buttons.iter().find(|(_, place)| place.has(point));
        found.map(|(choice, _)| *choice)
    }

    /// The pointer is at `point`, or over no part of the window. Whether that changes what is shown.
    pub fn hover(&mut self, point: Option<(i32, i32)>) -> bool {
        let now = point.and_then(|point| self.at(point));
        std::mem::replace(&mut self.hovered, now) != now
    }

    /// A press at `point`. Whether it is one of a button's.
    pub fn press(&mut self, point: (i32, i32)) -> bool {
        self.pressed = self.at(point);
        self.pressed.is_some()
    }

    /// The press ended at `point`: a button that was pressed and is let go over itself is chosen.
    pub fn release(&mut self, point: Option<(i32, i32)>) -> Option<Choice> {
        let pressed = self.pressed.take()?;
        (point.and_then(|point| self.at(point)) == Some(pressed)).then_some(pressed)
    }

    /// Whether a button is held down.
    pub fn is_pressed(&self) -> bool {
        self.pressed.is_some()
    }

    /// Makes the pixels anew when something of them is another, for a window of `window` pixels whose animation has
    /// `background` behind it.
    pub fn refresh(
        &mut self,
        window: (u32, u32),
        dpi: u32,
        background: [u8; 3],
        palette: &CaptionPalette,
        mask: Mask<'_>,
    ) {
        let Some(note) = &self.note else {
            return;
        };
        let layout = layout(window, dpi, note);
        let made = Made {
            layout: layout.clone(),
            dpi,
            background,
            palette: *palette,
            hovered: self.hovered,
            pressed: self.pressed,
        };
        if self.made.as_ref() == Some(&made) {
            return;
        }
        self.pixels = paint(note, &made, mask);
        self.generation += 1;
        self.made = Some(made);
        self.layout = Some(layout);
    }

    /// The pixels, as rows of premultiplied BGRA, and where in the window they go. The number is another whenever the
    /// pixels are.
    pub fn drawn(&self) -> Option<(&[u8], Place, u64)> {
        let layout = self.layout.as_ref()?;
        (!self.pixels.is_empty()).then_some((&self.pixels[..], layout.panel, self.generation))
    }
}

fn paint(note: &Note, made: &Made, mask: Mask<'_>) -> Vec<u8> {
    let Made {
        layout,
        dpi,
        background,
        palette,
        hovered,
        pressed,
    } = made;
    let panel = layout.panel;
    let (width, height) = (panel.width as usize, panel.height as usize);
    let mut pixels = vec![0; width * height * 4];
    let mut canvas = Canvas {
        width,
        height,
        pixels: &mut pixels,
    };
    let px = |dip: u32| scaled(dip, *dpi) as f32;
    let [r, g, b] = background.map(u32::from);
    // A high contrast theme has its own, with nothing seen through it.
    let behind = match palette.rest >> 24 {
        0 => 0xE000_0000 | r << 16 | g << 8 | b,
        _ => palette.rest,
    };
    canvas.fill_rounded(0.0, 0.0, width as f32, height as f32, px(8), behind);
    write(
        &mut canvas,
        panel,
        layout.line,
        &note.line,
        palette.glyph,
        mask,
    );
    for ((choice, name), (_, place)) in note.choices.iter().zip(&layout.buttons) {
        let is = |one: &Option<Choice>| *one == Some(*choice);
        let (fill, glyph) = match (is(pressed), is(hovered)) {
            (true, _) => (palette.pressed, palette.glyph_highlighted),
            (_, true) => (palette.hover, palette.glyph_highlighted),
            _ => (palette.rest, palette.glyph),
        };
        let at = (
            (place.x - panel.x) as f32,
            (place.y - panel.y) as f32,
            place.width as f32,
            place.height as f32,
        );
        canvas.fill_rounded(at.0, at.1, at.2, at.3, px(4), fill);
        // As faint an edge as the text of a window that is not the active one.
        canvas.stroke_rounded(at, px(4), px(1).max(1.0), palette.glyph_inactive);
        write(&mut canvas, panel, *place, name, glyph, mask);
    }
    pixels
}

/// Writes `text` in the middle of `place`.
fn write(
    canvas: &mut Canvas<'_>,
    panel: Place,
    place: Place,
    text: &str,
    color: u32,
    mask: Mask<'_>,
) {
    let Some(mask) = mask(text, (place.width, place.height)) else {
        return;
    };
    let width = place.width as usize;
    if width == 0 || mask.len() < width * place.height as usize {
        return;
    }
    // It begins at the left. So what is free at the right goes to both sides.
    let used = mask
        .chunks_exact(width)
        .filter_map(|row| row.iter().rposition(|cover| *cover > 0))
        .max();
    let shift = (width - used.map_or(width, |last| last + 1)) / 2;
    let (left, top) = ((place.x - panel.x) as usize, (place.y - panel.y) as usize);
    for (y, row) in mask.chunks_exact(width).enumerate() {
        for (x, cover) in row.iter().enumerate().filter(|(_, cover)| **cover > 0) {
            let (x, y) = (left + shift + x, top + y);
            if x < canvas.width && y < canvas.height {
                canvas.blend(x, y, color, f32::from(*cover) / 255.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::boot_splash::{window_size, WINDOW_DIP};
    use crate::compositor::caption::CaptionTone;

    fn getting(away: Option<Away>, seconds: Option<u32>) -> Option<Getting> {
        Some(Getting {
            left: Some((300 << 20) + 1),
            seconds,
            away,
        })
    }

    #[test]
    fn x_fr37_every_language_says_what_is_left_how_long_it_takes_and_how_to_give_up() {
        for language in UiLanguage::ALL {
            let say = |away, seconds| note(getting(away, seconds), language).unwrap();
            let mut lines = vec![
                say(None, None).line,
                say(None, Some(31)).line,
                say(None, Some(61)).line,
                say(Some(Away::Connection), None).line,
                say(Some(Away::Server), None).line,
                say(Some(Away::Room), None).line,
            ];
            assert!(lines[1].contains("40") && lines[2].contains('2'));
            for line in &lines {
                assert!(line.contains("301 MB") && !line.contains('{'), "{line}");
            }
            lines.sort();
            lines.dedup();
            assert_eq!(lines.len(), 6, "{language:?}");
            // One that goes on by itself has nothing to try again.
            for (away, count) in [
                (None, 1),
                (Some(Away::Connection), 1),
                (Some(Away::Server), 2),
                (Some(Away::Room), 2),
            ] {
                let note = say(away, None);
                assert_eq!(note.choices.len(), count);
                assert_eq!(note.choices.last().unwrap().0, Choice::Cancel);
                assert_eq!(note.by_key(Choice::Retry).is_some(), count == 2);
                assert!(note.accessible_name().contains("Esc"));
            }
        }
        assert_eq!(note(None, UiLanguage::English), None);
        assert_eq!(note(Some(Getting::default()), UiLanguage::English), None);
    }

    #[test]
    fn x_fr37_what_is_said_is_in_the_window_under_its_middle_at_every_scale() {
        let note = note(getting(Some(Away::Server), None), UiLanguage::German).unwrap();
        for dpi in [96, 120, 144, 192, 288] {
            let window = window_size(dpi);
            let at = layout(window, dpi, &note);
            assert!(at.panel.y > window.1 / 2 && at.panel.y + at.panel.height < window.1);
            assert_eq!(at.buttons.len(), 2);
            for place in at.buttons.iter().map(|(_, place)| place).chain([&at.line]) {
                assert!(place.x >= at.panel.x && place.y >= at.panel.y);
                assert!(place.x + place.width <= at.panel.x + at.panel.width);
                assert!(place.y + place.height <= at.panel.y + at.panel.height);
            }
            assert!(at.line.y + at.line.height <= at.buttons[0].1.y);
            assert!(at.buttons[0].1.x + at.buttons[0].1.width < at.buttons[1].1.x);
        }
    }

    #[test]
    fn x_fr37_a_button_is_chosen_where_it_is_pressed_and_let_go() {
        let mut drawn = DrawnNote::default();
        let palette = CaptionPalette::of(CaptionTone::DarkGlyphs);
        let refresh = |drawn: &mut DrawnNote| {
            drawn.refresh(WINDOW_DIP, 96, [255; 3], &palette, &mut |_, (w, h)| {
                Some(vec![255; (w * h) as usize])
            })
        };
        refresh(&mut drawn);
        assert!(drawn.drawn().is_none(), "nothing is said");
        let say = note(getting(None, None), UiLanguage::English);
        assert!(drawn.say(say.clone()) && !drawn.say(say));
        refresh(&mut drawn);
        let place = layout(WINDOW_DIP, 96, drawn.note().unwrap()).buttons[0].1;
        let inside = ((place.x + 5) as i32, (place.y + 5) as i32);
        let outside = (5, 5);
        let first = drawn.drawn().unwrap().2;
        refresh(&mut drawn);
        assert_eq!(drawn.drawn().unwrap().2, first, "nothing is drawn again");
        assert!(drawn.hover(Some(inside)) && !drawn.hover(Some(inside)));
        refresh(&mut drawn);
        let (pixels, panel, number) = drawn.drawn().unwrap();
        assert_eq!(pixels.len() as u32, panel.width * panel.height * 4);
        assert!(number > first);
        assert!(!drawn.press(outside));
        assert_eq!(drawn.release(Some(inside)), None);
        assert!(drawn.press(inside));
        assert_eq!(drawn.release(Some(outside)), None);
        assert!(drawn.press(inside));
        assert_eq!(drawn.release(Some(inside)), Some(Choice::Cancel));
        // It goes as all is there.
        assert!(drawn.say(None));
        assert!(drawn.drawn().is_none() && drawn.at(inside).is_none());
    }
}
