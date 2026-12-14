//! The words of the question a Bluetooth pairing that a guest's app asked for is confirmed
//! with, in each of the languages the interface is shown in.
//!
//! The host asks once, in its own dialog, and the guest's side of the pairing then completes
//! without asking again. A device that only needs consent is asked about by name; one that
//! shows a code is asked about with the code, which the user compares with the device's.
//!
//! The question's bodies say who asks, the guest's app, and name the guest in the grammar of
//! each language (an article, a particle, a case), which no name put in as a value gets right.
//! So they are the subsystem's own words ([`PairingBodies`]), and this table holds the rest.

use crate::ui_language::UiLanguage;

/// The question's words in one language. The heading has `{device}`, the device's name; the
/// body that compares codes has `{code}`, the six digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingQuestionText {
    pub heading: &'static str,
    /// The body when the device only needs consent.
    pub consent: &'static str,
    /// The body when the user compares a code with the device's.
    pub compare: &'static str,
    pub pair: &'static str,
    pub cancel: &'static str,
}

/// The question's bodies in one language, which name the guest and so are the subsystem's own.
/// `compare` has `{code}`, the six digits; `consent` has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingBodies {
    /// The body when the device only needs consent.
    pub consent: &'static str,
    /// The body when the user compares a code with the device's.
    pub compare: &'static str,
}

/// The question's words in `language`, with the subsystem's `bodies` in that language.
pub fn pairing_question_text(language: UiLanguage, bodies: PairingBodies) -> PairingQuestionText {
    let words = |heading, pair, cancel| PairingQuestionText {
        heading,
        consent: bodies.consent,
        compare: bodies.compare,
        pair,
        cancel,
    };
    match language {
        UiLanguage::English => words("Pair with \u{201c}{device}\u{201d}?", "Pair", "Cancel"),
        UiLanguage::Korean => words(
            "\u{201c}{device}\u{201d}와(과) 페어링할까요?",
            "페어링",
            "취소",
        ),
        UiLanguage::Japanese => words(
            "「{device}」とペアリングしますか?",
            "ペアリング",
            "キャンセル",
        ),
        UiLanguage::ChineseSimplified => {
            words("要与\u{201c}{device}\u{201d}配对吗?", "配对", "取消")
        }
        UiLanguage::ChineseTraditional => words("要與「{device}」配對嗎?", "配對", "取消"),
        UiLanguage::Spanish => words(
            "¿Emparejar con \u{201c}{device}\u{201d}?",
            "Emparejar",
            "Cancelar",
        ),
        UiLanguage::French => words(
            "Associer \u{ab}\u{a0}{device}\u{a0}\u{bb}\u{a0}?",
            "Associer",
            "Annuler",
        ),
        UiLanguage::German => words(
            "Mit \u{201e}{device}\u{201c} koppeln?",
            "Koppeln",
            "Abbrechen",
        ),
        UiLanguage::PortugueseBrazil => words(
            "Emparelhar com \u{201c}{device}\u{201d}?",
            "Emparelhar",
            "Cancelar",
        ),
        UiLanguage::Russian => words(
            "Создать пару с \u{ab}{device}\u{bb}?",
            "Создать пару",
            "Отмена",
        ),
        UiLanguage::Italian => words("Associare \u{ab}{device}\u{bb}?", "Associa", "Annulla"),
        UiLanguage::Vietnamese => {
            words("Ghép nối với \u{201c}{device}\u{201d}?", "Ghép nối", "Hủy")
        }
        UiLanguage::Indonesian => words(
            "Sandingkan dengan \u{201c}{device}\u{201d}?",
            "Sandingkan",
            "Batal",
        ),
        UiLanguage::Turkish => words(
            "\u{201c}{device}\u{201d} ile eşleştirilsin mi?",
            "Eşleştir",
            "İptal",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_text::fill;

    /// Bodies for the tests, as a subsystem gives them.
    const BODIES: PairingBodies = PairingBodies {
        consent: "An app wants to pair with this device.",
        compare: "An app wants to pair with this device. Pair only if the device shows {code}.",
    };

    #[test]
    fn fr26_every_language_asks_about_the_device_with_two_buttons() {
        for language in UiLanguage::ALL {
            let text = pairing_question_text(language, BODIES);
            assert!(text.heading.contains("{device}"), "{language:?}");
            assert_eq!(
                (text.consent, text.compare),
                (BODIES.consent, BODIES.compare)
            );
            assert!(
                !text.pair.is_empty() && !text.cancel.is_empty(),
                "{language:?}"
            );
            for line in [text.heading, text.pair, text.cancel] {
                assert!(
                    !line.contains(char::from_u32(0x2014).unwrap()),
                    "{language:?}: an em dash"
                );
            }
        }
    }

    #[test]
    fn fr26_the_english_question_names_the_device() {
        let text = pairing_question_text(UiLanguage::English, BODIES);
        assert_eq!(
            fill(text.heading, &[("device", "Belt")]),
            "Pair with \u{201c}Belt\u{201d}?"
        );
        assert_eq!((text.pair, text.cancel), ("Pair", "Cancel"));
    }
}
