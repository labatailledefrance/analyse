//! `analyse` : outils d'analyse du code de La Bataille de France.
//!
//! Chaque outil écrit ses relevés dans une base DuckDB commune ; les commandes de requête
//! la lisent : graphe d'appels et graphe ECS des dépôts Rust, archéologie git, mesures de
//! structure, règles d'architecture (CI) et revue d'une branche avant sa PR.

mod archeologie;
mod base;
mod complexite;
mod couches;
mod couverture;
mod domaines;
mod ecs;
mod graphe;
mod index;
mod mesures;
mod rapport;
mod regles;
mod revue;
mod symbole;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

use crate::graphe::{Filtres, Format, Graphe, Sens};

#[derive(Parser)]
#[command(name = "analyse", version, about = "Outils d'analyse du code de La Bataille de France")]
struct Cli {
    /// Base DuckDB des relevés.
    #[arg(long, global = true, env = "ANALYSE_BASE", default_value = "data/generated/analyse/analyse.duckdb")]
    base: PathBuf,
    #[command(subcommand)]
    commande: Commande,
}

#[derive(Args, Clone, Copy)]
struct OptionsGraphe {
    /// Garder les fonctions hors des dépôts relevés (std, Bevy…).
    #[arg(long)]
    externes: bool,
    /// Garder les fonctions de test.
    #[arg(long)]
    tests: bool,
}

impl OptionsGraphe {
    fn filtres(self) -> Filtres {
        Filtres { externes: self.externes, tests: self.tests }
    }
}

#[derive(Subcommand)]
enum Commande {
    /// Relève le graphe d'appels et le graphe ECS de dépôts Rust (index SCIP de rust-analyzer).
    Indexer {
        /// Dossiers des dépôts (clones).
        #[arg(required = true)]
        depots: Vec<PathBuf>,
    },
    /// Résumé des derniers relevés.
    Resume,
    /// Arbre des fonctions appelées par une fonction.
    Appeles {
        /// Chemin, ou fin de chemin (`zombies::peupler`), ou partie de chemin.
        motif: String,
        #[arg(short, long, default_value_t = 3)]
        profondeur: usize,
        #[command(flatten)]
        options: OptionsGraphe,
    },
    /// Arbre des fonctions qui appellent une fonction.
    Appelants {
        motif: String,
        #[arg(short, long, default_value_t = 3)]
        profondeur: usize,
        #[command(flatten)]
        options: OptionsGraphe,
    },
    /// Plus court chemin d'appels d'une fonction à une autre.
    Chemin {
        de: String,
        vers: String,
        #[command(flatten)]
        options: OptionsGraphe,
    },
    /// Sous-graphe autour d'une fonction, en Mermaid ou en DOT.
    Exporter {
        motif: String,
        #[arg(long, value_enum, default_value_t = Sens::Appeles)]
        sens: Sens,
        #[arg(short, long, default_value_t = 2)]
        profondeur: usize,
        #[arg(short, long, value_enum, default_value_t = Format::Mermaid)]
        format: Format,
        /// Fichier de sortie (défaut : sortie standard).
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
        #[command(flatten)]
        options: OptionsGraphe,
    },
    /// Graphe ECS : systèmes, planification, données lues et écrites.
    Ecs {
        /// Partie du chemin des systèmes, ou de la fonction qui les enregistre (`zombies`).
        motif: Option<String>,
        /// Avec les autres systèmes qui touchent les mêmes données.
        #[arg(long)]
        voisins: bool,
        /// Export (défaut : texte).
        #[arg(short, long, value_enum)]
        format: Option<Format>,
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
    },
    /// Couplage entre domaines : données écrites par un module et lues par un autre.
    Couplage,
    /// Dépendances entre les domaines d'un dépôt par tout ce qu'ils se prennent (types, champs, constantes,
    /// fonctions), dans un domaine aussi : cycles, modules transversaux compris ou non, et ce qui s'accroche aux modules transversaux. Réindexe
    /// le dépôt si son dernier relevé n'est pas celui de HEAD.
    Domaines {
        depot: PathBuf,
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
    },
    /// Fichiers souvent modifiés et difficiles à lire, d'après les relevés d'`archeologie` et
    /// d'`indexer` : là où découper rapporte le plus.
    PointsChauds {
        #[arg(short, long, default_value_t = 30)]
        nombre: u32,
    },
    /// Modules de dépôts différents que les mêmes décisions font bouger ensemble, d'après les
    /// relevés d'`archeologie`.
    Chantiers {
        #[arg(short, long, default_value_t = 30)]
        nombre: u32,
    },
    /// Ce que les essais ou une partie rejouée font tourner, d'après un relevé LCOV de
    /// `cargo llvm-cov` fait sur HEAD : modules peu éprouvés, fonctions jamais passées.
    Couverture {
        depot: PathBuf,
        /// Relevé LCOV (`cargo llvm-cov --lcov`).
        releve: PathBuf,
        #[arg(short, long, default_value_t = 40)]
        nombre: u32,
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
    },
    /// Requête SQL libre sur la base (vues v_fonctions, v_complexites, v_appels, v_types,
    /// v_systemes, v_acces, v_ensembles, v_dependances, v_couvertures, v_fonctions_couvertes, v_git_fichiers,
    /// v_git_paires, v_git_commits ; tables brutes avec tous les relevés).
    Sql { requete: String },
    /// Archéologie git : commits, lignes ajoutées et retirées par fichier, fichiers modifiés ensemble.
    Archeologie {
        #[arg(required = true)]
        depots: Vec<PathBuf>,
        /// Historique relevé.
        #[arg(long, default_value = "HEAD")]
        reference: String,
    },
    /// Règles d'architecture d'un dépôt (analyse.toml), hors de la dette acceptée
    /// (analyse-dette.toml) : échoue sur toute nouvelle infraction. Réindexe le dépôt si son
    /// dernier relevé n'est pas celui de HEAD.
    Regles {
        depot: PathBuf,
        /// Réécrit la dette, rétrécie de ce qui est résorbé.
        #[arg(long)]
        dette: bool,
        /// Avec --dette : accepter aussi les infractions actuelles (introduction d'une règle,
        /// sur décision explicite).
        #[arg(long, requires = "dette")]
        accepter: bool,
        /// Rapport en Markdown dans ce fichier (en plus de la sortie standard).
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
    },
    /// Revue d'une branche avant sa PR : fichiers et fonctions touchés, mesurés, règles, et
    /// les questions à se poser sur l'implémentation.
    Revue {
        depot: PathBuf,
        /// Référence de comparaison (la branche est comparée à son ancêtre commun avec elle).
        #[arg(long, default_value = "origin/main")]
        depuis: String,
        #[arg(short = 'o', long)]
        sortie: Option<PathBuf>,
    },
    /// Rapport de structure de plusieurs dépôts : CSV et graphes des modules.
    Rapport {
        #[arg(required = true)]
        depots: Vec<PathBuf>,
        /// Dossier de sortie.
        #[arg(short = 'o', long, default_value = "data/generated/analyse/rapport")]
        sortie: PathBuf,
        /// Dossier de la documentation (OPEN-PROBLEMS.md) : décisions citées dans le code.
        #[arg(long)]
        documentation: Option<PathBuf>,
    },
}

fn git(depot: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("git").arg("-C").arg(depot).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn indexer(conn: &duckdb::Connection, base: &Path, depot: &Path) -> Result<()> {
    let depot = depot.canonicalize().with_context(|| depot.display().to_string())?;
    let nom = depot.file_name().and_then(|n| n.to_str()).context("nom du dépôt")?.to_string();
    let revision = base::Revision {
        revision: git(&depot, &["rev-parse", "HEAD"]),
        branche: git(&depot, &["branch", "--show-current"]),
        modifie: git(&depot, &["status", "--porcelain"]).is_some_and(|s| !s.is_empty()),
    };
    index::verifier_verrou(&depot)?;
    let dossier = base.parent().unwrap_or(Path::new(".")).join("scip");
    std::fs::create_dir_all(&dossier)?;
    let scip = dossier.join(format!("{nom}.scip"));
    eprintln!("{nom} : index SCIP (rust-analyzer)…");
    index::produire_scip(&depot, &scip)?;
    let documents = index::lire_scip(&depot, &scip)?;
    let mut idx = index::IndexDepot::construire(documents);
    let ecs = ecs::extraire(&idx);
    for a in &ecs.aretes {
        idx.ajouter_arete(a.clone());
    }
    let releve = base::nouveau_releve(conn, &nom, "graphe", &revision)?;
    base::ecrire_graphe(conn, releve, &idx, &ecs)?;
    base::ecrire_complexites(conn, releve, &complexite::relever(&idx))?;
    base::ecrire_dependances(conn, releve, &domaines::extraire(&idx))?;
    let mut genres: BTreeMap<&str, usize> = BTreeMap::new();
    for a in &idx.aretes {
        *genres.entry(a.genre).or_default() += 1;
    }
    let genres: Vec<String> = genres.iter().map(|(g, n)| format!("{n} {g}")).collect();
    println!(
        "{nom} ({}{}) : {} fichiers, {} fonctions, liens : {} ; {} types ; {} systèmes, {} accès, {} ensembles",
        revision.revision.as_deref().map(|r| &r[..r.len().min(12)]).unwrap_or("?"),
        if revision.modifie { ", modifié" } else { "" },
        idx.documents.len(),
        idx.fonctions.len(),
        genres.join(", "),
        idx.types.len(),
        ecs.systemes.len(),
        ecs.acces.len(),
        ecs.ensembles.len(),
    );
    if !ecs.illisibles.is_empty() {
        eprintln!("  fichiers que syn n'a pas lus : {}", ecs.illisibles.join(", "));
    }
    Ok(())
}

/// Relève l'historique git d'un dépôt.
fn relever_historique(conn: &duckdb::Connection, depot: &Path, reference: &str) -> Result<()> {
    let (depot, nom) = nom_depot(depot)?;
    let h = archeologie::relever(&depot, reference)?;
    let revision = base::Revision {
        revision: git(&depot, &["rev-parse", reference]),
        branche: git(&depot, &["branch", "--show-current"]),
        modifie: false,
    };
    let releve = base::nouveau_releve(conn, &nom, "archeologie", &revision)?;
    base::ecrire_archeologie(conn, releve, &h)?;
    println!(
        "{nom} : {} commits, {} fichiers Rust, {} paires de fichiers",
        h.commits,
        h.fichiers.len(),
        h.paires.len()
    );
    Ok(())
}

/// Range un relevé LCOV dans la base et rend le rapport de couverture du dépôt.
fn couvrir(conn: &duckdb::Connection, base: &Path, depot: &Path, releve: &Path, nombre: u32) -> Result<String> {
    assurer_releve(conn, base, depot)?;
    let (racine, nom) = nom_depot(depot)?;
    let lcov = std::fs::read_to_string(releve).with_context(|| releve.display().to_string())?;
    let passages = couverture::lire(&lcov, &racine)?;
    let revision = base::Revision {
        revision: git(&racine, &["rev-parse", "HEAD"]),
        branche: git(&racine, &["branch", "--show-current"]),
        modifie: false,
    };
    let id = base::nouveau_releve(conn, &nom, "couverture", &revision)?;
    base::ecrire_couverture(conn, id, &passages)?;
    couverture::rapport(conn, &nom, nombre)
}

/// Nom d'un dépôt d'après son dossier.
fn nom_depot(depot: &Path) -> Result<(PathBuf, String)> {
    let depot = depot.canonicalize().with_context(|| depot.display().to_string())?;
    let nom = depot.file_name().and_then(|n| n.to_str()).context("nom du dépôt")?.to_string();
    Ok((depot, nom))
}

/// Réindexe le dépôt si son dernier relevé n'est pas celui de HEAD, sans modification.
fn assurer_releve(conn: &duckdb::Connection, base: &Path, depot: &Path) -> Result<()> {
    let (depot, nom) = nom_depot(depot)?;
    let head = git(&depot, &["rev-parse", "HEAD"]);
    let modifie = git(&depot, &["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    match base::dernier_releve(conn, &nom)? {
        Some((rev, false)) if rev == head && !modifie => Ok(()),
        _ => indexer(conn, base, &depot),
    }
}

fn ecrire(texte: &str, sortie: Option<&Path>) -> Result<()> {
    match sortie {
        Some(f) => {
            std::fs::write(f, texte).with_context(|| f.display().to_string())?;
            eprintln!("écrit : {}", f.display());
        }
        None => print!("{texte}"),
    }
    Ok(())
}

/// Affiche le résultat d'une requête, en tableau.
fn afficher(conn: &duckdb::Connection, requete: &str) -> Result<()> {
    let (c, l) = base::requete(conn, requete)?;
    print!("{}", base::tableau(&c, &l));
    Ok(())
}

fn lancer(cli: Cli) -> Result<()> {
    let conn = base::ouvrir(&cli.base)?;
    match cli.commande {
        Commande::Indexer { depots } => {
            for d in &depots {
                indexer(&conn, &cli.base, d)?;
            }
        }
        Commande::Resume => {
            let (c, l) = base::requete(
                &conn,
                "SELECT r.depot, left(r.revision, 12) AS revision, r.branche, r.modifie,
                        strftime(r.date, '%Y-%m-%d %H:%M') AS date,
                        (SELECT count(*) FROM fonctions f WHERE f.releve = r.id) AS fonctions,
                        (SELECT count(*) FROM appels a WHERE a.releve = r.id) AS liens,
                        (SELECT count(*) FROM systemes s WHERE s.releve = r.id) AS systemes,
                        (SELECT count(*) FROM acces x WHERE x.releve = r.id) AS acces
                 FROM releves r JOIN releves_courants c ON r.id = c.id ORDER BY r.depot",
            )?;
            print!("{}", base::tableau(&c, &l));
        }
        Commande::Appeles { motif, profondeur, options } => {
            let g = Graphe::charger(&conn, options.filtres())?;
            let depart = g.resoudre(&motif)?;
            print!("{}", g.arbre(&depart, Sens::Appeles, profondeur));
        }
        Commande::Appelants { motif, profondeur, options } => {
            let g = Graphe::charger(&conn, options.filtres())?;
            let depart = g.resoudre(&motif)?;
            print!("{}", g.arbre(&depart, Sens::Appelants, profondeur));
        }
        Commande::Chemin { de, vers, options } => {
            let g = Graphe::charger(&conn, options.filtres())?;
            let (de, vers) = (g.resoudre(&de)?, g.resoudre(&vers)?);
            match g.chemin(&de, &vers) {
                Some(v) => print!("{}", g.afficher_chemin(&v)),
                None => bail!("aucun chemin d'appels de {de} à {vers}"),
            }
        }
        Commande::Exporter { motif, sens, profondeur, format, sortie, options } => {
            let g = Graphe::charger(&conn, options.filtres())?;
            let depart = g.resoudre(&motif)?;
            let (noeuds, aretes) = g.sous_graphe(&depart, sens, profondeur);
            eprintln!("{} nœuds, {} liens", noeuds.len(), aretes.len());
            ecrire(&g.exporter(&noeuds, &aretes, format, &depart), sortie.as_deref())?;
        }
        Commande::Ecs { motif, voisins, format, sortie } => {
            ecrire(&graphe::ecs(&conn, motif.as_deref(), voisins, format)?, sortie.as_deref())?;
        }
        Commande::Couplage => afficher(&conn, graphe::COUPLAGE)?,
        Commande::Domaines { depot, sortie } => {
            assurer_releve(&conn, &cli.base, &depot)?;
            let (racine, nom) = nom_depot(&depot)?;
            let config = regles::Config::lire(&racine)?;
            let donnees = mesures::charger(&conn)?;
            let texte = domaines::rapport(&nom, donnees.dependances(&nom), &config.regles.transversaux);
            ecrire(&texte, sortie.as_deref())?;
        }
        Commande::PointsChauds { nombre } => {
            afficher(&conn, &format!("{} LIMIT {nombre}", archeologie::POINTS_CHAUDS))?;
        }
        Commande::Chantiers { nombre } => afficher(&conn, &format!("{} LIMIT {nombre}", archeologie::CHANTIERS))?,
        Commande::Couverture { depot, releve, nombre, sortie } => {
            ecrire(&couvrir(&conn, &cli.base, &depot, &releve, nombre)?, sortie.as_deref())?;
        }
        Commande::Sql { requete } => afficher(&conn, &requete)?,
        Commande::Archeologie { depots, reference } => {
            for d in &depots {
                relever_historique(&conn, d, &reference)?;
            }
        }
        Commande::Regles { depot, dette, accepter, sortie } => {
            assurer_releve(&conn, &cli.base, &depot)?;
            let (racine, nom) = nom_depot(&depot)?;
            let config = regles::Config::lire(&racine)?;
            let ancienne = regles::Dette::lire(&racine)?;
            let donnees = mesures::charger(&conn)?;
            let mut verdict = regles::verifier(&donnees, &nom, &racine, &config, &ancienne)?;
            let texte = regles::rapport(&nom, &verdict, &ancienne);
            print!("{texte}");
            if let Some(f) = &sortie {
                std::fs::write(f, &texte).with_context(|| f.display().to_string())?;
            }
            if dette {
                let nouvelle = if accepter { verdict.actuelle.clone() } else { verdict.retrecie.clone() };
                if nouvelle != ancienne {
                    nouvelle.ecrire(&racine)?;
                    eprintln!("dette réécrite : {} entrée(s) ({})", nouvelle.total(), regles::DETTE);
                }
                if accepter {
                    // Le reste vient d'entrer dans la dette ; un lien entre couches n'y entre jamais.
                    verdict.infractions.retain(|i| i.regle == regles::COUCHE);
                }
            }
            if !verdict.infractions.is_empty() {
                bail!("{} infraction(s) aux règles d'architecture", verdict.infractions.len());
            }
        }
        Commande::Revue { depot, depuis, sortie } => {
            assurer_releve(&conn, &cli.base, &depot)?;
            let (racine, nom) = nom_depot(&depot)?;
            let config = regles::Config::lire(&racine)?;
            let dette = regles::Dette::lire(&racine)?;
            let donnees = mesures::charger(&conn)?;
            let verdict = regles::verifier(&donnees, &nom, &racine, &config, &dette)?;
            let branche = git(&racine, &["branch", "--show-current"]).unwrap_or_else(|| "HEAD".into());
            let texte = revue::revue(&donnees, &nom, &racine, &depuis, &config, &dette, &verdict, &branche)?;
            ecrire(&texte, sortie.as_deref())?;
            if !verdict.infractions.is_empty() {
                bail!("{} infraction(s) aux règles d'architecture", verdict.infractions.len());
            }
        }
        Commande::Rapport { depots, sortie, documentation } => {
            let mut racines = BTreeMap::new();
            for d in &depots {
                assurer_releve(&conn, &cli.base, d)?;
                relever_historique(&conn, d, "HEAD")?;
                let (r, nom) = nom_depot(d)?;
                racines.insert(nom, r);
            }
            let donnees = mesures::charger(&conn)?;
            rapport::rapport(&donnees, &racines, &sortie, documentation.as_deref())?;
            rapport::croisements(&conn, &sortie)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match lancer(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("erreur : {e:#}");
            ExitCode::FAILURE
        }
    }
}
