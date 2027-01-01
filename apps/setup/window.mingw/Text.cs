using System.Globalization;

namespace Dsx.Setup
{
    /// <summary>The words on the setup screens, in the user's display language: one of the
    /// fourteen interface languages, picked as the settings app picks it (Traditional Chinese
    /// for zh-Hant, zh-TW, zh-HK and zh-MO, Simplified for the rest of Chinese, Brazilian
    /// Portuguese for every Portuguese), and English for any other. Product names and commands
    /// are never translated.
    ///
    /// Each text is given in every language, in this order: English, Korean, Japanese,
    /// Simplified Chinese, Traditional Chinese, Spanish, French, German, Brazilian Portuguese,
    /// Russian, Italian, Vietnamese, Indonesian, Turkish.
    ///
    /// These are the words every subsystem's setup shows; <c>{product}</c> in one is
    /// <c>Title</c>. The subsystem's own part of this class gives <c>Title</c>, what its guest
    /// needs said (<c>LegalAfter</c>, <c>ModifyText</c>, <c>VirtualizationIntro</c>,
    /// <c>VirtualizationAsk</c>, <c>HelpText</c>), the <c>Commands</c> its texts name, and
    /// whatever its own screens show.</summary>
    internal static partial class Text
    {
        /// <summary>The language the screens are in, from the user's display language.</summary>
        internal static UiLanguage Language { get; set; } = UiLanguage.Resolve(CultureInfo.CurrentUICulture);

        private static string Pick(string en, string ko, string ja, string zhCN, string zhTW, string es, string fr,
            string de, string ptBR, string ru, string it, string vi, string id, string tr)
        {
            var language = Language;
            if (language == UiLanguage.Korean) return ko;
            if (language == UiLanguage.Japanese) return ja;
            if (language == UiLanguage.ChineseSimplified) return zhCN;
            if (language == UiLanguage.ChineseTraditional) return zhTW;
            if (language == UiLanguage.Spanish) return es;
            if (language == UiLanguage.French) return fr;
            if (language == UiLanguage.German) return de;
            if (language == UiLanguage.PortugueseBrazil) return ptBR;
            if (language == UiLanguage.Russian) return ru;
            if (language == UiLanguage.Italian) return it;
            if (language == UiLanguage.Vietnamese) return vi;
            if (language == UiLanguage.Indonesian) return id;
            if (language == UiLanguage.Turkish) return tr;
            return en;
        }

        public static string Caption => Pick(
            "{product} Setup",
            "{product} 설치",
            "{product} セットアップ",
            "{product} 安装程序",
            "{product} 安裝程式",
            "Instalación de {product}",
            "Installation de {product}",
            "{product} Setup",
            "Instalação do {product}",
            "Установка {product}",
            "Installazione di {product}",
            "Cài đặt {product}",
            "Penyiapan {product}",
            "{product} Kurulumu").Replace("{product}", Title);
        public const string Publisher = "ThisIsThePy";
        /// <summary>The architecture chip: the platform of the package this setup carries, as the
        /// bundle names it (x64 or arm64). The setup program itself is always x64, so its own
        /// process cannot tell.</summary>
        public static string Architecture(string packageArchitecture) =>
            string.Equals(packageArchitecture, "arm64", System.StringComparison.OrdinalIgnoreCase) ? "ARM64" : "x64";
        public static string VersionChip => Pick(
            "Version {0}",
            "버전 {0}",
            "バージョン {0}",
            "版本 {0}",
            "版本 {0}",
            "Versión {0}",
            "Version {0}",
            "Version {0}",
            "Versão {0}",
            "Версия {0}",
            "Versione {0}",
            "Phiên bản {0}",
            "Versi {0}",
            "Sürüm {0}");
        public static string Logo => Pick(
            "{product} logo",
            "{product} 로고",
            "{product} のロゴ",
            "{product} 徽标",
            "{product} 標誌",
            "Logotipo de {product}",
            "Logo de {product}",
            "Logo von {product}",
            "Logotipo do {product}",
            "Логотип {product}",
            "Logo di {product}",
            "Biểu trưng {product}",
            "Logo {product}",
            "{product} logosu").Replace("{product}", Title);
        public static string LocationHeader => Pick(
            "Install location",
            "설치 위치",
            "インストール先",
            "安装位置",
            "安裝位置",
            "Ubicación de instalación",
            "Emplacement d'installation",
            "Installationsort",
            "Local de instalação",
            "Расположение установки",
            "Percorso di installazione",
            "Vị trí cài đặt",
            "Lokasi pemasangan",
            "Yükleme konumu");
        public static string ChangeButton => Pick(
            "Change",
            "변경",
            "変更",
            "更改",
            "變更",
            "Cambiar",
            "Modifier",
            "Ändern",
            "Alterar",
            "Изменить",
            "Cambia",
            "Thay đổi",
            "Ubah",
            "Değiştir");
        public static string LegalBefore => Pick(
            "By installing, you agree to the ",
            "설치하면 ",
            "インストールすると、",
            "安装即表示你同意 ",
            "安裝即表示您同意 ",
            "Al instalar, acepta la ",
            "En installant, vous acceptez la ",
            "Mit der Installation stimmen Sie der ",
            "Ao instalar, você concorda com a ",
            "Устанавливая программу, вы принимаете условия ",
            "Installando, accetti la ",
            "Khi cài đặt, bạn đồng ý với ",
            "Dengan memasang, Anda menyetujui ",
            "Yükleyerek ");
        public const string LegalLink = "Apache License 2.0";
        public const string LicenseUrl = "https://www.apache.org/licenses/LICENSE-2.0";
        public static string InstalledLocation => Pick(
            "Installed in {0}",
            "설치 위치: {0}",
            "インストール先: {0}",
            "安装位置：{0}",
            "安裝位置：{0}",
            "Instalado en {0}",
            "Installé dans {0}",
            "Installiert in {0}",
            "Instalado em {0}",
            "Установлено в {0}",
            "Installato in {0}",
            "Đã cài đặt tại {0}",
            "Terpasang di {0}",
            "Yükleme konumu: {0}");

        public static string ProgressInstall => Pick(
            "Installing",
            "설치하는 중",
            "インストールしています",
            "正在安装",
            "正在安裝",
            "Instalando",
            "Installation en cours",
            "Wird installiert",
            "Instalando",
            "Установка",
            "Installazione in corso",
            "Đang cài đặt",
            "Memasang",
            "Yükleniyor");
        public static string ProgressRepair => Pick(
            "Repairing",
            "복구하는 중",
            "修復しています",
            "正在修复",
            "正在修復",
            "Reparando",
            "Réparation en cours",
            "Wird repariert",
            "Reparando",
            "Восстановление",
            "Riparazione in corso",
            "Đang sửa chữa",
            "Memperbaiki",
            "Onarılıyor");
        public static string ProgressUninstall => Pick(
            "Uninstalling",
            "제거하는 중",
            "アンインストールしています",
            "正在卸载",
            "正在解除安裝",
            "Desinstalando",
            "Désinstallation en cours",
            "Wird deinstalliert",
            "Desinstalando",
            "Удаление",
            "Disinstallazione in corso",
            "Đang gỡ cài đặt",
            "Mencopot pemasangan",
            "Kaldırılıyor");
        public static string ProgressLayout => Pick(
            "Copying the setup files",
            "설치 파일을 복사하는 중",
            "セットアップ ファイルをコピーしています",
            "正在复制安装文件",
            "正在複製安裝檔案",
            "Copiando los archivos de instalación",
            "Copie des fichiers d'installation",
            "Setupdateien werden kopiert",
            "Copiando os arquivos de instalação",
            "Копирование файлов установки",
            "Copia dei file di installazione",
            "Đang sao chép tệp cài đặt",
            "Menyalin file penyiapan",
            "Kurulum dosyaları kopyalanıyor");
        public static string ProgressPreparing => Pick(
            "Preparing…",
            "준비하는 중…",
            "準備しています…",
            "正在准备…",
            "正在準備…",
            "Preparando…",
            "Préparation…",
            "Wird vorbereitet…",
            "Preparando…",
            "Подготовка…",
            "Preparazione…",
            "Đang chuẩn bị…",
            "Menyiapkan…",
            "Hazırlanıyor…");
        public static string ProgressPreviousVersion => Pick(
            "Removing the previous version…",
            "이전 버전을 제거하는 중…",
            "以前のバージョンを削除しています…",
            "正在删除旧版本…",
            "正在移除舊版本…",
            "Quitando la versión anterior…",
            "Suppression de la version précédente…",
            "Vorherige Version wird entfernt…",
            "Removendo a versão anterior…",
            "Удаление предыдущей версии…",
            "Rimozione della versione precedente…",
            "Đang gỡ phiên bản trước…",
            "Menghapus versi sebelumnya…",
            "Önceki sürüm kaldırılıyor…");
        public static string ProgressCancelling => Pick(
            "Cancelling…",
            "취소하는 중…",
            "キャンセルしています…",
            "正在取消…",
            "正在取消…",
            "Cancelando…",
            "Annulation…",
            "Wird abgebrochen…",
            "Cancelando…",
            "Отмена…",
            "Annullamento…",
            "Đang hủy…",
            "Membatalkan…",
            "İptal ediliyor…");

        public static string SuccessInstall => Pick(
            "Installed",
            "설치됨",
            "インストールしました",
            "已安装",
            "已安裝",
            "Instalado",
            "Installé",
            "Installiert",
            "Instalado",
            "Установлено",
            "Installato",
            "Đã cài đặt",
            "Terpasang",
            "Yüklendi");
        public static string SuccessRepair => Pick(
            "Repaired",
            "복구됨",
            "修復しました",
            "已修复",
            "已修復",
            "Reparado",
            "Réparé",
            "Repariert",
            "Reparado",
            "Восстановлено",
            "Riparato",
            "Đã sửa chữa",
            "Diperbaiki",
            "Onarıldı");
        public static string SuccessUninstall => Pick(
            "Uninstalled",
            "제거됨",
            "アンインストールしました",
            "已卸载",
            "已解除安裝",
            "Desinstalado",
            "Désinstallé",
            "Deinstalliert",
            "Desinstalado",
            "Удалено",
            "Disinstallato",
            "Đã gỡ cài đặt",
            "Pemasangan dicopot",
            "Kaldırıldı");
        public static string SuccessLayout => Pick(
            "Setup files copied",
            "설치 파일 복사됨",
            "セットアップ ファイルをコピーしました",
            "已复制安装文件",
            "已複製安裝檔案",
            "Archivos de instalación copiados",
            "Fichiers d'installation copiés",
            "Setupdateien kopiert",
            "Arquivos de instalação copiados",
            "Файлы установки скопированы",
            "File di installazione copiati",
            "Đã sao chép tệp cài đặt",
            "File penyiapan disalin",
            "Kurulum dosyaları kopyalandı");
        public static string SuccessLayoutText => Pick(
            "The setup files are in {0}.",
            "설치 파일 위치: {0}",
            "セットアップ ファイルの場所: {0}",
            "安装文件位于 {0}。",
            "安裝檔案位於 {0}。",
            "Los archivos de instalación están en {0}.",
            "Les fichiers d'installation se trouvent dans {0}.",
            "Die Setupdateien befinden sich in {0}.",
            "Os arquivos de instalação estão em {0}.",
            "Файлы установки находятся в {0}.",
            "I file di installazione si trovano in {0}.",
            "Các tệp cài đặt nằm trong {0}.",
            "File penyiapan ada di {0}.",
            "Kurulum dosyalarının konumu: {0}");

        public static string RestartText => Pick(
            "Restart the computer to finish.",
            "마치려면 컴퓨터를 다시 시작하세요.",
            "完了するには、コンピューターを再起動してください。",
            "请重启计算机以完成操作。",
            "請重新啟動電腦以完成作業。",
            "Reinicie el equipo para terminar.",
            "Redémarrez l'ordinateur pour terminer.",
            "Starten Sie den Computer neu, um den Vorgang abzuschließen.",
            "Reinicie o computador para concluir.",
            "Чтобы завершить, перезагрузите компьютер.",
            "Riavvia il computer per completare.",
            "Hãy khởi động lại máy tính để hoàn tất.",
            "Mulai ulang komputer untuk menyelesaikan.",
            "Tamamlamak için bilgisayarı yeniden başlatın.");
        public static string VirtualizationFeatureOff => Pick(
            "The Windows feature \"Windows Hypervisor Platform\" is off.",
            "Windows 기능 \"Windows 하이퍼바이저 플랫폼\"이 꺼져 있습니다.",
            "Windows の機能「Windows ハイパーバイザー プラットフォーム」がオフになっています。",
            "Windows 功能“Windows 虚拟机监控程序平台”已关闭。",
            "Windows 功能「Windows Hypervisor 平台」已關閉。",
            "La característica de Windows \"Plataforma del hipervisor de Windows\" está desactivada.",
            "La fonctionnalité Windows « Plateforme de l'hyperviseur Windows » est désactivée.",
            "Das Windows-Feature „Windows-Hypervisorplattform“ ist ausgeschaltet.",
            "O recurso do Windows \"Plataforma do Hipervisor do Windows\" está desativado.",
            "Компонент Windows «Платформа низкоуровневой оболочки Windows» выключен.",
            "La funzionalità di Windows \"Piattaforma hypervisor Windows\" è disattivata.",
            "Tính năng Windows \"Nền tảng Trình ảo hóa Windows\" đang tắt.",
            "Fitur Windows \"Platform Hypervisor Windows\" mati.",
            "\"Windows Hiper Yönetici Platformu\" Windows özelliği kapalı.");
        public static string VirtualizationLaunchOff => Pick(
            "The boot configuration keeps the hypervisor from starting (hypervisorlaunchtype Off).",
            "부팅 구성이 하이퍼바이저가 시작되지 않게 막고 있습니다(hypervisorlaunchtype Off).",
            "ブート構成でハイパーバイザーが起動しないようになっています (hypervisorlaunchtype Off)。",
            "启动配置阻止了虚拟机监控程序启动（hypervisorlaunchtype Off）。",
            "開機設定阻止了 Hypervisor 啟動（hypervisorlaunchtype Off）。",
            "La configuración de arranque impide que se inicie el hipervisor (hypervisorlaunchtype Off).",
            "La configuration de démarrage empêche l'hyperviseur de démarrer (hypervisorlaunchtype Off).",
            "Die Startkonfiguration verhindert, dass der Hypervisor startet (hypervisorlaunchtype Off).",
            "A configuração de inicialização impede que o hipervisor inicie (hypervisorlaunchtype Off).",
            "Конфигурация загрузки не даёт запуститься гипервизору (hypervisorlaunchtype Off).",
            "La configurazione di avvio impedisce l'avvio dell'hypervisor (hypervisorlaunchtype Off).",
            "Cấu hình khởi động đang ngăn hypervisor khởi chạy (hypervisorlaunchtype Off).",
            "Konfigurasi boot mencegah hypervisor berjalan (hypervisorlaunchtype Off).",
            "Önyükleme yapılandırması hipervizörün başlamasını engelliyor (hypervisorlaunchtype Off).");
        // Setup runs without administrator rights until it installs, and the boot configuration
        // cannot be read without them, so this one says what setup will check.
        public static string VirtualizationLaunchUnread => Pick(
            "The hypervisor is not running, and nothing else setup can read explains it. If the boot configuration keeps it from starting (hypervisorlaunchtype Off), setup sets it to Auto; it checks first and changes nothing else.",
            "하이퍼바이저가 돌지 않으며, 설치 프로그램이 읽을 수 있는 다른 원인은 없습니다. 부팅 구성이 하이퍼바이저를 막고 있으면(hypervisorlaunchtype Off) Auto로 바꿉니다. 먼저 확인하며 다른 것은 바꾸지 않습니다.",
            "ハイパーバイザーが動作しておらず、セットアップが読み取れる他の原因はありません。ブート構成で起動しないようになっている場合 (hypervisorlaunchtype Off)、セットアップは Auto にします。先に確認し、他には何も変更しません。",
            "虚拟机监控程序没有运行，安装程序能读取的其他项目也无法解释原因。如果启动配置阻止了它启动（hypervisorlaunchtype Off），安装程序会将其设为 Auto；会先检查，且不更改其他任何内容。",
            "Hypervisor 沒有執行，安裝程式能讀取的其他項目也無法說明原因。如果開機設定阻止了它啟動（hypervisorlaunchtype Off），安裝程式會將其設為 Auto；會先檢查，且不變更其他任何項目。",
            "El hipervisor no se está ejecutando y nada más que la instalación puede leer lo explica. Si la configuración de arranque impide que se inicie (hypervisorlaunchtype Off), la instalación la establece en Auto; primero lo comprueba y no cambia nada más.",
            "L'hyperviseur ne s'exécute pas, et rien d'autre de ce que l'installation peut lire ne l'explique. Si la configuration de démarrage l'empêche de démarrer (hypervisorlaunchtype Off), l'installation la met à Auto ; elle vérifie d'abord et ne modifie rien d'autre.",
            "Der Hypervisor läuft nicht, und nichts, was das Setup lesen kann, erklärt das. Verhindert die Startkonfiguration seinen Start (hypervisorlaunchtype Off), setzt das Setup sie auf Auto; es prüft das zuerst und ändert sonst nichts.",
            "O hipervisor não está em execução, e nada mais que a instalação consegue ler explica isso. Se a configuração de inicialização impedir que ele inicie (hypervisorlaunchtype Off), a instalação a define como Auto; ela verifica antes e não altera mais nada.",
            "Гипервизор не работает, и ничто другое, что может прочитать программа установки, этого не объясняет. Если конфигурация загрузки не даёт ему запуститься (hypervisorlaunchtype Off), программа установки установит Auto; сначала она это проверит и больше ничего не изменит.",
            "L'hypervisor non è in esecuzione e nient'altro che l'installazione può leggere lo spiega. Se la configurazione di avvio ne impedisce l'avvio (hypervisorlaunchtype Off), l'installazione la imposta su Auto; prima lo verifica e non modifica nient'altro.",
            "Hypervisor không chạy, và không có gì khác mà trình cài đặt đọc được giải thích điều này. Nếu cấu hình khởi động đang ngăn nó khởi chạy (hypervisorlaunchtype Off), trình cài đặt sẽ đặt thành Auto; trình cài đặt kiểm tra trước và không thay đổi gì khác.",
            "Hypervisor tidak berjalan, dan tidak ada hal lain yang dapat dibaca penyiapan yang menjelaskannya. Jika konfigurasi boot mencegahnya berjalan (hypervisorlaunchtype Off), penyiapan menyetelnya ke Auto; penyiapan memeriksanya dulu dan tidak mengubah hal lain.",
            "Hipervizör çalışmıyor ve kurulumun okuyabildiği başka hiçbir şey bunu açıklamıyor. Önyükleme yapılandırması başlamasını engelliyorsa (hypervisorlaunchtype Off), kurulum onu Auto yapar; önce bunu denetler ve başka hiçbir şeyi değiştirmez.");
        // The question's three buttons, the first one the default. Escape and the close button
        // answer as Cancel setup does.
        public static string VirtualizationTurnOnButton => Pick(
            "Turn on and install",
            "켜고 설치",
            "オンにしてインストール",
            "开启并安装",
            "開啟並安裝",
            "Activar e instalar",
            "Activer et installer",
            "Einschalten und installieren",
            "Ativar e instalar",
            "Включить и установить",
            "Attiva e installa",
            "Bật và cài đặt",
            "Aktifkan dan pasang",
            "Aç ve yükle");
        public static string VirtualizationInstallWithoutButton => Pick(
            "Install without turning on",
            "켜지 않고 설치",
            "オンにせずにインストール",
            "不开启直接安装",
            "不開啟直接安裝",
            "Instalar sin activar",
            "Installer sans activer",
            "Installieren, ohne einzuschalten",
            "Instalar sem ativar",
            "Установить, не включая",
            "Installa senza attivare",
            "Cài đặt mà không bật",
            "Pasang tanpa mengaktifkan",
            "Açmadan yükle");
        public static string VirtualizationCancelSetupButton => Pick(
            "Cancel setup",
            "설치 취소",
            "セットアップをキャンセル",
            "取消安装",
            "取消安裝",
            "Cancelar la instalación",
            "Annuler l'installation",
            "Setup abbrechen",
            "Cancelar a instalação",
            "Отменить установку",
            "Annulla l'installazione",
            "Hủy cài đặt",
            "Batalkan penyiapan",
            "Kurulumu iptal et");

        public static string FailureInstall => Pick(
            "Setup did not finish",
            "설치를 마치지 못했습니다",
            "セットアップを完了できませんでした",
            "安装未完成",
            "安裝未完成",
            "La instalación no terminó",
            "L'installation n'a pas abouti",
            "Das Setup wurde nicht abgeschlossen",
            "A instalação não foi concluída",
            "Установка не завершена",
            "L'installazione non è stata completata",
            "Cài đặt chưa hoàn tất",
            "Penyiapan tidak selesai",
            "Kurulum tamamlanmadı");
        public static string FailureUninstall => Pick(
            "Uninstall did not finish",
            "제거를 마치지 못했습니다",
            "アンインストールを完了できませんでした",
            "卸载未完成",
            "解除安裝未完成",
            "La desinstalación no terminó",
            "La désinstallation n'a pas abouti",
            "Die Deinstallation wurde nicht abgeschlossen",
            "A desinstalação não foi concluída",
            "Удаление не завершено",
            "La disinstallazione non è stata completata",
            "Gỡ cài đặt chưa hoàn tất",
            "Pencopotan pemasangan tidak selesai",
            "Kaldırma tamamlanmadı");
        public static string FailureCancelled => Pick(
            "You cancelled setup. It undid what it had done.",
            "설치를 취소했습니다. 그때까지 한 일은 되돌렸습니다.",
            "セットアップをキャンセルしました。それまでに行った変更は元に戻しました。",
            "你已取消安装。安装程序已撤消它所做的更改。",
            "您已取消安裝。安裝程式已復原它所做的變更。",
            "Canceló la instalación. Se deshizo lo que se había hecho.",
            "Vous avez annulé l'installation. Ce qu'elle avait fait a été annulé.",
            "Sie haben das Setup abgebrochen. Was es bereits getan hatte, wurde rückgängig gemacht.",
            "Você cancelou a instalação. O que ela já tinha feito foi desfeito.",
            "Вы отменили установку. Уже сделанные изменения отменены.",
            "Hai annullato l'installazione. Quanto era già stato fatto è stato annullato.",
            "Bạn đã hủy cài đặt. Những gì đã thực hiện đã được hoàn tác.",
            "Anda membatalkan penyiapan. Apa yang sudah dilakukan telah dibatalkan.",
            "Kurulumu iptal ettiniz. O ana kadar yapılanlar geri alındı.");
        // The sentence around the log link: what comes before it, the link, and what comes after.
        // A language whose sentence starts with the link has nothing before it.
        public static string FailureLogBefore => Pick(
            "The ",
            "",
            "",
            "请查看",
            "請查看",
            "El ",
            "Le ",
            "Die ",
            "O ",
            "Причина ошибки указана в ",
            "Il ",
            "",
            "",
            "Neyin yanlış gittiğini ");
        public static string FailureLogLink => Pick(
            "log file",
            "로그 파일",
            "ログ ファイル",
            "日志文件",
            "記錄檔",
            "archivo de registro",
            "fichier journal",
            "Protokolldatei",
            "arquivo de log",
            "файле журнала",
            "file di log",
            "Tệp nhật ký",
            "File log",
            "günlük dosyası");
        public static string FailureLogAfter => Pick(
            " says what went wrong.",
            "에서 무엇이 잘못됐는지 볼 수 있습니다.",
            "で、何が問題だったかを確認できます。",
            "了解出了什么问题。",
            "以了解發生了什麼問題。",
            " indica qué salió mal.",
            " indique ce qui s'est mal passé.",
            " zeigt, was schiefgelaufen ist.",
            " informa o que deu errado.",
            ".",
            " indica cosa è andato storto.",
            " cho biết đã xảy ra lỗi gì.",
            " menjelaskan apa yang salah.",
            " gösterir.");

        public static string NewerHeader => Pick(
            "A newer version is installed",
            "더 새 버전이 설치되어 있습니다",
            "新しいバージョンがインストールされています",
            "已安装更新的版本",
            "已安裝較新的版本",
            "Hay una versión más reciente instalada",
            "Une version plus récente est installée",
            "Eine neuere Version ist installiert",
            "Uma versão mais recente está instalada",
            "Установлена более новая версия",
            "È installata una versione più recente",
            "Đã cài đặt phiên bản mới hơn",
            "Versi yang lebih baru sudah terpasang",
            "Daha yeni bir sürüm yüklü");
        public static string NewerText => Pick(
            "A newer {product} is already on this computer, so setup has nothing to do.",
            "이 컴퓨터에 더 새 {product}가 이미 있어 설치할 것이 없습니다.",
            "このコンピューターには新しい {product} が既にあるため、セットアップで行うことはありません。",
            "这台计算机上已有更新的 {product}，因此安装程序无需执行任何操作。",
            "這台電腦上已有較新的 {product}，因此安裝程式不需要執行任何動作。",
            "Este equipo ya tiene una versión más reciente de {product}, así que la instalación no tiene nada que hacer.",
            "Une version plus récente de {product} est déjà présente sur cet ordinateur, l'installation n'a donc rien à faire.",
            "Auf diesem Computer ist bereits eine neuere Version von {product} vorhanden, daher hat das Setup nichts zu tun.",
            "Este computador já tem uma versão mais recente do {product}, então a instalação não tem nada a fazer.",
            "На этом компьютере уже есть более новая версия {product}, поэтому установке нечего делать.",
            "Su questo computer è già presente una versione più recente di {product}, quindi l'installazione non ha nulla da fare.",
            "Máy tính này đã có phiên bản {product} mới hơn, nên trình cài đặt không cần làm gì.",
            "Komputer ini sudah memiliki {product} yang lebih baru, jadi penyiapan tidak perlu melakukan apa pun.",
            "Bu bilgisayarda zaten daha yeni bir {product} var, bu yüzden kurulumun yapacağı bir şey yok.").Replace("{product}", Title.TrimEnd('™'));

        public static string HelpHeader => Pick(
            "Setup help",
            "설치 도움말",
            "セットアップのヘルプ",
            "安装程序帮助",
            "安裝程式說明",
            "Ayuda de la instalación",
            "Aide de l'installation",
            "Setup-Hilfe",
            "Ajuda da instalação",
            "Справка по установке",
            "Guida all'installazione",
            "Trợ giúp cài đặt",
            "Bantuan penyiapan",
            "Kurulum yardımı");

        public static string InstallButton => Pick(
            "Install",
            "설치",
            "インストール",
            "安装",
            "安裝",
            "Instalar",
            "Installer",
            "Installieren",
            "Instalar",
            "Установить",
            "Installa",
            "Cài đặt",
            "Pasang",
            "Yükle");
        public static string CancelButton => Pick(
            "Cancel",
            "취소",
            "キャンセル",
            "取消",
            "取消",
            "Cancelar",
            "Annuler",
            "Abbrechen",
            "Cancelar",
            "Отмена",
            "Annulla",
            "Hủy",
            "Batal",
            "İptal");
        public static string BackButton => Pick(
            "Back",
            "뒤로",
            "戻る",
            "返回",
            "返回",
            "Atrás",
            "Retour",
            "Zurück",
            "Voltar",
            "Назад",
            "Indietro",
            "Quay lại",
            "Kembali",
            "Geri");
        public static string CloseButton => Pick(
            "Close",
            "닫기",
            "閉じる",
            "关闭",
            "關閉",
            "Cerrar",
            "Fermer",
            "Schließen",
            "Fechar",
            "Закрыть",
            "Chiudi",
            "Đóng",
            "Tutup",
            "Kapat");
        public static string DoneButton => Pick(
            "Done",
            "완료",
            "完了",
            "完成",
            "完成",
            "Listo",
            "Terminé",
            "Fertig",
            "Concluir",
            "Готово",
            "Fine",
            "Xong",
            "Selesai",
            "Bitti");
        public static string OkButton => Pick(
            "OK",
            "확인",
            "OK",
            "确定",
            "確定",
            "Aceptar",
            "OK",
            "OK",
            "OK",
            "ОК",
            "OK",
            "OK",
            "OK",
            "Tamam");
        public static string RepairButton => Pick(
            "Repair",
            "복구",
            "修復",
            "修复",
            "修復",
            "Reparar",
            "Réparer",
            "Reparieren",
            "Reparar",
            "Восстановить",
            "Ripara",
            "Sửa chữa",
            "Perbaiki",
            "Onar");
        public static string UninstallButton => Pick(
            "Uninstall",
            "제거",
            "アンインストール",
            "卸载",
            "解除安裝",
            "Desinstalar",
            "Désinstaller",
            "Deinstallieren",
            "Desinstalar",
            "Удалить",
            "Disinstalla",
            "Gỡ cài đặt",
            "Copot pemasangan",
            "Kaldır");
        public static string RestartButton => Pick(
            "Restart",
            "다시 시작",
            "再起動",
            "重启",
            "重新啟動",
            "Reiniciar",
            "Redémarrer",
            "Neu starten",
            "Reiniciar",
            "Перезагрузить",
            "Riavvia",
            "Khởi động lại",
            "Mulai ulang",
            "Yeniden başlat");
        public static string Minimize => Pick(
            "Minimize",
            "최소화",
            "最小化",
            "最小化",
            "最小化",
            "Minimizar",
            "Réduire",
            "Minimieren",
            "Minimizar",
            "Свернуть",
            "Riduci a icona",
            "Thu nhỏ",
            "Minimalkan",
            "Simge durumuna küçült");

        // The result screen when the answer "stop" came after the engine had already finished.
        public static string CancelTooLate => Pick(
            "Setup had already finished when you asked to stop it, so it could not be cancelled.",
            "설치를 멈추라고 했을 때는 이미 설치가 끝나 있어 취소할 수 없었습니다.",
            "停止を指示したときにはセットアップは既に完了していたため、キャンセルできませんでした。",
            "你要求停止时安装已经完成，因此无法取消。",
            "您要求停止時安裝已經完成，因此無法取消。",
            "La instalación ya había terminado cuando pidió detenerla, por lo que no se pudo cancelar.",
            "L'installation était déjà terminée quand vous avez demandé de l'arrêter ; elle n'a donc pas pu être annulée.",
            "Das Setup war bereits abgeschlossen, als Sie es beenden wollten, und konnte daher nicht abgebrochen werden.",
            "A instalação já tinha terminado quando você pediu para pará-la, então não pôde ser cancelada.",
            "Установка уже завершилась, когда вы попросили её остановить, поэтому отменить её не удалось.",
            "L'installazione era già terminata quando hai chiesto di interromperla, quindi non è stato possibile annullarla.",
            "Cài đặt đã hoàn tất khi bạn yêu cầu dừng, nên không thể hủy.",
            "Penyiapan sudah selesai saat Anda meminta untuk menghentikannya, jadi tidak dapat dibatalkan.",
            "Durdurmak istediğinizde kurulum zaten tamamlanmıştı, bu yüzden iptal edilemedi.");

        public static string ConfirmCancel => Pick(
            "Stop setup?",
            "설치를 멈출까요?",
            "セットアップを中止しますか?",
            "要停止安装吗？",
            "要停止安裝嗎？",
            "¿Desea detener la instalación?",
            "Arrêter l'installation ?",
            "Setup beenden?",
            "Parar a instalação?",
            "Остановить установку?",
            "Interrompere l'installazione?",
            "Dừng cài đặt?",
            "Hentikan penyiapan?",
            "Kurulum durdurulsun mu?");
    }
}
