//! The words of the subsystem's own icon in the notification area: its tooltip and the menu's
//! first line, which name the state the guest is in, its menu items ([Stop all], [Start] and
//! [Open settings]) and the question asked before [Stop all] closes open app windows, in each
//! of the languages the interface is shown in.
//!
//! The words that name the guest or the subsystem (the item that opens the subsystem's settings
//! app, the item that starts the guest at sign-in, and the question's body, which says the guest
//! shuts down) carry the name in the grammar of each language (an article, a particle, a case),
//! which no name put in as a value gets right. So they are the subsystem's own words
//! ([`TrayOwnWords`]), and this table holds the rest.

use crate::ui_language::UiLanguage;

/// The icon's words in one language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackTrayWords {
    /// The menu item that closes every app window, shuts the guest down and ends the window
    /// manager and the renderer.
    pub stop_all: &'static str,
    /// The menu item that brings them back.
    pub start: &'static str,
    /// The menu item that opens the settings app.
    pub open_settings: &'static str,
    /// The check item that says, and turns on or off, whether the guest starts when the user
    /// signs in.
    pub start_at_sign_in: &'static str,
    pub stopped: &'static str,
    pub starting: &'static str,
    pub active: &'static str,
    pub dozing: &'static str,
    pub frozen: &'static str,
    pub stalled: &'static str,
    pub stopping: &'static str,
    /// The state while the service cannot be reached.
    pub unreachable: &'static str,
    /// The question's heading.
    pub ask_title: &'static str,
    /// The question's body, with `{count}`, the number of open app windows.
    pub ask_body: &'static str,
    pub cancel: &'static str,
}

/// The icon's words in one language that name the guest or the subsystem, and so are the
/// subsystem's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayOwnWords {
    /// The menu item that opens the subsystem's settings app, as that app's own words have it.
    pub open_settings: &'static str,
    /// The check item that turns starting the guest at sign-in on or off.
    pub start_at_sign_in: &'static str,
    /// The question's body, with `{count}`, the number of open app windows.
    pub ask_body: &'static str,
}

/// The icon's words in `language`, with the subsystem's `own` words in that language.
pub fn stack_tray_words(language: UiLanguage, own: TrayOwnWords) -> StackTrayWords {
    let words =
        |stop_all,
         start,
         [stopped, starting, active, dozing, frozen, stalled, stopping, unreachable]: [&'static str;
             8],
         ask_title,
         cancel| StackTrayWords {
            stop_all,
            start,
            open_settings: own.open_settings,
            start_at_sign_in: own.start_at_sign_in,
            stopped,
            starting,
            active,
            dozing,
            frozen,
            stalled,
            stopping,
            unreachable,
            ask_title,
            ask_body: own.ask_body,
            cancel,
        };
    match language {
        UiLanguage::English => words(
            "Stop all",
            "Start",
            [
                "Stopped",
                "Starting",
                "Running",
                "Idle",
                "Frozen",
                "Not responding",
                "Stopping",
                "The service cannot be reached",
            ],
            "Stop all?",
            "Cancel",
        ),
        UiLanguage::Korean => words(
            "전체 종료",
            "시작",
            [
                "꺼짐",
                "시작하는 중",
                "실행 중",
                "대기 중",
                "일시 중지됨",
                "응답 없음",
                "끄는 중",
                "서비스에 연결할 수 없음",
            ],
            "전체 종료할까요?",
            "취소",
        ),
        UiLanguage::Japanese => words(
            "すべて終了",
            "開始",
            [
                "停止済み",
                "起動しています",
                "実行中",
                "待機中",
                "一時停止中",
                "応答なし",
                "停止しています",
                "サービスに接続できません",
            ],
            "すべて終了しますか?",
            "キャンセル",
        ),
        UiLanguage::ChineseSimplified => words(
            "全部退出",
            "启动",
            [
                "已停止",
                "正在启动",
                "正在运行",
                "空闲",
                "已冻结",
                "无响应",
                "正在停止",
                "无法连接到服务",
            ],
            "要全部退出吗?",
            "取消",
        ),
        UiLanguage::ChineseTraditional => words(
            "全部結束",
            "啟動",
            [
                "已停止",
                "正在啟動",
                "執行中",
                "閒置",
                "已凍結",
                "沒有回應",
                "正在停止",
                "無法連線到服務",
            ],
            "要全部結束嗎?",
            "取消",
        ),
        UiLanguage::Spanish => words(
            "Detener todo",
            "Iniciar",
            [
                "Detenido",
                "Iniciando",
                "En ejecución",
                "Inactivo",
                "Congelado",
                "No responde",
                "Deteniéndose",
                "No se puede conectar con el servicio",
            ],
            "¿Detener todo?",
            "Cancelar",
        ),
        UiLanguage::French => words(
            "Tout arrêter",
            "Démarrer",
            [
                "Arrêté",
                "Démarrage",
                "En cours d'exécution",
                "Inactif",
                "Figé",
                "Ne répond pas",
                "Arrêt en cours",
                "Service inaccessible",
            ],
            "Tout arrêter\u{a0}?",
            "Annuler",
        ),
        UiLanguage::German => words(
            "Alles beenden",
            "Starten",
            [
                "Beendet",
                "Wird gestartet",
                "Wird ausgeführt",
                "Leerlauf",
                "Eingefroren",
                "Reagiert nicht",
                "Wird beendet",
                "Dienst nicht erreichbar",
            ],
            "Alles beenden?",
            "Abbrechen",
        ),
        UiLanguage::PortugueseBrazil => words(
            "Encerrar tudo",
            "Iniciar",
            [
                "Parado",
                "Iniciando",
                "Em execução",
                "Ocioso",
                "Congelado",
                "Não está respondendo",
                "Parando",
                "Não foi possível conectar ao serviço",
            ],
            "Encerrar tudo?",
            "Cancelar",
        ),
        UiLanguage::Russian => words(
            "Завершить всё",
            "Запустить",
            [
                "Остановлен",
                "Запуск",
                "Работает",
                "Бездействие",
                "Заморожен",
                "Не отвечает",
                "Остановка",
                "Служба недоступна",
            ],
            "Завершить всё?",
            "Отмена",
        ),
        UiLanguage::Italian => words(
            "Chiudi tutto",
            "Avvia",
            [
                "Arrestato",
                "Avvio in corso",
                "In esecuzione",
                "Inattivo",
                "Congelato",
                "Non risponde",
                "Arresto in corso",
                "Servizio non raggiungibile",
            ],
            "Chiudere tutto?",
            "Annulla",
        ),
        UiLanguage::Vietnamese => words(
            "Thoát tất cả",
            "Khởi động",
            [
                "Đã dừng",
                "Đang khởi động",
                "Đang chạy",
                "Nhàn rỗi",
                "Đã đóng băng",
                "Không phản hồi",
                "Đang dừng",
                "Không kết nối được với dịch vụ",
            ],
            "Thoát tất cả?",
            "Hủy",
        ),
        UiLanguage::Indonesian => words(
            "Hentikan semua",
            "Mulai",
            [
                "Berhenti",
                "Memulai",
                "Berjalan",
                "Diam",
                "Dibekukan",
                "Tidak merespons",
                "Menghentikan",
                "Layanan tidak dapat dijangkau",
            ],
            "Hentikan semua?",
            "Batal",
        ),
        UiLanguage::Turkish => words(
            "Tümünü kapat",
            "Başlat",
            [
                "Durduruldu",
                "Başlatılıyor",
                "Çalışıyor",
                "Boşta",
                "Donduruldu",
                "Yanıt vermiyor",
                "Durduruluyor",
                "Hizmete ulaşılamıyor",
            ],
            "Tümünü kapat?",
            "İptal",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A subsystem's own words, for the tests.
    const OWN: TrayOwnWords = TrayOwnWords {
        open_settings: "Open Settings",
        start_at_sign_in: "Start at sign-in",
        ask_body: "Every open app window ({count}) closes.",
    };

    #[test]
    fn fr2_the_tray_words_are_there_in_every_language_with_the_subsystems_own() {
        for language in UiLanguage::ALL {
            let words = stack_tray_words(language, OWN);
            assert_eq!(
                (words.open_settings, words.start_at_sign_in, words.ask_body),
                (OWN.open_settings, OWN.start_at_sign_in, OWN.ask_body)
            );
            for word in [
                words.stop_all,
                words.start,
                words.stopped,
                words.starting,
                words.active,
                words.dozing,
                words.frozen,
                words.stalled,
                words.stopping,
                words.unreachable,
                words.ask_title,
                words.cancel,
            ] {
                assert!(!word.trim().is_empty(), "{language:?}");
            }
        }
    }

    #[test]
    fn fr2_the_english_tray_words_are_unchanged() {
        let words = stack_tray_words(UiLanguage::English, OWN);
        assert_eq!(
            [
                words.stop_all,
                words.start,
                words.stopped,
                words.starting,
                words.active,
                words.dozing,
                words.frozen,
                words.stalled,
                words.stopping,
                words.unreachable,
                words.ask_title,
                words.cancel,
            ],
            [
                "Stop all",
                "Start",
                "Stopped",
                "Starting",
                "Running",
                "Idle",
                "Frozen",
                "Not responding",
                "Stopping",
                "The service cannot be reached",
                "Stop all?",
                "Cancel",
            ]
        );
    }
}
