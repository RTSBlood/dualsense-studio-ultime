# DualSense Studio Ultime — Audit technique (étapes 0 et 1)

## 0. Sources ingérées

Les 30 fichiers de la liste autorisée de `daidr/dualsense-tester` (branche `main`) ont été lus intégralement à partir de l'export fourni (`dualsense_sources.txt`) : `ds.type.ts`, `ds.util.ts`, `crc32.util.ts`, `telemetry.util.ts`, `audioVolume.ts`, `btAudioStream.ts`, `microphoneProtocol.ts`, `store/dualsense.ts`, routeurs DualSense / DualSense Edge (`index.ts`, `offset.util.ts`, `OutputPanel.vue`, `outputStruct.ts`), `TriggerEffect.vue`, `InputInfo.vue`, `FactoryInfo.vue`, `AccelView.vue`, `GyroView.vue`, `ModelPanel.vue`, `DSBody.vue`, `DSCover.vue`, `DSBack.vue`, `JoystickPreviewGraph.vue`, `ThreeAxisGraph.vue`, `Cube3D.vue`, `design/dualsense.svg`, `main.scss`. Aucun fichier de la liste d'exclusion n'a été utilisé.

Toutes les valeurs ci-dessous proviennent de ces fichiers. Les rares compléments hors sources sont signalés explicitement au § 5.

---

## 1. Carte du protocole HID

### 1.1 Identification et mode de connexion

| Élément | Valeur | Source |
|---|---|---|
| Vendor ID Sony | `0x054C` | `ds.util.ts` |
| DualSense | `0x0CE6` | `ds.util.ts` |
| DualSense Edge | `0x0DF2` | `ds.util.ts` |
| Collection filtrée | Usage Page `0x0001` / Usage `0x0005` (Game Pad) | `ds.util.ts`, `index.ts` |
| USB | plus grand rapport d'entrée = **504 bits** (63 octets + ID) | `checkConnectionType` |
| Bluetooth | plus grand rapport d'entrée = **616 bits** (77 octets + ID) | `checkConnectionType` |

Avec `hidapi`, le mode est déduit de `DeviceInfo::bus_type()` et confirmé par l'ID du premier rapport reçu (`0x01` sur 64 octets → USB, `0x31` sur 78 octets → Bluetooth).

### 1.2 Rapport d'entrée (USB `0x01`, Bluetooth `0x31`)

`offset.util.ts` définit les offsets dans `HIDInputReportEvent.data`, **sans** l'octet d'ID. En Bluetooth, `num = 1` : l'octet `data[0]` est l'étiquette de séquence / type de charge utile.

Règle de conversion : **index hidapi = offset WebHID + 1** (car `buf[0]` = Report ID).

| Champ | WebHID USB | hidapi USB | WebHID BT | hidapi BT | Encodage |
|---|---|---|---|---|---|
| Stick gauche X / Y | 0 / 1 | 1 / 2 | 1 / 2 | 2 / 3 | u8, `2v/255 − 1` → [−1, 1] |
| Stick droit X / Y | 2 / 3 | 3 / 4 | 3 / 4 | 4 / 5 | u8 |
| Gâchette L2 / R2 | 4 / 5 | 5 / 6 | 5 / 6 | 6 / 7 | u8 0–255 |
| N° de séquence | 6 | 7 | 7 | 8 | u8 (Edge BT : offset forcé à 0, reproduit) |
| Boutons `keys0..2` | 7, 8, 9 | 8, 9, 10 | 8, 9, 10 | 9, 10, 11 | bits, voir 1.3 |
| Compteur incrémental | 11 | 12 | 12 | 13 | u32 LE |
| Gyro Tangage / Lacet / Roulis | 15 / 17 / 19 | 16 / 18 / 20 | 16 / 18 / 20 | 17 / 19 / 21 | i16 LE brut |
| Accéléro X / Y / Z | 21 / 23 / 25 | 22 / 24 / 26 | 22 / 24 / 26 | 23 / 25 / 27 | i16 LE brut |
| Horodatage IMU | 27 | 28 | 28 | 29 | u32 LE |
| Température IMU | 31 | 32 | 32 | 33 | u8 |
| Pavé tactile (2 × 4 octets) | 32 | 33 | 33 | 34 | voir 1.4 |
| AT status 0 / 1 | 41 / 42 | 42 / 43 | 42 / 43 | 43 / 44 | gâchettes adaptatives |
| Horodatage hôte | 43 | 44 | 44 | 45 | u32 LE |
| AT status 2 | 47 | 48 | 48 | 49 | |
| DualSense : horodatage appareil | 48 | 49 | 49 | 50 | u32 LE |
| Edge : profil actif | 48 | 49 | 49 | 50 | u8 (brut) |
| Edge : niveau de gâchette | 49 | 50 | 50 | 51 | u8 (brut) |
| `status0` (batterie) | 52 | 53 | 53 | 54 | voir 1.5 |
| `status1` (prises) | 53 | 54 | 54 | 55 | bit0 casque, bit1 micro |
| `status2` | 54 | 55 | 55 | 56 | |
| AES-CMAC | 55 | 56 | 56 | 57 | |
| CRC-32 | — | — | 73 | 74–77 | u32 LE (non vérifié par le testeur) |

Trames audio micro Bluetooth (`microphoneProtocol.ts`) : rapport `0x31` dont `(data[0] & 0x0F) == 0x02` → ignorées (pas d'état manette), soit `buf[1] & 0x0F == 0x02` en hidapi.

### 1.3 Masques des boutons (`DSBack.vue`, `DSCover.vue`)

| Octet | Bit | Bouton |
|---|---|---|
| `keys0` | `0x80` / `0x40` / `0x20` / `0x10` | Triangle / Rond / Croix / Carré |
| `keys0` | `& 0x0F` | D-pad : 0 = H, 1 = H-D, 2 = D, 3 = B-D, 4 = B, 5 = B-G, 6 = G, 7 = H-G, 8 = neutre |
| `keys1` | `0x01` / `0x02` | L1 / R1 |
| `keys1` | `0x10` / `0x20` | Create / Options |
| `keys1` | `0x40` / `0x80` | L3 / R3 |
| `keys2` | `0x01` / `0x02` / `0x04` | PS / clic pavé / bouton micro |

Les boutons Fn et arrière de l'Edge ne sont pas décodés dans les fichiers autorisés : l'octet `keys2` brut est conservé.

### 1.4 Pavé tactile (`DSCover.vue`)

Pour le point *i* à `t = touchData + 4i` :

- `id = data[t]` ; contact actif si `id < 128` (bit 7 à 0) ;
- `x = ((data[t+2] & 0x0F) << 8) | data[t+1]` (12 bits, 0–1919) ;
- `y = (data[t+3] << 4) | (data[t+2] >> 4)` (12 bits, 0–1079).

Projection sur le schéma : rectangle (340, 160) de 430 × 235 unités du viewBox.

### 1.5 Batterie et état (`InputInfo.vue`, `ds.type.ts`)

- État de charge = `(status0 & 0xF0) >> 4` : 0 sur batterie, 1 en charge, 2 terminée, 10 tension anormale, 11 température anormale, 15 erreur.
- Niveau = `status0 & 0x0F` : 0 → 0–9 %, …, 9 → 90–99 %, 10 → 100 %. Forcé à 10 si la charge est terminée.

### 1.6 Rapport de fonctionnalité `0x20` (`FactoryInfo.vue`)

Les rapports de fonctionnalité incluent l'ID en `[0]` en WebHID **et** en hidapi : offsets identiques. Date de compilation `[1..12]`, heure `[12..20]`, `fwType` u16@20, `swSeries` u16@22, `hwInfo` u32@24, firmware principal u32@28, `deviceInfo` 12 o@32, version de mise à jour u16@44, SBL u32@48, DSP u32@52, DSP MCU u32@56.

---

## 2. Rapport de sortie

### 2.1 `OutputStruct` (47 octets, ordre de `sort`)

| Charge utile | hidapi USB | hidapi BT | Champ |
|---|---|---|---|
| 0 | 1 | 3 | `validFlag0` |
| 1 | 2 | 4 | `validFlag1` (initial `0xF7`) |
| 2 | 3 | 5 | `bcVibrationRight` (moteur léger) |
| 3 | 4 | 6 | `bcVibrationLeft` (moteur lourd) |
| 4 / 5 / 6 | 5 / 6 / 7 | 7 / 8 / 9 | volume casque / haut-parleur / micro |
| 7 | 8 | 10 | `audioControl` |
| 8 | 9 | 11 | `muteLedControl` |
| 9 | 10 | 12 | `powerSaveMuteControl` |
| 10 | 11 | 13 | gâchette **droite** : mode |
| 11–20 | 12–21 | 14–23 | gâchette droite : paramètres 0–9 |
| 21 | 22 | 24 | gâchette **gauche** : mode |
| 22–31 | 23–32 | 25–34 | gâchette gauche : paramètres 0–9 |
| 32–35 | 33–36 | 35–38 | réservé |
| 36 / 37 | 37 / 38 | 39 / 40 | `hapticVolume` / `audioControl2` |
| 38 | 39 | 41 | `validFlag2` |
| 39–40 | 40–41 | 42–43 | réservé |
| 41 | 42 | 44 | `lightbarSetup` |
| 42 | 43 | 45 | `ledBrightness` (0 élevée, 1 moyenne, 2 faible) |
| 43 | 44 | 46 | `playerIndicator` |
| 44 / 45 / 46 | 45 / 46 / 47 | 47 / 48 / 49 | Rouge / Vert / Bleu (initial 0, 255, 0) |

### 2.2 Drapeaux de validité (`before()` / `after()` de `OutputPanel.vue`)

| Action | Avant envoi | Après envoi |
|---|---|---|
| Voyant micro | `vf1 \|= bit0`, `vf1 &= ~bit3` | `vf1 &= ~bit0` |
| Barre lumineuse | `vf1 \|= bit2`, `vf1 &= ~bit3` | `vf1 &= ~bit2` |
| Voyants joueur | `vf1 \|= bit4`, `vf1 &= ~bit3` | `vf1 &= ~bit4` |
| Luminosité voyants | `vf2 \|= bit0`, `vf1 &= ~bit3` | `vf2 &= ~bit0` |
| Vibration | `vf0 \|= bit0 \| bit1` | (rien : reste armé) |
| Gâchettes | `vf0 \|= bit3 \| bit2` | `vf0 &= ~(bit3 \| bit2)` |
| Initialisation | `vf0 \|= bits 0,1,2,4,5,6,7` ; Edge : `vf2 \|= bit1`, `lightbarSetup = 2` | effacement des mêmes bits |

Valeurs : voyant micro 0 éteint / 1 allumé / 2 clignotant ; voyants joueur `0x00`, `0x04`, `0x0A`, `0x15`, `0x1B`, `0x1F` (tous). Effet arc-en-ciel : HSV avec teinte + 2° toutes les 33 ms.

### 2.3 Gâchettes adaptatives (`TriggerEffect.vue`)

| Mode | Code | Paramètres envoyés (ordre exact) | Valeurs par défaut |
|---|---|---|---|
| Désactivé | `0x00` | — | — |
| Résistance | `0x01` | `[début, force]` | début 40, force 230 |
| Gâchette (déclic) | `0x02` | `[début, fin, force]` | 15, 100, 255 |
| Gâchette automatique | `0x06` | `[fréquence, force, début]` | fréquence 10, force 255, début 20 |

Plages : position et force 0–255, fréquence 0–15. Les 10 octets de paramètres non utilisés valent 0.

---

## 3. Traduction WebHID → hidapi et CRC-32

**USB** — WebHID : `sendReport(0x02, data[47])`. hidapi : `buf = [0x02, data[0..47], 0…]` sur 64 octets ; `data[i]` → `buf[i+1]`.

**Bluetooth** — `sendOutputReportFactory` construit `newData[77]` : `[0] = outputSeq << 4` (séquence sur 4 bits), `[1] = 0x10`, `[2..49] = data`, `[73..77] = CRC`, puis `sendReport(0x31, newData)`. hidapi : `buf[78] = [0x31, seq<<4, 0x10, data[0..47], 0…, CRC LE]` ; `data[i]` → `buf[i+3]`.

**CRC-32** (`crc32.util.ts`) : table réfléchie `0xEDB88320`, init `0xFFFFFFFF`, XOR final, soit le CRC-32 IEEE standard (valeur de contrôle `0xCBF43926` vérifiée par test). Sortie : `crc32([0xA2, 0x31] ‖ newData[0..73])`, écrit en little-endian dans les 4 derniers octets. En hidapi, c'est `crc32([0xA2] ‖ buf[0..74])` → `buf[74..78]`. Rapports de fonctionnalité Bluetooth : graine `0x53` au lieu de `0xA2` (`fillFeatureReportChecksum`).

---

## 4. Décision de rendu de la manette

Le testeur dessine la manette avec trois SVG superposés de viewBox 1117 × 892 (`ModelPanel.vue`) :

- **DSBack** pour les surfaces actives : remplissage primaire, opacité des gâchettes = valeur/255 ;
- **DSBody** pour les contours statiques (blanc 80 %, 2 px), les icônes (blanc 50 %, 4 px) et le logo PS (blanc 20 %) ;
- **DSCover** pour les capuchons de sticks (rayon 57,193, déplacement ±86), les points tactiles, le logo PS actif et les valeurs numériques.

`design/dualsense.svg` est la maquette de conception de ces mêmes tracés.

Options évaluées :

1. **Rastériser le SVG** (resvg) en texture : flou au redimensionnement, nouvelle rastérisation pour chaque surlignage, dépendance lourde. Rejeté.
2. **Schéma dessiné à la main** avec des primitives `egui::Painter` : nets, mais les formes (gâchettes, croix directionnelle concave, poignées, pavé tactile) s'éloigneraient de l'identité visuelle du testeur, et chaque mise à jour en amont devrait être recopiée à la main. Rejeté.
3. **Portage direct des tracés `d`** (retenu). Les chaînes SVG sont copiées telles quelles (`ds_paths.rs`). Un mini-parseur (M/L/H/V/C/S/Q/Z, absolu et relatif) aplatit les Béziers, puis une triangulation par oreilles calcule les remplissages. Ce travail est fait **une seule fois** au démarrage, dans l'espace du viewBox. À chaque image, il ne reste qu'une mise à l'échelle affine vers `egui::Mesh` (remplissages) et `PathShape` (contours). Le rendu est vectoriel et net à toute résolution, fidèle à la forme exacte de l'original, et suit l'amont par simple copier-coller. Il n'ajoute aucune dépendance (pas de resvg ni de lyon) et il est testable : les 22 tracés sont vérifiés, l'aire triangulée égale l'aire du polygone.

Le rendu reproduit l'ordre des couches et la palette sombre du testeur : fond noir, primaire `#2f81f7`, axes `#2f81f7` / `#f14c4c` / `#f9aa53`, faces du cube de `Cube3D.vue`.

---

## 5. Écarts volontaires et compléments hors sources

- **Initialisation** : les bits 4 à 7 de `validFlag0` (volumes casque, haut-parleur et micro, contrôle audio) ne sont pas armés au démarrage, pour ne pas forcer ces volumes à 0. Le bit 3 (gâchette gauche) est armé en plus du bit 2.
- **Bluetooth simplifié** : la lecture du rapport `0x20` (prévue par les sources) fait passer la manette en rapports complets `0x31`. Si des rapports `0x01` courts persistent au-delà d'une seconde, le rapport `0x05` est lu une fois. Ce mécanisme n'est **pas** dans les fichiers autorisés.
- **Haptique audio (v1.1)** : le mode par défaut « Haptique HD » reprend `btAudioStream.ts`. En Bluetooth, il envoie un rapport `0x36` de 398 octets toutes les 32/3000 s : sous-paquet de contrôle `0x90`, sous-paquet audio `0x91` avec une trame Opus de silence de 200 octets, sous-paquet haptique `0x92` avec 64 octets int8 (32 échantillons par voie, 3 kHz), CRC sur `[0xA2, 0x36]`. Le signal audio est filtré (passe-bas 4ᵉ ordre), rééchantillonné à 3 kHz, amplifié puis converti en int8, comme `extractHapticFrames`. En USB, les voies 3 et 4 du périphérique audio 4 voies de la manette reçoivent le même signal. L'ancien mode à deux bandes reste disponible sous le nom « Vibration classique ». La trame Opus de silence (`F4 FF FE 00…`) a été produite par libopus avec les paramètres d'`encodeOpusFrames` ; elle n'est pas dans les sources.
- **Haut-parleur en USB** : la manette ne joue les voies 1-2 de son périphérique audio sur son haut-parleur que si `audioControl` (charge utile 7, bits 4-5 OutputPathSelect) vaut 3 (voie droite vers le haut-parleur) avec `validFlag0` bit 7. Tant que le son vers la manette est actif en USB, le thread HID envoie ce chemin avec le volume haut-parleur maximal (bit 5, `0x64`), ou, casque branché, le chemin 0 avec le volume casque maximal (bit 4, `0x7F`). Il rétablit le chemin 0 à l'arrêt. Le son est alors mixé en mono sur la voie droite. Vérifié sur une DualSense en mesurant à l'accéléromètre la vibration d'un son de 400 Hz : bruit de fond sans l'ordre, environ dix fois plus avec. Ce comportement n'est pas dans les sources.
- **Diagnostics usine** (`0x80` / `0x81`, télémétrie `0x70`) et autres volumes audio de la manette (micro) : hors périmètre, non exposés.
- **Orientation 3D** : estimée à partir du vecteur gravité de l'accéléromètre. Cette estimation ne dépend pas de l'échelle du capteur, que les sources ne documentent pas.

---

## 6. Architecture des threads

| Thread | Rôle | Communication |
|---|---|---|
| UI `eframe` (~60 i/s) | rendu, saisie | lit les instantanés partagés, n'appelle jamais hidapi, WASAPI ni ffprobe |
| `hid-worker` | énumération à chaud, `read_timeout(4 ms)`, écritures | `crossbeam` borné (commandes), `Mutex` (instantané), atomiques (vibration) |
| `wasapi-loopback` | capture de mixage, `GetMute`, changement de périphérique par défaut | `try_send` de blocs PCM vers le DSP |
| `haptic-dsp` | séparation Linkwitz-Riley, enveloppes, gate, gains | atomiques → thread HID |
| `player-audio-out` | flux cpal, horloge maîtresse, copie PCM avant volume | file `Mutex<VecDeque>`, `try_send` vers le DSP |
| lecteurs FFmpeg (audio, vidéo, stderr) | lecture des tubes `ffmpeg.exe` | canal borné de 3 images (contre-pression) |
| `ffprobe`, extraction de sous-titres, `rfd` | tâches ponctuelles | canal à un seul message |
| `overclock` | sonde USB/registre de hidusbf, lancement de l'aide élevée (`--overclock-helper`, UAC) | `crossbeam` borné (commandes), `Mutex` (état affiché), atomique `release` vers `hid-worker` |
