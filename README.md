# DualSense Studio Ultime

Application Windows native (Rust, `eframe`/`egui`) qui réunit trois outils :

- un banc de test DualSense / DualSense Edge au niveau du testeur web `daidr/dualsense-tester` (entrées, schéma interactif, IMU, gâchettes adaptatives, barre lumineuse, voyants, vibration) ;
- un moteur haptique audio à deux bandes, alimenté par l'audio interne du PC (WASAPI Loopback) ou par le lecteur intégré ;
- un lecteur multimédia multipiste piloté par `ffmpeg.exe` et `ffprobe.exe`.

L'audit protocolaire complet se trouve dans [`AUDIT.md`](AUDIT.md).

## Téléchargement

Un exécutable Windows x64 prêt à l'emploi est publié dans les [Releases](../../releases) du dépôt. Le lecteur multimédia demande aussi `ffmpeg.exe` et `ffprobe.exe` (voir plus bas).

## Compilation

Prérequis : Rust stable (1.82 ou plus récent) avec la cible MSVC (`x86_64-pc-windows-msvc`) et les outils de build Visual Studio (C++), nécessaires à `hidapi`.

```powershell
cargo build --release
```

L'exécutable est produit dans `target\release\dualsense-studio-ultime.exe`.

Pour lancer les tests unitaires (protocole, CRC-32, DSP, tracés SVG, sous-titres) :

```powershell
cargo test
```

## Lecteur multimédia

Copiez `ffmpeg.exe` et `ffprobe.exe` (par exemple une version « full » de gyan.dev ou BtbN, avec libass) **dans le même dossier** que `dualsense-studio-ultime.exe`. Si l'un des deux manque, l'onglet Lecteur indique lequel ; cliquez sur **Re-scanner** après les avoir déposés, sans redémarrer.

- Ouvrir un média : bouton ou glisser-déposer (mkv, mp4, avi, webm, ts…).
- Pistes externes : audio (.mka, .flac, .opus, .aac, .mp3, .wav, .ogg) et sous-titres (.srt, .ass, .ssa, .vtt).
- Les sous-titres SRT et VTT sont rendus nativement. Les ASS/SSA sont incrustés par libass, et les PGS/VobSub par le filtre `overlay`.
- Raccourcis : `Espace` lecture/pause, `←`/`→` ±5 s, `F` plein écran, `Échap` pour quitter le plein écran.

## Haptique audio

- **Audio interne du PC (WASAPI Loopback)** : la capture est prélevée avant le volume maître, donc le volume de Windows ne change pas l'intensité des vibrations. Si le son de Windows est coupé, un bandeau l'indique.
- **Audio du lecteur intégré** : le PCM est prélevé avant le volume et la sourdine du lecteur.
- Le moteur gauche (lourd) reçoit les basses (20 à 110 Hz par défaut) ; le moteur droit (léger) reçoit 110 à 450 Hz. La séparation est un filtre Linkwitz-Riley de 24 dB/oct.

## Son sur la manette

Deux cases indépendantes, désactivées par défaut, envoient le son vers le haut-parleur de la manette, ou vers le casque s'il est branché : l'une dans **Haptique audio** pour la source haptique, l'autre dans **Lecteur multimédia** pour le son du lecteur. En Bluetooth, le son est encodé en Opus par `ffmpeg.exe`, qui doit donc être présent. En USB, il passe par les voies 1 et 2 du périphérique audio de la manette. La manette ne les joue sur son haut-parleur que sur ordre HID : l'application envoie cet ordre tant que le son est actif, en mono sur la voie droite (stéréo vers le casque s'il est branché), puis rétablit le réglage par défaut.

Les réglages sont enregistrés automatiquement dans `config.json`, à côté de l'exécutable.

## Fréquence d'interrogation (overclock USB)

La carte **Fréquence d'interrogation** de l'onglet Manette affiche plusieurs valeurs :

- la fréquence mesurée : rapports par seconde et données IMU réellement nouvelles ;
- la fréquence d'origine, lue dans le descripteur USB (DualSense : `bInterval` 6 en High-Speed, soit 250 Hz) ;
- le maximum du port ;
- la fréquence demandée, mémorisée dans `config.json` : Origine, 500, 1000, 2000, 4000 ou 8000 Hz.

8000 Hz (`bInterval` 1, une micro-trame de 125 µs) est le maximum de l'USB 2.0 pour un périphérique High-Speed comme la DualSense. Un périphérique Full-Speed plafonne à 1000 Hz. Au-delà de 1000 Hz, comparez « Données nouvelles » à la fréquence mesurée : c'est le seul moyen de savoir si la manette produit réellement des données plus fraîches.

Mesures sur une DualSense en USB (décembre 2026) :

| Fréquence demandée | Rapports mesurés | Données IMU nouvelles |
|---|---|---|
| Origine | 250 Hz | 250 Hz |
| 1000 Hz | 1000 Hz | 1000 Hz |
| 2000 Hz | 2000 Hz | 1598 Hz |
| 4000 Hz | 3998 Hz | 1599 Hz |
| 8000 Hz | 7000 Hz | 1598 Hz |

La manette échantillonne son IMU vers 1600 Hz : 2000 Hz suffit à recevoir chaque échantillon, et au-delà les rapports se répètent.

- Windows ne permet pas de changer cet intervalle sans pilote. L'application pilote le filtre tiers **hidusbf** (SweetLow, <https://github.com/LordOfMice/hidusbf>), qui doit être installé au préalable (`DRIVER\Setup.exe` → « Install Service »). Elle ne l'installe pas elle-même.
- **Appliquer** relance l'exécutable en administrateur (fenêtre UAC). L'aide pose `hidusbf` dans les LowerFilters du nœud USB de la manette, écrit la valeur `bInterval` (4 pour 1000 Hz, 1 pour 8000 Hz) dans sa clé logicielle, puis redémarre la manette. Si le pilote ne peut pas se charger, rien n'est modifié. Si la manette ne redémarre plus, le retour à l'origine est automatique.
- **Revenir à la valeur d'origine** retire le filtre et la valeur, puis redémarre la manette.
- Le réglage suit le **port USB** : après un changement de port, la carte propose de le réappliquer.
- Impossible en **Bluetooth** (fréquence fixée par la manette, environ 500 à 800 Hz). La DualSense Edge est déjà à 1000 Hz en USB : seules les fréquences de 2000 à 8000 Hz la font aller plus vite.
- Les versions « patching » de hidusbf exigent que l'intégrité de la mémoire soit désactivée.

## Arborescence

```
src/
  main.rs, app.rs, theme.rs, config.rs
  hid/       protocol.rs (carte HID, CRC, rapports), worker.rs (thread HID)
  audio/     dsp.rs, engine.rs (thread DSP), loopback.rs (WASAPI), output.rs (cpal)
  media/     ffmpeg.rs (détection, ffprobe), player.rs (pipeline), subtitles.rs
  overclock/ mod.rs (fréquences, descripteurs), sys.rs (SetupAPI, hub USB, registre),
             helper.rs (aide élevée), manager.rs (thread de travail)
  ui/        controller.rs, overclock.rs, schematic.rs, ds_paths.rs, svg_path.rs, graphs.rs, haptics.rs, player.rs
```

## Crédits

- Protocole HID et tracés de la manette repris de [daidr/dualsense-tester](https://github.com/daidr/dualsense-tester) (licence MIT) : voir [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
- Overclock USB : pilote filtre [hidusbf](https://github.com/LordOfMice/hidusbf) de SweetLow, non inclus.

## Licence

Distribué sous licence MIT : voir [`LICENSE`](LICENSE). Les parties reprises de daidr/dualsense-tester restent soumises à leur propre avis MIT, reproduit dans [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
