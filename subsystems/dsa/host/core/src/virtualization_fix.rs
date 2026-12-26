//! [Fix and restart] for DSA: turning on what keeps the hypervisor off. The rules, the causes and
//! the shared words are [`dsx_setup::virtualization_fix`]'s, for every subsystem. Here are the
//! `dsa` command that changes them as an administrator, the causes a status's reason offers, and
//! the words that name DSA or Android.

use dsx_setup::virtualization_fix as shared;
pub use dsx_setup::virtualization_fix::{
    button_text, change_text, decide, declined_text, fixable_causes, is_fixable, log_line, outcome,
    parse_requested, ChangeResult, Decision, FixOutcome, FixPlan, OwnWords, ALL_FIXABLE,
};

use crate::host_virtualization::{HostVirtualization, VirtualizationCause};
use crate::ui_language::UiLanguage;

/// The causes [Fix and restart] offers for a status's last reason: none when the reason is not
/// that virtualization is off or carries no reading; otherwise [`fixable_causes`] of its reading.
/// Unlike the causes a surface names, nothing read does not mean all of them.
pub fn fixes_in_reason(reason: &str) -> Vec<VirtualizationCause> {
    if !crate::start_failure::virtualization_off(reason) {
        return Vec::new();
    }
    HostVirtualization::from_reason(reason)
        .map(|reading| fixable_causes(&reading))
        .unwrap_or_default()
}

/// The `dsa` subcommand that changes causes as an administrator.
pub const FIX_COMMAND: [&str; 2] = ["virtualization", "fix"];

/// The arguments of `dsa` that change `causes` as an administrator ([`FIX_COMMAND`]); `None` when
/// none of them can be changed, and then no button shows.
pub fn fix_arguments(causes: &[VirtualizationCause]) -> Option<Vec<String>> {
    shared::fix_arguments(&FIX_COMMAND, causes)
}

/// The question's text, in `lang`: that only what is listed changes, then each change.
pub fn confirm_text(lang: UiLanguage, causes: &[VirtualizationCause]) -> String {
    shared::confirm_text(lang, &own_words(lang), causes)
}

/// What the user is told after the helper's run ended with `outcome`, in `lang`.
pub fn outcome_text(lang: UiLanguage, outcome: FixOutcome) -> &'static str {
    shared::outcome_text(lang, &own_words(lang), outcome)
}

/// [Fix and restart] for `causes` (as a status names them) in `lang`.
pub fn plan(lang: UiLanguage, causes: &[VirtualizationCause]) -> FixPlan {
    shared::plan(lang, &own_words(lang), &FIX_COMMAND, causes)
}

/// Every text of [Fix and restart] in `lang` with what it is, for tests that check each
/// language.
pub fn all_texts(lang: UiLanguage) -> Vec<(&'static str, &'static str)> {
    shared::all_texts(lang, &own_words(lang))
}

/// The words that name DSA or Android, in `lang`.
fn own_words(lang: UiLanguage) -> OwnWords {
    match lang {
        UiLanguage::English => OwnWords {
            confirm_intro: "DSA changes only what is listed here. Windows then asks for an administrator's approval, and the change takes effect when the computer restarts.",
            restart_question: "Restart the computer now? Save your work in other programs first. Android can start after the restart.",
            partly: "Only some of the settings were changed; the others could not be. The ones changed take effect when the computer restarts, and the others must be changed as the steps above say. The details are in virtualization-fix.log in DSA's logs folder.",
            failed: "The settings could not be changed. Change them as the steps above say. The details are in virtualization-fix.log in DSA's logs folder.",
            unsupported: "Nothing was changed: this computer's system has nothing DSA can change for this.",
        },
        UiLanguage::Korean => OwnWords {
            confirm_intro: "DSA는 아래에 적힌 것만 바꿉니다. 그런 다음 Windows가 관리자 승인을 요청하며, 바뀐 설정은 컴퓨터를 다시 시작하면 적용됩니다.",
            restart_question: "지금 컴퓨터를 다시 시작하시겠습니까? 먼저 다른 프로그램의 작업을 저장하십시오. 다시 시작하면 Android를 시작할 수 있습니다.",
            partly: "설정의 일부만 바꿨고 나머지는 바꾸지 못했습니다. 바꾼 설정은 컴퓨터를 다시 시작하면 적용되며, 나머지는 위의 안내대로 바꿔야 합니다. 자세한 내용은 DSA 로그 폴더의 virtualization-fix.log에 있습니다.",
            failed: "설정을 바꾸지 못했습니다. 위의 안내대로 바꾸십시오. 자세한 내용은 DSA 로그 폴더의 virtualization-fix.log에 있습니다.",
            unsupported: "아무것도 바꾸지 않았습니다. 이 컴퓨터의 시스템에는 DSA가 바꿀 수 있는 것이 없습니다.",
        },
        UiLanguage::Japanese => OwnWords {
            confirm_intro: "DSA はここに挙げたものだけを変更します。その後 Windows が管理者の承認を求め、変更はコンピューターを再起動すると有効になります。",
            restart_question: "今すぐコンピューターを再起動しますか? 先に他のプログラムの作業を保存してください。再起動すると Android を起動できます。",
            partly: "一部の設定だけを変更し、残りは変更できませんでした。変更した設定はコンピューターを再起動すると有効になります。残りは上の手順どおりに変更してください。詳細は DSA のログ フォルダーの virtualization-fix.log にあります。",
            failed: "設定を変更できませんでした。上の手順どおりに変更してください。詳細は DSA のログ フォルダーの virtualization-fix.log にあります。",
            unsupported: "何も変更していません。このコンピューターのシステムには、DSA が変更できるものはありません。",
        },
        UiLanguage::ChineseSimplified => OwnWords {
            confirm_intro: "DSA 只更改这里列出的项目。随后 Windows 会请求管理员批准，更改在电脑重新启动后生效。",
            restart_question: "现在重新启动电脑吗？请先保存其他程序中的工作。重新启动后即可启动 Android。",
            partly: "只更改了部分设置，其余设置无法更改。已更改的设置会在电脑重新启动后生效，其余设置请按上面的步骤更改。详细信息在 DSA 日志文件夹的 virtualization-fix.log 中。",
            failed: "无法更改设置。请按上面的步骤更改。详细信息在 DSA 日志文件夹的 virtualization-fix.log 中。",
            unsupported: "未做任何更改：此电脑的系统中没有 DSA 可以为此更改的内容。",
        },
        UiLanguage::ChineseTraditional => OwnWords {
            confirm_intro: "DSA 只會變更這裡列出的項目。接著 Windows 會要求系統管理員核准，變更會在電腦重新啟動後生效。",
            restart_question: "現在要重新啟動電腦嗎？請先儲存其他程式中的工作。重新啟動後即可啟動 Android。",
            partly: "只變更了部分設定，其餘設定無法變更。已變更的設定會在電腦重新啟動後生效，其餘設定請依照上面的步驟變更。詳細資訊在 DSA 記錄資料夾的 virtualization-fix.log 中。",
            failed: "無法變更設定。請依照上面的步驟變更。詳細資訊在 DSA 記錄資料夾的 virtualization-fix.log 中。",
            unsupported: "未做任何變更：這台電腦的系統中沒有 DSA 可以為此變更的項目。",
        },
        UiLanguage::Spanish => OwnWords {
            confirm_intro: "DSA cambia solo lo que se indica aquí. Después, Windows pide la aprobación de un administrador, y el cambio se aplica al reiniciar el equipo.",
            restart_question: "¿Reiniciar el equipo ahora? Guarda antes tu trabajo en otros programas. Después del reinicio, Android podrá iniciarse.",
            partly: "Solo se cambió parte de la configuración; el resto no se pudo cambiar. Lo que se cambió se aplicará al reiniciar el equipo, y el resto debe cambiarse como indican los pasos de arriba. Los detalles están en virtualization-fix.log, en la carpeta de registros de DSA.",
            failed: "No se pudo cambiar la configuración. Cámbiala como indican los pasos de arriba. Los detalles están en virtualization-fix.log, en la carpeta de registros de DSA.",
            unsupported: "No se cambió nada: el sistema de este equipo no tiene nada que DSA pueda cambiar para esto.",
        },
        UiLanguage::French => OwnWords {
            confirm_intro: "DSA ne modifie que ce qui est indiqué ici. Windows demande ensuite l'approbation d'un administrateur, et la modification s'applique au redémarrage de l'ordinateur.",
            restart_question: "Redémarrer l'ordinateur maintenant ? Enregistrez d'abord votre travail dans les autres programmes. Après le redémarrage, Android pourra démarrer.",
            partly: "Seule une partie des paramètres a été modifiée ; le reste n'a pas pu l'être. Ce qui a été modifié s'applique au redémarrage de l'ordinateur, et le reste doit être modifié comme l'indiquent les étapes ci-dessus. Les détails se trouvent dans virtualization-fix.log, dans le dossier des journaux de DSA.",
            failed: "Les paramètres n'ont pas pu être modifiés. Modifiez-les comme l'indiquent les étapes ci-dessus. Les détails se trouvent dans virtualization-fix.log, dans le dossier des journaux de DSA.",
            unsupported: "Rien n'a été modifié : le système de cet ordinateur n'a rien que DSA puisse modifier pour cela.",
        },
        UiLanguage::German => OwnWords {
            confirm_intro: "DSA ändert nur, was hier aufgeführt ist. Danach fragt Windows nach der Zustimmung eines Administrators, und die Änderung wirkt nach einem Neustart des Computers.",
            restart_question: "Den Computer jetzt neu starten? Speichern Sie zuerst Ihre Arbeit in anderen Programmen. Nach dem Neustart kann Android starten.",
            partly: "Nur ein Teil der Einstellungen wurde geändert, der Rest ließ sich nicht ändern. Was geändert wurde, wirkt nach einem Neustart des Computers; den Rest ändern Sie wie in den Schritten oben beschrieben. Die Einzelheiten stehen in virtualization-fix.log im Protokollordner von DSA.",
            failed: "Die Einstellungen ließen sich nicht ändern. Ändern Sie sie wie in den Schritten oben beschrieben. Die Einzelheiten stehen in virtualization-fix.log im Protokollordner von DSA.",
            unsupported: "Nichts wurde geändert: Das System dieses Computers hat nichts, was DSA dafür ändern kann.",
        },
        UiLanguage::PortugueseBrazil => OwnWords {
            confirm_intro: "O DSA altera somente o que está listado aqui. Em seguida, o Windows pede a aprovação de um administrador, e a alteração vale depois que o computador reiniciar.",
            restart_question: "Reiniciar o computador agora? Salve antes seu trabalho em outros programas. Depois de reiniciar, o Android poderá iniciar.",
            partly: "Só parte das configurações foi alterada; o restante não pôde ser alterado. O que foi alterado vale depois que o computador reiniciar, e o restante deve ser alterado como dizem as etapas acima. Os detalhes estão em virtualization-fix.log, na pasta de logs do DSA.",
            failed: "Não foi possível alterar as configurações. Altere-as como dizem as etapas acima. Os detalhes estão em virtualization-fix.log, na pasta de logs do DSA.",
            unsupported: "Nada foi alterado: o sistema deste computador não tem nada que o DSA possa alterar para isso.",
        },
        UiLanguage::Russian => OwnWords {
            confirm_intro: "DSA изменит только то, что указано здесь. Затем Windows запросит подтверждение администратора, а изменения вступят в силу после перезагрузки компьютера.",
            restart_question: "Перезагрузить компьютер сейчас? Сначала сохраните работу в других программах. После перезагрузки Android сможет запуститься.",
            partly: "Изменена только часть параметров, остальные изменить не удалось. Изменённое вступит в силу после перезагрузки компьютера, а остальное нужно изменить, как сказано в шагах выше. Подробности в файле virtualization-fix.log в папке журналов DSA.",
            failed: "Не удалось изменить параметры. Измените их, как сказано в шагах выше. Подробности в файле virtualization-fix.log в папке журналов DSA.",
            unsupported: "Ничего не изменено: в системе этого компьютера нет ничего, что DSA может для этого изменить.",
        },
        UiLanguage::Italian => OwnWords {
            confirm_intro: "DSA modifica solo ciò che è elencato qui. Poi Windows chiede l'approvazione di un amministratore, e la modifica ha effetto al riavvio del computer.",
            restart_question: "Riavviare il computer adesso? Prima salva il lavoro negli altri programmi. Dopo il riavvio, Android potrà avviarsi.",
            partly: "Solo una parte delle impostazioni è stata modificata; il resto non si è potuto modificare. Ciò che è stato modificato ha effetto al riavvio del computer, e il resto va modificato come indicano i passaggi sopra. I dettagli sono in virtualization-fix.log, nella cartella dei log di DSA.",
            failed: "Non è stato possibile modificare le impostazioni. Modificale come indicano i passaggi sopra. I dettagli sono in virtualization-fix.log, nella cartella dei log di DSA.",
            unsupported: "Non è stato modificato nulla: il sistema di questo computer non ha nulla che DSA possa modificare per questo.",
        },
        UiLanguage::Vietnamese => OwnWords {
            confirm_intro: "DSA chỉ thay đổi những gì được liệt kê ở đây. Sau đó Windows sẽ yêu cầu quản trị viên chấp thuận, và thay đổi có hiệu lực khi máy tính khởi động lại.",
            restart_question: "Khởi động lại máy tính ngay bây giờ? Hãy lưu công việc trong các chương trình khác trước. Sau khi khởi động lại, Android có thể khởi chạy.",
            partly: "Chỉ thay đổi được một phần cài đặt; phần còn lại không thay đổi được. Phần đã thay đổi có hiệu lực khi máy tính khởi động lại, còn phần còn lại cần thay đổi theo các bước ở trên. Chi tiết có trong virtualization-fix.log ở thư mục nhật ký của DSA.",
            failed: "Không thể thay đổi cài đặt. Hãy thay đổi theo các bước ở trên. Chi tiết có trong virtualization-fix.log ở thư mục nhật ký của DSA.",
            unsupported: "Không có gì được thay đổi: hệ thống của máy tính này không có gì DSA có thể thay đổi cho việc này.",
        },
        UiLanguage::Indonesian => OwnWords {
            confirm_intro: "DSA hanya mengubah yang tercantum di sini. Lalu Windows meminta persetujuan administrator, dan perubahan berlaku saat komputer dimulai ulang.",
            restart_question: "Mulai ulang komputer sekarang? Simpan dulu pekerjaan Anda di program lain. Setelah dimulai ulang, Android dapat berjalan.",
            partly: "Hanya sebagian pengaturan yang diubah; sisanya tidak dapat diubah. Yang telah diubah berlaku saat komputer dimulai ulang, dan sisanya harus diubah sesuai langkah di atas. Detailnya ada di virtualization-fix.log dalam folder log DSA.",
            failed: "Pengaturan tidak dapat diubah. Ubah sesuai langkah di atas. Detailnya ada di virtualization-fix.log dalam folder log DSA.",
            unsupported: "Tidak ada yang diubah: sistem komputer ini tidak memiliki apa pun yang dapat diubah DSA untuk hal ini.",
        },
        UiLanguage::Turkish => OwnWords {
            confirm_intro: "DSA yalnızca burada listelenenleri değiştirir. Ardından Windows bir yöneticinin onayını ister ve değişiklik bilgisayar yeniden başlatıldığında geçerli olur.",
            restart_question: "Bilgisayar şimdi yeniden başlatılsın mı? Önce diğer programlardaki çalışmanızı kaydedin. Yeniden başlattıktan sonra Android başlayabilir.",
            partly: "Ayarların yalnızca bir kısmı değiştirildi, geri kalanı değiştirilemedi. Değiştirilenler bilgisayar yeniden başlatıldığında geçerli olur; geri kalanı yukarıdaki adımlarda anlatıldığı gibi değiştirilmelidir. Ayrıntılar DSA'nın günlük klasöründeki virtualization-fix.log dosyasındadır.",
            failed: "Ayarlar değiştirilemedi. Yukarıdaki adımlarda anlatıldığı gibi değiştirin. Ayrıntılar DSA'nın günlük klasöründeki virtualization-fix.log dosyasındadır.",
            unsupported: "Hiçbir şey değiştirilmedi: bu bilgisayarın sisteminde DSA'nın bunun için değiştirebileceği bir şey yok.",
        },
    }
}
