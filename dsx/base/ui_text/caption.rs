//! What the title bar and the loading state of a task window say to a screen reader, in each
//! of the languages the subsystem's own interface is shown in.
//!
//! The names follow the words the desktops use for their own caption buttons, so a user
//! hears what they hear everywhere else. The hosts read them for their accessibility
//! trees; none of them keeps a table of its own. Which button a name goes to is the window
//! layer's (its title bar's kinds of button).

use crate::ui_language::UiLanguage;

/// What the window says of itself (its item status) while its app opens: until the first
/// frame it shows only the splash, and a screen reader would otherwise read an empty window
/// with no hint that something is coming. `None` once the app shows.
pub fn loading_status(language: UiLanguage, loading: bool) -> Option<&'static str> {
    loading.then_some(match language {
        UiLanguage::English => "Opening the app",
        UiLanguage::Korean => "앱을 여는 중",
        UiLanguage::Japanese => "アプリを開いています",
        UiLanguage::ChineseSimplified => "正在打开应用",
        UiLanguage::ChineseTraditional => "正在開啟應用程式",
        UiLanguage::Spanish => "Abriendo la aplicación",
        UiLanguage::French => "Ouverture de l'application",
        UiLanguage::German => "App wird geöffnet",
        UiLanguage::PortugueseBrazil => "Abrindo o app",
        UiLanguage::Russian => "Открытие приложения",
        UiLanguage::Italian => "Apertura dell'app",
        UiLanguage::Vietnamese => "Đang mở ứng dụng",
        UiLanguage::Indonesian => "Membuka aplikasi",
        UiLanguage::Turkish => "Uygulama açılıyor",
    })
}

/// The title bar buttons' names in `language`, as the desktop names its own caption buttons:
/// Back, System menu, Minimize, Maximize, Restore and Close.
pub fn caption_names(language: UiLanguage) -> [&'static str; 6] {
    match language {
        UiLanguage::English => [
            "Back",
            "System menu",
            "Minimize",
            "Maximize",
            "Restore",
            "Close",
        ],
        UiLanguage::Korean => [
            "뒤로",
            "시스템 메뉴",
            "최소화",
            "최대화",
            "이전 크기로",
            "닫기",
        ],
        UiLanguage::Japanese => [
            "戻る",
            "システム メニュー",
            "最小化",
            "最大化",
            "元に戻す (縮小)",
            "閉じる",
        ],
        UiLanguage::ChineseSimplified => {
            ["返回", "系统菜单", "最小化", "最大化", "向下还原", "关闭"]
        }
        UiLanguage::ChineseTraditional => {
            ["返回", "系統功能表", "最小化", "最大化", "還原", "關閉"]
        }
        UiLanguage::Spanish => [
            "Atrás",
            "Menú del sistema",
            "Minimizar",
            "Maximizar",
            "Restaurar",
            "Cerrar",
        ],
        UiLanguage::French => [
            "Retour",
            "Menu système",
            "Réduire",
            "Agrandir",
            "Restaurer",
            "Fermer",
        ],
        UiLanguage::German => [
            "Zurück",
            "Systemmenü",
            "Minimieren",
            "Maximieren",
            "Wiederherstellen",
            "Schließen",
        ],
        UiLanguage::PortugueseBrazil => [
            "Voltar",
            "Menu do sistema",
            "Minimizar",
            "Maximizar",
            "Restaurar",
            "Fechar",
        ],
        UiLanguage::Russian => [
            "Назад",
            "Системное меню",
            "Свернуть",
            "Развернуть",
            "Восстановить",
            "Закрыть",
        ],
        UiLanguage::Italian => [
            "Indietro",
            "Menu di sistema",
            "Riduci a icona",
            "Ingrandisci",
            "Ripristina",
            "Chiudi",
        ],
        UiLanguage::Vietnamese => [
            "Quay lại",
            "Menu hệ thống",
            "Thu nhỏ",
            "Phóng to",
            "Khôi phục",
            "Đóng",
        ],
        UiLanguage::Indonesian => [
            "Kembali",
            "Menu sistem",
            "Minimalkan",
            "Maksimalkan",
            "Pulihkan",
            "Tutup",
        ],
        UiLanguage::Turkish => [
            "Geri",
            "Sistem menüsü",
            "Simge durumuna küçült",
            "Ekranı kapla",
            "Önceki boyut",
            "Kapat",
        ],
    }
}

/// What the loading item says in `language`.
pub fn loading_name(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Loading",
        UiLanguage::Korean => "불러오는 중",
        UiLanguage::Japanese => "読み込み中",
        UiLanguage::ChineseSimplified => "正在加载",
        UiLanguage::ChineseTraditional => "正在載入",
        UiLanguage::Spanish => "Cargando",
        UiLanguage::French => "Chargement",
        UiLanguage::German => "Wird geladen",
        UiLanguage::PortugueseBrazil => "Carregando",
        UiLanguage::Russian => "Загрузка",
        UiLanguage::Italian => "Caricamento",
        UiLanguage::Vietnamese => "Đang tải",
        UiLanguage::Indonesian => "Memuat",
        UiLanguage::Turkish => "Yükleniyor",
    }
}

/// The name of the accessibility action that scrolls an item onto the screen, in `language`.
pub fn show_on_screen(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Show on screen",
        UiLanguage::Korean => "화면에 표시",
        UiLanguage::Japanese => "画面に表示",
        UiLanguage::ChineseSimplified => "显示在屏幕上",
        UiLanguage::ChineseTraditional => "顯示在螢幕上",
        UiLanguage::Spanish => "Mostrar en pantalla",
        UiLanguage::French => "Afficher à l'écran",
        UiLanguage::German => "Auf dem Bildschirm anzeigen",
        UiLanguage::PortugueseBrazil => "Mostrar na tela",
        UiLanguage::Russian => "Показать на экране",
        UiLanguage::Italian => "Mostra sullo schermo",
        UiLanguage::Vietnamese => "Hiện trên màn hình",
        UiLanguage::Indonesian => "Tampilkan di layar",
        UiLanguage::Turkish => "Ekranda göster",
    }
}

/// What a window's title says after the app's own while an AI agent uses the app, in
/// `language`.
pub fn agent_mark(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "AI agent",
        UiLanguage::Korean => "AI 에이전트",
        UiLanguage::Japanese => "AI エージェント",
        UiLanguage::ChineseSimplified => "AI 智能体",
        UiLanguage::ChineseTraditional => "AI 代理程式",
        UiLanguage::Spanish => "Agente de IA",
        UiLanguage::French => "Agent IA",
        UiLanguage::German => "KI-Agent",
        UiLanguage::PortugueseBrazil => "Agente de IA",
        UiLanguage::Russian => "ИИ-агент",
        UiLanguage::Italian => "Agente IA",
        UiLanguage::Vietnamese => "Tác nhân AI",
        UiLanguage::Indonesian => "Agen AI",
        UiLanguage::Turkish => "Yapay zekâ aracısı",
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
    fn fr18_caption_buttons_are_named_in_every_ui_language() {
        for language in UiLanguage::ALL {
            let english = caption_names(UiLanguage::English);
            for (index, name) in caption_names(language).into_iter().enumerate() {
                if let Some(wrong) = problem(
                    language,
                    &format!("caption button {index}"),
                    english[index],
                    name,
                ) {
                    panic!("{wrong}");
                }
            }
            if let Some(wrong) = problem(
                language,
                "the loading status",
                loading_status(UiLanguage::English, true).unwrap(),
                loading_status(language, true).unwrap(),
            ) {
                panic!("{wrong}");
            }
            assert_eq!(loading_status(language, false), None);
            if let Some(wrong) = problem(
                language,
                "the AI agent mark",
                agent_mark(UiLanguage::English),
                agent_mark(language),
            ) {
                panic!("{wrong}");
            }
            if let Some(wrong) = problem(
                language,
                "the loading item",
                loading_name(UiLanguage::English),
                loading_name(language),
            ) {
                panic!("{wrong}");
            }
        }
    }

    #[test]
    fn fr18_the_wording_of_the_loading_state_is_unchanged() {
        assert_eq!(
            loading_status(UiLanguage::English, true),
            Some("Opening the app")
        );
        assert_eq!(loading_name(UiLanguage::Korean), "불러오는 중");
        assert_eq!(
            caption_names(UiLanguage::English),
            [
                "Back",
                "System menu",
                "Minimize",
                "Maximize",
                "Restore",
                "Close"
            ]
        );
    }
}
