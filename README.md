# LanPulse

Suivi de la consommation réseau, par machine et en commun sur le réseau local.
Application de bureau Tauri 2 (Rust + HTML/JS) pour **Windows, macOS et Linux**,
avec icône dans la zone de notification (Windows, Linux) et dans la barre de
menus (macOS, débit affiché en direct).

## Ce que fait l'application

| Fonction | Détail |
|---|---|
| Débit en temps réel | Réception et envoi de l'interface active, graphique des 5 dernières minutes, débit visible dans la barre système |
| Par application | Consommation par processus, regroupée par application avec tous ses processus enfants |
| Processus | Page dédiée : débit en direct, cumul, recherche, arborescence application → processus |
| Limites par application | Débit maximal (réception, envoi) et forfait en volume (jour, mois), processus enfants compris ; quantité et unité au choix (o, Ko, Mo, Go) ; coupure du réseau à 100 % du forfait, alertes à 80 % et 100 %, déblocage manuel |
| Protocoles | Répartition TCP / UDP en direct |
| Graphiques | Répartition par application et par personne, historique empilé sur 14 jours, comparaison des machines, heures de consommation |
| Réseaux mémorisés | Chaque Wi-Fi ou réseau rejoint est enregistré : nombre de connexions, totaux par période, historique 14 jours, renommage |
| Gestion de sa consommation | Quotas par réseau (Mo/jour, Mo/mois) avec notification à 80 % et 100 % |
| Suivi en commun | Les machines qui ont LanPulse sur le même réseau se découvrent automatiquement et voient la consommation totale des autres : dernière connexion à ce réseau, jour, semaine, mois |
| Personnes | Regroupement manuel de plusieurs appareils sous une même personne, avec totaux cumulés |

Seuls des **totaux** sont partagés entre machines (nom de l'appareil, système,
réseau, débit, totaux par période). Le détail par application et les adresses
visitées restent sur la machine.

## Aperçu

| Temps réel | Applications |
|---|---|
| ![Temps réel](docs/screenshots/live.png) | ![Applications](docs/screenshots/apps.png) |
| **Réseaux mémorisés** | **Machines du réseau (suivi en commun)** |
| ![Réseaux](docs/screenshots/networks.png) | ![Machines](docs/screenshots/peers.png) |
| **Personnes** | **Réglages et quotas** |
| ![Personnes](docs/screenshots/persons.png) | ![Réglages](docs/screenshots/settings.png) |

*Captures en mode démonstration (données fictives).*

## Téléchargement

Rendez-vous dans les [**Releases**](../../releases/latest) :

| Système | Installeur | Version portable (sans installation) |
|---|---|---|
| Windows | `-setup.exe` | `LanPulse_portable_windows_x64.zip` (extraire, lancer `LanPulse.exe`) |
| macOS | `.pkg` (service inclus) ou `.dmg`, Apple Silicon et Intel | `LanPulse_portable_macos-*.app.zip` |
| Linux | `.deb`, `.rpm` | `LanPulse_portable_linux_x86_64.AppImage` (`chmod +x` puis lancer) |


## Architecture

```
src/                     Interface (HTML, CSS, JS sans framework)
src-tauri/src/
  lib.rs                 Démarrage, commandes appelées par l'interface
  monitor.rs             Boucle 1 s : débit, changement de réseau, écriture, quotas, annonces
  capture.rs             Mesure par processus (nettop sur macOS, agent ailleurs)
  processes.rs           Table des processus et rattachement à leur application
  limits.rs              Moteur de limites : forfaits, regroupement, plan envoyé à l'agent
  agent_link.rs          Liaison avec l'agent système
  uninstall.rs           Activation de l'agent et nettoyeur de désinstallation
  wifi.rs                Réseau courant : interface, passerelle, SSID
  peers.rs               Découverte et annonces UDP entre machines (ports 47321 à 47323)
  db.rs                  SQLite : table temporaire, compilation, consommation, limites, pairs, personnes
  tray.rs                Icône de barre système et menu
  state.rs               État partagé
src-tauri/crates/
  core/                  Logique pure et testée : protocole, parenté, quotas, règles pf et nftables
  agent/                 Agent système privilégié : mesure, limitation, service
installers/              Scripts d'installation et nettoyage par système
tools/release.sh         Livrables macOS en local (dist/prod)
```

**Identifiant du réseau.** Un réseau se reconnaît à son nom Wi-Fi, à l'adresse MAC de sa passerelle
(le routeur ou la box) et, pour un partage de connexion par USB, au nom du téléphone. Le nom Wi-Fi
l'emporte : un téléphone qui tire une nouvelle adresse MAC à chaque partage reste un seul réseau.
Un réseau vu sans son nom Wi-Fi (macOS récent, réseau filaire) est retrouvé par sa passerelle.
Les machines s'annoncent avec l'adresse de la passerelle ; chacune la ramène au réseau qu'elle connaît.

**Mise à jour entre machines.** À chaque annonce reçue, les totaux de la machine émettrice sont écrits dans la base locale du récepteur : toutes les machines d'un même réseau convergent vers les mêmes chiffres.

**Découverte des pairs.** Le partage reste silencieux tant qu'aucune autre machine LanPulse ne
répond. À la connexion à un réseau, à l'activation du partage ou au sortir de la veille, l'instance
envoie un message de présence en broadcast UDP, deux fois à 3 minutes d'écart. Une instance qui
partage répond ; alors seulement, les deux s'annoncent toutes les 5 s. Sans nouvelles des autres
pendant 30 s, l'instance se tait et renvoie ses deux messages de présence. Partage désactivé :
rien n'est envoyé. LanPulse écoute sur les ports 47321, 47322 et 47323, en partage avec d'autres
logiciels, et écrit sur les trois : un port occupé ne coupe pas la découverte. Une machine est
« en ligne » si elle s'est annoncée dans les 15 dernières secondes. Les machines déjà vues restent
listées avec leurs derniers totaux connus.

**Sans dépendance à installer.** Ni Wireshark, ni Npcap, ni libpcap : tout est embarqué ou déjà
présent dans le système. Le petit agent `lanpulse-agent` est l'unique composant privilégié. Il
n'exécute aucune commande reçue : il n'accepte qu'un plan chiffré et borné, sur un canal réservé.

| Système | Mesure par processus | Limitation | Droits |
|---|---|---|---|
| macOS | `nettop`, sans aucun droit | `pf` + dummynet (ancre `com.apple/lanpulse`) | Mot de passe administrateur une fois (à l'installation du `.pkg` ou depuis Réglages) |
| Windows | WinDivert, embarqué | WinDivert : retarde ou abandonne les paquets | Autorisation administrateur une fois (installeur ou Réglages) |
| Linux | Socket brut `AF_PACKET` | nftables | Autorisation une fois (paquet ou Réglages) |

**Regroupement des processus.** Chaque processus est rattaché à son application en remontant sa
parenté jusqu'à un hôte de session (bureau, shell, terminal) ; sur macOS, les aides contenues dans
un bundle `.app` restent dans leur application, et les services que le système lance pour une
application (le réseau de Safari, par exemple) lui sont rattachés. Une limite vaut pour tout le groupe.

**Application des limites.** Chaque seconde, l'application remet à l'agent la liste des processus
de chaque groupe. L'agent, qui voit les processus de tous les comptes, relit leurs ports quatre fois
par seconde sur macOS (deux ailleurs) et met les règles à jour dès qu'une connexion s'ouvre. Si
l'application se ferme, l'agent retire les limites sous 15 s au plus : les ports deviendraient
périmés et viseraient d'autres programmes.

**Enregistrement des données.** Toutes les 500 ms, la consommation part dans la table temporaire
`usage_samples`. Toutes les 10 s, un compilateur l'agrège dans les tables courantes (`usage_daily`,
`usage_hourly`, `app_usage`, `process_usage`, `sessions`) puis vide les lignes traitées, le tout
dans une seule transaction. Un arrêt brutal ne perd que la dernière demi-seconde et les échantillons
restants sont compilés au redémarrage. Sur macOS, `nettop` livre une mesure par seconde : le détail
par processus arrive donc une tranche sur deux.

## Lancer en développement

Prérequis : [Rust](https://rustup.rs), Node.js 18+, et :

- **Linux (Debian/Ubuntu)** :
  `sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev`
- **macOS** : Xcode Command Line Tools (`xcode-select --install`)
- **Windows** : Visual Studio Build Tools (C++), WebView2 (déjà présent sur Windows 10/11).
  WinDivert est téléchargé et vérifié par empreinte à la compilation.

```bash
npm install
npm run dev        # lance l'application
npm run build      # compile l'agent, puis produit les installeurs dans src-tauri/target/release/bundle/
```

Tests de la logique et de l'agent : `cargo test -p lanpulse-core -p lanpulse-agent` dans `src-tauri/`.

L'interface peut aussi être ouverte seule dans un navigateur (`src/index.html`) :
elle affiche alors des données de démonstration.

## Compiler pour les trois systèmes

Tauri ne compile pas Windows et Linux depuis un Mac. Le workflow `.github/workflows/build.yml`
compile Windows (`-setup.exe`),
macOS Apple Silicon et Intel (.dmg) et Linux (.deb, .rpm, .AppImage).

Il produit les installeurs **et** les versions portables.

1. Onglet **Actions** > **Compilation LanPulse** > **Run workflow** :
   les fichiers sont dans les *artifacts* du run. Renseigner le champ `tag`
   (ex. `v0.1.0`) publie aussi une release.
2. Ou pousser un tag (`git tag v0.1.0 && git push --tags`) : la release est créée automatiquement.

Sur un Mac, `tools/release.sh [arm64] [x64]` construit en local le `.pkg`, le `.zip` et les sommes de
contrôle dans `dist/prod/`.

## Activer le service

Les installeurs `.pkg`, `-setup.exe`, `.deb` et `.rpm` installent le service eux-mêmes. Avec une
version portable, ou le `.dmg`, utiliser **Réglages > Activer le service** : le système demande une
autorisation une seule fois. Sans service, l'application reste utilisable ; sur macOS la mesure par
processus continue de fonctionner, seules les limites ne sont pas appliquées.

## Désinstaller

Le nettoyeur retire le service, les règles réseau, les données et les caches.

- **Tous systèmes** : **Réglages > Tout désinstaller**.
- **Windows** : aussi depuis le désinstalleur habituel. **Linux** : aussi en retirant le paquet
  (`apt remove lanpulse`). Avec un paquet Linux, le bouton de Réglages laisse le paquet lui-même
  installé : le retirer ensuite.
- **macOS** : jeter l'application retire le service en trois minutes environ, mais conserve
  l'historique, au cas où elle n'aurait été que déplacée. Le bouton de Réglages efface tout.

## Données

Base SQLite locale :
- Linux : `~/.local/share/cm.lanpulse.app/lanpulse.sqlite`
- macOS : `~/Library/Application Support/cm.lanpulse.app/lanpulse.sqlite`
- Windows : `%APPDATA%\cm.lanpulse.app\lanpulse.sqlite`

## Limites connues (version 0.1)

- Les annonces entre machines ne sont pas authentifiées : une machine du réseau
  pourrait envoyer de faux totaux. À prévoir : clé partagée par groupe et signature HMAC.
- Les réseaux qui isolent les clients (Wi-Fi invités, certains réseaux d'entreprise)
  bloquent le broadcast : les machines ne se voient pas.
- macOS 14.4+ ne donne le nom du Wi-Fi qu'avec l'autorisation de localisation ;
  sans elle, le réseau s'affiche sous le nom de sa passerelle (l'identifiant reste correct).
- Les limites suivent les ports des applications : une nouvelle connexion peut échapper à la limite
  pendant un quart de seconde (une demi-seconde hors macOS), un nouveau processus pendant une seconde.
- Le trafic confié à un service du système (téléchargements de `nsurlsessiond` sur macOS,
  `svchost` sur Windows) compte pour ce service, pas pour l'application qui l'a demandé.
- Linux : la limite de débit abandonne l'excédent au lieu de le retarder ; le débit réel oscille
  davantage autour de la valeur choisie.
- Fermer LanPulse lève les limites. L'application reste active dans la barre système quand on
  ferme sa fenêtre.
- Les installeurs ne sont pas signés : avertissement SmartScreen (Windows) et Gatekeeper
  (macOS 15 : Réglages Système > Confidentialité et sécurité > Ouvrir quand même).

WinDivert est distribué sous licence LGPL v3 ; sa licence accompagne les livrables Windows.
