# analyse

Outils d'analyse du code de [La Bataille de France](https://labatailledefrance.fr). Ils relèvent la structure des dépôts Rust du jeu et la rangent dans une base [DuckDB](https://duckdb.org), qu'on interroge en ligne de commande ou en SQL.

- **Graphe d'appels**, dont les nœuds sont les fonctions et les liens les appels possibles, et **graphe ECS** : les systèmes Bevy, leur planification, et les composants, ressources et messages qu'ils lisent et écrivent. Les deux viennent de l'index SCIP de [rust-analyzer](https://rust-analyzer.github.io), qui résout les noms comme le compilateur.
- **Domaines** : ce que les modules se prennent, fonctions, types, champs et constantes, essais à part ; les cycles qui en viennent, entre domaines (modules transversaux compris ou non) et dans un domaine, et ce qui s'accroche aux modules transversaux.
- **Complexité** de chaque fonction, lue dans l'arbre de syntaxe : cyclomatique (les cas à essayer), cognitive (l'effort de lecture : chaque rupture du fil compte, d'autant plus qu'elle est imbriquée) et plus grande imbrication.
- **Archéologie git** : par fichier, les commits qui l'ont modifié et les fichiers modifiés avec lui ; **points chauds** (fichiers souvent modifiés et difficiles à lire) ; **chantiers** (modules de dépôts différents que les mêmes décisions, citées par le titre des commits, font bouger ensemble).
- **Couverture** : ce que les essais, ou une partie rejouée, font vraiment tourner (`cargo llvm-cov`), croisé avec le graphe et la complexité : domaines peu éprouvés, fonctions jamais passées, fonctions difficiles à lire dont la moitié n'a jamais servi.
- **Règles d'architecture**, vérifiées en CI et avant chaque PR : fonctions et fichiers trop longs, données écrites hors de leur domaine, cycles entre modules, liens qui remontent d'une couche à une autre, fonctions presque identiques, motifs interdits (la cadence du tick écrite en dur…).
- **Revue d'une branche** avant sa PR : ce que les changements touchent, mesuré, ce qu'ils ont ajouté à la complexité, et les questions à se poser sur l'implémentation.
- **Rapport** de structure de plusieurs dépôts : CSV et graphes des modules.

## Utilisation

Depuis le dossier qui contient les clones des dépôts :

```
analyse indexer beta1-common beta1-server beta1-client   # relevé de chaque dépôt
analyse resume                                           # derniers relevés
analyse appeles 'beta1_server[main]::main' -p 3          # arbre des fonctions appelées
analyse appelants zombies::peupler                       # arbre des fonctions appelantes
analyse chemin 'beta1_server[main]::main' zombies::peupler
analyse exporter app::app -p 2 -f mermaid -o app.mmd     # sous-graphe en Mermaid ou en DOT
analyse ecs zombies --voisins -f mermaid -o zombies.mmd  # systèmes et données (texte par défaut)
analyse domaines beta1-client                            # cycles et dépendances par les types
analyse couplage                                         # données écrites par un module, lues par un autre
analyse sql "SELECT * FROM v_systemes LIMIT 5"
analyse archeologie beta1-common beta1-server beta1-client   # historique git
analyse points-chauds -n 20                              # où découper rapporte le plus
analyse chantiers -n 20                                  # modules liés d'un dépôt à l'autre
analyse couverture beta1-server couverture.lcov          # ce que rien ne fait tourner
analyse sql "SELECT chemin, cognitive FROM v_complexites ORDER BY cognitive DESC LIMIT 20"
analyse regles beta1-server                              # règles d'architecture (échoue sur une infraction)
analyse revue beta1-server                               # revue de la branche avant sa PR
analyse rapport beta1-common beta1-server beta1-client --documentation documentation
```

`regles`, `revue`, `rapport` et `couverture` réindexent un dépôt dont le dernier relevé n'est pas celui de HEAD.

Le relevé de `couverture` se fait sur le même commit : `cargo llvm-cov nextest --lcov --output-path couverture.lcov`, dans le dépôt.

## Règles d'architecture

Chaque dépôt fixe ses règles dans `analyse.toml`, à sa racine :

```toml
[regles]
fonction_max = 150          # lignes au plus d'une fonction (hors tests)
fichier_max = 2000          # lignes au plus d'un fichier de src/
transversaux = ["app", "main", "lib", "racine"]   # modules hors du calcul des cycles
cycles_par_types = false    # cycles cherchés par les types et les champs aussi, sous-modules compris
doublon_min = 0.8           # similarité d'un doublon
doublon_lignes = 15         # lignes au moins des fonctions comparées

[[motifs]]
nom = "duree-en-ticks"
motif = '^\s*(pub(\([a-z]+\))?\s+)?const\s+[A-Z0-9_]+\s*:\s*u(32|64)\s*=\s*[0-9_]+\s*;'
contexte = '(?i)tick'       # les commentaires au-dessus doivent aussi le vérifier
exclure = 'TICKS_PER_SECOND'
message = "durée écrite en nombre de ticks : l'écrire en secondes avec TICKS_PER_SECOND"

[[couches]]                 # facultatif : les couches, du bas vers le haut
nom = "socle"
domaines = ["charte", "sol"]

[[couches]]
nom = "etat"
verifiee = false            # provisoire, le temps d'un découpage
domaines = ["state", "vue"]

[[couches]]
nom = "composition"
domaines = ["app"]
```

| Règle | Infraction |
|---|---|
| `fonction-longue`, `fichier-long` | au-delà du seuil, ou une entrée de la dette qui grandit |
| `ecriture-hors-domaine` | un composant ou une ressource écrit par un système d'un autre module que le sien (les messages sont faits pour ça) |
| `cycle` | modules qui dépendent les uns des autres, par des appels directs, hors des transversaux ; avec `cycles_par_types`, par tout ce qu'ils se prennent (types, champs, constantes), entre les sous-modules d'un domaine aussi |
| `couche` | un domaine prend quelque chose (type, champ, constante, fonction ; essais exclus) à une couche au-dessus de la sienne ; un domaine absent des couches, rangé deux fois ou qui n'existe plus |
| `doublon` | deux fonctions de même forme (noms de variables ignorés) |
| `motif` | une ligne de code qui vérifie un motif interdit |

Un domaine est le premier segment du chemin d'un module. Dès qu'une couche est déclarée, chacun a la sienne ; la racine de la crate (`lib.rs`, `main.rs`) n'en a pas : elle assemble tout, et aucun domaine ne lui prend rien. Une infraction `couche` **n'entre jamais dans la dette**, même avec `--accepter`, et aucun réglage n'accepte un lien en particulier. Le temps d'un découpage, `verifiee = false` suspend la règle pour les domaines d'une couche entière : `regles` compte les liens qui en remontent encore, et dit quand il n'y en a plus. Ce réglage est provisoire : il se retire couche par couche.

Les infractions présentes à l'arrivée d'une règle sont la **dette**, dans `analyse-dette.toml` : elle ne fait pas échouer `regles`, mais ne peut que rétrécir. `analyse regles <dépôt> --dette` la réécrit sans ce qui est corrigé ; `--accepter` y fait entrer les infractions actuelles, sur décision explicite. Une exception légitime à un motif s'écrit dans le code, là où elle est : `// analyse: autorise <motif> : raison`.

En CI, le workflow réutilisable `analyse` de [.github](https://github.com/labatailledefrance/.github) indexe le dépôt et lance `regles`.

Une fonction se désigne par son chemin (`beta1_server::zombies::peupler`), la fin de son chemin (`zombies::peupler`) ou une partie unique. Les fonctions d'une cible autre que la bibliothèque portent le nom de la cible : `beta1_server[main]::main`, `beta1_server[tests/sante]::…`.

| Option | Rôle |
|---|---|
| `--base FICHIER` (ou `ANALYSE_BASE`) | base DuckDB ; défaut `data/generated/analyse/analyse.duckdb` |
| `-p`, `--profondeur N` | profondeur d'un arbre ou d'un export |
| `--sens appeles\|appelants\|deux` | sens d'un export |
| `-f`, `--format mermaid\|dot` | format d'un export |
| `-o`, `--sortie FICHIER` | fichier de sortie d'un export |
| `-n`, `--nombre N` | `points-chauds`, `chantiers` : lignes montrées (30) ; `couverture` : fonctions par liste (40) |
| `--externes` | garder les fonctions hors des dépôts relevés (std, Bevy…) |
| `--tests` | garder les fonctions de test |
| `--voisins` | `ecs` : ajouter les autres systèmes qui touchent les mêmes données |
| `--dette`, `--accepter` | `regles` : réécrire la dette (rétrécie, ou avec les infractions actuelles) |
| `--depuis REF` | `revue` : référence de comparaison (défaut `origin/main`) |
| `--documentation DOSSIER` | `rapport` : décisions d'`OPEN-PROBLEMS.md` citées dans le code |

Genres de liens : `appel` ; `reference` (fonction passée en valeur) ; `implementation` (méthode de trait vers ses implémentations) ; `plugin` (`add_plugins` vers le `build` du plugin) ; `systeme` (`build` vers les systèmes qu'il enregistre) ; `ordre` (`after`, `before`), qui n'est pas un appel et que les parcours ignorent.

## Bots de charge

`bots/` est un programme à part : des centaines de joueurs sans écran, sur le vrai protocole de [beta1-common](https://github.com/labatailledefrance/beta1-common). Chacun se connecte, regarde un endroit (ou va d'un endroit à l'autre), suit quelques unités, donne des ordres si on le demande, et compte ce qu'il reçoit. À lancer contre un serveur qu'on administre, de préférence sur la même machine : un ingress limite les connexions d'une même adresse.

```
bots ws://10.42.0.12:7425 --joueurs 1000 --duree 120 --releve releve.csv
```

Le rapport donne le débit par joueur (moyenne, p50, p95, p99, part des secondes au-delà des 60 ko/s visés), le poids de chaque type de message, la régularité des états, la vitesse du temps, le délai d'un ordre et les liens que le serveur a ralentis. `--releve` écrit chaque seconde de chaque joueur, par type de message, en CSV :

```
analyse sql "SELECT message, sum(octets) FROM read_csv('releve.csv') WHERE survol GROUP BY 1 ORDER BY 2 DESC"
```

| Option | Rôle | Défaut |
|---|---|---|
| `--joueurs`, `--arrivees` | joueurs, et combien arrivent par seconde | 10, 20 |
| `--duree`, `--chauffe` | durée de la mesure (s), et attente avant elle | 60, 10 |
| `--centre X,Y`, `--dispersion` | point regardé (Lambert-93, m), répétable, et rayon autour (m) | vue de départ du serveur, 2000 |
| `--survol`, `--vitesse` | part des caméras qui se déplacent, et leur vitesse (m/s) | 0,3, 150 |
| `--suivies` | unités suivies par joueur | 8 |
| `--ordres` | ordres par minute et par joueur ; **de vraies unités se déplacent** | 0 |
| `--lents`, `--debit` | joueurs dont le lien ne suit pas, et ce qu'ils lisent (ko/s) | 0, 20 |

Les tiles et les assets, servis à part en HTTP, ne sont pas demandés. Un serveur refuse un autre protocole que le sien : `bots/Cargo.toml` épingle `beta1-common` au tag du serveur mesuré. Au-delà de mille joueurs, relever la limite de fichiers ouverts (`ulimit -n 4096`).

## Base

Chaque passage d'un outil sur un dépôt est un **relevé** (dépôt, commit, branche, date) ; les relevés s'accumulent. Les vues `v_fonctions`, `v_complexites`, `v_appels`, `v_types`, `v_systemes`, `v_acces`, `v_ensembles` et `v_dependances` ne gardent que le dernier relevé de chaque dépôt ; les tables du même nom sans `v_` les gardent tous. La clé commune est le chemin d'une fonction ou d'un type, sans version : les appels du serveur vers `beta1_common` rejoignent les définitions relevées dans `beta1-common`. La couverture va dans `couvertures` (vue `v_couvertures`, une ligne par ligne de code), et `v_fonctions_couvertes` la ramène aux fonctions. L'archéologie va dans `git_fichiers`, `git_paires` et `git_commits` (vues `v_git_fichiers`, `v_git_paires`, `v_git_commits`).

## Compilation

```
cargo build --release              # l'outil d'analyse
cargo build --release -p bots      # les bots de charge
```

Ou, sans compiler, les binaires Linux x86_64 que la CI garde trente jours : `gh run download <run> -R labatailledefrance/analyse -n analyse-linux-x86_64` (ou `-n bots-linux-x86_64`).

La chaîne est fixée par `rust-toolchain.toml`. DuckDB est compilé avec le binaire, ce qui demande un compilateur C++. L'indexation lance le rust-analyzer de la chaîne de chaque dépôt (`rust-toolchain.toml`) par `rustup`, et installe ce composant s'il manque ; un dépôt dont `Cargo.lock` ne suit pas `Cargo.toml` est refusé, son graphe serait incomplet.

## Licence

[AGPL-3.0-or-later](LICENSE). Contribuer : [CONTRIBUTING.md](https://github.com/labatailledefrance/.github/blob/main/CONTRIBUTING.md).
