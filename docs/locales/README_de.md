<div align="center">

<img src="../../.github/assets/dsa-logo.png" width="112" height="112" alt="DSA-Logo">

# Desktop Subsystem for Android™

**Android-Apps als echte Desktop-Fenster, auf einem Open-Source-Stack.**

[![Test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml)
[![Installer test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml)
[![Image test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml)
[![Kernel test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml)
[![Release](https://img.shields.io/github/v/release/thisisthepy/desktop-subsystem-for-android?sort=semver)](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE)

[English](../../README.md) · [한국어](README_ko.md) · [日本語](README_ja.md) · [简体中文](README_zh-CN.md) · [繁體中文](README_zh-TW.md) · [Español](README_es.md) · [Français](README_fr.md) · **Deutsch** · [Português (Brasil)](README_pt-BR.md) · [Русский](README_ru.md) · [Italiano](README_it.md) · [Tiếng Việt](README_vi.md) · [Bahasa Indonesia](README_id.md) · [Türkçe](README_tr.md)

</div>

> DSA ist ein unabhängiges Open-Source-Projekt. Es steht in keiner Verbindung zu Microsoft
> oder Google und wird von ihnen weder unterstützt noch gesponsert. Android ist eine Marke von
> Google LLC. Windows ist eine Marke der Microsoft-Unternehmensgruppe.

## Was DSA ist

<p align="center">
  <img src="../../.github/assets/dsa-concept.png" alt="DSA-Konzeptbild: Android-Apps in eigenen Fenstern auf dem Windows-Desktop" width="860"><br>
  <sub>DSA-Konzeptbild</sub>
</p>

DSA führt Android-Apps auf dem Desktop aus und zeigt jeden Android-Task in einem nativen
Desktop-Fenster. Jede App hat eine eigene Schaltfläche in der Taskleiste, einen Eintrag
im Startmenü, eigene Benachrichtigungen und einen Eintrag in der Liste der installierten Apps,
so wie beim Windows Subsystem for Android (WSA), das Microsoft am 5. März 2025 eingestellt hat.
Jeder Teil von DSA ist Open Source, daher kann jeder es weiterführen.

**Status.** DSA läuft unter Windows 11 auf x64- und ARM64-PCs. Weitere Hosts sind in Arbeit
(siehe [Unterstützte Plattformen](#unterstützte-plattformen)).

**DSA 2.0 ist da.** Es hat eine neue Architektur ohne virtuelle Maschine: Apps laufen als gewöhnliche Host-Prozesse auf dem echten Linux-Kernel und nutzen Speicher, Dateien und Geräte des Hosts. Das Paper zur Architektur wird auf arXiv veröffentlicht.

**DSA 1.0 endet mit 1.2.** Danach gibt es nur noch Releases mit Fehlerbehebungen, bis DSA die Unterstützung der aktuellen Android-Versionen beendet. [Den Launch-Film zu 1.0 ansehen](https://www.youtube.com/watch?v=4VgRY6QKiwM).

## Unterstützte Plattformen

| Host | Status |
|---|---|
| Windows 11, x64 | `DSA-v<version>-win-x64-setup.exe`. Der Kernel läuft als `dsa-kernel.exe`, und jeder Android-Prozess erhält ein WHP-Abteil |
| Windows 11, ARM64 | `DSA-v<version>-win-arm64-setup.exe`. Android ist ebenfalls ARM64, daher laufen ARM-Apps ohne Übersetzung |
| Linux (x64, ARM64) | In Arbeit, nicht veröffentlicht. Der Gast-Kernel prüft jeden Aufruf und reicht die meisten an den Host-Kernel durch |
| macOS (Apple silicon) | In Arbeit, nicht veröffentlicht. Jeder Android-Prozess erhält ein Hypervisor.framework-Abteil |
| Android | Geplant, nicht veröffentlicht. Wie unter Linux prüft der Gast-Kernel jeden Aufruf und reicht die meisten an den Host-Kernel durch |
| Webbrowser (WASM) | Geplant, nicht veröffentlicht. Der Kernel wird als WebAssembly gebaut |

### Android-Versionen

DSA unterstützt die zwei neuesten Android-Hauptversionen: derzeit Android 16 und Android 17.
Eine Version verliert die Unterstützung, sobald die zweite neuere Hauptversion erscheint.
Android 16 wird also unterstützt, bis Android 18 veröffentlicht ist. Der Abbild-Updater bringt
jeden Benutzer auf eine unterstützte Version und wechselt nie von sich aus zu einer niedrigeren
Hauptversion. Sie können jede der beiden unterstützten Versionen in DSA Settings oder mit
`dsa android use` wählen. Der Wechsel zur älteren Version löscht die Android-Daten, weil Android
keine Daten lesen kann, die eine neuere Version geschrieben hat.

<p align="center">
  <img src="../../.github/assets/android-support.svg" alt="Zeitleiste der von DSA unterstützten Android-Versionen: Android 16 und 17 ab DSA 0.1.0 im Oktober 2026, Android 18 und 19 voraussichtlich 2027 und 2028" width="860">
</p>

Daten nach dem heutigen Tag sind voraussichtliche Termine, keine Releases.

## Architektur

<p align="center">
  <img src="../../.github/assets/dsa-architecture.svg" alt="DSA-Architektur: Android-Prozesse in Isolationsabteilen, der echte Linux-Kernel als ein Host-Prozess, Geräte über die eigenen APIs des Hosts hinter der HAL, ein Host-Fenster pro Android-Task" width="860">
</p>

## Was es anders macht

- **Keine VM.** Der echte Linux-Kernel mit binder läuft als ein Host-Programm:
  `dsa-kernel.exe` unter Windows.
- **Jeder Android-Prozess ist ein Host-Prozess** mit eigenem Isolationsabteil (WHP unter
  Windows, Hypervisor.framework unter macOS) und erscheint im Task-Manager mit eigenem
  Speicher und eigener CPU.
- **Speicher ist Host-Speicher.** Es gibt keinen festen Speicher und keine Grenze, und das
  Schließen einer App gibt ihren Speicher sofort zurück.
- **Ein Datei-Cache.** Die Dateien von Android sind Host-Dateien im eigenen Cache des Hosts.
- **Geräte werden über die eigenen APIs des Hosts genutzt**, ohne virtuelle Hardware.
- **Ein Host-Fenster pro Android-Task**, und **Doze ist der Ruhezustand**.

## Installation

**Sie benötigen** Windows 11 auf einem x64- oder ARM64-PC, mit aktiviertem Windows-Feature
**VM-Plattform** (Virtual Machine Platform). Das Setup prüft dies.

1. Laden Sie `DSA-v<version>-win-x64-setup.exe` herunter, auf einem ARM64-PC
   `DSA-v<version>-win-arm64-setup.exe`, aus dem [neuesten Release](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest).
2. Führen Sie sie aus. Das Setup installiert den Dienst `DsaHost`, den Befehl `dsa`, DSA
   Settings und den APK Installer.

Die Deinstallation entfernt alles, was DSA geschrieben hat, außer den Android-Daten jedes
Benutzers.

<details>
<summary><b>Aus dem Quellcode bauen</b></summary>

Die Rust-Crates bilden einen Workspace in `subsystems/dsa/`:

```
cd subsystems/dsa
cargo test --workspace
cargo build -p dsa-host-windows --release
```

Andere Teile haben einen eigenen Build, der jeweils daneben beschrieben ist:

- das Installationsprogramm: `subsystems/dsa/host/platform/windows/installer/README.md`
- der Windows-Host: `subsystems/dsa/host/platform/windows/README.md`
- der Gast-Kernel: `subsystems/dsa/kernel/`
- das Android-Abbild und die Gast-Komponenten: `subsystems/dsa/guest/`
- der Grafikpfad: `subsystems/dsa/graphics/`

Upstream-Projekte (AOSP, gfxstream, der Kernel) werden nicht eingebunden: Skripte holen eine
festgelegte Revision und wenden die hier gepflegten Patches an. Python-Werkzeuge laufen mit
`uv run`.

</details>

## Updates und Release-Kanäle

DSA aktualisiert sich selbst und das Android-Image. Beide sind signiert und werden vor dem
Anwenden geprüft, und ein Update setzt DSA nie auf eine niedrigere Version zurück.

- **Kanäle.** **Stabil** und **Vorabversion** für Versionen, die noch fertiggestellt werden.
  Wählen Sie mit **Vorabversionen erhalten** auf der Seite **Updates** der DSA Settings.
- **Android-Image.** Ein Image, das nicht startet, wird durch das letzte funktionierende
  ersetzt.
- Administratoren können automatische Updates auf der Seite **Updates** abschalten.

## Schnellstart

Öffnen Sie eine Android-App aus dem Startmenü, oder verwenden Sie den Befehl `dsa`:

```
dsa status                          # Zustand von Android und ausstehende Updates
dsa install app.apk                 # eine APK oder ein Split-APK-Bundle (.xapk, .apks, .apkm) installieren
dsa apps list                       # die installierten Apps
dsa launch com.android.settings     # eine App in einem eigenen Fenster öffnen
dsa settings set clipboard off      # eine Einstellung ändern (DSA Settings hat dieselben Schalter)
dsa logcat -d -b all *:W            # das Protokoll von Android, ab Warnungen
dsa logs collect -o diag.zip        # alles, was ein Problembericht braucht, als eine ZIP-Datei
```

`dsa` ohne Argumente listet jeden Befehl auf. Das Protokoll von Android bleibt im Speicher und
fließt nur zum Host, solange etwas es liest. Hängen Sie `diag.zip` an einen Problembericht an.

## Einschränkungen

- Nur 64-Bit-Apps laufen: `arm64-v8a` und auf x64 `x86_64`. 32-Bit-Apps laufen nicht.
- Widevine ist L3, daher laufen geschützte Streams höchstens in Standardauflösung. Google Play ist auf DSA nicht von Google zertifiziert.
- Adressabfragen ohne Google Play liefern das Gebiet (vom Land bis zur Stadt, in Korea bis zum Bezirk), keine Straßenadressen.

## Funktionen

Schritt-für-Schritt-Anleitungen behandeln Installation, Apps und Fenster, APKs, Dateien,
Android-Versionen, Einstellungen, Speicher, Entwicklermodus, Fehlerbehebung und Deinstallation:
[docs/guides](../guides/de/README.md). Die [Einführungsseite](../guides/intro/index.html)
erklärt das Projekt für Neueinsteiger.

<details>
<summary><b>Fenster und Eingabe</b></summary>

- Ein natives Fenster pro Android-Task, das als die App selbst erscheint, mit dem eigenen
  Programmnamen und Symbol der App in der Taskleiste, bei Alt+Tab und im Task-Manager. Kein
  Emulatorrahmen, der den ganzen Bildschirm zeigt.
- Eine Titelleiste, die zur App gehört: Die Farben der App reichen bis an den oberen
  Fensterrand, die Titelleistenschaltflächen von Windows 11 liegen darüber, und Symbol und Name
  der App stehen links. Das Symbol wird zu einem Zurück-Pfeil, wenn die App zurückgehen kann.
  Andocklayouts, Ziehen, Doppelklick zum Maximieren und das Fenstermenü (Alt+Leertaste)
  funktionieren wie in jeder Windows-App.
- Das Fenstermenü ergänzt **Full screen** (Vollbild), **New window** (neues Fenster, für Apps,
  die mehrere erlauben), **Screenshot**, **Aspect ratio** (Seitenverhältnis), **Open by
  default** (standardmäßig öffnen) und **App info** (App-Info).
- Größenänderung in Echtzeit, ohne die App neu zu erstellen, und Maximieren, das den
  Arbeitsbereich des Monitors ausfüllt.
- Fordert eine App Vollbild an, etwa über die Vollbild-Schaltfläche eines Videoplayers, füllt
  sie den Bildschirm. Die Titelleiste erscheint, wenn der Mauszeiger den oberen Rand berührt.
  Apps, die nur ihre Leisten ausblenden, etwa ein Feed mit kurzen Videos, bleiben in ihrem
  Fenster. Beides lässt sich in DSA Settings wählen, für alle Apps oder für jede App einzeln,
  und F11 schaltet immer in den Vollbildmodus und zurück.
- Scharfe Darstellung auf jedem Monitor. Verschieben Sie eine App auf einen Monitor mit
  anderer Skalierung, zeichnet sie sich in der neuen Skalierung neu, sobald ihr Fenster dort
  ankommt, oder DSA skaliert stattdessen ihr Fenster, je nachdem, was Sie für die App wählen.
  Standardmäßig zeichnet sich eine App neu, die angibt, eine Änderung der Skalierung selbst zu
  verarbeiten, und DSA skaliert jede andere. Apps, die bekanntermaßen fehlerhaft werden, wenn
  sich ihre Skalierung zur Laufzeit ändert, etwa YouTube, skaliert standardmäßig DSA.
- Text in Apps folgt der Windows-Einstellung für die Textgröße.
- Maus (mit Hover), Toucheingabe mit bis zu zehn Fingern, Stift (Druck, Radierer,
  Zylindertaste) und die Tastatur mit jedem Layout.
- Texteingabe über das Windows Text Services Framework (TSF): Ihre Windows-Eingabemethode,
  einschließlich Koreanisch, setzt Zeichen direkt im Android-Editor zusammen, mit dem
  Kandidatenfenster neben dem Cursor. Rekonvertierung, die Bildschirmtastatur, die
  Spracheingabe (Win+H), Handschrift und das Emoji-Panel arbeiten mit dem Text des Editors
  selbst. Es gibt keine Android-Tastatur-App.
- Dateien lassen sich zwischen dem Explorer und App-Fenstern ziehen, in beide Richtungen.
- Die Touchgesten von Windows 11 mit drei und vier Fingern sind ausgeschaltet, solange ein
  DSA-Fenster im Vordergrund ist (standardmäßig aktiviert), damit die App sie erhält.
- Der Barrierefreiheitsbaum jeder App wird für Windows UI Automation bereitgestellt, für
  Bildschirmleseprogramme und Automatisierungswerkzeuge (siehe [UI Automation](#ui-automation)
  und [Barrierefreiheit](#barrierefreiheit)).

</details>

<details>
<summary><b>Integration in die Shell</b></summary>

- Einträge im Startmenü und in der Windows-Suche für jede Android-App, auch während Android
  gestoppt ist. Apps erscheinen unter Einstellungen > Apps > Installierte Apps und lassen sich
  dort deinstallieren.
- Desktopverknüpfungen sowie die eigenen Verknüpfungen der App (etwa ein neuer Chat in einem
  Messenger) in ihrer Sprungliste in der Taskleiste und im Startmenü. Wird eine App umbenannt,
  folgen ihr Startmenüeintrag, ihre Desktopverknüpfungen und ihre Anheftung an die Taskleiste
  dem neuen Namen.
- Android-Benachrichtigungen erscheinen als Windows-Benachrichtigungen unter Name und Symbol
  der jeweiligen App. Ein Klick darauf öffnet die App, und wer eine verwirft, verwirft sie auch
  in Android.
- Apps, die im Hintergrund laufen, erscheinen als Symbole im Infobereich, mit Medientasten und
  den Windows-Mediensteuerelementen für Apps, die Medien abspielen.
- Android-Widgets auf dem Desktop, jedes in einem eigenen Fenster.
- Die Zwischenablage für Text und Bilder wird in beide Richtungen geteilt, Weblinks öffnen sich im
  Windows-Browser, Windows-Dateien lassen sich in Android-Apps öffnen und mit ihnen teilen, und
  Ihre Windows-Ordner werden mit Android geteilt.
- Die Dateien von Android im Explorer, unter **Android** im Navigationsbereich.
- APK-Installation per Doppelklick, über das Kontextmenü, durch Ablegen der Datei auf einem
  Fenster oder mit `dsa install`, mit einem Fenster, das zeigt, was die APK ist, bevor Android
  startet.
- „Share on PC“ im Teilen-Menü von Android: Text, Links und Dateien gehen an das
  Windows-Teilen-Fenster, einschließlich der Freigabe in der Nähe.

</details>

<details>
<summary><b>Medien und Geräte</b></summary>

- Audio über die Standardgeräte von Windows für Wiedergabe und Aufnahme, mit einer Zeile für
  jede App im Lautstärkemixer.
- Video wird auf der GPU des Hosts über Media Foundation dekodiert: H.264, HEVC, VP9 und AV1,
  bis 4096x2304. Formate, die die GPU nicht
  dekodiert, werden in Android per Software dekodiert.
- GPU-Rendering auf dem Host: Vulkan-Remoting über gfxstream und darauf OpenGL ES über ANGLE.
- Kamera, Mikrofon, Standort, Sensoren (Beschleunigungsmesser, Gyroskop, Ausrichtung, Licht)
  und Energie, jeweils hinter den Windows-Datenschutzeinstellungen und den Android-Berechtigungen.
- Die Netzwerkortung von Android beantwortet der Host, mit oder ohne Google Play. Ohne Google
  Play werden Adressabfragen (`Geocoder`) auf dem Computer aus Daten zu Verwaltungsgrenzen
  beantwortet, die mit DSA geliefert werden: Aus einer Position werden Land, Bundesland oder
  Provinz und Stadt, in Korea auch Bezirk und Stadtviertel. Es sind weder ein Server noch ein
  Schlüssel beteiligt, und die Position bleibt auf dem Computer. Straßenadressen und die
  Umwandlung einer Adresse in eine Position werden nicht angeboten. Mit Google Play antwortet
  der Geocoder von Google.

</details>

<details>
<summary><b>System</b></summary>

- Doze von Android als Ruhezustand: 30 Sekunden nachdem das letzte Android-Fenster geschlossen
  oder minimiert wurde, wechselt Android in Doze. Benachrichtigungen kommen weiter an, während
  die CPU ruht, und ungenutzter Speicher geht an Windows zurück, während Android läuft. Wer eine
  App öffnet, weckt Android sofort, ohne auf einen Systemstart zu warten. Das Einfrieren von
  Android ist eine Option und standardmäßig ausgeschaltet.
- Jeder Windows-Benutzer erhält ein eigenes Android und einen eigenen Datenträger in seinem
  eigenen Profil.
- Root-Zugriff wie mit `sudo`, standardmäßig ausgeschaltet. Ein Administrator schaltet ihn ein.
  Danach lässt sich für jede App, und im Entwicklermodus für `adb shell`, festlegen, dass sie
  fragt. Eine Anfrage zeigt die Administratorabfrage von Windows (Benutzerkontensteuerung, UAC)
  unter dem eigenen Namen und Symbol der App, und eine Zustimmung gilt 15 Minuten. Apps, die
  nicht zugelassen sind, sehen `su` überhaupt nicht. Jede Anfrage wird protokolliert.
- Sicherung der App-Daten in Ihren Benutzerordner, verschlüsselt, standardmäßig ausgeschaltet.
- DSA Settings: Apps und ihre Fenster, Hintergrund-Apps, Widgets, Anzeige und GPU, Speicher,
  Netzwerk, Geräteidentität, Updates, Add-ons, Root-Zugriff, Entwicklermodus mit adb, das
  Live-Protokoll von Android und Diagnosedaten. Alles darin gibt es auch als `dsa`-Befehl.

</details>

<details>
<summary><b>Add-ons Ihrer Wahl</b></summary>

DSA liefert keine Google-Software mit. Jedes dieser Add-ons wird nur auf Ihren Wunsch von seiner
Quelle heruntergeladen, nachdem DSA Ihnen die Quelle und die Bedingungen gezeigt hat, und landet
auf einem Add-on-Datenträger neben Android. Das Systemabbild wird nie verändert, und jedes
Add-on lässt sich in DSA Settings oder über die Befehlszeile wieder entfernen.

- **Google Play.** `dsa gapps install` oder **Advanced** > **Google Play** in DSA Settings lädt
  das öffentliche Paket LiteGapps Core (Google Play-Dienste, Play Store und
  Kontosynchronisierung) für Ihre Android-Version herunter. Dieses Android ist nicht von Google
  zertifiziert, daher fordert Google Sie unter Umständen auf, das Gerät zu registrieren. DSA
  Settings zeigt die Android-ID und die Seite dafür. Google Play hindert Android nie am Start.
  Für die Apps von Google gelten die Bedingungen von Google.
- **Widevine L3.** `dsa drm widevine install` oder **Advanced** > **Protected content** übernimmt
  das Widevine-Modul von Google unverändert aus dem Android-Emulator-Abbild von Google für Ihre
  Android-Version (etwa 2 GB Download; nur Widevine wird behalten). Streaming-Apps können dann
  geschützte Videos abspielen. Mit Sicherheitsstufe L3 senden Streamingdienste höchstens
  Standardauflösung. Für hohe Auflösung sehen Sie daher in einem Windows-Browser oder einer
  Windows-App.
- **ARM-Übersetzung.** Auf x64-PCs laufen Apps, die nur für ARM gebaut sind, über einen
  Übersetzer. Der Open-Source-Übersetzer Digitalis gehört zum x64-Abbild und wird ab dem ersten
  Start verwendet. Sie können ihn durch den Übersetzer von Google
  (`dsa arm-translation fetch google`) oder ein eigenes Paket ersetzen. Nur 64-Bit-ARM-Apps
  (`arm64-v8a`) laufen. Auf ARM64-PCs führt Android ARM-Apps selbst aus.

**Nicht enthalten:** Google Play-Dienste, ein App-Store oder eine andere Binärdatei von Google
(ihre Lizenzen machen sie zur Entscheidung des Benutzers) sowie die WSA-Binärdateien von
Microsoft.

</details>

<a id="ui-automation"></a>

<details>
<summary><b>UI Automation</b></summary>

DSA stellt die Benutzeroberfläche in jedem Android-App-Fenster für Windows UI Automation (UIA,
Benutzeroberflächenautomatisierung) bereit, dieselbe Schnittstelle, die Windows-Apps nutzen.
Bildschirmleseprogramme, Testwerkzeuge und andere UIA-Clients sehen die Schaltflächen, Listen und
Textfelder einer Android-App als Elemente ihres Fensters statt als ein einziges Bild.

**So funktioniert es.** Solange ein Bildschirmleseprogramm läuft oder ein UIA-Client auf
Fokusänderungen hört, bittet das Fenster den DSA-Agenten in Android, seinen Task zu beobachten.
Der Agent liest die Barrierefreiheitsknoten von Android nur für diesen Task und sendet sie an den
Host: zuerst den ganzen Baum, dann die Änderungen, wobei Fokusänderungen sofort gesendet werden.
Der Host hält den Baum im Fensterprozess, sodass jedes Lesen einer Eigenschaft und jeder
Navigationsaufruf lokal beantwortet wird, ohne Umweg über Android. Jeder andere UIA-Client bekommt
den Baum einmal gelesen, wenn er danach fragt, höchstens alle 5 Sekunden, weil eine ständige
Beobachtung Apps ruckeln lässt. Bleibt kein Client übrig, endet die Beobachtung, und Android
liest keine Knoten mehr. Wer keinen UIA-Client verwendet, zahlt dafür nichts.

**Was jedes Element enthält.**

- **Control type** (Steuerelementtyp), aus der Android-View-Klasse und ihrem Zustand:
  Schaltfläche, Kontrollkästchen, Optionsfeld, Bearbeitungsfeld, Schieberegler,
  Fortschrittsanzeige, Kombinationsfeld, Liste, Listenelement, Registerkarte, Menü, Bild, Text,
  Dokument (für eine `WebView`), Symbolleiste und Gruppe. Ein Android-Schalter ist eine
  Schaltfläche mit dem Toggle-Muster, und eine Überschrift ist Text.
- **Name**: die Inhaltsbeschreibung, sonst der Text, sonst der Hinweis eines leeren
  Bearbeitungsfelds. Ein anklickbares Element ohne eigenen Namen übernimmt die Namen seiner
  Kinder.
- **AutomationId**: die Ressourcen-ID der Android-View, etwa `com.example:id/send`.
- **ClassName**: die Android-View-Klasse. **FrameworkId** ist `Android`.
- **HelpText** (der Hinweis), **ItemStatus** (die Zustandsbeschreibung von Android),
  **IsEnabled**, **IsKeyboardFocusable**, **HasKeyboardFocus**, **IsPassword** und ein
  **BoundingRectangle** in Bildschirmkoordinaten.
- Elemente, die Android als für den Benutzer nicht sichtbar meldet, fehlen im Baum.
- Passwortfelder verlassen Android nie als Text: Jedes Zeichen kommt als Punkt an.

**Muster und was sie in Android bewirken.**

| UIA-Muster | Android-Aktion |
|---|---|
| Invoke | `ACTION_CLICK` |
| Value (`SetValue`) | `ACTION_SET_TEXT`, das den ganzen Text des Felds ersetzt |
| Toggle | `ACTION_CLICK` |
| SelectionItem (`Select`) | `ACTION_SELECT`, oder `ACTION_CLICK`, wenn der Knoten keine Auswahlaktion hat |
| Scroll | `ACTION_SCROLL_FORWARD` und `ACTION_SCROLL_BACKWARD`, seitenweise, mit dem Bildlaufprozentsatz |
| `SetFocus` | `ACTION_FOCUS`, oder `ACTION_ACCESSIBILITY_FOCUS`, wenn der Knoten keinen Eingabefokus annehmen kann |
| Text (Bearbeitungsfelder) | Bereiche nach Zeichen, Wort und Zeile; `Select` bewegt den Cursor |
| RangeValue (Schieberegler) | `ACTION_SET_PROGRESS` |
| ExpandCollapse | `ACTION_EXPAND` und `ACTION_COLLAPSE` |
| Grid, Table, GridItem, TableItem | Listen und Raster und ihre Elemente |
| ScrollItem | `ACTION_SHOW_ON_SCREEN`, oder `ACTION_SCROLL_TO_POSITION` für ein Element außerhalb des Bildschirms |
| Kontextmenü, LegacyIAccessible | `ACTION_LONG_CLICK` für das Kontextmenü |

Diese Aktionen gehen direkt an den Knoten. Sie bewegen weder die Maus noch erzeugen sie
Toucheingaben.

**Ereignisse.** Das Fenster löst Fokusänderungen aus (solange es im Vordergrund ist),
Strukturänderungen, wenn Kinder erscheinen oder verschwinden, und Eigenschaftsänderungen für
Name, Wert, Umschaltzustand, Auswahl, Aktivierungszustand und das umgebende Rechteck. Ereignisse
werden nur ausgelöst, solange ein Client zuhört.

**Texteingabe.** `SetValue` setzt den Text eines Felds in einem Schritt. Tippen,
Zeichenzusammensetzung und Eingabemethoden laufen dagegen über TSF und die `InputConnection` der
App, wie bei einem Menschen an der Tastatur.

**Das Fenster selbst.** Der Name des Fensters ist der Name der App. Die
Titelleistenschaltflächen (Minimieren, Maximieren oder Wiederherstellen, Schließen) und der
Zurück-Pfeil in der Titelleiste sind benannte Schaltflächen im Baum.

**Verwendung aus anderen Werkzeugen.** Jeder UIA-Client funktioniert, etwa Inspect und
Accessibility Insights for Windows, oder Bibliotheken wie FlaUI. Suchen Sie das Fenster der App
über seinen Namen und dann seine Elemente über AutomationId, Name oder Steuerelementtyp. Für
Skripte, die auf einen Punkt statt auf ein Element drücken müssen, drückt
`dsa tap <package> <x> <y>` innerhalb des Tasks der App.

Überschriften tragen ihre Überschriftenebene, Dialoge und Pop-ups sind Fenster, die ein
Ereignis für ein geöffnetes Fenster auslösen, und Live-Regionen sowie die Ansagen und Toasts der
App werden als Benachrichtigungen ausgelöst. Der Fokus, den ein Client sieht, ist derjenige von
Eingabefokus und Barrierefreiheitsfokus von Android, der sich zuletzt bewegt hat.

**Eine Fokusbewegung verfolgen.** Jede Fokusbewegung protokolliert an jeder von drei Stationen
eine Zeile, sodass sich ein langsamer oder verlorener Fokus der Station zuordnen lässt, an der er
hängen blieb. Jede Zeile beginnt mit
`accessibility focus trace: task <task>: focus <id>, accessibility focus <id>`, nennt dann ihre
Station und den Zeitpunkt, an dem sie passiert wurde, in Millisekunden seit 1970 nach der Uhr der
Maschine, die die Zeile schrieb:

1. Der Agent in Android, als er die Bewegung sandte (`the agent sent it at <ms> ms`, dann wie
   lange nach dem Ereignis von Android). Die Zeile geht in das Android-Log (Tag `DsaAgent`) und
   wird für das Diagnosearchiv im Speicher gehalten, da das Android-Log geteilt ist und binnen
   Minuten überschrieben wird.
2. Der Host-Dienst, als er die Bewegung weitergab (`the host service sent it on at <ms> ms`).
   Die Zeile geht in das Log des Dienstes, `dsa-hostd.log` im DSA-Datenordner der Maschine, nach
   der ID des Benutzers, von dessen Android sie kam. Nur Administratoren können diesen Ordner
   lesen.
3. Das Fenster, als es das Fokusereignis von UI Automation auslöste
   (`the window raised UI Automation's focus event at <ms> ms`). Die Zeile geht in `dsa-wm.log` in
   `%LOCALAPPDATA%\DSA\logs`.

Um alle drei zusammen zu lesen, führen Sie `dsa logs collect -o diag.zip` aus. Das Archiv enthält
die Zeilen des Agenten in `android/focus-trace.txt`, die des Dienstes in `host/dsa-hostd.log` (nur
die Zeilen zu Ihrem Benutzer) und die des Fensters in `host/dsa-wm.log`. Suchen Sie in jeder
Datei nach `accessibility focus trace: task <task>: focus <id>` und legen Sie die Zeiten
nebeneinander: Die Differenz zwischen zwei Stationen ist die Zeit, die die Bewegung zwischen ihnen
verbrachte.

</details>

<a id="barrierefreiheit"></a>

<details>
<summary><b>Barrierefreiheit</b></summary>

**Bildschirmleseprogramme.** NVDA und die Sprachausgabe (Narrator) lesen Android-Apps über den
oben beschriebenen UI-Automation-Baum: Steuerelemente haben Namen und Rollen, der Fokus folgt
der Tastatur, und Schaltflächen, Schalter, Listen und Textfelder lassen sich ohne Maus bedienen.
JAWS nutzt denselben Baum. Das Projekt hat es noch nicht geprüft, daher sind Berichte
willkommen.

**Was sich nach dem Bericht eines Benutzers von Bildschirmleseprogrammen geändert hat.** Issue
[#744](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/744) fand drei Lücken.
Der Code für jede ist eingebaut, und das Issue bleibt offen, bis Benutzer von
Bildschirmleseprogrammen es bestätigen:

- **Schnellerer Fokus.** Solange ein Bildschirmleseprogramm zuhört, geht eine Fokusänderung
  sofort an Windows, statt in Android 250 bis 450 ms zu warten, und Android liest nur den Knoten,
  der sich geändert hat.
- **Barrierefreiheitsfokus.** Bewegungen des Barrierefreiheitsfokus von Android lösen ein
  Fokusereignis aus.
- **Text-Muster.** Bearbeitungsfelder haben das Text-Muster, mit dem NVDA Text nach Zeichen, Wort
  und Zeile liest und prüft.

**Die eigenen Fenster von DSA.**

- **DSA Settings** funktioniert mit der Tastatur und mit Bildschirmleseprogrammen: Navigation,
  Zeilen und Steuerelemente sind UIA-Elemente mit Namen.
- **Der APK Installer** benennt jedes seiner Elemente, und sein Link **More** (mehr) klappt
  über UIA auf und zu.
- **Widgets auf dem Desktop** nehmen den Tastaturfokus an. Eingabetaste, Leertaste, die
  Menütaste und Umschalt+F10 öffnen das Menü des Widgets.
- **Menüs** von Widgets und Symbolen im Infobereich sind UIA-Menüs mit Tastaturnavigation, und
  **Bestätigungsdialoge** haben Zugriffstasten und eine Standardschaltfläche.
- **Die Root-Abfrage** ist die Administratorabfrage von Windows selbst (UAC).
- Die Titelleistenschaltflächen verwenden in einem Kontrastdesign die Systemfarben.

Unter Linux exportiert der Host denselben Baum an AT-SPI, mit Text nach Zeichen, Wort und Zeile,
für Orca. Linux ist noch nicht veröffentlicht. Der macOS-Host exportiert noch keine App-Bäume.

**Ein Problem melden.** Eröffnen Sie ein
[Issue](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new) mit dem
Bildschirmleseprogramm und seiner Version, der App, dem, was Sie getan haben, was Sie gehört
haben und was Sie erwartet haben. Ein Diagnosepaket aus `dsa logs collect -o diag.zip` hilft.
Auch der [DSA-Discord](https://discord.gg/MtpQnR4eQQ) steht für Fragen offen.

</details>

## Aufbau des Repositorys

| Pfad | Inhalt |
|---|---|
| `dsx/protocol/` | Das Steuerprotokoll zwischen Gast und Host und seine Codegeneratoren |
| `subsystems/dsa/host/core/` | Der plattformneutrale Host |
| `subsystems/dsa/host/cli/` | Der Befehl `dsa` |
| `subsystems/dsa/host/platform/windows/` | Der Windows-Host, Fenstermanager, Installationsprogramm und DSA Settings |
| `subsystems/dsa/host/platform/linux/`, `macos/`, `unix/` | Die Hosts für Linux und macOS und ihre gemeinsamen Teile |
| `subsystems/dsa/graphics/` | Vulkan-Remoting, ausgehend von gfxstream |
| `subsystems/dsa/guest/` | Der Agent, hwcomposer, HAL-Dienste und die Abbildkonfiguration |
| `subsystems/dsa/kernel/` | Die Konfiguration und der Build des Gast-Kernels |
| `scripts/tests/` | Prüfungen des Repositorys |
| `.github/` | CI-Workflows, Release-Skripte und die Assets der README |

## Mitwirken

DSA ist jung und wird noch stabilisiert, daher hilft jeder Bericht, ob Sie eine Lösung parat
haben oder nicht.

<p>
  <a href="https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new"><img alt="Issue eröffnen" src="https://img.shields.io/badge/GitHub-open%20an%20issue-24292f?logo=github&amp;logoColor=white"></a>
  <a href="https://discord.gg/MtpQnR4eQQ"><img alt="Dem Discord beitreten" src="https://img.shields.io/badge/Discord-join%20the%20chat-5865F2?logo=discord&amp;logoColor=white"></a>
</p>

- **Einen Fehler gefunden oder eine Idee?** [Eröffnen Sie ein Issue](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new).
  Beschreiben Sie, was Sie getan haben und was passiert ist, mit Ihrem Windows-Build (`winver`)
  und den Versionen von DSA und Android (`dsa status`). Ein Diagnosepaket aus
  `dsa logs collect -o diag.zip` macht es viel leichter, einen Fehler aufzuspüren.
- **Zuständige Person erwähnen.** Erwähnen Sie in einem Fehlerbericht die Person, die für den Teil zuständig ist:
  [@b-re-w](https://github.com/b-re-w) (DSX Core, DSA), [@sung0911](https://github.com/sung0911) (DSA), [@nrono](https://github.com/nrono) (DSW), [@jookite](https://github.com/jookite) (DSG).
- **Möchten Sie zuerst fragen oder es einfach besprechen?** Kommen Sie in den
  [DSA-Discord](https://discord.gg/MtpQnR4eQQ). Fragen, was Sie zum Laufen bringen möchten, und
  frühes Feedback sind dort willkommen.
- **Möchten Sie eine Änderung einsenden?** Die Arbeit findet auf dem Branch `develop` statt;
  Releases werden auf `preview` vorbereitet, und `main` zeigt den veröffentlichten Code.
  Öffnen Sie Fehlerbehebungen gegen `preview` und neue Funktionen gegen `develop`, mit einer logischen Änderung pro Commit und einem Test für jede Verhaltensänderung. Generierter
  Protokollcode wird nie von Hand bearbeitet. Bitte verwenden Sie in Texten keine Geviertstriche
  (em dashes): Eine Prüfung des Repositorys weist sie zurück.
- **So arbeiten wir.** Wir verwenden drei Methoden zusammen:
  - **SDD (Spec Driven Development)**: Die Anforderung wird vor dem Code aufgeschrieben und abgestimmt.
  - **TDD (Test Driven Development)**: Zuerst kommt ein fehlschlagender Test, dann die Änderung, die ihn bestehen lässt.
  - **NDD (No-Drift Development)**: Ein Feature-Branch wird sofort in `develop` gemergt, und was noch fehlt, wird auf einem neuen Branch behoben. Nur ein Branch, der andere Arbeit beschädigen würde, bleibt offen und übernimmt fortlaufend `develop`.

## Lizenz

[Apache-2.0](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE).
Jede mitgelieferte Drittanbieterkomponente behält ihre eigene Lizenz, die im
Installationsprogramm aufgeführt ist.

## Marken

Android ist eine Marke von Google LLC. Windows ist eine Marke der Microsoft-Unternehmensgruppe.
DSA steht in keiner Verbindung zu Microsoft oder Google und wird von ihnen weder unterstützt noch
gesponsert.

Der Android-Roboter wird nach einem von Google erstellten und geteilten Werk wiedergegeben oder
verändert und gemäß den Bedingungen der Creative Commons 3.0 Attribution License verwendet.

## Star-Verlauf

<a href="https://www.star-history.com/#thisisthepy/desktop-subsystem-for-android&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" />
    <img alt="Star-Verlauf von thisisthepy/desktop-subsystem-for-android" src="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" width="720" />
  </picture>
</a>
