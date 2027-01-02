//! Rapport de structure de plusieurs dépôts, en fichiers CSV et graphes (DOT, et SVG si
//! Graphviz est là) : les données d'un tableau de bord ou d'une revue d'ensemble.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use duckdb::Connection;
use regex::Regex;

use crate::archeologie::{self, Historique};
use crate::base;
use crate::domaines;
use crate::mesures::{self, Donnees, Fonction, Sources};
use crate::regles::Config;

/// Champ CSV : entre guillemets s'il le faut.
fn champ(x: &str) -> String {
    if x.contains([',', '"', '\n']) { format!("\"{}\"", x.replace('"', "\"\"")) } else { x.to_string() }
}

fn csv(dossier: &Path, nom: &str, entetes: &[&str], lignes: &[Vec<String>]) -> Result<()> {
    let mut t = entetes.join(",");
    t.push('\n');
    for l in lignes {
        t.push_str(&l.iter().map(|x| champ(x)).collect::<Vec<_>>().join(","));
        t.push('\n');
    }
    let p = dossier.join(format!("{nom}.csv"));
    std::fs::write(&p, t).with_context(|| p.display().to_string())?;
    eprintln!("écrit : {} ({} lignes)", p.display(), lignes.len());
    Ok(())
}

/// Graphe des modules d'une crate en DOT ; les modules d'un cycle en orange.
fn dot(d: &Donnees, krate: &str, sans: &[String], poids_min: u32) -> String {
    let graphe = mesures::graphe_modules(d, krate);
    let tailles = mesures::taille_modules(d, krate);
    let en_cycle: BTreeSet<String> = mesures::cycles(&graphe, krate, sans).into_iter().flatten().collect();
    let mut t = String::from(
        "digraph G {\nrankdir=LR; bgcolor=\"transparent\"; nodesep=0.25; ranksep=0.9;\n\
         node [shape=box, style=\"rounded,filled\", fontname=\"Helvetica\", fontsize=11, color=\"#8a8a8a\", fillcolor=\"#ffffff\"];\n\
         edge [color=\"#9c9c9c\", arrowsize=0.6];\n",
    );
    let mut noeuds = BTreeSet::new();
    let mut aretes = Vec::new();
    for ((s, c), n) in &graphe {
        if c.0 != krate || *n < poids_min || sans.contains(&s.1) || sans.contains(&c.1) {
            continue;
        }
        noeuds.insert(s.1.clone());
        noeuds.insert(c.1.clone());
        aretes.push((s.1.clone(), c.1.clone(), *n));
    }
    for m in &noeuds {
        let l = tailles.get(m).copied().unwrap_or(0);
        let fond = if en_cycle.contains(m) { "#fde3cf" } else { "#ffffff" };
        let _ = writeln!(
            t,
            "\"{m}\" [label=\"{m}\\n{l} l.\", width={:.2}, fillcolor=\"{fond}\"];",
            0.6 + l.min(6000) as f64 / 4000.0
        );
    }
    for (s, c, n) in aretes {
        let _ =
            writeln!(t, "\"{s}\" -> \"{c}\" [penwidth={:.2}, tooltip=\"{n} appels\"];", 0.6 + n.min(400) as f64 / 80.0);
    }
    t.push_str("}\n");
    t
}

/// Lignes d'un fichier d'un dépôt.
fn nombre_de_lignes(racine: &Path, fichier: &str) -> usize {
    std::fs::read_to_string(racine.join(fichier)).map(|x| x.lines().count()).unwrap_or(0)
}

/// Taille d'un dépôt : fichiers, lignes, essais, fonctions, systèmes, commits.
fn taille_du_depot(d: &Donnees, depot: &str, racine: &Path, sources: &[String], hist: &Historique) -> Vec<String> {
    let krate = depot.replace('-', "_");
    let essais: usize = ["tests", "benches"]
        .iter()
        .flat_map(|x| mesures::fichiers(racine, x))
        .map(|f| nombre_de_lignes(racine, &f))
        .sum();
    vec![
        depot.to_string(),
        sources.len().to_string(),
        sources.iter().map(|f| nombre_de_lignes(racine, f)).sum::<usize>().to_string(),
        essais.to_string(),
        mesures::essais(racine).to_string(),
        d.fonctions.iter().filter(|f| f.depot == depot && f.du_code()).count().to_string(),
        d.systemes.iter().filter(|x| mesures::crate_de(x) == krate).count().to_string(),
        hist.commits.to_string(),
    ]
}

/// Fichiers de `src/` d'un dépôt : lignes, retouches, plus longue fonction.
fn tableau_des_fichiers(
    d: &Donnees,
    depot: &str,
    racine: &Path,
    sources: &[String],
    hist: &Historique,
) -> Vec<Vec<String>> {
    let mut longueur: BTreeMap<&str, usize> = BTreeMap::new();
    for f in d.fonctions.iter().filter(|f| f.depot == depot && f.du_code()) {
        let e = longueur.entry(f.fichier.as_str()).or_default();
        *e = (*e).max(f.lignes);
    }
    let ligne = |f: &String| {
        vec![
            depot.to_string(),
            f.clone(),
            nombre_de_lignes(racine, f).to_string(),
            hist.commits_de(f).to_string(),
            longueur.get(f.as_str()).copied().unwrap_or(0).to_string(),
        ]
    };
    sources.iter().map(ligne).collect()
}

/// Dépôt, chemin, fichier, première ligne et longueur d'une fonction.
fn ligne_de_fonction(f: &Fonction) -> Vec<String> {
    vec![f.depot.clone(), f.court().to_string(), f.fichier.clone(), f.debut.to_string(), f.lignes.to_string()]
}

/// Modules en cycle d'un dépôt, par les appels et par les types : numéro du cycle, lignes du module, taille du cycle.
fn tableau_des_cycles(d: &Donnees, depot: &str, transversaux: &[String]) -> Vec<Vec<String>> {
    let tailles = mesures::taille_modules(d, &depot.replace('-', "_"));
    let mut lignes = Vec::new();
    for (i, (par, c)) in domaines::cycles_du_depot(d, depot, transversaux).into_iter().enumerate() {
        for m in &c {
            let taille = tailles.get(m).copied().unwrap_or_else(|| taille_du_sous_module(d, depot, m));
            let (numero, modules) = ((i + 1).to_string(), c.len().to_string());
            lignes.push(vec![depot.to_string(), numero, m.clone(), taille.to_string(), modules, par.to_string()]);
        }
    }
    lignes
}

/// Lignes des fonctions d'un sous-module (`interface::fret`), les siens compris.
fn taille_du_sous_module(d: &Donnees, depot: &str, module: &str) -> usize {
    let dedans = |f: &&Fonction| f.court().strip_prefix(module).is_some_and(|reste| reste.starts_with("::"));
    d.fonctions.iter().filter(|f| f.depot == depot && f.du_code()).filter(dedans).map(|f| f.lignes).sum()
}

/// Lectures croisées des relevés de la base : points chauds et chantiers.
pub fn croisements(conn: &Connection, sortie: &Path) -> Result<()> {
    for (nom, requete) in [("points_chauds", archeologie::POINTS_CHAUDS), ("chantiers", archeologie::CHANTIERS)] {
        let (colonnes, lignes) = base::requete(conn, requete)?;
        csv(sortie, nom, &colonnes.iter().map(String::as_str).collect::<Vec<_>>(), &lignes)?;
    }
    Ok(())
}

pub fn rapport(
    d: &Donnees,
    depots: &BTreeMap<String, PathBuf>,
    sortie: &Path,
    documentation: Option<&Path>,
) -> Result<()> {
    std::fs::create_dir_all(sortie).with_context(|| sortie.display().to_string())?;
    let mut sources = Sources::new(depots.clone());
    let mut taille = Vec::new();
    let mut fichiers = Vec::new();
    let mut longues = Vec::new();
    let mut complexes = Vec::new();
    let mut cycles = Vec::new();
    let mut ecritures = Vec::new();
    let mut motifs = Vec::new();
    let mut morts = Vec::new();
    let mut couples = Vec::new();
    let mut dependances = Vec::new();
    for (depot, racine) in depots {
        let config = Config::lire(racine)?;
        let s = &config.regles;
        let krate = depot.replace('-', "_");
        let hist = archeologie::relever(racine, "HEAD").unwrap_or_default();
        let srcs = mesures::fichiers(racine, "src");
        taille.push(taille_du_depot(d, depot, racine, &srcs, &hist));
        fichiers.extend(tableau_des_fichiers(d, depot, racine, &srcs, &hist));
        longues.extend(mesures::fonctions_longues(d, depot, 100).into_iter().map(ligne_de_fonction));
        for (f, c) in mesures::fonctions_complexes(d, depot, 15) {
            let valeurs = [c.cognitive, c.cyclomatique, c.imbrication].map(|n| n.to_string());
            complexes.push([ligne_de_fonction(f), valeurs.to_vec()].concat());
        }
        cycles.extend(tableau_des_cycles(d, depot, &s.transversaux));
        dependances.extend(domaines::lignes_csv(depot, d.dependances(depot)));
        for e in mesures::ecritures_hors_domaine(d, depot) {
            ecritures.push(vec![
                depot.clone(),
                e.donnee.clone(),
                e.proprietaire.clone(),
                e.etrangers.keys().cloned().collect::<Vec<_>>().join(", "),
            ]);
        }
        for o in mesures::chercher_motifs(racine, &config.motifs()?)? {
            motifs.push(vec![depot.clone(), o.motif, o.fichier, o.ligne.to_string(), o.texte]);
        }
        morts.extend(mesures::sans_appelant(d, depot).into_iter().map(ligne_de_fonction));
        for p in hist.paires.iter().filter(|p| {
            p.a.starts_with("src/")
                && p.b.starts_with("src/")
                && mesures::module_du_fichier(&p.a) != mesures::module_du_fichier(&p.b)
        }) {
            couples.push(vec![depot.clone(), p.a.clone(), p.b.clone(), p.ensemble.to_string()]);
        }
        graphe_des_modules(d, &krate, &s.transversaux, sortie, depot)?;
    }
    let doublons: Vec<Vec<String>> = mesures::doublons(d, &mut sources, 12, 0.6, None)
        .iter()
        .map(|p| {
            vec![
                format!("{:.2}", p.similarite),
                p.a.depot.clone(),
                p.a.court().to_string(),
                p.a.lignes.to_string(),
                p.b.depot.clone(),
                p.b.court().to_string(),
                p.b.lignes.to_string(),
            ]
        })
        .collect();
    csv(
        sortie,
        "taille",
        &["depot", "fichiers", "lignes_src", "lignes_tests", "essais", "fonctions", "systemes", "commits"],
        &taille,
    )?;
    csv(sortie, "fichiers", &["depot", "fichier", "lignes", "commits", "fonction_max"], &fichiers)?;
    csv(sortie, "fonctions_longues", &["depot", "fonction", "fichier", "ligne", "lignes"], &longues)?;
    csv(
        sortie,
        "fonctions_complexes",
        &["depot", "fonction", "fichier", "ligne", "lignes", "cognitive", "cyclomatique", "imbrication"],
        &complexes,
    )?;
    csv(sortie, "cycles", &["depot", "cycle", "module", "lignes", "taille_cycle", "par"], &cycles)?;
    csv(sortie, "dependances", &["depot", "de", "vers", "symbole", "essai", "fois", "ou"], &dependances)?;
    csv(sortie, "ecritures", &["depot", "donnee", "proprietaire", "ecrivains_etrangers"], &ecritures)?;
    csv(
        sortie,
        "doublons",
        &["similarite", "depot_a", "fonction_a", "lignes_a", "depot_b", "fonction_b", "lignes_b"],
        &doublons,
    )?;
    csv(sortie, "motifs", &["depot", "motif", "fichier", "ligne", "texte"], &motifs)?;
    csv(sortie, "sans_appelant", &["depot", "fonction", "fichier", "ligne", "lignes"], &morts)?;
    csv(sortie, "couples", &["depot", "a", "b", "commits"], &couples)?;

    if let Some(doc) = documentation {
        decisions(depots, doc, sortie)?;
    }
    Ok(())
}

/// Graphe des modules d'un dépôt, sans la racine ni les modules transversaux : DOT, et SVG si
/// Graphviz est là.
fn graphe_des_modules(d: &Donnees, krate: &str, transversaux: &[String], sortie: &Path, depot: &str) -> Result<()> {
    let texte = dot(d, krate, transversaux, 1);
    let p = sortie.join(format!("modules-{depot}.dot"));
    std::fs::write(&p, &texte).with_context(|| p.display().to_string())?;
    let svg = sortie.join(format!("modules-{depot}.svg"));
    match Command::new("dot").arg("-Tsvg").arg(&p).arg("-o").arg(&svg).status() {
        Ok(st) if st.success() => eprintln!("écrit : {}", svg.display()),
        _ => eprintln!("Graphviz (dot) absent : {} seulement", p.display()),
    }
    Ok(())
}

/// Décisions de la documentation (`OPEN-PROBLEMS.md`) et leurs citations dans le code des dépôts.
fn decisions(depots: &BTreeMap<String, PathBuf>, doc: &Path, sortie: &Path) -> Result<()> {
    let probl = std::fs::read_to_string(doc.join("OPEN-PROBLEMS.md")).context("OPEN-PROBLEMS.md")?;
    let titre = Regex::new(r"(?m)^### ([A-H]-\d{2}) — (.+)$")?;
    let statut = Regex::new(r"\*\*Statut\*\*\s*:\s*([^.\n]+)")?;
    let ident = Regex::new(r"\b([A-H]-\d{2})\b")?;
    let mut citations: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (depot, racine) in depots {
        for f in mesures::fichiers(racine, "src") {
            let t = std::fs::read_to_string(racine.join(&f)).unwrap_or_default();
            for c in ident.captures_iter(&t) {
                *citations
                    .entry(c[1].to_string())
                    .or_default()
                    .entry(format!("{depot}:{}", mesures::module_du_fichier(&f)))
                    .or_default() += 1;
            }
        }
    }
    let mut lignes = Vec::new();
    let positions: Vec<_> = titre.captures_iter(&probl).collect();
    for (i, c) in positions.iter().enumerate() {
        let debut = c.get(0).map(|m| m.end()).unwrap_or(0);
        let fin = positions.get(i + 1).and_then(|n| n.get(0)).map(|m| m.start()).unwrap_or(probl.len());
        let st = statut.captures(&probl[debut..fin]).map(|s| s[1].trim().to_string()).unwrap_or_default();
        let cit = citations.get(&c[1]);
        lignes.push(vec![
            c[1].to_string(),
            c[2].to_string(),
            st,
            cit.map(|m| m.values().sum::<usize>()).unwrap_or(0).to_string(),
            cit.map(|m| m.keys().cloned().collect::<Vec<_>>().join(" ")).unwrap_or_default(),
        ]);
    }
    csv(sortie, "decisions", &["id", "titre", "statut", "citations", "modules"], &lignes)?;
    Ok(())
}
