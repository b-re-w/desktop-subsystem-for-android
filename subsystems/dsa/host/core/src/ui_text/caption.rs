//! What the title bar and the loading state of a task window say to a screen reader (the shared
//! core's words), and what the windows DSA shows while Android starts say, in each of the
//! languages DSA's own interface is shown in.
//!
//! The window that waits for Android names Android in the grammar of each language, and the
//! boot animation's window is DSA's own, so their words stay here.

use crate::ui_language::UiLanguage;

pub use dsx_base::ui_text::caption::*;
pub use dsx_window::compositor::caption_names::{back_name, caption_name};

/// What the window shown while an app waits for Android to start says of itself (its
/// accessible name), in `language`. The window shows the boot animation and no words, so a screen
/// reader still hears why the app has not opened yet.
pub fn starting_android(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Starting Android\u{2026}",
        UiLanguage::Korean => "Android를 시작하는 중\u{2026}",
        UiLanguage::Japanese => "Android を起動しています\u{2026}",
        UiLanguage::ChineseSimplified => "正在启动 Android\u{2026}",
        UiLanguage::ChineseTraditional => "正在啟動 Android\u{2026}",
        UiLanguage::Spanish => "Iniciando Android\u{2026}",
        UiLanguage::French => "Démarrage d'Android\u{2026}",
        UiLanguage::German => "Android wird gestartet\u{2026}",
        UiLanguage::PortugueseBrazil => "Iniciando o Android\u{2026}",
        UiLanguage::Russian => "Запуск Android\u{2026}",
        UiLanguage::Italian => "Avvio di Android\u{2026}",
        UiLanguage::Vietnamese => "Đang khởi động Android\u{2026}",
        UiLanguage::Indonesian => "Memulai Android\u{2026}",
        UiLanguage::Turkish => "Android başlatılıyor\u{2026}",
    }
}

/// The title of the window shown while an app waits for Android to start, in `language`: what
/// its title bar band, its taskbar or Dock item and the window switcher show. The window closes
/// when the app's own window opens, so it names neither the app nor its icon; it says that
/// Android is starting.
pub fn starting_android_title(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Starting Android",
        UiLanguage::Korean => "Android 시작 중",
        UiLanguage::Japanese => "Android を起動中",
        UiLanguage::ChineseSimplified => "正在启动 Android",
        UiLanguage::ChineseTraditional => "正在啟動 Android",
        UiLanguage::Spanish => "Iniciando Android",
        UiLanguage::French => "Démarrage d'Android",
        UiLanguage::German => "Android wird gestartet",
        UiLanguage::PortugueseBrazil => "Iniciando o Android",
        UiLanguage::Russian => "Запуск Android",
        UiLanguage::Italian => "Avvio di Android",
        UiLanguage::Vietnamese => "Đang khởi động Android",
        UiLanguage::Indonesian => "Memulai Android",
        UiLanguage::Turkish => "Android başlatılıyor",
    }
}

/// The name of the window that plays the boot animation on its own, opened from the settings
/// app's About page, in `language`: its title and what it says to a screen reader. It starts
/// nothing, so it does not say that Android is starting.
pub fn boot_animation_preview(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Boot animation",
        UiLanguage::Korean => "부팅 애니메이션",
        UiLanguage::Japanese => "起動アニメーション",
        UiLanguage::ChineseSimplified => "启动动画",
        UiLanguage::ChineseTraditional => "開機動畫",
        UiLanguage::Spanish => "Animación de arranque",
        UiLanguage::French => "Animation de démarrage",
        UiLanguage::German => "Startanimation",
        UiLanguage::PortugueseBrazil => "Animação de inicialização",
        UiLanguage::Russian => "Анимация загрузки",
        UiLanguage::Italian => "Animazione di avvio",
        UiLanguage::Vietnamese => "Hoạt ảnh khởi động",
        UiLanguage::Indonesian => "Animasi booting",
        UiLanguage::Turkish => "Açılış animasyonu",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(language: UiLanguage, what: &str, english: &str, text: &str) -> Option<String> {
        let tag = language.tag();
        if text.trim().is_empty() {
            return Some(format!("{what} is empty in {tag}"));
        }
        if text.contains(char::from_u32(0x2014).unwrap()) {
            return Some(format!("{what} has an em dash in {tag}"));
        }
        if language != UiLanguage::English && text == english {
            return Some(format!("{what} is still English in {tag}"));
        }
        None
    }

    #[test]
    fn fr7_boot_splash_keeps_saying_android_is_starting_to_screen_readers() {
        for language in UiLanguage::ALL {
            let name = starting_android(language);
            assert!(name.contains("Android"), "{language:?}: {name}");
            if let Some(wrong) = problem(
                language,
                "the starting window's name",
                starting_android(UiLanguage::English),
                name,
            ) {
                panic!("{wrong}");
            }
        }
    }

    #[test]
    fn fr17_boot_animation_preview_is_named_in_every_ui_language() {
        for language in UiLanguage::ALL {
            if let Some(wrong) = problem(
                language,
                "the boot animation window's name",
                boot_animation_preview(UiLanguage::English),
                boot_animation_preview(language),
            ) {
                panic!("{wrong}");
            }
        }
    }
}
