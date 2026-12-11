# analyse

Outils d'analyse du code de [La Bataille de France](https://labatailledefrance.fr). Ils relèvent la structure des dépôts Rust du jeu et la rangent dans une base [DuckDB](https://duckdb.org), qu'on interroge en ligne de commande ou en SQL.

Premier outil : le **graphe d'appels**, dont les nœuds sont les fonctions et les liens les appels possibles, et le **graphe ECS** : les systèmes Bevy, leur planification, et les composants, ressources et messages qu'ils lisent et écrivent. Les deux viennent de l'index SCIP de [rust-analyzer](https://rust-analyzer.github.io), qui résout les noms comme le compilateur.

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
```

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

Genres de liens : `appel` ; `reference` (fonction passée en valeur) ; `implementation` (méthode de trait vers ses implémentations) ; `plugin` (`add_plugins` vers le `build` du plugin) ; `systeme` (`build` vers les systèmes qu'il enregistre) ; `ordre` (`after`, `before`), qui n'est pas un appel et que les parcours ignorent.

## Base

Chaque passage d'un outil sur un dépôt est un **relevé** (dépôt, commit, branche, date) ; les relevés s'accumulent. Les vues `v_fonctions`, `v_appels`, `v_types`, `v_systemes`, `v_acces` et `v_ensembles` ne gardent que le dernier relevé de chaque dépôt ; les tables du même nom sans `v_` les gardent tous. La clé commune est le chemin d'une fonction ou d'un type, sans version : les appels du serveur vers `beta1_common` rejoignent les définitions relevées dans `beta1-common`.

## Compilation

```
cargo build --release
```

La chaîne est fixée par `rust-toolchain.toml`. DuckDB est compilé avec le binaire, ce qui demande un compilateur C++. L'indexation lance le rust-analyzer de la chaîne de chaque dépôt (`rust-toolchain.toml`) par `rustup`, et installe ce composant s'il manque.

## Licence

[AGPL-3.0-or-later](LICENSE). Contribuer : [CONTRIBUTING.md](https://github.com/labatailledefrance/.github/blob/main/CONTRIBUTING.md).
