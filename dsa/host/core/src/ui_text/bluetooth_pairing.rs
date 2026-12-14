//! The words of the question a Bluetooth pairing that an Android app asked for is confirmed
//! with, in each of the languages the interface is shown in: the shared core's table, with the
//! bodies that name Android, which are DSA's own.

use crate::ui_language::UiLanguage;

pub use dsx_base::ui_text::bluetooth_pairing::{PairingBodies, PairingQuestionText};

/// The question's words in `language`.
pub fn pairing_question_text(language: UiLanguage) -> PairingQuestionText {
    dsx_base::ui_text::bluetooth_pairing::pairing_question_text(language, android_bodies(language))
}

/// The question's bodies in `language`, which say that an Android app asks.
fn android_bodies(language: UiLanguage) -> PairingBodies {
    let bodies = |consent, compare| PairingBodies { consent, compare };
    match language {
        UiLanguage::English => bodies(
            "An Android app wants to pair with this device.",
            "An Android app wants to pair with this device. Pair only if the device shows {code}.",
        ),
        UiLanguage::Korean => bodies(
            "Android 앱이 이 장치와 페어링하려고 합니다.",
            "Android 앱이 이 장치와 페어링하려고 합니다. 장치에 {code}이(가) 표시될 때만 페어링하세요.",
        ),
        UiLanguage::Japanese => bodies(
            "Android アプリがこのデバイスとペアリングしようとしています。",
            "Android アプリがこのデバイスとペアリングしようとしています。デバイスに {code} と表示されている場合のみペアリングしてください。",
        ),
        UiLanguage::ChineseSimplified => bodies(
            "一个 Android 应用想要与此设备配对。",
            "一个 Android 应用想要与此设备配对。仅当设备显示 {code} 时才进行配对。",
        ),
        UiLanguage::ChineseTraditional => bodies(
            "一個 Android 應用程式想要與此裝置配對。",
            "一個 Android 應用程式想要與此裝置配對。只有在裝置顯示 {code} 時才進行配對。",
        ),
        UiLanguage::Spanish => bodies(
            "Una aplicación de Android quiere emparejarse con este dispositivo.",
            "Una aplicación de Android quiere emparejarse con este dispositivo. Empareja solo si el dispositivo muestra {code}.",
        ),
        UiLanguage::French => bodies(
            "Une application Android veut s\u{2019}associer à cet appareil.",
            "Une application Android veut s\u{2019}associer à cet appareil. N\u{2019}associez que si l\u{2019}appareil affiche {code}.",
        ),
        UiLanguage::German => bodies(
            "Eine Android-App möchte sich mit diesem Gerät koppeln.",
            "Eine Android-App möchte sich mit diesem Gerät koppeln. Koppeln Sie nur, wenn das Gerät {code} anzeigt.",
        ),
        UiLanguage::PortugueseBrazil => bodies(
            "Um app Android quer emparelhar com este dispositivo.",
            "Um app Android quer emparelhar com este dispositivo. Emparelhe somente se o dispositivo mostrar {code}.",
        ),
        UiLanguage::Russian => bodies(
            "Приложение Android хочет создать пару с этим устройством.",
            "Приложение Android хочет создать пару с этим устройством. Создавайте пару, только если на устройстве показан код {code}.",
        ),
        UiLanguage::Italian => bodies(
            "Un\u{2019}app Android vuole associarsi a questo dispositivo.",
            "Un\u{2019}app Android vuole associarsi a questo dispositivo. Associa solo se il dispositivo mostra {code}.",
        ),
        UiLanguage::Vietnamese => bodies(
            "Một ứng dụng Android muốn ghép nối với thiết bị này.",
            "Một ứng dụng Android muốn ghép nối với thiết bị này. Chỉ ghép nối nếu thiết bị hiển thị {code}.",
        ),
        UiLanguage::Indonesian => bodies(
            "Aplikasi Android ingin menyandingkan dengan perangkat ini.",
            "Aplikasi Android ingin menyandingkan dengan perangkat ini. Sandingkan hanya jika perangkat menampilkan {code}.",
        ),
        UiLanguage::Turkish => bodies(
            "Bir Android uygulaması bu cihazla eşleşmek istiyor.",
            "Bir Android uygulaması bu cihazla eşleşmek istiyor. Yalnızca cihaz {code} gösteriyorsa eşleştirin.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_text::fill;

    #[test]
    fn fr26_every_language_asks_about_the_device_and_shows_the_code() {
        for language in UiLanguage::ALL {
            let text = pairing_question_text(language);
            assert!(text.heading.contains("{device}"), "{language:?}");
            assert!(text.compare.contains("{code}"), "{language:?}");
            assert!(!text.consent.contains("{code}"), "{language:?}");
            assert!(
                !text.pair.is_empty() && !text.cancel.is_empty(),
                "{language:?}"
            );
            for line in [
                text.heading,
                text.consent,
                text.compare,
                text.pair,
                text.cancel,
            ] {
                assert!(
                    !line.contains(char::from_u32(0x2014).unwrap()),
                    "{language:?}: an em dash"
                );
            }
        }
    }

    #[test]
    fn fr26_the_english_question_names_the_device_and_the_code() {
        let text = pairing_question_text(UiLanguage::English);
        assert_eq!(
            fill(text.heading, &[("device", "Belt")]),
            "Pair with \u{201c}Belt\u{201d}?"
        );
        assert!(fill(text.compare, &[("code", "123456")]).ends_with("shows 123456."));
    }
}
