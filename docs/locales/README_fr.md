<div align="center">

<img src="../../.github/assets/dsa-logo.png" width="112" height="112" alt="Logo de DSA">

# Desktop Subsystem for Android™

**Les applications Android dans de vraies fenêtres de bureau, sur une pile open source.**

[![Test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test.yml)
[![Installer test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-installer.yml)
[![Image test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-image.yml)
[![Kernel test](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml/badge.svg?branch=develop)](https://github.com/thisisthepy/desktop-subsystem-for-android/actions/workflows/test-kernel.yml)
[![Release](https://img.shields.io/github/v/release/thisisthepy/desktop-subsystem-for-android?sort=semver)](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE)

[English](../../README.md) · [한국어](README_ko.md) · [日本語](README_ja.md) · [简体中文](README_zh-CN.md) · [繁體中文](README_zh-TW.md) · [Español](README_es.md) · **Français** · [Deutsch](README_de.md) · [Português (Brasil)](README_pt-BR.md) · [Русский](README_ru.md) · [Italiano](README_it.md) · [Tiếng Việt](README_vi.md) · [Bahasa Indonesia](README_id.md) · [Türkçe](README_tr.md)

</div>

> DSA est un projet open source indépendant. Il n'est ni affilié à Microsoft ou à Google, ni
> approuvé ou parrainé par eux. Android est une marque de Google LLC. Windows est une marque
> du groupe de sociétés Microsoft.

## Présentation

<p align="center">
  <img src="../../.github/assets/dsa-concept.png" alt="Image conceptuelle de DSA : des applications Android dans leurs propres fenêtres sur le bureau Windows" width="860"><br>
  <sub>Image conceptuelle de DSA</sub>
</p>

DSA exécute les applications Android sur le bureau et affiche chaque tâche Android
dans une fenêtre de bureau native. Chaque application a son propre bouton dans la barre des
tâches, son entrée dans le menu Démarrer, ses notifications et son entrée dans la liste des
applications installées, comme avec le Windows Subsystem for Android (WSA), auquel Microsoft a
mis fin le 5 mars 2025. Toutes les parties de DSA sont open source, donc chacun peut le
poursuivre.

**État.** DSA fonctionne sous Windows 11, sur les PC x64 et ARM64. D'autres hôtes sont en
cours (voir [Plateformes prises en charge](#plateformes-prises-en-charge)).

**DSA 2.0 est là.** Il repose sur une nouvelle architecture sans machine virtuelle : les applications s'exécutent
comme des processus ordinaires de l'hôte sur le vrai noyau Linux et utilisent la mémoire, les fichiers et les
périphériques de l'hôte. L'article sur l'architecture sera publié sur arXiv.

**DSA 1.0 s'arrête à la version 1.2.** Ensuite, seules des corrections de bogues sont publiées, jusqu'à ce que
DSA cesse de prendre en charge les versions actuelles d'Android. [Regarder le film de lancement de la 1.0](https://www.youtube.com/watch?v=4VgRY6QKiwM).

## Plateformes prises en charge

| Hôte | État |
|---|---|
| Windows 11, x64 | `DSA-v<version>-win-x64-setup.exe`. Le noyau s'exécute comme `dsa-kernel.exe` et chaque processus Android reçoit un compartiment WHP |
| Windows 11, ARM64 | `DSA-v<version>-win-arm64-setup.exe`. Android est lui aussi en ARM64, donc les applications ARM fonctionnent sans traduction |
| Linux (x64, ARM64) | En cours, non publié. Le noyau invité vérifie chaque appel et transmet la plupart au noyau de l'hôte |
| macOS (Apple silicon) | En cours, non publié. Chaque processus Android reçoit un compartiment Hypervisor.framework |
| Android | Prévu, non publié. Comme sous Linux, le noyau invité vérifie chaque appel et transmet la plupart au noyau de l'hôte |
| Navigateur web (WASM) | Prévu, non publié. Le noyau est compilé en WebAssembly |

### Versions d'Android

DSA prend en charge les deux versions majeures d'Android les plus récentes : aujourd'hui
Android 16 et Android 17. Une version n'est plus prise en charge quand la deuxième version
majeure plus récente sort ; Android 16 est donc pris en charge jusqu'à la sortie d'Android 18.
Le programme de mise à jour de l'image fait passer chaque utilisateur à une version prise en
charge et ne descend jamais de lui-même vers une version majeure inférieure. Vous pouvez
choisir l'une ou l'autre des versions prises en charge dans DSA Settings ou avec
`dsa android use` ; passer à la plus ancienne efface les données Android, car Android ne peut
pas lire les données écrites par une version plus récente.

<p align="center">
  <img src="../../.github/assets/android-support.svg" alt="Chronologie des versions d'Android prises en charge par DSA : Android 16 et 17 depuis DSA 0.1.0 en octobre 2026, Android 18 et 19 attendus en 2027 et 2028" width="860">
</p>

Les dates postérieures à aujourd'hui sont des dates prévues, pas des versions publiées.

## Architecture

<p align="center">
  <img src="../../.github/assets/dsa-architecture.svg" alt="Architecture de DSA : processus Android dans des compartiments d'isolation, le vrai noyau Linux comme un processus de l'hôte, périphériques utilisés par les API propres de l'hôte derrière la HAL, une fenêtre de l'hôte par tâche Android" width="860">
</p>

## Ce qui le distingue

- **Pas de VM.** Le vrai noyau Linux, avec binder, s'exécute comme un seul programme de
  l'hôte : `dsa-kernel.exe` sous Windows.
- **Chaque processus Android est un processus de l'hôte** avec son propre compartiment
  d'isolation (WHP sous Windows, Hypervisor.framework sous macOS), et apparaît dans le
  Gestionnaire des tâches avec sa propre mémoire et son propre CPU.
- **La mémoire est celle de l'hôte.** Il n'y a ni mémoire fixe ni limite, et fermer une
  application rend sa mémoire aussitôt.
- **Un seul cache de fichiers.** Les fichiers d'Android sont des fichiers de l'hôte, dans le
  cache de l'hôte.
- **Les périphériques sont utilisés via les API propres de l'hôte**, sans matériel virtuel.
- **Une fenêtre de l'hôte par tâche Android**, et **Doze est l'état de repos**.

## Installation

**Il vous faut** Windows 11 sur un PC x64 ou ARM64, avec la fonctionnalité Windows
**Plateforme de machine virtuelle** activée. Le programme d'installation la vérifie.

1. Téléchargez `DSA-v<version>-win-x64-setup.exe`, ou `DSA-v<version>-win-arm64-setup.exe` sur
   un PC ARM64, depuis la [dernière version](https://github.com/thisisthepy/desktop-subsystem-for-android/releases/latest).
2. Exécutez-le. Le programme d'installation installe le service `DsaHost`, la commande `dsa`,
   DSA Settings et l'APK Installer.

La désinstallation supprime tout ce que DSA a écrit, sauf les données Android de chaque
utilisateur.

<details>
<summary><b>Compilation depuis les sources</b></summary>

Les crates Rust forment un seul espace de travail dans `subsystems/dsa/` :

```
cd subsystems/dsa
cargo test --workspace
cargo build -p dsa-host-windows --release
```

Les autres parties ont leur propre build, décrit à côté d'elles :

- le programme d'installation : `subsystems/dsa/host/platform/windows/installer/README.md`
- l'hôte Windows : `subsystems/dsa/host/platform/windows/README.md`
- le noyau invité : `subsystems/dsa/kernel/`
- l'image Android et les composants invités : `subsystems/dsa/guest/`
- le chemin graphique : `subsystems/dsa/graphics/`

Les projets amont (AOSP, gfxstream, le noyau) ne sont pas intégrés au dépôt : des scripts
récupèrent une révision figée et appliquent les correctifs conservés ici. Les outils Python
s'exécutent avec `uv run`.

</details>

## Mises à jour et canaux de publication

DSA se met à jour, ainsi que l'image Android. Les deux sont signés et vérifiés avant d'être
appliqués, et une mise à jour ne fait jamais revenir DSA à une version inférieure.

- **Canaux.** **stable**, et **préversion** pour les versions encore en cours de finition.
  Choisissez avec **Recevoir les préversions** sur la page **Mises à jour** de DSA Settings.
- **Image Android.** Une image qui ne démarre pas est remplacée par la dernière qui
  fonctionnait.
- Les administrateurs peuvent désactiver les mises à jour automatiques sur la page
  **Mises à jour**.

## Démarrage rapide

Ouvrez une application Android depuis le menu Démarrer, ou utilisez la commande `dsa` :

```
dsa status                          # l'état d'Android et toute mise à jour en attente
dsa install app.apk                 # installe un APK, ou un paquet d'APK divisés (.xapk, .apks, .apkm)
dsa apps list                       # les applications installées
dsa launch com.android.settings     # ouvre une application dans sa propre fenêtre
dsa settings set clipboard off      # modifie un réglage (DSA Settings a les mêmes interrupteurs)
dsa logcat -d -b all *:W            # le journal d'Android, avertissements et plus graves
dsa logs collect -o diag.zip        # tout ce qu'un signalement de problème demande, en un seul zip
```

`dsa` sans argument liste toutes les commandes. Le journal d'Android reste en mémoire et ne
parvient à l'hôte que tant que quelque chose le lit. Joignez `diag.zip` à un signalement de
problème.

## Limites

- Seules les applications 64 bits fonctionnent : `arm64-v8a` et, sur x64, `x86_64`. Les applications 32 bits ne fonctionnent pas.
- Widevine est en L3, donc les flux protégés sont lus au mieux en définition standard. Google Play n'est pas certifié par Google sur DSA.
- Sans Google Play, les recherches d'adresses donnent la zone (du pays jusqu'à la ville, ou jusqu'à l'arrondissement en Corée), pas l'adresse postale.

## Fonctionnalités

Des guides pas à pas couvrent l'installation, les applications et les fenêtres, les APK, les
fichiers, les versions d'Android, les réglages, la mémoire, le mode développeur, le dépannage
et la désinstallation : [docs/guides](../guides/fr/README.md). La
[page de présentation](../guides/intro/index.html) explique le projet aux nouveaux venus.

<details>
<summary><b>Fenêtres et saisie</b></summary>

- Une fenêtre native par tâche Android, affichée comme l'application elle-même, avec le nom
  de programme et l'icône de l'application dans la barre des tâches, Alt+Tab et le
  Gestionnaire des tâches. Aucun cadre d'émulateur montrant tout l'écran.
- Une barre de titre qui fait partie de l'application : ses couleurs montent jusqu'en haut de
  la fenêtre, les boutons de légende de Windows 11 se placent par-dessus, et l'icône et le nom
  de l'application sont à gauche. L'icône devient une flèche de retour quand l'application
  peut revenir en arrière. Les dispositions d'ancrage, le glisser-déplacer, le double-clic
  pour agrandir et le menu de la fenêtre (Alt+Espace) fonctionnent comme dans toute
  application Windows.
- Le menu de la fenêtre ajoute **Full screen** (plein écran), **New window** (nouvelle
  fenêtre, pour les applications qui en permettent plusieurs), **Screenshot** (capture
  d'écran), **Aspect ratio** (format d'image), **Open by default** (ouvrir par défaut) et
  **App info** (infos sur l'application).
- Redimensionnement en direct sans recréer l'application, et agrandissement qui remplit la
  zone de travail de l'écran.
- Une demande de plein écran d'une application, comme le bouton plein écran d'un lecteur
  vidéo, remplit l'écran ; Alt affiche la barre de titre, et le pointeur au bord supérieur
  aussi si vous l'activez (c'est désactivé pour ne jamais masquer un jeu). Les applications
  qui masquent seulement leurs barres, comme un flux de vidéos courtes, restent dans leur
  fenêtre. Les deux comportements se choisissent dans DSA Settings, pour toutes les
  applications ou pour chacune, et F11 bascule toujours en plein écran.
- Un affichage net sur chaque écran. Quand vous déplacez une application vers un écran d'une
  autre échelle, elle se redessine à la nouvelle échelle dès que sa fenêtre y arrive, ou bien
  DSA met sa fenêtre à l'échelle, selon votre choix pour chaque application. Par défaut, une
  application qui déclare gérer elle-même un changement d'échelle se redessine, et DSA met les
  autres à l'échelle. Les applications connues pour se dérégler quand leur échelle change en
  cours d'exécution, comme YouTube, sont mises à l'échelle par DSA par défaut.
- Le texte des applications suit le réglage de taille du texte de Windows.
- Souris (avec survol), tactile jusqu'à dix doigts, stylet (pression, gomme, bouton latéral)
  et clavier avec toutes les dispositions.
- Saisie de texte via l'infrastructure des services de texte de Windows (TSF) : votre méthode
  de saisie Windows, coréen compris, compose directement dans l'éditeur Android, avec la
  fenêtre des candidats à côté du curseur. La reconversion, le clavier tactile, la saisie
  vocale (Win+H), l'écriture manuscrite et le panneau des emoji agissent sur le texte même de
  l'éditeur. Il n'y a aucune application de clavier Android.
- Glisser-déposer de fichiers entre l'Explorateur de fichiers et les fenêtres des
  applications, dans les deux sens.
- Les gestes tactiles à trois et quatre doigts de Windows 11 sont désactivés tant qu'une
  fenêtre DSA est au premier plan (activé par défaut), afin que l'application les reçoive.
- L'arbre d'accessibilité de chaque application est exposé à Windows UI Automation, pour les
  lecteurs d'écran et les outils d'automatisation (voir [UI Automation](#ui-automation) et
  [Accessibilité](#accessibilité)).

</details>

<details>
<summary><b>Intégration au shell</b></summary>

- Des entrées dans le menu Démarrer et dans la recherche Windows pour chaque application
  Android, même quand Android est arrêté ; les applications figurent dans Paramètres >
  Applications > Applications installées, d'où l'on peut les désinstaller.
- Des raccourcis sur le bureau, et les raccourcis propres à l'application (comme une nouvelle
  conversation dans une messagerie) dans sa liste de raccourcis de la barre des tâches et du
  menu Démarrer. Quand une application change de nom, son entrée du menu Démarrer, ses
  raccourcis sur le bureau et son épinglage dans la barre des tâches suivent le nouveau nom.
- Les notifications Android deviennent des notifications Windows sous le nom et l'icône de
  chaque application ; en sélectionner une ouvre l'application, en fermer une la ferme dans
  Android.
- Les applications qui tournent en arrière-plan apparaissent sous forme d'icônes dans la zone
  de notification, avec les touches multimédias et les contrôles multimédias de Windows pour
  les applications qui lisent du contenu.
- Des widgets Android posés sur le bureau, chacun dans sa propre fenêtre.
- Le presse-papiers texte et images partagé dans les deux sens, les liens web ouverts dans le
  navigateur Windows, les fichiers Windows ouverts dans les applications Android et partagés
  avec elles, et vos dossiers Windows partagés avec Android.
- Les fichiers d'Android dans l'Explorateur de fichiers, sous **Android** dans le volet de
  navigation.
- Installation d'APK par double-clic, depuis le menu contextuel, en déposant le fichier sur
  une fenêtre ou avec `dsa install`, avec une fenêtre qui montre ce qu'est l'APK avant le
  démarrage d'Android.
- « Share on PC » dans la feuille de partage d'Android : le texte, les liens et les fichiers
  vont vers la fenêtre de partage de Windows, Partage de proximité compris.

</details>

<details>
<summary><b>Multimédia et périphériques</b></summary>

- Le son passe par les périphériques de sortie et d'entrée par défaut de Windows, avec une
  ligne par application dans le mélangeur de volume.
- La vidéo est décodée sur le GPU de l'hôte via Media Foundation : H.264, HEVC, VP9 et AV1,
  jusqu'à 4096x2304. Les formats que le
  GPU ne décode pas sont décodés par logiciel dans Android.
- Rendu GPU sur l'hôte : Vulkan déporté via gfxstream, et OpenGL ES via ANGLE par-dessus.
- Caméra, microphone, localisation, capteurs (accéléromètre, gyroscope, orientation, lumière)
  et alimentation, chacun soumis à la fois aux paramètres de confidentialité de Windows et aux
  autorisations d'Android.
- La localisation réseau d'Android est fournie par l'hôte, avec ou sans Google Play. Sans
  Google Play, les recherches d'adresses (`Geocoder`) sont résolues sur l'ordinateur à partir
  des données de limites administratives fournies avec DSA : une position donne son pays, sa
  province et sa ville, et en Corée son arrondissement et son quartier. Aucun serveur ni
  aucune clé n'intervient, et la position reste sur l'ordinateur. Les adresses postales, et la
  conversion d'une adresse en position, ne sont pas proposées. Avec Google Play, c'est le
  géocodeur de Google qui répond.

</details>

<details>
<summary><b>Système</b></summary>

- Le mode Doze d'Android comme état de repos : 30 secondes après la fermeture ou la réduction
  de la dernière fenêtre Android, Android passe en Doze, les notifications continuent
  d'arriver pendant que le processeur se repose, et la mémoire inutilisée retourne à Windows
  pendant qu'Android tourne. Ouvrir une application le réveille aussitôt, sans démarrage à
  attendre. Le gel d'Android est une option, désactivée par défaut.
- Chaque utilisateur Windows a son propre Android et son propre disque de données, dans son
  propre profil.
- Un accès root à la manière de `sudo`, désactivé par défaut. Un administrateur l'active ;
  ensuite chaque application, et `adb shell` en mode développeur, peut être réglée pour
  demander. Une demande affiche l'invite d'administrateur de Windows (Contrôle de compte
  d'utilisateur, UAC) sous le nom et l'icône de l'application, et une approbation dure 15
  minutes. Les applications non autorisées ne voient pas du tout `su`. Chaque demande est
  journalisée.
- Sauvegarde chiffrée des données des applications dans votre dossier utilisateur,
  désactivée par défaut.
- DSA Settings : les applications et leurs fenêtres, les applications en arrière-plan, les
  widgets, l'affichage et le GPU, la mémoire, le réseau, l'identité de l'appareil, les mises à
  jour, les modules complémentaires, l'accès root, le mode développeur avec adb, le journal en
  direct d'Android et les diagnostics. Tout ce qu'il contient existe aussi sous forme de
  commande `dsa`.

</details>

<details>
<summary><b>Modules complémentaires à votre choix</b></summary>

DSA ne fournit aucun logiciel Google. Chacun des éléments ci-dessous est téléchargé depuis sa
source uniquement quand vous le demandez, après que DSA vous a montré la source et les
conditions, et il est placé sur un disque de modules à côté d'Android. L'image système n'est
jamais modifiée, et chaque module peut être retiré depuis DSA Settings ou la ligne de
commande.

- **Google Play.** `dsa gapps install`, ou **Advanced** (Avancé) > **Google Play** dans DSA
  Settings, télécharge le paquet public LiteGapps Core (services Google Play, Play Store et
  synchronisation du compte) pour votre version d'Android. Cet Android n'est pas certifié par
  Google, donc Google peut vous demander d'enregistrer l'appareil ; DSA Settings affiche
  l'identifiant Android et la page où le faire. Google Play n'empêche jamais Android de
  démarrer. Les applications de Google sont soumises aux conditions de Google.
- **Widevine L3.** `dsa drm widevine install`, ou **Advanced** > **Protected content**
  (contenu protégé), récupère le module Widevine de Google, sans modification, dans l'image
  de l'émulateur Android de Google pour votre version d'Android (environ 2 Go à télécharger ;
  seul Widevine est conservé). Les applications de streaming peuvent alors lire les vidéos
  protégées. Au niveau de sécurité L3, les services de streaming envoient au mieux de la
  définition standard ; pour la haute définition, regardez dans un navigateur ou une
  application Windows.
- **Traduction ARM.** Sur les PC x64, les applications conçues uniquement pour ARM passent
  par un traducteur. Le traducteur open source [Digitalis](https://digitalisx64.github.io/) est fourni avec l'image x64 et sert
  dès le premier démarrage. Vous pouvez le remplacer par le traducteur de Google
  (`dsa arm-translation fetch google`) ou par un paquet de votre choix. Seules les
  applications ARM 64 bits (`arm64-v8a`) fonctionnent. Sur les PC ARM64, Android exécute
  lui-même les applications ARM.

**Non fournis :** les services Google Play, une boutique d'applications ou tout autre binaire
Google (leurs licences en font un choix de l'utilisateur), ni aucun des binaires WSA de
Microsoft.

</details>

<a id="ui-automation"></a>

<details>
<summary><b>UI Automation</b></summary>

DSA expose l'interface utilisateur de chaque fenêtre d'application Android à Windows UI
Automation (UIA), la même interface que celle des applications Windows. Les lecteurs d'écran,
les outils de test et les autres clients UIA voient les boutons, les listes et les champs de
texte d'une application Android comme des éléments de sa fenêtre, et non comme une seule
image.

**Fonctionnement.** Tant qu'un lecteur d'écran est actif, ou qu'un client UIA écoute les
changements de focus, la fenêtre demande à l'agent de DSA dans Android d'observer sa tâche.
L'agent lit les nœuds d'accessibilité d'Android de cette seule tâche et les envoie à
l'hôte : d'abord l'arbre complet, puis les changements, les changements de focus étant
envoyés aussitôt. L'hôte garde l'arbre dans le processus de la fenêtre, si bien que chaque
lecture de propriété et chaque appel de navigation reçoit une réponse locale, sans aller-retour
vers Android. Tout autre client UIA reçoit l'arbre lu une fois quand il le
demande, au plus toutes les 5 secondes, car une observation continue fait saccader les
applications. Quand il ne reste aucun client, l'observation s'arrête et Android cesse de
lire les nœuds. Les utilisateurs qui n'utilisent aucun client UIA n'en paient rien.

**Ce que contient chaque élément.**

- **Control type** (type de contrôle), d'après la classe de la vue Android et son état :
  bouton, case à cocher, case d'option, zone d'édition, curseur, barre de progression, zone
  de liste déroulante, liste, élément de liste, onglet, menu, image, texte, document (pour une
  `WebView`), barre d'outils et groupe. Un interrupteur Android est un bouton avec le motif
  Toggle, et un titre est du texte.
- **Name** : la description du contenu, sinon le texte, sinon l'indication d'un champ
  d'édition vide. Un élément cliquable sans nom propre prend les noms de ses enfants.
- **AutomationId** : l'identifiant de ressource de la vue Android, comme
  `com.example:id/send`.
- **ClassName** : la classe de la vue Android. **FrameworkId** vaut `Android`.
- **HelpText** (l'indication), **ItemStatus** (la description d'état d'Android),
  **IsEnabled**, **IsKeyboardFocusable**, **HasKeyboardFocus**, **IsPassword** et un
  **BoundingRectangle** en coordonnées d'écran.
- Les éléments qu'Android signale comme invisibles pour l'utilisateur sont exclus de l'arbre.
- Les champs de mot de passe ne quittent jamais Android sous forme de texte : chaque caractère
  arrive sous forme de puce.

**Les motifs et leur effet dans Android.**

| Motif UIA | Action Android |
|---|---|
| Invoke | `ACTION_CLICK` |
| Value (`SetValue`) | `ACTION_SET_TEXT`, qui remplace tout le texte du champ |
| Toggle | `ACTION_CLICK` |
| SelectionItem (`Select`) | `ACTION_SELECT`, ou `ACTION_CLICK` quand le nœud n'a pas d'action de sélection |
| Scroll | `ACTION_SCROLL_FORWARD` et `ACTION_SCROLL_BACKWARD`, par page, avec le pourcentage de défilement |
| `SetFocus` | `ACTION_FOCUS`, ou `ACTION_ACCESSIBILITY_FOCUS` quand le nœud ne peut pas prendre le focus de saisie |
| Text (champs de saisie) | plages par caractère, mot et ligne ; `Select` déplace le curseur |
| RangeValue (curseurs) | `ACTION_SET_PROGRESS` |
| ExpandCollapse | `ACTION_EXPAND` et `ACTION_COLLAPSE` |
| Grid, Table, GridItem, TableItem | listes et grilles, et leurs éléments |
| ScrollItem | `ACTION_SHOW_ON_SCREEN`, ou `ACTION_SCROLL_TO_POSITION` pour un élément hors de l'écran |
| Menu contextuel, LegacyIAccessible | `ACTION_LONG_CLICK` pour le menu contextuel |

Ces actions vont directement au nœud. Elles ne déplacent pas la souris et n'injectent pas de
touchers.

**Événements.** La fenêtre déclenche le changement de focus (tant qu'elle est au premier
plan), le changement de structure quand des enfants apparaissent ou disparaissent, et le
changement de propriété pour le nom, la valeur, l'état de bascule, la sélection, l'état
activé et le rectangle englobant. Les événements ne sont déclenchés que tant qu'un client
écoute.

**Saisie de texte.** `SetValue` définit le texte d'un champ en une seule étape. La frappe, la
composition et les méthodes de saisie passent plutôt par TSF et l'`InputConnection` de
l'application, comme pour une personne au clavier.

**La fenêtre elle-même.** Le nom de la fenêtre est le nom de l'application. Les boutons de
légende (réduire, agrandir ou restaurer, fermer) et la flèche de retour de la barre de titre
sont des boutons nommés dans l'arbre.

**Utilisation depuis d'autres outils.** Tout client UIA fonctionne, comme Inspect et
Accessibility Insights for Windows, ou des bibliothèques comme FlaUI. Trouvez la fenêtre de
l'application par son nom, puis ses éléments par AutomationId, nom ou type de contrôle. Pour
les scripts qui doivent appuyer sur un point plutôt que sur un élément,
`dsa tap <package> <x> <y>` appuie dans la tâche de l'application.

Les titres portent leur niveau de titre, les boîtes de dialogue et les fenêtres
contextuelles sont des fenêtres qui déclenchent un événement de fenêtre ouverte, et les
régions actives ainsi que les annonces et les toasts de l'application sont déclenchés comme
notifications. Le focus que voit un client est celui, entre le focus de saisie et le focus
d'accessibilité d'Android, qui a bougé en dernier.

**Suivre un déplacement du focus.** Chaque déplacement du focus écrit une ligne à chacune de
trois étapes, si bien qu'un focus lent ou perdu peut être rattaché à l'étape où il s'est
arrêté. Chaque ligne commence par
`accessibility focus trace: task <task>: focus <id>, accessibility focus <id>`, puis nomme
son étape et l'heure à laquelle il l'a passée, en millisecondes depuis 1970 selon l'horloge
de la machine qui l'a écrite :

1. L'agent dans Android, quand il a envoyé le déplacement (`the agent sent it at <ms> ms`,
   puis le délai depuis l'événement d'Android). La ligne va dans le journal d'Android
   (étiquette `DsaAgent`) et est gardée en mémoire pour l'archive de diagnostic, car le
   journal d'Android est partagé et écrasé en quelques minutes.
2. Le service hôte, quand il a transmis le déplacement
   (`the host service sent it on at <ms> ms`). La ligne va dans le journal du service,
   `dsa-hostd.log` dans le dossier de données DSA de la machine, après l'ID de l'utilisateur
   dont l'Android l'a envoyée. Seuls les administrateurs peuvent lire ce dossier.
3. La fenêtre, quand elle a déclenché l'événement de focus d'UI Automation
   (`the window raised UI Automation's focus event at <ms> ms`). La ligne va dans
   `dsa-wm.log`, dans `%LOCALAPPDATA%\DSA\logs`.

Pour lire les trois ensemble, lancez `dsa logs collect -o diag.zip`. L'archive contient les
lignes de l'agent dans `android/focus-trace.txt`, celles du service dans
`host/dsa-hostd.log` (seulement les lignes qui concernent votre utilisateur) et celles de la
fenêtre dans `host/dsa-wm.log`. Cherchez dans chacun
`accessibility focus trace: task <task>: focus <id>` et alignez les heures : l'écart entre
deux étapes est le temps que le déplacement a passé entre elles.

</details>

<a id="accessibilité"></a>

<details>
<summary><b>Accessibilité</b></summary>

**Lecteurs d'écran.** NVDA et le Narrateur (Narrator) lisent les applications Android grâce à
l'arbre UI Automation décrit ci-dessus : les contrôles ont des noms et des rôles, le focus
suit le clavier, et les boutons, interrupteurs, listes et champs de texte s'utilisent sans
souris. JAWS utilise le même arbre ; le projet ne l'a pas encore vérifié, vos retours sont
donc les bienvenus.

**Ce qui a changé après le signalement d'un utilisateur de lecteur d'écran.** Le ticket
[#744](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/744) a relevé
trois lacunes. Le code de chacune est intégré, et le ticket reste ouvert jusqu'à ce que des
utilisateurs de lecteurs d'écran le confirment :

- **Un focus plus rapide.** Tant qu'un lecteur d'écran écoute, un changement de focus part
  aussitôt vers Windows au lieu d'attendre 250 à 450 ms dans Android, et Android ne lit que
  le nœud qui a changé.
- **Le focus d'accessibilité.** Les déplacements du focus d'accessibilité d'Android
  déclenchent un événement de focus.
- **Le motif Text.** Les champs de saisie ont le motif Text, que NVDA utilise pour lire et
  parcourir le texte par caractère, mot et ligne.

**Les fenêtres de DSA.**

- **DSA Settings** fonctionne au clavier et avec les lecteurs d'écran : sa navigation, ses
  lignes et ses contrôles sont des éléments UIA nommés.
- **L'APK Installer** nomme chacun de ses éléments, et son lien **More** se développe et se
  réduit via UIA.
- **Les widgets sur le bureau** prennent le focus clavier. Entrée, Espace, la touche Menu et
  Maj+F10 ouvrent le menu du widget.
- **Les menus** des widgets et des icônes de la zone de notification sont des menus UIA
  navigables au clavier, et **les boîtes de dialogue de confirmation** ont des touches d'accès
  et un bouton par défaut.
- **L'invite root** est l'invite d'administrateur de Windows elle-même (UAC).
- Les boutons de légende utilisent les couleurs système dans un thème à contraste élevé.

Sous Linux, l'hôte exporte le même arbre vers AT-SPI, avec le texte par caractère, mot et
ligne, pour Orca ; Linux n'est pas encore publié. L'hôte macOS n'exporte pas encore les arbres
des applications.

**Signaler un problème.** Ouvrez un
[ticket](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new) en indiquant
le lecteur d'écran et sa version, l'application, ce que vous avez fait, ce que vous avez
entendu et ce que vous attendiez. Un paquet de diagnostic obtenu avec
`dsa logs collect -o diag.zip` aide. Le [Discord de DSA](https://discord.gg/MtpQnR4eQQ) est
aussi ouvert aux questions.

</details>

## Organisation du dépôt

| Chemin | Contenu |
|---|---|
| `dsx/protocol/` | Le protocole de contrôle invité-hôte et ses générateurs de code |
| `subsystems/dsa/host/core/` | L'hôte indépendant de la plateforme |
| `subsystems/dsa/host/cli/` | La commande `dsa` |
| `subsystems/dsa/host/platform/windows/` | L'hôte Windows, le gestionnaire de fenêtres, le programme d'installation et DSA Settings |
| `subsystems/dsa/host/platform/linux/`, `macos/`, `unix/` | Les hôtes Linux et macOS et ce qu'ils partagent |
| `subsystems/dsa/graphics/` | Le déport de Vulkan, à partir de gfxstream |
| `subsystems/dsa/guest/` | L'agent, le hwcomposer, les services HAL et la configuration de l'image |
| `subsystems/dsa/kernel/` | La configuration et le build du noyau invité |
| `scripts/tests/` | Les vérifications du dépôt |
| `.github/` | Les workflows de CI, les scripts de publication et les ressources du README |

## Contribuer

DSA est jeune et encore en cours de stabilisation, donc chaque signalement aide, que vous
ayez un correctif en main ou non.

<p>
  <a href="https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new"><img alt="Ouvrir un ticket" src="https://img.shields.io/badge/GitHub-open%20an%20issue-24292f?logo=github&amp;logoColor=white"></a>
  <a href="https://discord.gg/MtpQnR4eQQ"><img alt="Rejoindre le Discord" src="https://img.shields.io/badge/Discord-join%20the%20chat-5865F2?logo=discord&amp;logoColor=white"></a>
</p>

- **Vous avez trouvé un bogue ou vous avez une idée ?** [Ouvrez un ticket](https://github.com/thisisthepy/desktop-subsystem-for-android/issues/new).
  Dites ce que vous avez fait et ce qui s'est passé, avec votre build de Windows (`winver`) et
  les versions de DSA et d'Android (`dsa status`). Un paquet de diagnostic obtenu avec
  `dsa logs collect -o diag.zip` rend un bogue beaucoup plus facile à localiser.
- **Mentionnez la personne responsable.** Dans un rapport de bogue, mentionnez la personne chargée de la partie
  concernée : [@b-re-w](https://github.com/b-re-w) (DSX Core, DSA), [@sung0911](https://github.com/sung0911) (DSA), [@nrono](https://github.com/nrono) (DSW), [@jookite](https://github.com/jookite) (DSG).
- **Vous voulez d'abord poser une question ou simplement en discuter ?** Rejoignez le
  [Discord de DSA](https://discord.gg/MtpQnR4eQQ). Les questions, ce que vous essayez de faire
  fonctionner et les premiers retours y sont tous les bienvenus.
- **Vous envoyez une modification ?** Le travail se fait sur la branche `develop` ; les versions
  se préparent sur `preview`, et `main` montre le code publié. Ouvrez les corrections de bogues vers `preview` et les nouvelles fonctionnalités vers `develop`, avec une modification
  logique par commit et un test pour chaque changement de comportement. Le code de protocole
  généré n'est jamais modifié à la main. Merci de ne pas utiliser de tirets cadratins dans le
  texte : une vérification du dépôt les refuse.
- **Notre façon de travailler.** Nous utilisons trois pratiques ensemble :
  - **SDD (Spec Driven Development)**: l'exigence est écrite et validée avant le code.
  - **TDD (Test Driven Development)**: un test qui échoue vient d'abord, puis la modification le fait réussir.
  - **NDD (No-Drift Development)**: une branche de fonctionnalité est fusionnée tout de suite dans `develop`, et ce qui manque encore est corrigé sur une nouvelle branche. Seule une branche qui casserait d'autres travaux reste ouverte, et elle continue d'intégrer `develop`.

## Licence

[Apache-2.0](https://github.com/thisisthepy/desktop-subsystem-for-android/blob/main/LICENSE).
Chaque composant tiers fourni conserve sa propre licence, listée dans le programme
d'installation.

## Marques

Android est une marque de Google LLC. Windows est une marque du groupe de sociétés Microsoft.
DSA n'est ni affilié à Microsoft ou à Google, ni approuvé ou parrainé par eux.

## Historique des étoiles

<a href="https://www.star-history.com/#thisisthepy/desktop-subsystem-for-android&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" />
    <img alt="Historique des étoiles de thisisthepy/desktop-subsystem-for-android" src="https://api.star-history.com/svg?repos=thisisthepy/desktop-subsystem-for-android&type=Date" width="720" />
  </picture>
</a>
