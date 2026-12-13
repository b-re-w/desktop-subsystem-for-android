<div align="center">

<img src="../../.github/assets/dsa-logo.png" width="112" height="112" alt="DSA 標誌">

# Desktop Subsystem for Android™

**讓 Android 應用程式成為真正的桌面視窗，全部建立在開放原始碼之上。**

[![Test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml)
[![Installer test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml)
[![Image test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml)
[![Kernel test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml)
[![Release](https://img.shields.io/github/v/release/thisisthepy/desktop-subsystem-for-android?sort=semver)](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE)

[English](../../README.md) · [한국어](README_ko.md) · [日本語](README_ja.md) · [简体中文](README_zh-CN.md) · **繁體中文** · [Español](README_es.md) · [Français](README_fr.md) · [Deutsch](README_de.md) · [Português (Brasil)](README_pt-BR.md) · [Русский](README_ru.md) · [Italiano](README_it.md) · [Tiếng Việt](README_vi.md) · [Bahasa Indonesia](README_id.md) · [Türkçe](README_tr.md)

</div>

> DSA 是獨立的開放原始碼專案。
> DSA 與 Microsoft 或 Google 沒有任何關聯，也未獲得其背書或贊助。
> Android 是 Google LLC 的商標。
> Windows 是 Microsoft 集團旗下公司的商標。

## 簡介

<p align="center">
  <img src="../../.github/assets/dsa-concept.png" alt="DSA 概念圖：Android 應用程式在 Windows 桌面上各自的視窗中開啟" width="860"><br>
  <sub>DSA 概念圖</sub>
</p>

DSA 在桌面上執行 Android 應用程式，並將每個 Android 工作顯示在一個原生的桌面視窗中。
每個應用程式都有自己的工作列按鈕、開始功能表項目、通知，以及已安裝應用程式清單中的項目。
這與 Microsoft 已於 2025 年 3 月 5 日終止的 Windows Subsystem for Android（WSA）相同。
DSA 的每個部分都是開放原始碼，因此任何人都能延續它。

**兩種結構。** 目前的版本 1.2.x 在自己專屬的輕量 VM 中執行 Android。
DSA 1.3.0 正在 `develop` 上開發，尚未發行，它沒有 VM：真正的 Linux 核心以一個主機程式執行（在 Windows 上是 `dsa-kernel.exe`），每個 Android 處理程序都是一個主機處理程序（請參閱[架構](#架構)）。
下文中沒有標明 1.3.0 的內容，說明的都是已發行的 1.2.x。

**狀態。** DSA 可在 Windows 11 的 x64 與 ARM64 電腦上執行。
1.0 之前的版本都是預先發行版。
從 1.0 起，版本分為穩定通道與預先發行通道（請參閱[更新與發行通道](#更新與發行通道)）。
各項功能都在 CI 中測試，而每次發行時也持續在實際硬體上手動檢查，因此歡迎回報您發現的問題。
其他主機仍在開發中，尚未發行（請參閱[支援平台](#支援平台)）。

**DSA 1.0 來了。** 第一個穩定版本讓 Android 應用程式重新回到 Windows 桌面。
[觀看發表影片](https://www.youtube.com/watch?v=4VgRY6QKiwM)。

## 支援平台

| 主機 | 狀態 |
|---|---|
| Windows 11，x64 | 以 `DSA-v<version>-win-x64-setup.exe` 發行（1.2.x，專屬 VM）。在開發中的 1.3.0 裡，核心以 `dsa-kernel.exe` 執行，每個 Android 處理程序都有一個 WHP 隔離區 |
| Windows 11，ARM64 | 以 `DSA-v<version>-win-arm64-setup.exe` 發行。Android 也是 ARM64，因此 ARM 應用程式不需轉譯即可執行 |
| Linux（x64、ARM64） | 開發中，尚未發行。VM 結構的 KVM 主機、Wayland 合成器，以及 `.deb` 與 `.rpm` 套件都能在 CI 中建置與執行。在 1.3.0 中，客體核心檢查每個呼叫，並將其中大部分直接交給主機核心 |
| macOS（Apple 晶片） | 開發中，尚未發行。以 Apple Virtualization 架構為基礎的主機及其應用程式套件組合都能在 CI 中建置。在 1.3.0 中，每個 Android 處理程序都有一個 Hypervisor.framework 隔離區 |
| Android | 預計在 1.3.0 中提供，尚未發行。與 Linux 相同，客體核心檢查每個呼叫，並將其中大部分直接交給主機核心 |
| 網頁瀏覽器（WASM） | 預計在 1.3.0 中提供，尚未發行。核心建置為 WebAssembly |

### Android 版本

DSA 支援最新的兩個 Android 主要版本：目前是 Android 16 與 Android 17。
當再新兩代的主要版本推出時，該版本就會結束支援，因此 Android 16 的支援會持續到 Android 18 發行為止。
映像更新程式會將每位使用者移到受支援的版本，而且絕不會自行降到較低的主要版本。
您可以在 DSA Settings 中或使用 `dsa android use` 選擇任一受支援的版本；改用較舊的版本會清除 Android 資料，因為 Android 無法讀取較新版本寫入的資料。

<p align="center">
  <img src="../../.github/assets/android-support.svg" alt="DSA 支援的 Android 版本時間軸：Android 16 與 17 自 2026 年 10 月的 DSA 0.1.0 起支援，Android 18 與 19 預計於 2027 年與 2028 年推出" width="860">
</p>

晚於今天的日期是預計日期，並非已發行的版本。

## 架構

<p align="center">
  <img src="../../.github/assets/dsa-architecture.svg" alt="DSA 架構：隔離區中的 Android 處理程序、以一個主機處理程序執行的真正 Linux 核心、在 HAL 之後透過主機本身 API 使用的裝置、每個 Android 工作一個主機視窗" width="860">
</p>

這是正在 `develop` 上開發的 DSA 1.3.0 的結構。
目前的版本 1.2.x 在專屬的輕量 VM 中執行 Android。

## 有何不同

- **沒有 VM。** 包含 binder 的真正 Linux 核心以一個主機程式執行：在 Windows 上是 `dsa-kernel.exe`。
  核心中新寫的只有 `arch/`；VFS、網路、排程器、記憶體管理與 SELinux 都是真正核心的。
  沒有 VM、沒有 VM 的固定記憶體、沒有虛擬磁碟、沒有虛擬網路卡，也沒有客體開機。
- **每個 Android 處理程序都是一個帶有隔離區的主機處理程序。** 隔離區在 Windows 上使用 WHP，在 macOS 上使用 Hypervisor.framework。
  隔離區既不包含 Android，也不包含核心：它不經修改地執行應用程式的程式碼，並將每一個 `syscall` 送往核心處理程序。
  bionic、ART、架構與系統服務都是真正的。
  因為隔離區，Windows 仍然需要開啟「虛擬機器平台」功能。
- **記憶體就是主機處理程序的記憶體。** 沒有 VM 的固定記憶體、記憶體上限、開機保留、客體 zram 或熱新增；壓縮與分頁由主機負責。
  目標是沒有開啟應用程式時實際記憶體低於 100 MiB；開啟應用程式只會增加該應用程式使用的部分，關閉後這部分立即歸還。
- **只有一個檔案快取。** 核心的檔案系統在主機檔案之上執行，使用主機的檔案快取，因此同一個檔案不會同時在兩個快取中。
  磁碟只佔用實際使用的部分，刪除的部分立即歸還主機。
- **裝置的使用方式與任何主機程式相同。** Android HAL 服務的裝置工作由核心處理程序透過主機本身的 API 完成。
  沒有虛擬硬體、沒有移交裝置的步驟，也沒有逐一裝置的同意。
  應用程式開啟裝置時裝置才開啟，關閉時即釋放；兩個程式能否共用裝置，由主機作業系統本身的規則決定。
- **每個 Android 處理程序都會顯示在工作管理員中。** 顯示的不是一個 VM（`vmmem`），而是 Android 的服務與應用程式，各自帶有記憶體與 CPU 用量。
  在那裡結束一個應用程式的處理程序，在 Android 看來就是該處理程序已終止。
- **沙箱有三層。** 應用程式與系統之間是客體核心（SELinux、每個應用程式一個 uid、seccomp），應用程式與主機之間是隔離區，核心處理程序與主機之間是 AppContainer 這類低權限。
- **每個 Android 工作一個主機視窗。** hwcomposer 將每個工作的圖層交給主機合成器，控制通道是核心處理程序內部的連線，而不是 VM 通訊端。
- **Doze 是閒置狀態。** Android 從不停止，也不使用快照。

## 安裝

**您需要** 一台搭載 Windows 11 的 x64 或 ARM64 電腦，並開啟 Windows 功能「虛擬機器平台」。
安裝程式會檢查此功能，若未開啟就會停止並顯示說明。

1. 開啟「虛擬機器平台」：前往「設定 > 系統 > 選用功能 > 更多 Windows 功能」，或在系統管理員終端機中執行 `dism /online /enable-feature /featurename:VirtualMachinePlatform /all`。
   然後重新啟動。
2. 從[最新版本](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest)下載 `DSA-v<version>-win-x64-setup.exe`（ARM64 電腦則下載 `DSA-v<version>-win-arm64-setup.exe`），並以 `SHA256SUMS.txt` 核對。
3. 執行該檔案。
   安裝程式會安裝 `DsaHost` 服務、`dsa` 指令、DSA Settings、APK Installer，以及第一個 Android 映像（安裝程式未內含映像時會另行下載）。
   Android 會在您登入時啟動，因此您開啟的第一個應用程式不必等待開機。

不必建置核心，也不會變更您的 WSL 設定：DSA 隨附自己的核心與自己的 VM。
解除安裝會移除 DSA 寫入的所有內容，但保留每位使用者的 Android 磁碟。

## 更新與發行通道

DSA 會更新自身與 Android 映像。
兩者都經過簽署，簽章、大小或雜湊值不符的內容一律不會套用。

- **DSA 本身。** 服務會檢查一份已簽署的版本清單，並在沒有任何使用者的 Android 正在執行時安裝較新的版本；否則會等待，而 `dsa update` 會立即安裝。
  安裝前後都會通知您。
  更新絕不會將 DSA 降到較低的版本。
- **通道。** 從 1.0 起有兩個通道：**stable**（穩定），以及供仍在完成中的版本使用的 **pre-release**（預先發行）。
  預先發行通道會取兩者中較新的版本。
  您的通道取決於您使用的安裝程式，升級時會保留。
  可在 DSA Settings 的 **Updates**（更新）頁面上以 **Get pre-release versions**（取得預先發行版本）變更，或執行 `dsa settings set prerelease-updates on|off`（系統管理員）。
  離開預先發行通道絕不會讓 DSA 退回舊版：它會等待更新的穩定版本。
  1.0 之前的每個版本都是預先發行版。
- **Android 映像。** 映像更新與通道無關。
  無法開機的映像會由上一個正常的映像取代，`dsa status` 也會說明這一點。
  開啟 **Restart Android into updates by itself**（自動重新啟動 Android 以套用更新）時，Android 會在沒有任何應用程式視窗開啟時重新啟動，以套用已下載的更新。
- **關閉更新。** 系統管理員可以在 **Updates** 頁面上關閉 **Update DSA automatically**（自動更新 DSA）與 **Update the Android image automatically**（自動更新 Android 映像）。

穩定版本只從 `release` 經過審查後產生。
準備下一個版本的 `preview` 的建置是預先發行版，或供貢獻者使用的測試建置。

## 快速入門

從開始功能表開啟 Android 應用程式，或使用 `dsa` 指令：

```
dsa status                          # Android 的狀態與任何待處理的更新
dsa install app.apk                 # 安裝 APK 或分割 APK 套件組合（.xapk、.apks、.apkm）
dsa apps list                       # 已安裝的應用程式
dsa launch com.android.settings     # 在應用程式自己的視窗中開啟它
dsa settings set clipboard off      # 變更設定（DSA Settings 中有相同的開關）
dsa logcat -d -b all *:W            # Android 的記錄，警告以上層級
dsa logs collect -o diag.zip        # 問題回報所需的一切，打包成一個 zip
```

不加引數執行 `dsa` 會列出所有指令。
Android 的記錄保存在記憶體中，只在有程式讀取時才傳到主機。
請將 `diag.zip` 附加到問題回報中。

## 限制

在已發行的 1.2.x 中，以下是目前的情況：

- 只發行了 Windows 版本。Linux 與 macOS 正在開發中，Android 與網頁瀏覽器主機預計在 1.3.0 中提供。
- Android 在專用虛擬機器中執行，因此工作管理員顯示的是虛擬機器（`vmmem`），而不是每個 Android 處理程序。沒有虛擬機器的結構是開發中的 1.3.0。
- 只能執行 64 位元應用程式：`arm64-v8a`，以及在 x64 上的 `x86_64`。32 位元應用程式無法執行。
- Widevine 為 L3 等級，因此受保護的串流最多以標準畫質播放。
- Google Play 在 DSA 上未經 Google 認證；Google 可能會要求您註冊裝置。
- 剪貼簿共用文字與圖片。轉成 PNG 後大於 12 MiB 的圖片不會共用，其他類型的內容（例如複製的檔案）會留在複製它的那一端。
- **System (forced)** 縮放選項尚未提供，目前的運作方式與 **System** 相同。
- 沒有 Google Play 時的地址查詢只會提供地區（從國家到城市，在韓國則到區），不會提供街道地址。

## 使用指南

逐步指南涵蓋安裝、應用程式與視窗、APK、檔案、Android 版本、設定、記憶體、開發人員模式、疑難排解與解除安裝：[docs/guides](../guides/zh-TW/README.md)。
[簡介頁面](../guides/intro/index.html)為初次接觸的人說明本專案。

## 功能

<details>
<summary><h3>視窗與輸入</h3></summary>

- 每個 Android 工作一個原生視窗，呈現的就是應用程式本身。
  工作列、Alt+Tab 與工作管理員中會顯示應用程式自己的程式名稱與圖示。
  沒有顯示整個畫面的模擬器外框。
- 標題列是應用程式的一部分：應用程式的色彩延伸到視窗頂端，Windows 11 的標題列按鈕疊在上方，應用程式的圖示與名稱位於左側。
  當應用程式可以返回時，圖示會變成返回箭頭。
  貼齊版面配置、拖曳、按兩下最大化，以及視窗功能表（Alt+Space）都與一般 Windows 應用程式相同。
- 視窗功能表另外提供 **Full screen**（全螢幕）、**New window**（新視窗，適用於允許開啟多個視窗的應用程式）、**Screenshot**（螢幕擷取畫面）、**Aspect ratio**（長寬比）、**Open by default**（預設開啟）與 **App info**（應用程式資訊）。
- 即時調整大小，不必重新建立應用程式；最大化時會填滿螢幕的工作區域。
- 應用程式的全螢幕要求（例如影片播放器的全螢幕按鈕）會填滿整個螢幕；按 Alt 會顯示標題列，若您開啟對應選項，將指標移到螢幕頂端邊緣也會顯示（預設為關閉，以免遮住遊戲）。
  只隱藏自身列的應用程式（例如短影片動態）會留在視窗中。
  這兩種行為都可在 DSA Settings 中為所有應用程式或個別應用程式選擇，F11 一律可以切換全螢幕。
- 每台螢幕上的輸出都很清晰。
  移到縮放比例不同的螢幕時，視窗一到達那裡，應用程式就會以新的縮放比例重新繪製，或改由 DSA 縮放其視窗，您可以為每個應用程式選擇。
  預設情況下，聲稱能自行處理縮放比例變更的應用程式會重新繪製，其他應用程式則由 DSA 縮放。
  已知執行中變更縮放比例就會出問題的應用程式（例如 YouTube），預設由 DSA 縮放。
- 應用程式中的文字會遵循 Windows 的文字大小設定。
- 滑鼠（含停留）、最多十指的觸控、手寫筆（壓力、橡皮擦、筆身按鈕），以及支援所有配置的鍵盤。
- 透過 Windows 文字服務架構（TSF）輸入文字：您的 Windows 輸入法（包括韓文）會直接在 Android 編輯器中組字，選字視窗就在游標旁邊。
  重新選字、觸控式鍵盤、語音輸入（Win+H）、手寫與表情符號面板都能作用於編輯器本身的文字。
  沒有 Android 鍵盤應用程式。
- 在檔案總管與應用程式視窗之間雙向拖曳檔案。
- DSA 視窗位於前景時，會關閉 Windows 11 的三指與四指觸控手勢（預設開啟此功能），讓應用程式能接收這些手勢。
- 每個應用程式的協助工具樹狀結構都會提供給 Windows UI Automation，供螢幕閱讀程式與自動化工具使用（請參閱 [UI Automation](#ui-automation) 與[無障礙功能](#無障礙功能)）。

</details>

<details>
<summary><h3>殼層整合</h3></summary>

- 每個 Android 應用程式都有開始功能表項目，也能用 Windows 搜尋找到，即使 Android 已停止也一樣；應用程式列在「設定 > 應用程式 > 已安裝的應用程式」中，可以在那裡解除安裝。
- 桌面捷徑，以及應用程式自己的捷徑（例如通訊軟體的新聊天）會出現在工作列與開始功能表的跳躍清單中。
  應用程式改名時，其開始功能表項目、桌面捷徑與工作列釘選都會跟著改用新名稱。
- Android 通知會以各應用程式的名稱與圖示顯示為 Windows 通知；選取通知會開啟應用程式，關閉通知也會在 Android 中將其關閉。
- 在背景執行的應用程式會顯示為通知區域圖示；播放媒體的應用程式也支援媒體鍵與 Windows 媒體控制項。
- 可將 Android 小工具放在桌面上，每個小工具都有自己的視窗。
- 文字與圖片剪貼簿雙向共用，網頁連結在 Windows 瀏覽器中開啟，Windows 檔案可在 Android 應用程式中開啟或分享到 Android 應用程式，您的 Windows 資料夾也能與 Android 共用。
- Android 的檔案顯示在檔案總管瀏覽窗格的 **Android** 下。
- 可按兩下 APK、從右鍵功能表、將檔案拖放到視窗上，或使用 `dsa install` 來安裝 APK，並在 Android 啟動前用一個視窗顯示該 APK 的內容。
- Android 分享表單中的「Share on PC」：文字、連結與檔案會送到 Windows 的分享視窗，也包括鄰近分享。

</details>

<details>
<summary><h3>媒體與裝置</h3></summary>

- 音訊透過 Windows 預設的輸出與輸入裝置，音量混合程式中每個應用程式各有一列。
- 影片透過 Media Foundation 在主機 GPU 上解碼：H.264、HEVC、VP9 與 AV1，最高 4096x2304。
  解碼後的畫面透過主機與 VM 共用的記憶體區域傳給 Android，而不是經由視訊通道複製。
  GPU 不支援解碼的格式會在 Android 中以軟體解碼。
- 在主機上進行 GPU 繪製：透過 gfxstream 進行 Vulkan 遠端處理，並在其上透過 ANGLE 提供 OpenGL ES。
- 相機、麥克風、位置、感應器（加速度計、陀螺儀、方向、光線）與電源，每一項都同時受 Windows 隱私權設定與 Android 權限管控。
- Android 的網路定位由主機回應，無論是否安裝 Google Play。
  沒有 Google Play 時，地址查詢（`Geocoder`）會在電腦上以 DSA 隨附的行政區界資料回應：位置會轉換為國家、省（州）與城市，在韓國則包括區與洞。
  過程中不使用任何伺服器或金鑰，位置也不會離開電腦。
  不提供街道地址，也不提供從地址轉換為位置的功能。
  安裝 Google Play 時，由 Google 的地理編碼器回應。

</details>

<details>
<summary><h3>系統</h3></summary>

- 以 Android 的 Doze 作為閒置狀態：最後一個 Android 視窗關閉或最小化 30 秒後，Android 會進入 Doze，CPU 休息時通知仍持續送達，而閒置的記憶體會在 Android 執行期間歸還給 Windows。
  開啟應用程式會立即喚醒 Android，不必等待開機。
  凍結 Android 是一個選項，預設為關閉。
- 每位 Windows 使用者都有自己的 Android 與資料磁碟，存放在自己的設定檔中。
- 類似 `sudo` 的 root 存取權，預設為關閉。
  由系統管理員開啟後，可將每個應用程式，以及開發人員模式下的 `adb shell`，設為每次詢問。
  要求會以應用程式自己的名稱與圖示顯示 Windows 系統管理員提示（UAC），核准的效力持續 15 分鐘。
  未獲允許的應用程式完全看不到 `su`。
  每一次要求都會記錄下來。
- 將應用程式資料加密備份到您的使用者資料夾，預設為關閉。
- DSA Settings：應用程式與其視窗、背景應用程式、小工具、顯示與 GPU、記憶體、網路、裝置識別、更新、附加元件、root 存取權、含 adb 的開發人員模式、Android 的即時記錄與診斷。
  其中的每一項也都有對應的 `dsa` 指令。

</details>

<details open>
<summary><h3>由您選擇的附加元件</h3></summary>

DSA 不隨附任何 Google 軟體。
以下每一項都只在您要求時才從其來源下載，下載前 DSA 會先向您顯示來源與條款，並放在 Android 旁的附加元件磁碟上。
系統映像永遠不會被修改，而且每一項都可以再從 DSA Settings 或命令列移除。

- **Google Play。** 執行 `dsa gapps install`，或在 DSA Settings 中選擇 **Advanced**（進階）> **Google Play**，即可為您的 Android 版本下載公開的 LiteGapps Core 套件（Google Play 服務、Play 商店與帳戶同步）。
  此 Android 未經 Google 認證，因此 Google 可能會要求您註冊裝置；DSA Settings 會顯示 Android ID 與註冊頁面。
  Google Play 絕不會妨礙 Android 啟動。
  Google 的應用程式遵循 Google 的條款。
- **Widevine L3。** 執行 `dsa drm widevine install`，或選擇 **Advanced** > **Protected content**（受保護的內容），即可從適用於您 Android 版本的 Google Android 模擬器映像中取出未經修改的 Google Widevine 模組（下載約 2 GB；只保留 Widevine）。
  之後串流應用程式就能播放受保護的影片。
  在安全性等級 L3 下，串流服務最多只提供標準畫質，因此若要觀看高畫質內容，請使用 Windows 的瀏覽器或應用程式。
- **ARM 轉譯。** 在 x64 電腦上，僅為 ARM 建置的應用程式會透過轉譯器執行。
  開放原始碼轉譯器 [Digitalis](https://digitalisx64.github.io/) 隨附於 x64 映像中，從第一次啟動就會使用。
  您可以改用 Google 的轉譯器（`dsa arm-translation fetch google`）或您自己的套件。
  只能執行 64 位元 ARM 應用程式（`arm64-v8a`）。
  在 ARM64 電腦上，Android 會自行執行 ARM 應用程式。

**不隨附：** Google Play 服務、應用程式商店或任何其他 Google 二進位檔（其授權使它們只能由使用者自行選擇），以及任何 Microsoft 的 WSA 二進位檔。

</details>

<a id="ui-automation"></a>

<details>
<summary><h3>UI Automation</h3></summary>

DSA 會將每個 Android 應用程式視窗內的使用者介面提供給 Windows UI Automation（UIA，使用者介面自動化），也就是 Windows 應用程式所使用的同一套介面。
螢幕閱讀程式、測試工具與其他 UIA 用戶端看到的 Android 應用程式按鈕、清單與文字欄位，都是其視窗中的元素，而不是一張圖片。

**運作方式。** 當螢幕閱讀程式開啟，或有 UIA 用戶端在監聽焦點變更時，視窗會請 Android 中的 DSA 代理程式監看它的工作。
代理程式只讀取該工作的 Android 協助工具節點並傳給主機：先傳整個樹狀結構，之後傳變更，焦點變更則立即傳送。
主機將樹狀結構保存在視窗處理程序中，因此每次讀取屬性和每次巡覽呼叫都在本機回應，不必與虛擬機器往返。
其他 UIA 用戶端在要求時會取得讀取一次的樹狀結構，間隔至少 5 秒，因為持續監看會讓應用程式卡頓。
沒有用戶端時，監看就會停止，Android 也不再讀取節點。
不使用 UIA 用戶端的使用者不必為此付出任何代價。

**每個元素包含的內容。**

- **控制項類型**，依 Android 檢視類別及其狀態決定：按鈕、核取方塊、選項按鈕、編輯、滑桿、進度列、下拉式方塊、清單、清單項目、索引標籤、功能表、影像、文字、文件（`WebView`）、工具列與群組。
  Android 的開關是具有 Toggle 模式的按鈕，標題則是文字。
- **Name**：內容說明，若無則為文字，再無則為空白編輯欄位的提示。
  沒有自己名稱的可點選元素會採用其子元素的名稱。
- **AutomationId**：Android 檢視的資源 ID，例如 `com.example:id/send`。
- **ClassName**：Android 檢視類別。**FrameworkId** 為 `Android`。
- **HelpText**（提示）、**ItemStatus**（Android 的狀態說明）、**IsEnabled**、**IsKeyboardFocusable**、**HasKeyboardFocus**、**IsPassword**，以及以螢幕座標表示的 **BoundingRectangle**。
- Android 回報為使用者看不到的元素不會出現在樹狀結構中。
- 密碼欄位的內容絕不會以文字形式離開 Android：每個字元都會以圓點送達。

**模式及其在 Android 中的動作。**

| UIA 模式 | Android 動作 |
|---|---|
| Invoke | `ACTION_CLICK` |
| Value（`SetValue`） | `ACTION_SET_TEXT`，取代欄位的全部文字 |
| Toggle | `ACTION_CLICK` |
| SelectionItem（`Select`） | `ACTION_SELECT`，節點沒有選取動作時為 `ACTION_CLICK` |
| Scroll | `ACTION_SCROLL_FORWARD` 與 `ACTION_SCROLL_BACKWARD`，以頁為單位，並提供捲動百分比 |
| `SetFocus` | `ACTION_FOCUS`，節點無法取得輸入焦點時為 `ACTION_ACCESSIBILITY_FOCUS` |
| Text（編輯欄位） | 以字元、字詞與行為單位的範圍；`Select` 會移動游標 |
| RangeValue（滑桿） | `ACTION_SET_PROGRESS` |
| ExpandCollapse | `ACTION_EXPAND` 與 `ACTION_COLLAPSE` |
| Grid、Table、GridItem、TableItem | 清單與格線及其項目 |
| ScrollItem | `ACTION_SHOW_ON_SCREEN`，螢幕外的項目為 `ACTION_SCROLL_TO_POSITION` |
| 內容功能表、LegacyIAccessible | 內容功能表為 `ACTION_LONG_CLICK` |

這些動作會直接送到節點，不會移動滑鼠，也不會注入觸控。

**事件。** 視窗會引發焦點變更（位於前景時）、子元素出現或消失時的結構變更，以及名稱、值、切換狀態、選取、啟用狀態與周框矩形的屬性變更。
只有在有用戶端監聽時才會引發事件。

**文字輸入。** `SetValue` 一次設定欄位的文字。
打字、組字與輸入法則和坐在鍵盤前的人一樣，透過 TSF 與應用程式的 `InputConnection` 進行。

**視窗本身。** 視窗的名稱就是應用程式的名稱。
標題列按鈕（最小化、最大化或還原、關閉）與標題列的返回箭頭，在樹狀結構中都是具名按鈕。

**從其他工具使用。** 任何 UIA 用戶端都能使用，例如 Inspect 與 Accessibility Insights for Windows，或 FlaUI 等程式庫。
依名稱找到應用程式的視窗，再依 AutomationId、名稱或控制項類型找到其中的元素。
需要按某個位置而非某個元素的指令碼，可用 `dsa tap <package> <x> <y>` 在應用程式的工作內按下。

標題帶有標題層級，對話方塊與快顯視窗是會引發視窗開啟事件的視窗，即時區域以及應用程式的播報和 Toast 會以通知形式引發。
用戶端看到的焦點，是 Android 的輸入焦點與協助工具焦點中最後移動的那一個。

**追蹤一次焦點移動。** 每次焦點移動會在三個環節各記錄一行，因此能找出變慢或遺失的焦點停在哪個環節。
每一行都以 `accessibility focus trace: task <task>: focus <id>, accessibility focus <id>` 開頭，接著寫出它的環節與經過的時間，時間是記錄該行的機器時鐘自 1970 年起的毫秒數：

1. Android 中的代理程式送出移動時（`the agent sent it at <ms> ms`，接著是距 Android 事件多久）。
   這一行寫入 Android 的記錄（標籤 `DsaAgent`），並保存在記憶體中供診斷封存使用，因為 Android 的記錄是共用的，幾分鐘內就會被覆寫。
2. 主機服務轉送移動時（`the host service sent it on at <ms> ms`）。
   這一行寫入服務的記錄，也就是機器 DSA 資料資料夾中的 `dsa-hostd.log`，寫在該 Android 所屬使用者的 ID 之後。
   只有系統管理員能讀取該資料夾。
3. 視窗引發 UI Automation 焦點事件時（`the window raised UI Automation's focus event at <ms> ms`）。
   這一行寫入 `%LOCALAPPDATA%\DSA\logs` 中的 `dsa-wm.log`。

若要一起閱讀這三者，請執行 `dsa logs collect -o diag.zip`。
封存中，代理程式的行在 `android/focus-trace.txt`，服務的行在 `host/dsa-hostd.log`（只有與您的使用者相關的行），視窗的行在 `host/dsa-wm.log`。
在每個檔案中搜尋 `accessibility focus trace: task <task>: focus <id>` 並對齊時間：兩個環節之間的差就是移動在其間花費的時間。

</details>

<a id="無障礙功能"></a>

<details>
<summary><h3>無障礙功能</h3></summary>

**螢幕閱讀程式。** NVDA 與朗讀程式（Narrator）會透過上述的 UI Automation 樹狀結構朗讀 Android 應用程式：控制項有名稱與角色，焦點跟隨鍵盤，而按鈕、開關、清單與文字欄位都能在不用滑鼠的情況下操作。
JAWS 使用相同的樹狀結構；本專案尚未檢查，因此歡迎回報。

**一位螢幕閱讀程式使用者回報後的改變。** Issue [#744](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/744) 找出了三個不足之處。
每一項的程式碼都已加入，issue 會保持開啟，直到螢幕閱讀程式使用者確認：

- **更快的焦點。** 螢幕閱讀程式監聽時，焦點變更會立即傳到 Windows，不再於 Android 中等待 250 到 450 毫秒，Android 也只讀取有變更的節點。
- **協助工具焦點。** Android 協助工具焦點的移動會引發焦點事件。
- **Text 模式。** 編輯欄位具有 Text 模式，NVDA 用它逐字元、逐字詞與逐行閱讀和檢閱文字。

**DSA 自己的視窗。**

- **DSA Settings** 可搭配鍵盤與螢幕閱讀程式使用：其巡覽、各列與控制項都是具名的 UIA 元素。
- **APK Installer** 為其每個元素命名，其 **More**（更多）連結可透過 UIA 展開與摺疊。
- **桌面上的小工具**可取得鍵盤焦點。
  Enter、空白鍵、功能表鍵與 Shift+F10 會開啟小工具的功能表。
- 小工具與通知區域圖示的**功能表**是支援鍵盤巡覽的 UIA 功能表，而**確認對話方塊**有便捷鍵與預設按鈕。
- **root 提示**就是 Windows 本身的系統管理員提示（UAC）。
- 在高對比佈景主題下，標題列按鈕會使用系統色彩。

在 Linux 上，主機會將相同的樹狀結構匯出至 AT-SPI，並提供逐字元、逐詞與逐行的文字，供 Orca 使用；Linux 尚未發行。
macOS 主機目前還不會匯出應用程式樹狀結構。

**回報問題。** 請開啟一個 [issue](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new)，附上螢幕閱讀程式及其版本、應用程式、您做了什麼、聽到什麼，以及您原本預期的結果。
附上 `dsa logs collect -o diag.zip` 產生的診斷套件會很有幫助。
[DSA Discord](https://discord.gg/MtpQnR4eQQ) 也歡迎您前來提問。

</details>

## 從原始碼建置

Rust crate 在 `dsa/` 中組成一個工作區：

```
cd dsa
cargo test --workspace
cargo build -p dsa-host-windows --release
```

其他部分有各自的建置方式，說明放在各部分旁邊：

- 安裝程式：`dsa/host/platform/windows/installer/README.md`
- Windows 主機：`dsa/host/platform/windows/README.md`
- 客體核心：`dsa/kernel/`
- Android 映像與客體元件：`dsa/guest/`
- 圖形路徑：`dsa/graphics/`

上游專案（AOSP、gfxstream、核心）不會收錄到本存放庫中：指令碼會擷取釘選的修訂版本，並套用這裡保存的修補程式。
Python 工具以 `uv run` 執行。

## 存放庫結構

| 路徑 | 內容 |
|---|---|
| `dsa/protocol/` | 客體與主機之間的控制通訊協定及其程式碼產生器 |
| `dsa/host/core/` | 與平台無關的主機 |
| `dsa/host/cli/` | `dsa` 指令 |
| `dsa/host/platform/windows/` | Windows 主機、視窗管理員、安裝程式與 DSA Settings |
| `dsa/host/platform/linux/`、`macos/`、`unix/` | Linux 與 macOS 主機，以及兩者共用的部分 |
| `dsa/graphics/` | 從 gfxstream 出發的 Vulkan 遠端處理 |
| `dsa/guest/` | 代理程式、hwcomposer、HAL 服務與映像設定 |
| `dsa/kernel/` | 客體核心的設定與建置 |
| `scripts/tests/` | 存放庫檢查 |
| `.github/` | CI 工作流程、發行指令碼與 README 的素材 |

## 參與貢獻

DSA 還很年輕，仍在穩定化階段，因此每一份回報都有幫助，無論您手上是否有修正方法。

<p>
  <a href="https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new"><img alt="開啟 issue" src="https://img.shields.io/badge/GitHub-open%20an%20issue-24292f?logo=github&amp;logoColor=white"></a>
  <a href="https://discord.gg/MtpQnR4eQQ"><img alt="加入 Discord" src="https://img.shields.io/badge/Discord-join%20the%20chat-5865F2?logo=discord&amp;logoColor=white"></a>
</p>

- **發現錯誤或有想法嗎？** 請[開啟 issue](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new)。
  說明您做了什麼、發生了什麼，並附上您的 Windows 組建（`winver`）以及 DSA 與 Android 的版本（`dsa status`）。
  附上 `dsa logs collect -o diag.zip` 產生的診斷套件，能讓錯誤更容易追查。
- **想先問問看，或只是想討論一下？** 歡迎來到 [DSA Discord](https://discord.gg/MtpQnR4eQQ)。
  不論是問題、您想執行的東西，還是初步的意見回饋，都很歡迎。
- **要送出變更嗎？** 開發工作在 `develop` 分支上進行；版本在 `preview` 上準備，`main` 展示已發布的程式碼。
  錯誤修正請針對 `preview` 開啟提取要求，新功能請針對 `develop` 開啟，每個認可只包含一項邏輯變更，並為每項行為變更附上測試。
  產生的通訊協定程式碼絕不手動編輯。
  請不要在文字中使用 em dash：存放庫檢查會拒絕它。

## 授權

[Apache-2.0](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE)。
隨附的每個第三方元件都保有各自的授權，列於安裝程式中。

## 商標

Android 是 Google LLC 的商標。
Windows 是 Microsoft 集團旗下公司的商標。
DSA 與 Microsoft 或 Google 沒有任何關聯，也未獲得其背書或贊助。

## Star 歷史

<a href="https://www.star-history.com/#thisisthepy/desktop-subsystem-for-android&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" />
    <img alt="thisisthepy/desktop-subsystem-for-android 的 Star 歷史" src="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" width="720" />
  </picture>
</a>
