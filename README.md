# analyse

Outils d'analyse du code de [La Bataille de France](https://labatailledefrance.fr). Ils relèvent la structure des dépôts Rust du jeu et la rangent dans une base [DuckDB](https://duckdb.org), qu'on interroge en ligne de commande ou en SQL.

- **Graphe d'appels**, dont les nœuds sont les fonctions et les liens les appels possibles, et **graphe ECS** : les systèmes Bevy, leur planification, et les composants, ressources et messages qu'ils lisent et écrivent. Les deux viennent de l'index SCIP de [rust-analyzer](https://rust-analyzer.github.io), qui résout les noms comme le compilateur.
- **Archéologie git** : par fichier, les commits qui l'ont modifié et les fichiers modifiés avec lui.
- **Règles d'architecture**, vérifiées en CI et avant chaque PR : fonctions et fichiers trop longs, données écrites hors de leur domaine, cycles entre modules, fonctions presque identiques, motifs interdits (la cadence du tick écrite en dur…).
- **Revue d'une branche** avant sa PR : ce que les changements touchent, mesuré, et les questions à se poser sur l'implémentation.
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
analyse couplage                                         # données écrites par un module, lues par un autre
analyse sql "SELECT * FROM v_systemes LIMIT 5"
analyse archeologie beta1-server                         # historique git
analyse regles beta1-server                              # règles d'architecture (échoue sur une infraction)
analyse revue beta1-server                               # revue de la branche avant sa PR
analyse rapport beta1-common beta1-server beta1-client --documentation documentation
```

`regles`, `revue` et `rapport` réindexent un dépôt dont le dernier relevé n'est pas celui de HEAD.

## Règles d'architecture

Chaque dépôt fixe ses règles dans `analyse.toml`, à sa racine :

```toml
[regles]
fonction_max = 150          # lignes au plus d'une fonction (hors tests)
fichier_max = 2000          # lignes au plus d'un fichier de src/
transversaux = ["app", "main", "lib", "racine"]   # modules hors du calcul des cycles
doublon_min = 0.8           # similarité d'un doublon
doublon_lignes = 15         # lignes au moins des fonctions comparées

[[motifs]]
nom = "duree-en-ticks"
motif = '^\s*(pub(\([a-z]+\))?\s+)?const\s+[A-Z0-9_]+\s*:\s*u(32|64)\s*=\s*[0-9_]+\s*;'
contexte = '(?i)tick'       # les commentaires au-dessus doivent aussi le vérifier
exclure = 'TICKS_PER_SECOND'
message = "durée écrite en nombre de ticks : l'écrire en secondes avec TICKS_PER_SECOND"
```

| Règle | Infraction |
|---|---|
| `fonction-longue`, `fichier-long` | au-delà du seuil, ou une entrée de la dette qui grandit |
| `ecriture-hors-domaine` | un composant ou une ressource écrit par un système d'un autre module que le sien (les messages sont faits pour ça) |
| `cycle` | modules qui dépendent les uns des autres, par des appels directs, hors des transversaux |
| `doublon` | deux fonctions de même forme (noms de variables ignorés) |
| `motif` | une ligne de code qui vérifie un motif interdit |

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
| `--externes` | garder les fonctions hors des dépôts relevés (std, Bevy…) |
| `--tests` | garder les fonctions de test |
| `--voisins` | `ecs` : ajouter les autres systèmes qui touchent les mêmes données |
| `--dette`, `--accepter` | `regles` : réécrire la dette (rétrécie, ou avec les infractions actuelles) |
| `--depuis REF` | `revue` : référence de comparaison (défaut `origin/main`) |
| `--documentation DOSSIER` | `rapport` : décisions d'`OPEN-PROBLEMS.md` citées dans le code |

Genres de liens : `appel` ; `reference` (fonction passée en valeur) ; `implementation` (méthode de trait vers ses implémentations) ; `plugin` (`add_plugins` vers le `build` du plugin) ; `systeme` (`build` vers les systèmes qu'il enregistre) ; `ordre` (`after`, `before`), qui n'est pas un appel et que les parcours ignorent.

## Base

Chaque passage d'un outil sur un dépôt est un **relevé** (dépôt, commit, branche, date) ; les relevés s'accumulent. Les vues `v_fonctions`, `v_appels`, `v_types`, `v_systemes`, `v_acces` et `v_ensembles` ne gardent que le dernier relevé de chaque dépôt ; les tables du même nom sans `v_` les gardent tous. La clé commune est le chemin d'une fonction ou d'un type, sans version : les appels du serveur vers `beta1_common` rejoignent les définitions relevées dans `beta1-common`. L'archéologie va dans `git_fichiers` et `git_paires` (vues `v_git_fichiers`, `v_git_paires`).

## Compilation

```
cargo build --release
```

Ou, sans compiler, le binaire Linux x86_64 que la CI garde trente jours : `gh run download <run> -R labatailledefrance/analyse -n analyse-linux-x86_64`.

La chaîne est fixée par `rust-toolchain.toml`. DuckDB est compilé avec le binaire, ce qui demande un compilateur C++. L'indexation lance le rust-analyzer de la chaîne de chaque dépôt (`rust-toolchain.toml`) par `rustup`, et installe ce composant s'il manque ; un dépôt dont `Cargo.lock` ne suit pas `Cargo.toml` est refusé, son graphe serait incomplet.

## Licence

[AGPL-3.0-or-later](LICENSE). Contribuer : [CONTRIBUTING.md](https://github.com/labatailledefrance/.github/blob/main/CONTRIBUTING.md).
