//! The words a host shows around the root approval itself: the owner check's sentence, the
//! switch to owner-only approval, and how long a request has to be answered, in each of DSA's
//! interface languages.

use std::time::Duration;

use super::{ApprovalRequest, Purpose};
use crate::ui_language::UiLanguage;
use crate::ui_text::fill;

/// The words every root request's own text uses in one language: the name of an app the
/// guest gave none, and the sentence that says how long the request has (`{time}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestWords {
    pub unnamed: &'static str,
    pub time_limit: &'static str,
}

/// The request's own words in `language`.
pub fn request_words(language: UiLanguage) -> RequestWords {
    let [unnamed, time_limit] = match language {
        UiLanguage::English => [
            "An Android app",
            "If nobody answers within {time}, the request is refused.",
        ],
        UiLanguage::Korean => ["Android 앱", "{time} 안에 답하지 않으면 요청은 거부됩니다."],
        UiLanguage::Japanese => [
            "Android アプリ",
            "{time}以内に応答がない場合、要求は拒否されます。",
        ],
        UiLanguage::ChineseSimplified => [
            "一个 Android 应用",
            "如果在 {time}内无人应答，请求将被拒绝。",
        ],
        UiLanguage::ChineseTraditional => [
            "一個 Android 應用程式",
            "如果在 {time}內沒有人回應，要求將會遭到拒絕。",
        ],
        UiLanguage::Spanish => [
            "Una aplicación de Android",
            "Si nadie responde en {time}, se rechazará la solicitud.",
        ],
        UiLanguage::French => [
            "Une application Android",
            "Si personne ne répond dans un délai de {time}, la demande sera refusée.",
        ],
        UiLanguage::German => [
            "Eine Android-App",
            "Wenn innerhalb von {time} niemand antwortet, wird die Anfrage abgelehnt.",
        ],
        UiLanguage::PortugueseBrazil => [
            "Um app Android",
            "Se ninguém responder em {time}, a solicitação será recusada.",
        ],
        UiLanguage::Russian => [
            "Приложение Android",
            "Если никто не ответит в течение {time}, запрос будет отклонен.",
        ],
        UiLanguage::Italian => [
            "Un'app Android",
            "Se nessuno risponde entro {time}, la richiesta verrà rifiutata.",
        ],
        UiLanguage::Vietnamese => [
            "Một ứng dụng Android",
            "Nếu không ai trả lời trong vòng {time}, yêu cầu sẽ bị từ chối.",
        ],
        UiLanguage::Indonesian => [
            "Aplikasi Android",
            "Jika tidak ada yang menjawab dalam {time}, permintaan akan ditolak.",
        ],
        UiLanguage::Turkish => [
            "Bir Android uygulaması",
            "{time} içinde kimse yanıt vermezse istek reddedilir.",
        ],
    };
    RequestWords {
        unnamed,
        time_limit,
    }
}

/// `seconds` in words in `language`, in whole minutes when it is a whole number of them, as
/// the time limit's sentence uses it.
pub fn time_words(seconds: u64, language: UiLanguage) -> String {
    let whole_minutes = seconds % 60 == 0;
    let n = if whole_minutes { seconds / 60 } else { seconds };
    let (one, many) = match (language, whole_minutes) {
        (UiLanguage::English, true) => ("1 minute", "{n} minutes"),
        (UiLanguage::English, false) => ("1 second", "{n} seconds"),
        (UiLanguage::Korean, true) => ("1분", "{n}분"),
        (UiLanguage::Korean, false) => ("1초", "{n}초"),
        (UiLanguage::Japanese, true) => ("1 分", "{n} 分"),
        (UiLanguage::Japanese, false) => ("1 秒", "{n} 秒"),
        (UiLanguage::ChineseSimplified | UiLanguage::ChineseTraditional, true) => {
            if language == UiLanguage::ChineseSimplified {
                ("1 分钟", "{n} 分钟")
            } else {
                ("1 分鐘", "{n} 分鐘")
            }
        }
        (UiLanguage::ChineseSimplified | UiLanguage::ChineseTraditional, false) => {
            ("1 秒", "{n} 秒")
        }
        (UiLanguage::Spanish, true) => ("1 minuto", "{n} minutos"),
        (UiLanguage::Spanish, false) => ("1 segundo", "{n} segundos"),
        (UiLanguage::French, true) => ("1 minute", "{n} minutes"),
        (UiLanguage::French, false) => ("1 seconde", "{n} secondes"),
        (UiLanguage::German, true) => ("1 Minute", "{n} Minuten"),
        (UiLanguage::German, false) => ("1 Sekunde", "{n} Sekunden"),
        (UiLanguage::PortugueseBrazil, true) => ("1 minuto", "{n} minutos"),
        (UiLanguage::PortugueseBrazil, false) => ("1 segundo", "{n} segundos"),
        // "в течение" takes the genitive: 1, 21, 31 ... минуты; every other number минут.
        (UiLanguage::Russian, true) => ("{n} минуты", "{n} минут"),
        (UiLanguage::Russian, false) => ("{n} секунды", "{n} секунд"),
        (UiLanguage::Italian, true) => ("1 minuto", "{n} minuti"),
        (UiLanguage::Italian, false) => ("1 secondo", "{n} secondi"),
        (UiLanguage::Vietnamese, true) => ("1 phút", "{n} phút"),
        (UiLanguage::Vietnamese, false) => ("1 giây", "{n} giây"),
        (UiLanguage::Indonesian, true) => ("1 menit", "{n} menit"),
        (UiLanguage::Indonesian, false) => ("1 detik", "{n} detik"),
        (UiLanguage::Turkish, true) => ("1 dakika", "{n} dakika"),
        (UiLanguage::Turkish, false) => ("1 saniye", "{n} saniye"),
    };
    let singular = if language == UiLanguage::Russian {
        n % 10 == 1 && n % 100 != 11
    } else {
        n == 1
    };
    let number = n.to_string();
    fill(if singular { one } else { many }, &[("n", &number)])
}

/// The sentence that says the request is refused after `seconds`, in `language`; `None` for no
/// time given.
pub fn time_limit_text(seconds: u64, language: UiLanguage) -> Option<String> {
    if seconds == 0 {
        return None;
    }
    let time = time_words(seconds, language);
    Some(fill(request_words(language).time_limit, &[("time", &time)]))
}

/// What a request's own window says about it: who asks by name, the line under it, the
/// command, the language it is in, and how many seconds it has to be answered (0 when the
/// service did not say).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AskedWords {
    pub label: String,
    pub detail: String,
    pub command: String,
    pub language: UiLanguage,
    pub seconds: u64,
    /// What the owner check asks for, which picks its sentence.
    pub asks: OwnerAsk,
}

/// What the owner check asks the account's owner to confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OwnerAsk {
    /// A root request.
    #[default]
    Root,
    /// An Android app's own prompt that asks Android to confirm the user.
    Confirm,
    /// Letting AI agents use an app.
    AllowAgents,
    /// Letting the AI agents the owner stopped work again.
    ResumeAgents,
}

impl OwnerAsk {
    pub fn of(purpose: Purpose) -> OwnerAsk {
        match purpose {
            Purpose::ConfirmUser => OwnerAsk::Confirm,
            Purpose::AllowAgents => OwnerAsk::AllowAgents,
            Purpose::ResumeAgents => OwnerAsk::ResumeAgents,
            Purpose::Run | Purpose::KeepRoot | Purpose::OwnerMode | Purpose::InstallPolicy => {
                OwnerAsk::Root
            }
        }
    }

    /// The owner check's sentence in `language`, with `{who}` and `{command}` to fill.
    pub fn sentence(self, language: UiLanguage) -> &'static str {
        match self {
            OwnerAsk::Root => owner_words(language).check,
            OwnerAsk::Confirm => owner_words(language).confirm,
            OwnerAsk::AllowAgents => agent_words(language).allow,
            OwnerAsk::ResumeAgents => agent_words(language).resume,
        }
    }
}

impl AskedWords {
    /// The words for `request`, in the user's language.
    pub fn of(request: &ApprovalRequest) -> AskedWords {
        let language = request.language();
        AskedWords {
            label: request.name_in(language),
            detail: request.detail_in(language),
            command: request.command_text_in(language),
            language,
            seconds: 0,
            asks: OwnerAsk::of(request.purpose),
        }
    }

    /// The same words, saying the request has `timeout` to be answered, in whole seconds.
    pub fn within(mut self, timeout: Duration) -> AskedWords {
        self.seconds = timeout.as_secs();
        self
    }
}

/// The words of the owner check and of the switch to owner-only approval in one language.
/// `{who}` is who asks, by name, and `{command}` what it runs, as the administrator prompt
/// shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerWords {
    /// The owner check's sentence: the account's owner confirms it is them before `{who}` runs
    /// `{command}` as root.
    pub check: &'static str,
    /// The administrator prompt's sentence when an account switches to owner-only approval.
    pub mode: &'static str,
    /// What the switch asks for, on a line of its own.
    pub mode_command: &'static str,
    /// The owner check's sentence when an Android app asked Android to confirm the user is
    /// there: `{who}` is the app, `{command}` what its prompt says.
    pub confirm: &'static str,
    /// What such a prompt says when the app gave it no title.
    pub confirm_default: &'static str,
}

/// The owner check's words in `language`.
pub fn owner_words(language: UiLanguage) -> OwnerWords {
    let [check, mode, mode_command, confirm, confirm_default] = match language {
        UiLanguage::English => [
            "Confirm it is you. {who} wants to run this as root in Android: {command}",
            "Desktop Subsystem for Android wants this account's root requests to ask only the \
             account's owner to confirm it is them, without an administrator.",
            "owner-only approval of root requests",
            "Confirm it is you. {who} asks Android to confirm it is you: {command}",
            "Use your screen lock",
        ],
        UiLanguage::Korean => [
            "본인인지 확인합니다. {who}에서 다음을 Android의 루트 권한으로 실행하려고 \
             합니다: {command}",
            "Desktop Subsystem for Android에서 이 계정의 루트 권한 요청을 관리자 대신 계정 \
             주인의 본인 확인만으로 승인하려고 합니다.",
            "루트 권한 요청을 본인 확인만으로 승인",
            "본인인지 확인합니다. {who}에서 Android에 본인 확인을 요청했습니다: {command}",
            "화면 잠금 사용",
        ],
        UiLanguage::Japanese => [
            "本人であることを確認してください。{who} が Android で次のコマンドを root として\
             実行しようとしています: {command}",
            "Desktop Subsystem for Android が、このアカウントの root 要求を管理者ではなく\
             アカウントの所有者の本人確認だけで承認しようとしています。",
            "root 要求を本人確認だけで承認",
            "本人であることを確認してください。{who} が Android に本人確認を求めています: {command}",
            "画面ロックを使用",
        ],
        UiLanguage::ChineseSimplified => [
            "请验证是你本人。{who} 想要在 Android 中以 root 身份运行以下内容：{command}",
            "Desktop Subsystem for Android 想要让此帐户的 root 请求只需帐户所有者验证身份，\
             而不再需要管理员批准。",
            "仅凭本人验证批准 root 请求",
            "请验证是你本人。{who} 请求 Android 验证你的身份：{command}",
            "使用屏幕锁定",
        ],
        UiLanguage::ChineseTraditional => [
            "請驗證是您本人。{who} 想要在 Android 中以 root 身分執行以下內容：{command}",
            "Desktop Subsystem for Android 想要讓此帳戶的 root 要求只需帳戶擁有者驗證身分，\
             而不再需要系統管理員核准。",
            "僅憑本人驗證核准 root 要求",
            "請驗證是您本人。{who} 要求 Android 驗證您的身分：{command}",
            "使用螢幕鎖定",
        ],
        UiLanguage::Spanish => [
            "Confirme que es usted. {who} quiere ejecutar esto como root en Android: {command}",
            "Desktop Subsystem for Android quiere que las solicitudes de root de esta cuenta \
             solo pidan a su propietario que confirme su identidad, sin un administrador.",
            "aprobar las solicitudes de root solo con la verificación del propietario",
            "Confirme que es usted. {who} pide a Android que confirme su identidad: {command}",
            "Usar el bloqueo de pantalla",
        ],
        UiLanguage::French => [
            "Confirmez qu'il s'agit bien de vous. {who} souhaite exécuter ceci en tant que root \
             dans Android\u{a0}: {command}",
            "Desktop Subsystem for Android souhaite que les demandes root de ce compte \
             demandent seulement à son propriétaire de confirmer son identité, sans \
             administrateur.",
            "approuver les demandes root par la seule vérification du propriétaire",
            "Confirmez qu'il s'agit bien de vous. {who} demande à Android de confirmer votre identité\u{a0}: {command}",
            "Utiliser le verrouillage de l'écran",
        ],
        UiLanguage::German => [
            "Bestätigen Sie, dass Sie es sind. {who} möchte dies in Android als root ausführen: \
             {command}",
            "Desktop Subsystem for Android möchte, dass root-Anfragen dieses Kontos nur noch \
             den Besitzer des Kontos bitten, seine Identität zu bestätigen, statt einen \
             Administrator.",
            "root-Anfragen nur mit der Identitätsbestätigung des Besitzers genehmigen",
            "Bestätigen Sie, dass Sie es sind. {who} bittet Android, Ihre Identität zu bestätigen: {command}",
            "Displaysperre verwenden",
        ],
        UiLanguage::PortugueseBrazil => [
            "Confirme que é você. {who} quer executar isto como root no Android: {command}",
            "Desktop Subsystem for Android quer que as solicitações de root desta conta peçam \
             apenas ao proprietário da conta que confirme sua identidade, sem um administrador.",
            "aprovar solicitações de root apenas com a verificação do proprietário",
            "Confirme que é você. {who} pede ao Android que confirme sua identidade: {command}",
            "Usar o bloqueio de tela",
        ],
        UiLanguage::Russian => [
            "Подтвердите, что это вы. {who} хочет выполнить это в Android от имени root: \
             {command}",
            "Desktop Subsystem for Android хочет, чтобы запросы root этой учётной записи \
             требовали только подтверждения личности её владельца, без администратора.",
            "одобрение запросов root только подтверждением личности владельца",
            "Подтвердите, что это вы. {who} просит Android подтвердить вашу личность: {command}",
            "Использовать блокировку экрана",
        ],
        UiLanguage::Italian => [
            "Conferma che sei tu. {who} vuole eseguire questo come root in Android: {command}",
            "Desktop Subsystem for Android vuole che le richieste root di questo account \
             chiedano solo al proprietario dell'account di confermare la propria identità, \
             senza un amministratore.",
            "approvare le richieste root solo con la verifica del proprietario",
            "Conferma che sei tu. {who} chiede ad Android di confermare la tua identità: {command}",
            "Usa il blocco schermo",
        ],
        UiLanguage::Vietnamese => [
            "Xác minh đó là bạn. {who} muốn chạy nội dung sau với quyền root trong Android: \
             {command}",
            "Desktop Subsystem for Android muốn các yêu cầu root của tài khoản này chỉ cần chủ \
             tài khoản xác minh danh tính, không cần quản trị viên.",
            "phê duyệt yêu cầu root chỉ bằng xác minh của chủ tài khoản",
            "Xác minh đó là bạn. {who} yêu cầu Android xác minh danh tính của bạn: {command}",
            "Dùng phương thức khóa màn hình",
        ],
        UiLanguage::Indonesian => [
            "Konfirmasi bahwa ini Anda. {who} ingin menjalankan ini sebagai root di Android: \
             {command}",
            "Desktop Subsystem for Android ingin permintaan root akun ini hanya meminta pemilik \
             akun mengonfirmasi identitasnya, tanpa administrator.",
            "menyetujui permintaan root hanya dengan verifikasi pemilik",
            "Konfirmasi bahwa ini Anda. {who} meminta Android mengonfirmasi identitas Anda: {command}",
            "Gunakan kunci layar",
        ],
        UiLanguage::Turkish => [
            "Siz olduğunuzu doğrulayın. {who}, Android'de şunu root olarak çalıştırmak \
             istiyor: {command}",
            "Desktop Subsystem for Android, bu hesabın root isteklerinin yönetici yerine \
             yalnızca hesap sahibinden kimliğini doğrulamasını istemesini istiyor.",
            "root isteklerini yalnızca hesap sahibinin doğrulamasıyla onaylama",
            "Siz olduğunuzu doğrulayın. {who}, Android'den kimliğinizi doğrulamasını istiyor: {command}",
            "Ekran kilidini kullan",
        ],
    };
    OwnerWords {
        check,
        mode,
        mode_command,
        confirm,
        confirm_default,
    }
}

/// The owner check's sentences before AI agents may use an app: `{who}` is the app by name and
/// `{command}` its package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentWords {
    pub allow: &'static str,
    /// Letting the agents the owner stopped work again.
    pub resume: &'static str,
}

/// The owner check's words about AI agents in `language`.
pub fn agent_words(language: UiLanguage) -> AgentWords {
    let [allow, resume] = match language {
        UiLanguage::English => [
            "Confirm it is you. This lets AI agents on this computer see and use {who} ({command}).",
            "Confirm it is you. This lets the AI agents you stopped use the apps you allowed again.",
        ],
        UiLanguage::Korean => [
            "본인인지 확인합니다. 이 컴퓨터의 AI 에이전트가 {who}({command})을(를) 보고 사용할 수 있게 됩니다.",
            "본인인지 확인합니다. 중지한 AI 에이전트가 허용한 앱을 다시 사용할 수 있게 됩니다.",
        ],
        UiLanguage::Japanese => [
            "本人であることを確認してください。このコンピューターの AI エージェントが {who} ({command}) を表示して操作できるようになります。",
            "本人であることを確認してください。停止した AI エージェントが、許可したアプリを再び使用できるようになります。",
        ],
        UiLanguage::ChineseSimplified => [
            "请验证是你本人。这将允许此电脑上的 AI 智能体查看和使用 {who}（{command}）。",
            "请验证是你本人。这将允许你已停止的 AI 智能体再次使用你允许的应用。",
        ],
        UiLanguage::ChineseTraditional => [
            "請驗證是您本人。這會允許此電腦上的 AI 代理程式檢視並使用 {who}（{command}）。",
            "請驗證是您本人。這會允許您已停止的 AI 代理程式再次使用您允許的應用程式。",
        ],
        UiLanguage::Spanish => [
            "Confirme que es usted. Esto permite que los agentes de IA de este equipo vean y usen {who} ({command}).",
            "Confirme que es usted. Esto permite que los agentes de IA que detuvo vuelvan a usar las aplicaciones que permitió.",
        ],
        UiLanguage::French => [
            "Confirmez qu'il s'agit bien de vous. Les agents IA de cet ordinateur pourront voir et utiliser {who} ({command}).",
            "Confirmez qu'il s'agit bien de vous. Les agents IA que vous avez arrêtés pourront de nouveau utiliser les applications que vous avez autorisées.",
        ],
        UiLanguage::German => [
            "Bestätigen Sie, dass Sie es sind. Damit dürfen KI-Agenten auf diesem Computer {who} ({command}) sehen und verwenden.",
            "Bestätigen Sie, dass Sie es sind. Damit dürfen die angehaltenen KI-Agenten die zugelassenen Apps wieder verwenden.",
        ],
        UiLanguage::PortugueseBrazil => [
            "Confirme que é você. Isso permite que os agentes de IA deste computador vejam e usem {who} ({command}).",
            "Confirme que é você. Isso permite que os agentes de IA que você parou voltem a usar os apps que você permitiu.",
        ],
        UiLanguage::Russian => [
            "Подтвердите, что это вы. ИИ-агенты на этом компьютере смогут видеть и использовать {who} ({command}).",
            "Подтвердите, что это вы. Остановленные вами ИИ-агенты снова смогут использовать разрешённые вами приложения.",
        ],
        UiLanguage::Italian => [
            "Conferma che sei tu. Gli agenti IA su questo computer potranno vedere e usare {who} ({command}).",
            "Conferma che sei tu. Gli agenti IA che hai fermato potranno usare di nuovo le app che hai consentito.",
        ],
        UiLanguage::Vietnamese => [
            "Xác minh đó là bạn. Việc này cho phép các tác nhân AI trên máy tính này xem và sử dụng {who} ({command}).",
            "Xác minh đó là bạn. Việc này cho phép các tác nhân AI bạn đã dừng sử dụng lại những ứng dụng bạn đã cho phép.",
        ],
        UiLanguage::Indonesian => [
            "Konfirmasi bahwa ini Anda. Ini mengizinkan agen AI di komputer ini melihat dan menggunakan {who} ({command}).",
            "Konfirmasi bahwa ini Anda. Ini mengizinkan agen AI yang Anda hentikan menggunakan kembali aplikasi yang Anda izinkan.",
        ],
        UiLanguage::Turkish => [
            "Siz olduğunuzu doğrulayın. Bu, bu bilgisayardaki yapay zekâ aracılarının {who} ({command}) uygulamasını görmesine ve kullanmasına izin verir.",
            "Siz olduğunuzu doğrulayın. Bu, durdurduğunuz yapay zekâ aracılarının izin verdiğiniz uygulamaları yeniden kullanmasına izin verir.",
        ],
    };
    AgentWords { allow, resume }
}

/// The owner check's sentence for `words`: who asks and what it runs, in their language, and
/// how long it has when the service said.
pub fn owner_check_text_for(words: &AskedWords) -> String {
    let label = match words.label.trim() {
        "" => request_words(words.language).unnamed,
        label => label,
    };
    let mut text = fill(
        words.asks.sentence(words.language),
        &[("who", label), ("command", &words.command)],
    );
    if let Some(limit) = time_limit_text(words.seconds, words.language) {
        text.push(' ');
        text.push_str(&limit);
    }
    text
}

/// The command, run as root, that lowers polkit's log level to INFO, so polkit records which
/// administrator approved. It holds until polkit restarts.
pub const POLKIT_INFO_COMMAND: &str = "sudo busctl set-property org.freedesktop.PolicyKit1 \
                                       /org/freedesktop/LogControl1 org.freedesktop.LogControl1 \
                                       LogLevel s info";

/// The notice a Linux host shows beside its root setting when the computer's polkit records
/// the approving administrator only at the INFO level, below its default threshold: what is
/// missing, and how to turn the record on (`{command}`, [`POLKIT_INFO_COMMAND`]), in
/// `language`.
pub fn approver_unrecorded_words(language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => {
            "This PC's polkit does not record which administrator approved a root request. To \
             record it, lower polkit's log level to INFO, which holds until polkit restarts: \
             {command}"
        }
        UiLanguage::Korean => {
            "이 PC의 polkit은 루트 요청을 승인한 관리자를 기록하지 않습니다. 기록하려면 polkit의 \
             로그 수준을 INFO로 낮추세요. polkit이 다시 시작할 때까지 유지됩니다: {command}"
        }
        UiLanguage::Japanese => {
            "この PC の polkit は、root の要求を承認した管理者を記録しません。記録するには、\
             polkit のログ レベルを INFO に下げてください。polkit が再起動するまで有効です: \
             {command}"
        }
        UiLanguage::ChineseSimplified => {
            "此电脑的 polkit 不会记录批准 root 请求的管理员。要记录它，请将 polkit 的日志级别\
             降低到 INFO，此设置在 polkit 重新启动前有效：{command}"
        }
        UiLanguage::ChineseTraditional => {
            "這部電腦的 polkit 不會記錄核准 root 要求的系統管理員。若要記錄，請將 polkit 的記錄\
             層級降低為 INFO，此設定在 polkit 重新啟動前有效：{command}"
        }
        UiLanguage::Spanish => {
            "El polkit de este equipo no registra qué administrador aprobó una solicitud de \
             root. Para registrarlo, baje el nivel de registro de polkit a INFO, lo que dura \
             hasta que polkit se reinicie: {command}"
        }
        UiLanguage::French => {
            "Le polkit de ce PC n'enregistre pas l'administrateur qui a approuvé une demande \
             root. Pour l'enregistrer, abaissez le niveau de journalisation de polkit à INFO, ce \
             qui dure jusqu'au redémarrage de polkit\u{a0}: {command}"
        }
        UiLanguage::German => {
            "Das polkit dieses PCs zeichnet nicht auf, welcher Administrator eine root-Anfrage \
             genehmigt hat. Um es aufzuzeichnen, senken Sie die Protokollstufe von polkit auf \
             INFO; das gilt bis zum Neustart von polkit: {command}"
        }
        UiLanguage::PortugueseBrazil => {
            "O polkit deste PC não registra qual administrador aprovou uma solicitação de root. \
             Para registrar, reduza o nível de log do polkit para INFO, o que vale até o polkit \
             reiniciar: {command}"
        }
        UiLanguage::Russian => {
            "polkit на этом компьютере не записывает, какой администратор одобрил запрос root. \
             Чтобы записывать это, понизьте уровень журнала polkit до INFO; это действует до \
             перезапуска polkit: {command}"
        }
        UiLanguage::Italian => {
            "Il polkit di questo PC non registra quale amministratore ha approvato una richiesta \
             di root. Per registrarlo, abbassa il livello di log di polkit a INFO, che vale fino \
             al riavvio di polkit: {command}"
        }
        UiLanguage::Vietnamese => {
            "polkit trên PC này không ghi lại quản trị viên đã phê duyệt yêu cầu root. Để ghi \
             lại, hãy hạ mức nhật ký của polkit xuống INFO, có hiệu lực cho đến khi polkit khởi \
             động lại: {command}"
        }
        UiLanguage::Indonesian => {
            "polkit di PC ini tidak mencatat administrator mana yang menyetujui permintaan root. \
             Untuk mencatatnya, turunkan tingkat log polkit ke INFO, yang berlaku hingga polkit \
             dimulai ulang: {command}"
        }
        UiLanguage::Turkish => {
            "Bu bilgisayarın polkit'i bir root isteğini hangi yöneticinin onayladığını \
             kaydetmez. Kaydetmek için polkit'in günlük düzeyini INFO'ya düşürün; bu, polkit \
             yeniden başlayana kadar geçerlidir: {command}"
        }
    }
}

/// [`approver_unrecorded_words`] with the command filled in.
pub fn approver_unrecorded_notice(language: UiLanguage) -> String {
    fill(
        approver_unrecorded_words(language),
        &[("command", POLKIT_INFO_COMMAND)],
    )
}
