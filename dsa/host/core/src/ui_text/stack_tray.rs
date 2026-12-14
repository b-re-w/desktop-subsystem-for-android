//! The words of DSA's own icon in the notification area (the shared core's table), with the
//! words that name DSA or Android, which are DSA's own: the product's name, the item that opens
//! DSA's settings app, the item that starts Android at sign-in, and the question's body.

use crate::ui_language::UiLanguage;

pub use dsx_base::ui_text::stack_tray::{StackTrayWords, TrayOwnWords};

/// The product's name, which leads the tooltip. It is a name, so it is not translated.
pub const PRODUCT: &str = "Desktop Subsystem for Android";

/// The icon's words in `language`.
pub fn stack_tray_words(language: UiLanguage) -> StackTrayWords {
    dsx_base::ui_text::stack_tray::stack_tray_words(
        language,
        TrayOwnWords {
            open_settings: open_settings(language),
            start_at_sign_in: start_at_sign_in(language),
            ask_body: ask_body(language),
        },
    )
}

/// The question's body, with `{count}`, the number of open app windows: they close, and Android
/// shuts down.
fn ask_body(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Every open app window ({count}) closes, and Android shuts down.",
        UiLanguage::Korean => "열린 앱 창 {count}개가 모두 닫히고 Android가 꺼집니다.",
        UiLanguage::Japanese => "開いているアプリ ウィンドウ ({count} 個) がすべて閉じ、Android が終了します。",
        UiLanguage::ChineseSimplified => "所有打开的应用窗口 ({count} 个) 都将关闭，Android 将关机。",
        UiLanguage::ChineseTraditional => "所有開啟的應用程式視窗 ({count} 個) 都會關閉，Android 將會關機。",
        UiLanguage::Spanish => "Se cerrarán todas las ventanas de aplicaciones abiertas ({count}) y Android se apagará.",
        UiLanguage::French => "Toutes les fenêtres d'applications ouvertes ({count}) vont se fermer et Android va s'éteindre.",
        UiLanguage::German => "Alle geöffneten App-Fenster ({count}) werden geschlossen, und Android wird heruntergefahren.",
        UiLanguage::PortugueseBrazil => "Todas as janelas de aplicativos abertas ({count}) serão fechadas, e o Android será desligado.",
        UiLanguage::Russian => "Все открытые окна приложений ({count}) закроются, и Android завершит работу.",
        UiLanguage::Italian => "Tutte le finestre delle app aperte ({count}) verranno chiuse e Android verrà spento.",
        UiLanguage::Vietnamese => "Mọi cửa sổ ứng dụng đang mở ({count}) sẽ đóng và Android sẽ tắt.",
        UiLanguage::Indonesian => "Semua jendela aplikasi yang terbuka ({count}) akan ditutup, dan Android akan dimatikan.",
        UiLanguage::Turkish => "Açık uygulama pencerelerinin tümü ({count}) kapanacak ve Android kapatılacak.",
    }
}

/// The menu item that opens DSA's settings app, as the settings app's own words have it.
fn open_settings(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Open DSA Settings…",
        UiLanguage::Korean => "DSA 설정 열기…",
        UiLanguage::Japanese => "DSA Settings を開く…",
        UiLanguage::ChineseSimplified => "打开 DSA Settings…",
        UiLanguage::ChineseTraditional => "打開 DSA 設定…",
        UiLanguage::Spanish => "Abrir Ajustes de DSA…",
        UiLanguage::French => "Ouvrir DSA Settings…",
        UiLanguage::German => "DSA Settings öffnen …",
        UiLanguage::PortugueseBrazil => "Abrir Ajustes do DSA…",
        UiLanguage::Russian => "Открыть Настройки DSA…",
        UiLanguage::Italian => "Apri Impostazioni DSA…",
        UiLanguage::Vietnamese => "Mở Cài đặt DSA…",
        UiLanguage::Indonesian => "Buka Pengaturan DSA…",
        UiLanguage::Turkish => "DSA Ayarları'nı aç…",
    }
}

/// The check item that turns starting Android at sign-in on or off.
fn start_at_sign_in(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => "Start Android at sign-in",
        UiLanguage::Korean => "로그인할 때 Android 시작",
        UiLanguage::Japanese => "サインイン時に Android を開始",
        UiLanguage::ChineseSimplified => "登录时启动 Android",
        UiLanguage::ChineseTraditional => "登入時啟動 Android",
        UiLanguage::Spanish => "Iniciar Android al iniciar sesión",
        UiLanguage::French => "Démarrer Android à l'ouverture de session",
        UiLanguage::German => "Android bei der Anmeldung starten",
        UiLanguage::PortugueseBrazil => "Iniciar o Android ao entrar",
        UiLanguage::Russian => "Запускать Android при входе в систему",
        UiLanguage::Italian => "Avvia Android all'accesso",
        UiLanguage::Vietnamese => "Khởi động Android khi đăng nhập",
        UiLanguage::Indonesian => "Mulai Android saat masuk",
        UiLanguage::Turkish => "Oturum açılınca Android'i başlat",
    }
}
