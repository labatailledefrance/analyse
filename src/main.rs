//! `analyse` : outils d'analyse du code de La Bataille de France.
//!
//! Chaque outil écrit ses relevés dans une base DuckDB commune ; les commandes de requête
//! la lisent. Premier outil : le graphe d'appels et le graphe ECS des dépôts Rust.

mod base;
mod ecs;
mod graphe;
mod index;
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
    /// Requête SQL libre sur la base (vues v_fonctions, v_appels, v_types, v_systemes,
    /// v_acces, v_ensembles ; tables brutes avec tous les relevés).
    Sql { requete: String },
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
        Commande::Couplage => {
            let (c, l) = base::requete(&conn, graphe::COUPLAGE)?;
            print!("{}", base::tableau(&c, &l));
        }
        Commande::Sql { requete } => {
            let (c, l) = base::requete(&conn, &requete)?;
            print!("{}", base::tableau(&c, &l));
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
