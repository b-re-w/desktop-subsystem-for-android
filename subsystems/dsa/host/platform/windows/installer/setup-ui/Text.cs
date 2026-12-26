namespace Dsx.Setup
{
    /// <summary>The words of DSA's setup that are not every subsystem's: those that name DSA or
    /// Android, and those of its own screens. Android, DSA, the product name and the commands are
    /// never translated. The order of the languages is the shared part's.</summary>
    internal static partial class Text
    {
        public const string Title = "Desktop Subsystem for Android™";
        public const string AndroidChip = "Android {0}";
        /// <summary>The chip of a preset setup (a17, a16): the Android it installs and keeps.</summary>
        public static string AndroidChipPinned => Pick(
            "Android {0} (fixed)",
            "Android {0} 고정",
            "Android {0} (固定)",
            "Android {0}（固定）",
            "Android {0}（固定）",
            "Android {0} (fijo)",
            "Android {0} (fixe)",
            "Android {0} (fest)",
            "Android {0} (fixo)",
            "Android {0} (закреплено)",
            "Android {0} (fisso)",
            "Android {0} (cố định)",
            "Android {0} (tetap)",
            "Android {0} (sabit)");

        public static string InstallText => Pick(
            "Run Android apps in their own windows on your desktop. Setup installs the DSA service and downloads Android (about 1.8 GB).",
            "Android 앱을 데스크톱에서 각자의 창으로 실행합니다. 설치 프로그램이 DSA 서비스를 설치하고 Android를 내려받습니다(약 1.8GB).",
            "Android アプリをデスクトップ上でそれぞれのウィンドウで実行します。セットアップは DSA サービスをインストールし、Android をダウンロードします (約 1.8 GB)。",
            "在桌面上以各自独立的窗口运行 Android 应用。安装程序会安装 DSA 服务并下载 Android（约 1.8 GB）。",
            "在桌面上以各自的視窗執行 Android 應用程式。安裝程式會安裝 DSA 服務並下載 Android (約 1.8 GB)。",
            "Ejecute aplicaciones de Android en sus propias ventanas en el escritorio. El programa de instalación instala el servicio DSA y descarga Android (unos 1,8 GB).",
            "Exécutez les applications Android dans leurs propres fenêtres sur votre bureau. Le programme d'installation installe le service DSA et télécharge Android (environ 1,8 Go).",
            "Führen Sie Android-Apps in eigenen Fenstern auf Ihrem Desktop aus. Das Setup installiert den DSA-Dienst und lädt Android herunter (etwa 1,8 GB).",
            "Execute apps Android em janelas próprias na sua área de trabalho. A instalação instala o serviço do DSA e baixa o Android (cerca de 1,8 GB).",
            "Запускайте приложения Android в отдельных окнах на рабочем столе. Программа установки устанавливает службу DSA и скачивает Android (около 1,8 ГБ).",
            "Esegui le app Android nelle loro finestre sul desktop. Il programma di installazione installa il servizio DSA e scarica Android (circa 1,8 GB).",
            "Chạy ứng dụng Android trong cửa sổ riêng trên màn hình nền. Trình cài đặt sẽ cài dịch vụ DSA và tải xuống Android (khoảng 1,8 GB).",
            "Jalankan aplikasi Android di jendelanya sendiri di desktop Anda. Penyiapan memasang layanan DSA dan mengunduh Android (sekitar 1,8 GB).",
            "Android uygulamalarını masaüstünüzde kendi pencerelerinde çalıştırın. Kurulum, DSA hizmetini yükler ve Android'i indirir (yaklaşık 1,8 GB).");
        public static string InstallTextBundledImage => Pick(
            "Run Android apps in their own windows on your desktop. Setup installs the DSA service and Android.",
            "Android 앱을 데스크톱에서 각자의 창으로 실행합니다. 설치 프로그램이 DSA 서비스와 Android를 설치합니다.",
            "Android アプリをデスクトップ上でそれぞれのウィンドウで実行します。セットアップは DSA サービスと Android をインストールします。",
            "在桌面上以各自独立的窗口运行 Android 应用。安装程序会安装 DSA 服务和 Android。",
            "在桌面上以各自的視窗執行 Android 應用程式。安裝程式會安裝 DSA 服務和 Android。",
            "Ejecute aplicaciones de Android en sus propias ventanas en el escritorio. El programa de instalación instala el servicio DSA y Android.",
            "Exécutez les applications Android dans leurs propres fenêtres sur votre bureau. Le programme d'installation installe le service DSA et Android.",
            "Führen Sie Android-Apps in eigenen Fenstern auf Ihrem Desktop aus. Das Setup installiert den DSA-Dienst und Android.",
            "Execute apps Android em janelas próprias na sua área de trabalho. A instalação instala o serviço do DSA e o Android.",
            "Запускайте приложения Android в отдельных окнах на рабочем столе. Программа установки устанавливает службу DSA и Android.",
            "Esegui le app Android nelle loro finestre sul desktop. Il programma di installazione installa il servizio DSA e Android.",
            "Chạy ứng dụng Android trong cửa sổ riêng trên màn hình nền. Trình cài đặt sẽ cài dịch vụ DSA và Android.",
            "Jalankan aplikasi Android di jendelanya sendiri di desktop Anda. Penyiapan memasang layanan DSA dan Android.",
            "Android uygulamalarını masaüstünüzde kendi pencerelerinde çalıştırın. Kurulum, DSA hizmetini ve Android'i yükler.");
        public static string LocationData => Pick(
            "Android images in {0}",
            "Android 이미지 위치: {0}",
            "Android イメージの場所: {0}",
            "Android 映像位置：{0}",
            "Android 映像位置：{0}",
            "Imágenes de Android en {0}",
            "Images Android dans {0}",
            "Android-Images in {0}",
            "Imagens do Android em {0}",
            "Образы Android: {0}",
            "Immagini di Android in {0}",
            "Ảnh hệ thống Android tại {0}",
            "Image Android di {0}",
            "Android görüntüleri: {0}");
        public static string LegalAfter => Pick(
            ". DSA is an independent open-source project. It is not affiliated with, " +
            "endorsed by or sponsored by Microsoft or Google. Android is a trademark of Google LLC.",
            "에 동의하게 됩니다. DSA는 독립 오픈 소스 프로젝트이며 Microsoft나 Google과 " +
            "제휴하거나 그 보증이나 후원을 받지 않습니다. Android는 Google LLC의 상표입니다.",
            " に同意したことになります。DSA は独立したオープンソース プロジェクトです。" +
            "Microsoft および Google とは提携しておらず、両社による承認や後援も受けていません。Android は Google LLC の商標です。",
            "。DSA 是一个独立的开源项目，与 Microsoft 或 Google 没有关联，也未获得二者的认可或赞助。" +
            "Android 是 Google LLC 的商标。",
            "。DSA 是獨立的開放原始碼專案，與 Microsoft 或 Google 沒有任何關聯，也未獲得其背書或贊助。" +
            "Android 是 Google LLC 的商標。",
            ". DSA es un proyecto independiente de código abierto. No está afiliado a Microsoft ni a Google, " +
            "ni cuenta con su respaldo o patrocinio. Android es una marca comercial de Google LLC.",
            ". DSA est un projet open source indépendant. Il n'est ni affilié à Microsoft ou à Google, " +
            "ni approuvé ou parrainé par eux. Android est une marque de Google LLC.",
            " zu. DSA ist ein unabhängiges Open-Source-Projekt. Es steht in keiner Verbindung zu Microsoft " +
            "oder Google und wird von ihnen weder unterstützt noch gesponsert. Android ist eine Marke von Google LLC.",
            ". O DSA é um projeto de código aberto independente. Ele não é afiliado à Microsoft nem ao Google, " +
            "nem endossado ou patrocinado por eles. Android é uma marca registrada da Google LLC.",
            ". DSA является независимым проектом с открытым исходным кодом. Он не связан с Microsoft или Google, " +
            "не одобрен и не спонсируется ими. Android является товарным знаком Google LLC.",
            ". DSA è un progetto open source indipendente. Non è affiliato a Microsoft o Google, " +
            "né approvato o sponsorizzato da loro. Android è un marchio di Google LLC.",
            ". DSA là một dự án mã nguồn mở độc lập. DSA không liên kết với Microsoft hay Google, " +
            "và không được hai công ty này xác nhận hoặc tài trợ. Android là nhãn hiệu của Google LLC.",
            ". DSA adalah proyek sumber terbuka yang independen. DSA tidak berafiliasi dengan, tidak didukung oleh, " +
            "dan tidak disponsori oleh Microsoft maupun Google. Android adalah merek dagang Google LLC.",
            "'ı kabul etmiş olursunuz. DSA bağımsız bir açık kaynak projesidir. Microsoft veya Google ile bağlantılı " +
            "değildir, onlar tarafından onaylanmamış ve desteklenmemektedir. Android, Google LLC'nin ticari markasıdır.");

        public static string OptionsHeader => LocationHeader;
        public static string OptionsProgramLabel => Pick(
            "Program folder",
            "프로그램 폴더",
            "プログラム フォルダー",
            "程序文件夹",
            "程式資料夾",
            "Carpeta del programa",
            "Dossier du programme",
            "Programmordner",
            "Pasta do programa",
            "Папка программы",
            "Cartella del programma",
            "Thư mục chương trình",
            "Folder program",
            "Program klasörü");
        public static string OptionsDataLabel => Pick(
            "Folder for the Android images, settings and logs",
            "Android 이미지, 설정, 로그를 둘 폴더",
            "Android のイメージ、設定、ログを置くフォルダー",
            "存放 Android 映像、设置和日志的文件夹",
            "存放 Android 映像、設定和記錄的資料夾",
            "Carpeta para las imágenes, la configuración y los registros de Android",
            "Dossier des images, des paramètres et des journaux d'Android",
            "Ordner für die Android-Images, Einstellungen und Protokolle",
            "Pasta para as imagens, configurações e logs do Android",
            "Папка для образов, параметров и журналов Android",
            "Cartella per le immagini, le impostazioni e i log di Android",
            "Thư mục chứa ảnh hệ thống, cài đặt và nhật ký của Android",
            "Folder untuk image, pengaturan, dan log Android",
            "Android görüntüleri, ayarları ve günlükleri için klasör");
        public static string OptionsDataNote => Pick(
            "A folder in your own profile becomes each user's own. Any other folder gets one private folder per user. Changing it later moves everyone's data there.",
            "내 프로필 안의 폴더는 사용자마다 각자의 폴더가 됩니다. 다른 폴더에는 사용자마다 그 사용자만 여는 폴더가 생깁니다. 나중에 바꾸면 모두의 데이터가 그곳으로 옮겨집니다.",
            "自分のプロファイル内のフォルダーは、ユーザーごとにそれぞれのフォルダーになります。ほかのフォルダーには、ユーザーごとに本人だけが開けるフォルダーが作られます。あとで変更すると、全員のデータがそこへ移動します。",
            "你个人配置文件中的文件夹会成为每个用户各自的文件夹。其他文件夹中会为每个用户创建仅本人可访问的文件夹。以后更改时，所有人的数据都会移到那里。",
            "你設定檔中的資料夾會成為每位使用者各自的資料夾。其他資料夾中會為每位使用者建立僅本人可存取的資料夾。之後變更時，所有人的資料都會移到那裡。",
            "Una carpeta de su propio perfil pasa a ser la de cada usuario. En cualquier otra carpeta, cada usuario tiene una carpeta privada. Si la cambia más adelante, los datos de todos se mueven allí.",
            "Un dossier de votre profil devient celui de chaque utilisateur. Tout autre dossier reçoit un dossier privé par utilisateur. Le changer plus tard y déplace les données de tous.",
            "Ein Ordner in Ihrem eigenen Profil wird für jeden Benutzer zu dessen eigenem. Jeder andere Ordner erhält einen privaten Ordner pro Benutzer. Eine spätere Änderung verschiebt die Daten aller dorthin.",
            "Uma pasta no seu próprio perfil passa a ser a de cada usuário. Qualquer outra pasta recebe uma pasta privada por usuário. Alterá-la depois move os dados de todos para lá.",
            "Папка в вашем профиле становится собственной папкой каждого пользователя. В любой другой папке у каждого пользователя будет своя закрытая папка. При последующем изменении данные всех перемещаются туда.",
            "Una cartella nel tuo profilo diventa quella di ogni utente. Qualsiasi altra cartella riceve una cartella privata per utente. Se la cambi in seguito, i dati di tutti vengono spostati lì.",
            "Thư mục trong hồ sơ của bạn sẽ trở thành thư mục riêng của từng người dùng. Thư mục khác sẽ có một thư mục riêng cho mỗi người dùng. Đổi sau này sẽ chuyển dữ liệu của mọi người sang đó.",
            "Folder di profil Anda sendiri menjadi folder milik setiap pengguna. Folder lain mendapat satu folder pribadi per pengguna. Mengubahnya nanti memindahkan data semua orang ke sana.",
            "Kendi profilinizdeki bir klasör her kullanıcının kendi klasörü olur. Başka bir klasörde her kullanıcı için özel bir klasör oluşturulur. Daha sonra değiştirmek herkesin verilerini oraya taşır.");
        public static string OptionsInvalid => Pick(
            "Choose a full path, such as C:\\Program Files\\DSA.",
            "C:\\Program Files\\DSA처럼 전체 경로를 고르세요.",
            "C:\\Program Files\\DSA のような完全なパスを選んでください。",
            "请选择完整路径，例如 C:\\Program Files\\DSA。",
            "請選擇完整路徑，例如 C:\\Program Files\\DSA。",
            "Elija una ruta completa, como C:\\Program Files\\DSA.",
            "Choisissez un chemin complet, par exemple C:\\Program Files\\DSA.",
            "Wählen Sie einen vollständigen Pfad, etwa C:\\Program Files\\DSA.",
            "Escolha um caminho completo, como C:\\Program Files\\DSA.",
            "Выберите полный путь, например C:\\Program Files\\DSA.",
            "Scegli un percorso completo, ad esempio C:\\Program Files\\DSA.",
            "Hãy chọn đường dẫn đầy đủ, chẳng hạn C:\\Program Files\\DSA.",
            "Pilih jalur lengkap, misalnya C:\\Program Files\\DSA.",
            "C:\\Program Files\\DSA gibi tam bir yol seçin.");
        public static string BrowseButton => Pick(
            "Browse",
            "찾아보기",
            "参照",
            "浏览",
            "瀏覽",
            "Examinar",
            "Parcourir",
            "Durchsuchen",
            "Procurar",
            "Обзор",
            "Sfoglia",
            "Duyệt",
            "Telusuri",
            "Gözat");
        public static string BrowseProgramTitle => Pick(
            "Choose the program folder",
            "프로그램 폴더 선택",
            "プログラム フォルダーの選択",
            "选择程序文件夹",
            "選擇程式資料夾",
            "Elija la carpeta del programa",
            "Choisissez le dossier du programme",
            "Programmordner auswählen",
            "Escolha a pasta do programa",
            "Выберите папку программы",
            "Scegli la cartella del programma",
            "Chọn thư mục chương trình",
            "Pilih folder program",
            "Program klasörünü seçin");
        public static string BrowseDataTitle => Pick(
            "Choose the folder for the Android images, settings and logs",
            "Android 이미지, 설정, 로그를 둘 폴더 선택",
            "Android のイメージ、設定、ログを置くフォルダーの選択",
            "选择存放 Android 映像、设置和日志的文件夹",
            "選擇存放 Android 映像、設定和記錄的資料夾",
            "Elija la carpeta para las imágenes, la configuración y los registros de Android",
            "Choisissez le dossier des images, des paramètres et des journaux d'Android",
            "Ordner für die Android-Images, Einstellungen und Protokolle auswählen",
            "Escolha a pasta para as imagens, configurações e logs do Android",
            "Выберите папку для образов, параметров и журналов Android",
            "Scegli la cartella per le immagini, le impostazioni e i log di Android",
            "Chọn thư mục chứa ảnh hệ thống, cài đặt và nhật ký của Android",
            "Pilih folder untuk image, pengaturan, dan log Android",
            "Android görüntüleri, ayarları ve günlükleri için klasörü seçin");

        public static string ModifyText => Pick(
            "Desktop Subsystem for Android is installed. Repair puts back missing or damaged files. Uninstall removes the program and the downloaded Android images, and keeps each user's Android data.",
            "Desktop Subsystem for Android가 설치되어 있습니다. 복구하면 없어지거나 손상된 파일을 되돌립니다. 제거하면 프로그램과 내려받은 Android 이미지를 지우고, 사용자마다의 Android 데이터는 남깁니다.",
            "Desktop Subsystem for Android はインストールされています。[修復] は、見つからないファイルや破損したファイルを元に戻します。[アンインストール] は、プログラムとダウンロードした Android イメージを削除し、各ユーザーの Android データは残します。",
            "Desktop Subsystem for Android 已安装。“修复”会恢复缺失或损坏的文件。“卸载”会删除程序和已下载的 Android 映像，并保留每个用户的 Android 数据。",
            "Desktop Subsystem for Android 已安裝。「修復」會還原遺失或損毀的檔案。「解除安裝」會移除程式和已下載的 Android 映像，並保留每位使用者的 Android 資料。",
            "Desktop Subsystem for Android está instalado. Reparar restaura los archivos que faltan o están dañados. Desinstalar quita el programa y las imágenes de Android descargadas, y conserva los datos de Android de cada usuario.",
            "Desktop Subsystem for Android est installé. Réparer remet en place les fichiers manquants ou endommagés. Désinstaller supprime le programme et les images Android téléchargées, et conserve les données Android de chaque utilisateur.",
            "Desktop Subsystem for Android ist installiert. „Reparieren“ stellt fehlende oder beschädigte Dateien wieder her. „Deinstallieren“ entfernt das Programm und die heruntergeladenen Android-Images und behält die Android-Daten jedes Benutzers.",
            "O Desktop Subsystem for Android está instalado. Reparar restaura arquivos ausentes ou danificados. Desinstalar remove o programa e as imagens do Android baixadas, e mantém os dados do Android de cada usuário.",
            "Desktop Subsystem for Android установлен. «Восстановить» возвращает отсутствующие или повреждённые файлы. «Удалить» удаляет программу и скачанные образы Android, но сохраняет данные Android каждого пользователя.",
            "Desktop Subsystem for Android è installato. Ripara ripristina i file mancanti o danneggiati. Disinstalla rimuove il programma e le immagini di Android scaricate, e mantiene i dati di Android di ogni utente.",
            "Desktop Subsystem for Android đã được cài đặt. Sửa chữa sẽ khôi phục các tệp bị thiếu hoặc bị hỏng. Gỡ cài đặt sẽ xóa chương trình và các ảnh hệ thống Android đã tải xuống, nhưng giữ lại dữ liệu Android của từng người dùng.",
            "Desktop Subsystem for Android sudah terpasang. Perbaiki mengembalikan file yang hilang atau rusak. Copot pemasangan menghapus program dan image Android yang diunduh, serta menyimpan data Android setiap pengguna.",
            "Desktop Subsystem for Android yüklü. Onar, eksik veya hasarlı dosyaları geri getirir. Kaldır, programı ve indirilen Android görüntülerini kaldırır; her kullanıcının Android verilerini korur.");
        public static string SuccessInstallText => Pick(
            "Android is downloading in the background. Type dsa status in a terminal to follow it.",
            "Android를 백그라운드에서 내려받고 있습니다. 진행 상황은 터미널에서 dsa status를 입력해 확인하세요.",
            "Android をバックグラウンドでダウンロードしています。進行状況はターミナルで dsa status と入力して確認してください。",
            "Android 正在后台下载。在终端中输入 dsa status 可查看进度。",
            "Android 正在背景下載。在終端機中輸入 dsa status 即可查看進度。",
            "Android se está descargando en segundo plano. Escriba dsa status en un terminal para seguir el progreso.",
            "Android se télécharge en arrière-plan. Tapez dsa status dans un terminal pour suivre la progression.",
            "Android wird im Hintergrund heruntergeladen. Geben Sie dsa status in einem Terminal ein, um den Fortschritt zu verfolgen.",
            "O Android está sendo baixado em segundo plano. Digite dsa status em um terminal para acompanhar.",
            "Android скачивается в фоновом режиме. Чтобы следить за ходом, введите dsa status в терминале.",
            "Android viene scaricato in background. Digita dsa status in un terminale per seguire l'avanzamento.",
            "Android đang được tải xuống trong nền. Nhập dsa status trong cửa sổ dòng lệnh để theo dõi.",
            "Android sedang diunduh di latar belakang. Ketik dsa status di terminal untuk memantaunya.",
            "Android arka planda indiriliyor. İlerlemeyi izlemek için bir terminale dsa status yazın.");
        public static string SuccessInstallTextBundledImage => Pick(
            "The DSA service is running. Type dsa status in a terminal to see your Android.",
            "DSA 서비스가 실행 중입니다. 내 Android 상태는 터미널에서 dsa status를 입력해 확인하세요.",
            "DSA サービスが実行中です。Android の状態はターミナルで dsa status と入力して確認してください。",
            "DSA 服务正在运行。在终端中输入 dsa status 可查看你的 Android。",
            "DSA 服務正在執行。在終端機中輸入 dsa status 即可查看您的 Android。",
            "El servicio DSA se está ejecutando. Escriba dsa status en un terminal para ver su Android.",
            "Le service DSA est en cours d'exécution. Tapez dsa status dans un terminal pour voir votre Android.",
            "Der DSA-Dienst wird ausgeführt. Geben Sie dsa status in einem Terminal ein, um Ihr Android zu sehen.",
            "O serviço do DSA está em execução. Digite dsa status em um terminal para ver seu Android.",
            "Служба DSA запущена. Чтобы увидеть состояние Android, введите dsa status в терминале.",
            "Il servizio DSA è in esecuzione. Digita dsa status in un terminale per vedere il tuo Android.",
            "Dịch vụ DSA đang chạy. Nhập dsa status trong cửa sổ dòng lệnh để xem Android của bạn.",
            "Layanan DSA sedang berjalan. Ketik dsa status di terminal untuk melihat Android Anda.",
            "DSA hizmeti çalışıyor. Android'inizi görmek için bir terminale dsa status yazın.");
        public static string SuccessUninstallText => Pick(
            "Each user's Android data is kept in their profile, under AppData\\Local\\DSA, until they delete it.",
            "사용자마다 Android 데이터는 직접 지울 때까지 각자의 프로필 아래 AppData\\Local\\DSA에 남습니다.",
            "各ユーザーの Android データは、本人が削除するまでそのユーザーのプロファイルの AppData\\Local\\DSA に残ります。",
            "每个用户的 Android 数据会保留在其个人配置文件的 AppData\\Local\\DSA 下，直到用户自行删除。",
            "每位使用者的 Android 資料會保留在其設定檔的 AppData\\Local\\DSA 下，直到使用者自行刪除。",
            "Los datos de Android de cada usuario se conservan en su perfil, en AppData\\Local\\DSA, hasta que los elimine.",
            "Les données Android de chaque utilisateur restent dans son profil, sous AppData\\Local\\DSA, jusqu'à ce qu'il les supprime.",
            "Die Android-Daten jedes Benutzers bleiben in seinem Profil unter AppData\\Local\\DSA, bis er sie löscht.",
            "Os dados do Android de cada usuário ficam no perfil dele, em AppData\\Local\\DSA, até que ele os exclua.",
            "Данные Android каждого пользователя остаются в его профиле, в папке AppData\\Local\\DSA, пока он их не удалит.",
            "I dati di Android di ogni utente restano nel suo profilo, in AppData\\Local\\DSA, finché non li elimina.",
            "Dữ liệu Android của từng người dùng được giữ trong hồ sơ của họ, tại AppData\\Local\\DSA, cho đến khi họ xóa.",
            "Data Android setiap pengguna tetap disimpan di profilnya, di AppData\\Local\\DSA, sampai pengguna menghapusnya.",
            "Her kullanıcının Android verileri, kendisi silene kadar profilinde AppData\\Local\\DSA altında kalır.");
        public const string CodeInText = "dsa status";
        /// <summary>The commands in the texts, which the window shows as code.</summary>
        internal static readonly string[] Commands = { CodeInText };

        // The question before installing when virtualization is off: what was found, one line
        // each, then whether to turn it on (VirtualizationOffer.Question puts them together).
        public static string VirtualizationIntro => Pick(
            "Windows cannot run Android's virtual machine yet. Setup found:",
            "Windows가 아직 Android의 가상 머신을 실행할 수 없습니다. 설치 프로그램이 찾은 것은 다음과 같습니다.",
            "Windows はまだ Android の仮想マシンを実行できません。セットアップで次のことが見つかりました。",
            "Windows 暂时还无法运行 Android 的虚拟机。安装程序发现：",
            "Windows 目前還無法執行 Android 的虛擬機器。安裝程式發現：",
            "Windows aún no puede ejecutar la máquina virtual de Android. La instalación encontró lo siguiente:",
            "Windows ne peut pas encore exécuter la machine virtuelle d'Android. L'installation a trouvé :",
            "Windows kann den virtuellen Computer von Android noch nicht ausführen. Das Setup hat Folgendes gefunden:",
            "O Windows ainda não consegue executar a máquina virtual do Android. A instalação encontrou:",
            "Windows пока не может запустить виртуальную машину Android. Программа установки обнаружила:",
            "Windows non può ancora eseguire la macchina virtuale di Android. L'installazione ha trovato:",
            "Windows chưa thể chạy máy ảo của Android. Trình cài đặt đã tìm thấy:",
            "Windows belum dapat menjalankan mesin virtual Android. Penyiapan menemukan:",
            "Windows henüz Android'in sanal makinesini çalıştıramıyor. Kurulumun bulduğu:");
        public static string VirtualizationAsk => Pick(
            "Turn these on now? Setup changes only what is listed, then recommends restarting the computer. If you install without turning them on, DSA Settings offers to turn them on later. If you cancel setup, nothing is installed or changed.",
            "지금 켜시겠습니까? 설치 프로그램은 적힌 것만 바꾸고, 그런 다음 컴퓨터를 다시 시작하도록 권합니다. 켜지 않고 설치하면 나중에 DSA 설정에서 켤 수 있습니다. 설치를 취소하면 아무것도 설치하거나 바꾸지 않습니다.",
            "今すぐオンにしますか? セットアップは挙げたものだけを変更し、その後コンピューターの再起動をお勧めします。オンにせずにインストールした場合は、後で DSA の設定からオンにできます。セットアップをキャンセルすると、何もインストールも変更もされません。",
            "现在开启这些吗？安装程序只更改列出的项目，然后建议重新启动电脑。如果不开启直接安装，之后可以在 DSA 设置中开启。如果取消安装，则不会安装或更改任何内容。",
            "現在要開啟這些嗎？安裝程式只會變更列出的項目，然後建議重新啟動電腦。如果不開啟直接安裝，之後可以在 DSA 設定中開啟。如果取消安裝，則不會安裝或變更任何項目。",
            "¿Activarlos ahora? La instalación cambia solo lo indicado y después recomienda reiniciar el equipo. Si instala sin activarlos, la configuración de DSA ofrece activarlos más tarde. Si cancela la instalación, no se instala ni se cambia nada.",
            "Les activer maintenant ? L'installation ne modifie que ce qui est indiqué, puis recommande de redémarrer l'ordinateur. Si vous installez sans les activer, les paramètres de DSA proposent de les activer plus tard. Si vous annulez l'installation, rien n'est installé ni modifié.",
            "Jetzt einschalten? Das Setup ändert nur das Aufgeführte und empfiehlt danach einen Neustart des Computers. Wenn Sie installieren, ohne sie einzuschalten, bieten die DSA-Einstellungen später an, sie einzuschalten. Wenn Sie das Setup abbrechen, wird nichts installiert oder geändert.",
            "Ativar agora? A instalação altera somente o que está listado e depois recomenda reiniciar o computador. Se você instalar sem ativá-los, as configurações do DSA oferecem ativá-los depois. Se você cancelar a instalação, nada é instalado nem alterado.",
            "Включить сейчас? Программа установки изменит только перечисленное, а затем порекомендует перезагрузить компьютер. Если установить, не включая, настройки DSA предложат включить это позже. Если отменить установку, ничего не будет установлено или изменено.",
            "Attivarli adesso? L'installazione modifica solo ciò che è elencato, poi consiglia di riavviare il computer. Se installi senza attivarli, le impostazioni di DSA propongono di attivarli più tardi. Se annulli l'installazione, non viene installato né modificato nulla.",
            "Bật ngay bây giờ? Trình cài đặt chỉ thay đổi những gì được liệt kê, sau đó khuyên bạn khởi động lại máy tính. Nếu cài đặt mà không bật, Cài đặt DSA sẽ đề nghị bật chúng sau. Nếu hủy cài đặt, sẽ không có gì được cài đặt hay thay đổi.",
            "Aktifkan sekarang? Penyiapan hanya mengubah yang tercantum, lalu menyarankan untuk memulai ulang komputer. Jika Anda memasang tanpa mengaktifkannya, Pengaturan DSA menawarkan untuk mengaktifkannya nanti. Jika Anda membatalkan penyiapan, tidak ada yang dipasang atau diubah.",
            "Şimdi açılsın mı? Kurulum yalnızca listelenenleri değiştirir, ardından bilgisayarı yeniden başlatmanızı önerir. Açmadan yüklerseniz DSA Ayarları bunları daha sonra açmayı önerir. Kurulumu iptal ederseniz hiçbir şey yüklenmez veya değiştirilmez.");

        // The ARM64 package on an ARM64 PC without .NET Framework 4.8.1: what is needed, then
        // the sentence around the link to Microsoft's download page (before it, the link, after).
        public static string NetFrameworkHeader => Pick(
            ".NET Framework 4.8.1 is needed",
            ".NET Framework 4.8.1이 필요합니다",
            ".NET Framework 4.8.1 が必要です",
            "需要 .NET Framework 4.8.1",
            "需要 .NET Framework 4.8.1",
            "Se necesita .NET Framework 4.8.1",
            ".NET Framework 4.8.1 est requis",
            ".NET Framework 4.8.1 wird benötigt",
            "É necessário o .NET Framework 4.8.1",
            "Требуется .NET Framework 4.8.1",
            "È necessario .NET Framework 4.8.1",
            "Cần .NET Framework 4.8.1",
            ".NET Framework 4.8.1 diperlukan",
            ".NET Framework 4.8.1 gerekiyor");
        public static string NetFrameworkBefore => Pick(
            "The ARM64 version of Desktop Subsystem for Android needs .NET Framework 4.8.1 or later, which this PC does not have. Setup has changed nothing. Get it through Windows Update or from ",
            "ARM64용 Desktop Subsystem for Android에는 .NET Framework 4.8.1 이상이 필요한데, 이 PC에는 없습니다. 설치 프로그램은 아무것도 바꾸지 않았습니다. Windows 업데이트나 ",
            "ARM64 版の Desktop Subsystem for Android には .NET Framework 4.8.1 以降が必要ですが、この PC にはありません。セットアップは何も変更していません。Windows Update または ",
            "ARM64 版 Desktop Subsystem for Android 需要 .NET Framework 4.8.1 或更高版本，而这台电脑上没有。安装程序未做任何更改。请通过 Windows 更新或 ",
            "ARM64 版 Desktop Subsystem for Android 需要 .NET Framework 4.8.1 或更新版本，而這台電腦上沒有。安裝程式未做任何變更。請透過 Windows Update 或 ",
            "La versión ARM64 de Desktop Subsystem for Android necesita .NET Framework 4.8.1 o posterior, y este equipo no lo tiene. La instalación no ha cambiado nada. Consígalo en Windows Update o en ",
            "La version ARM64 de Desktop Subsystem for Android nécessite .NET Framework 4.8.1 ou version ultérieure, absent de ce PC. L'installation n'a rien modifié. Obtenez-le via Windows Update ou sur ",
            "Die ARM64-Version von Desktop Subsystem for Android benötigt .NET Framework 4.8.1 oder höher, das auf diesem PC fehlt. Das Setup hat nichts geändert. Installieren Sie es über Windows Update oder von ",
            "A versão ARM64 do Desktop Subsystem for Android precisa do .NET Framework 4.8.1 ou posterior, que este PC não tem. A instalação não alterou nada. Obtenha-o pelo Windows Update ou na ",
            "Версии Desktop Subsystem for Android для ARM64 нужна платформа .NET Framework 4.8.1 или новее, а на этом компьютере её нет. Установка ничего не изменила. Установите её через Центр обновления Windows или со ",
            "La versione ARM64 di Desktop Subsystem for Android richiede .NET Framework 4.8.1 o versione successiva, che questo PC non ha. L'installazione non ha modificato nulla. Ottienilo tramite Windows Update o dalla ",
            "Phiên bản ARM64 của Desktop Subsystem for Android cần .NET Framework 4.8.1 trở lên, nhưng máy tính này chưa có. Trình cài đặt chưa thay đổi gì. Hãy cài đặt qua Windows Update hoặc từ ",
            "Versi ARM64 Desktop Subsystem for Android memerlukan .NET Framework 4.8.1 atau yang lebih baru, yang tidak ada di PC ini. Penyiapan belum mengubah apa pun. Dapatkan melalui Windows Update atau dari ",
            "Desktop Subsystem for Android'in ARM64 sürümü .NET Framework 4.8.1 veya üstünü gerektirir ve bu bilgisayarda yok. Kurulum hiçbir şeyi değiştirmedi. Windows Update üzerinden ya da ");
        public static string NetFrameworkLink => Pick(
            "Microsoft's .NET Framework 4.8.1 download page",
            "Microsoft의 .NET Framework 4.8.1 다운로드 페이지",
            "Microsoft の .NET Framework 4.8.1 ダウンロード ページ",
            "Microsoft 的 .NET Framework 4.8.1 下载页面",
            "Microsoft 的 .NET Framework 4.8.1 下載頁面",
            "la página de descarga de .NET Framework 4.8.1 de Microsoft",
            "la page de téléchargement de .NET Framework 4.8.1 de Microsoft",
            "Microsofts Downloadseite für .NET Framework 4.8.1",
            "página de download do .NET Framework 4.8.1 da Microsoft",
            "страницы загрузки .NET Framework 4.8.1 на сайте Microsoft",
            "pagina di download di .NET Framework 4.8.1 di Microsoft",
            "trang tải xuống .NET Framework 4.8.1 của Microsoft",
            "halaman unduhan .NET Framework 4.8.1 dari Microsoft",
            "Microsoft'un .NET Framework 4.8.1 indirme sayfasından");
        public static string NetFrameworkAfter => Pick(
            ", then run setup again.",
            "에서 받아 설치한 뒤 설치 프로그램을 다시 실행하세요.",
            " から入手してインストールし、セットアップをもう一度実行してください。",
            "获取并安装，然后再次运行安装程序。",
            "取得並安裝，然後再次執行安裝程式。",
            " y vuelva a ejecutar la instalación.",
            ", puis relancez l'installation.",
            " und führen Sie das Setup dann erneut aus.",
            " e execute a instalação novamente.",
            ", затем снова запустите установку.",
            ", quindi esegui di nuovo l'installazione.",
            ", rồi chạy lại trình cài đặt.",
            ", lalu jalankan penyiapan lagi.",
            " yükleyin, ardından kurulumu yeniden çalıştırın.");
        // The switches start each entry at the left, and what one does follows indented by four
        // spaces, on as many lines in every language as in English. The help is set in a
        // fixed-width font, so the columns line up.
        public static string HelpText => HelpTextFolders + "\n" + HelpUserFolder;
        private static string HelpUserFolder => Pick(
            "UserDataFolder=<folder>\n" +
            "    sets the folder where each user's\n" +
            "    Android data is kept.",
            "UserDataFolder=<폴더>\n" +
            "    사용자마다 Android 데이터를\n" +
            "    둘 곳을 정합니다.",
            "UserDataFolder=<フォルダー>\n" +
            "    各ユーザーの Android データを\n" +
            "    置く場所を設定します。",
            "UserDataFolder=<文件夹>\n" +
            "    设置每个用户的 Android 数据的\n" +
            "    存放位置。",
            "UserDataFolder=<資料夾>\n" +
            "    設定每位使用者的 Android 資料的\n" +
            "    存放位置。",
            "UserDataFolder=<carpeta>\n" +
            "    establece dónde se guardan los datos\n" +
            "    de Android de cada usuario.",
            "UserDataFolder=<dossier>\n" +
            "    définit où sont conservées les données\n" +
            "    Android de chaque utilisateur.",
            "UserDataFolder=<Ordner>\n" +
            "    legt fest, wo die Android-Daten\n" +
            "    jedes Benutzers liegen.",
            "UserDataFolder=<pasta>\n" +
            "    define onde ficam os dados do Android\n" +
            "    de cada usuário.",
            "UserDataFolder=<папка>\n" +
            "    задает, где хранятся данные Android\n" +
            "    каждого пользователя.",
            "UserDataFolder=<cartella>\n" +
            "    imposta dove sono conservati i dati\n" +
            "    di Android di ogni utente.",
            "UserDataFolder=<thư mục>\n" +
            "    đặt nơi lưu dữ liệu Android của\n" +
            "    từng người dùng.",
            "UserDataFolder=<folder>\n" +
            "    menetapkan tempat data Android\n" +
            "    setiap pengguna disimpan.",
            "UserDataFolder=<klasör>\n" +
            "    her kullanıcının Android verilerinin\n" +
            "    tutulacağı yeri belirler.");
        public static string OptionsUserLabel => Pick(
            "Folder for each user's Android data",
            "사용자마다 Android 데이터를 둘 폴더",
            "各ユーザーの Android データを置くフォルダー",
            "存放每个用户 Android 数据的文件夹",
            "存放每位使用者 Android 資料的資料夾",
            "Carpeta para los datos de Android de cada usuario",
            "Dossier des données Android de chaque utilisateur",
            "Ordner für die Android-Daten jedes Benutzers",
            "Pasta para os dados do Android de cada usuário",
            "Папка для данных Android каждого пользователя",
            "Cartella per i dati di Android di ogni utente",
            "Thư mục chứa dữ liệu Android của từng người dùng",
            "Folder untuk data Android setiap pengguna",
            "Her kullanıcının Android verileri için klasör");
        public static string BrowseUserTitle => Pick(
            "Choose the folder for each user's Android data",
            "사용자마다 Android 데이터를 둘 폴더 선택",
            "各ユーザーの Android データを置くフォルダーの選択",
            "选择存放每个用户 Android 数据的文件夹",
            "選擇存放每位使用者 Android 資料的資料夾",
            "Elija la carpeta para los datos de Android de cada usuario",
            "Choisissez le dossier des données Android de chaque utilisateur",
            "Ordner für die Android-Daten jedes Benutzers auswählen",
            "Escolha a pasta para os dados do Android de cada usuário",
            "Выберите папку для данных Android каждого пользователя",
            "Scegli la cartella per i dati di Android di ogni utente",
            "Chọn thư mục chứa dữ liệu Android của từng người dùng",
            "Pilih folder untuk data Android setiap pengguna",
            "Her kullanıcının Android verileri için klasörü seçin");
        private static string HelpTextFolders => Pick(
            "/install | /repair | /uninstall | /layout [folder]\n" +
            "    installs, repairs, uninstalls or copies the setup\n" +
            "    files to a folder.\n" +
            "/passive | /quiet\n" +
            "    shows only progress, or nothing at all.\n" +
            "/norestart\n" +
            "    never restarts the computer.\n" +
            "/log log.txt\n" +
            "    writes a log to the file.\n" +
            "InstallFolder=<folder> DataFolder=<folder>\n" +
            "    sets the program folder and the folder for the\n" +
            "    Android images, settings and logs.",
            "/install | /repair | /uninstall | /layout [폴더]\n" +
            "    설치, 복구, 제거하거나 설치 파일을 폴더에\n" +
            "    복사합니다.\n" +
            "/passive | /quiet\n" +
            "    진행 상황만 보이거나 아무것도 보이지 않습니다.\n" +
            "/norestart\n" +
            "    컴퓨터를 다시 시작하지 않습니다.\n" +
            "/log log.txt\n" +
            "    로그를 파일에 씁니다.\n" +
            "InstallFolder=<폴더> DataFolder=<폴더>\n" +
            "    프로그램 폴더와 Android 이미지, 설정, 로그를\n" +
            "    둘 폴더를 정합니다.",
            "/install | /repair | /uninstall | /layout [フォルダー]\n" +
            "    インストール、修復、アンインストールを行うか、\n" +
            "    セットアップ ファイルをフォルダーにコピーします。\n" +
            "/passive | /quiet\n" +
            "    進行状況だけを表示するか、何も表示しません。\n" +
            "/norestart\n" +
            "    コンピューターを再起動しません。\n" +
            "/log log.txt\n" +
            "    ログをファイルに書き込みます。\n" +
            "InstallFolder=<フォルダー> DataFolder=<フォルダー>\n" +
            "    プログラム フォルダーと、Android のイメージ、\n" +
            "    設定、ログを置くフォルダーを指定します。",
            "/install | /repair | /uninstall | /layout [文件夹]\n" +
            "    安装、修复、卸载，或将安装文件复制到\n" +
            "    文件夹。\n" +
            "/passive | /quiet\n" +
            "    只显示进度，或完全不显示。\n" +
            "/norestart\n" +
            "    从不重启计算机。\n" +
            "/log log.txt\n" +
            "    将日志写入该文件。\n" +
            "InstallFolder=<文件夹> DataFolder=<文件夹>\n" +
            "    设置程序文件夹，以及存放 Android 映像、\n" +
            "    设置和日志的文件夹。",
            "/install | /repair | /uninstall | /layout [資料夾]\n" +
            "    安裝、修復、解除安裝，或將安裝檔案複製到\n" +
            "    資料夾。\n" +
            "/passive | /quiet\n" +
            "    只顯示進度，或完全不顯示。\n" +
            "/norestart\n" +
            "    永不重新啟動電腦。\n" +
            "/log log.txt\n" +
            "    將記錄寫入該檔案。\n" +
            "InstallFolder=<資料夾> DataFolder=<資料夾>\n" +
            "    設定程式資料夾，以及存放 Android 映像、\n" +
            "    設定和記錄的資料夾。",
            "/install | /repair | /uninstall | /layout [carpeta]\n" +
            "    instala, repara, desinstala o copia los archivos\n" +
            "    de instalación en una carpeta.\n" +
            "/passive | /quiet\n" +
            "    muestra solo el progreso, o nada en absoluto.\n" +
            "/norestart\n" +
            "    nunca reinicia el equipo.\n" +
            "/log log.txt\n" +
            "    escribe un registro en el archivo.\n" +
            "InstallFolder=<carpeta> DataFolder=<carpeta>\n" +
            "    establece la carpeta del programa y la carpeta\n" +
            "    de imágenes, configuración y registros de Android.",
            "/install | /repair | /uninstall | /layout [dossier]\n" +
            "    installe, répare, désinstalle ou copie les\n" +
            "    fichiers d'installation dans un dossier.\n" +
            "/passive | /quiet\n" +
            "    n'affiche que la progression, ou rien du tout.\n" +
            "/norestart\n" +
            "    ne redémarre jamais l'ordinateur.\n" +
            "/log log.txt\n" +
            "    écrit un journal dans le fichier.\n" +
            "InstallFolder=<dossier> DataFolder=<dossier>\n" +
            "    définit le dossier du programme et le dossier\n" +
            "    des images, paramètres et journaux d'Android.",
            "/install | /repair | /uninstall | /layout [Ordner]\n" +
            "    installiert, repariert, deinstalliert oder kopiert\n" +
            "    die Setupdateien in einen Ordner.\n" +
            "/passive | /quiet\n" +
            "    zeigt nur den Fortschritt oder gar nichts an.\n" +
            "/norestart\n" +
            "    startet den Computer nie neu.\n" +
            "/log log.txt\n" +
            "    schreibt ein Protokoll in die Datei.\n" +
            "InstallFolder=<Ordner> DataFolder=<Ordner>\n" +
            "    legt den Programmordner und den Ordner für die\n" +
            "    Android-Images, Einstellungen und Protokolle fest.",
            "/install | /repair | /uninstall | /layout [pasta]\n" +
            "    instala, repara, desinstala ou copia os arquivos\n" +
            "    de instalação para uma pasta.\n" +
            "/passive | /quiet\n" +
            "    mostra só o progresso, ou nada.\n" +
            "/norestart\n" +
            "    nunca reinicia o computador.\n" +
            "/log log.txt\n" +
            "    grava um log no arquivo.\n" +
            "InstallFolder=<pasta> DataFolder=<pasta>\n" +
            "    define a pasta do programa e a pasta das\n" +
            "    imagens, configurações e logs do Android.",
            "/install | /repair | /uninstall | /layout [папка]\n" +
            "    устанавливает, восстанавливает, удаляет или\n" +
            "    копирует файлы установки в папку.\n" +
            "/passive | /quiet\n" +
            "    показывает только ход работы или ничего.\n" +
            "/norestart\n" +
            "    никогда не перезагружает компьютер.\n" +
            "/log log.txt\n" +
            "    записывает журнал в файл.\n" +
            "InstallFolder=<папка> DataFolder=<папка>\n" +
            "    задаёт папку программы и папку для образов,\n" +
            "    параметров и журналов Android.",
            "/install | /repair | /uninstall | /layout [cartella]\n" +
            "    installa, ripara, disinstalla o copia i file di\n" +
            "    installazione in una cartella.\n" +
            "/passive | /quiet\n" +
            "    mostra solo l'avanzamento, o niente del tutto.\n" +
            "/norestart\n" +
            "    non riavvia mai il computer.\n" +
            "/log log.txt\n" +
            "    scrive un log nel file.\n" +
            "InstallFolder=<cartella> DataFolder=<cartella>\n" +
            "    imposta la cartella del programma e quella per\n" +
            "    le immagini, le impostazioni e i log di Android.",
            "/install | /repair | /uninstall | /layout [thư mục]\n" +
            "    cài đặt, sửa chữa, gỡ cài đặt hoặc sao chép tệp\n" +
            "    cài đặt vào một thư mục.\n" +
            "/passive | /quiet\n" +
            "    chỉ hiện tiến trình, hoặc không hiện gì cả.\n" +
            "/norestart\n" +
            "    không bao giờ khởi động lại máy tính.\n" +
            "/log log.txt\n" +
            "    ghi nhật ký vào tệp.\n" +
            "InstallFolder=<thư mục> DataFolder=<thư mục>\n" +
            "    đặt thư mục chương trình và thư mục chứa ảnh\n" +
            "    hệ thống, cài đặt và nhật ký của Android.",
            "/install | /repair | /uninstall | /layout [folder]\n" +
            "    memasang, memperbaiki, mencopot, atau menyalin\n" +
            "    file penyiapan ke folder.\n" +
            "/passive | /quiet\n" +
            "    hanya menampilkan progres, atau tidak sama sekali.\n" +
            "/norestart\n" +
            "    tidak pernah memulai ulang komputer.\n" +
            "/log log.txt\n" +
            "    menulis log ke file tersebut.\n" +
            "InstallFolder=<folder> DataFolder=<folder>\n" +
            "    menetapkan folder program dan folder untuk\n" +
            "    image, pengaturan, dan log Android.",
            "/install | /repair | /uninstall | /layout [klasör]\n" +
            "    yükler, onarır, kaldırır veya kurulum\n" +
            "    dosyalarını bir klasöre kopyalar.\n" +
            "/passive | /quiet\n" +
            "    yalnızca ilerlemeyi gösterir ya da hiç göstermez.\n" +
            "/norestart\n" +
            "    bilgisayarı asla yeniden başlatmaz.\n" +
            "/log log.txt\n" +
            "    dosyaya bir günlük yazar.\n" +
            "InstallFolder=<klasör> DataFolder=<klasör>\n" +
            "    program klasörünü ve Android görüntüleri,\n" +
            "    ayarları ve günlükleri için klasörü belirler.");
    }
}
