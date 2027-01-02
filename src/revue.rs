//! Revue d'une branche avant sa PR : ce que les changements touchent (fichiers, fonctions,
//! modules), mesuré, et les questions à se poser sur l'implémentation. Le code s'additionne
//! d'une session à l'autre sans vue d'ensemble : la revue la redonne, à l'endroit touché.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

use crate::archeologie::{self, Historique};
use crate::complexite;
use crate::domaines;
use crate::mesures::{self, Donnees, Fonction, Sources};
use crate::regles::{self, Config, Dette, Verdict};

/// Complexité cognitive à partir de laquelle une fonction touchée est montrée : celle où clippy
/// avertit par défaut.
const COGNITIVE_VUE: u32 = 25;
/// Fonctions montrées au plus.
const COMPLEXES_VUES: usize = 15;

/// Questions de la remise en question, à chaque PR.
const QUESTIONS: &[&str] = &[
    "Ce code est-il à sa place dans ce module, ou ajoute-t-il un appel direct vers un autre domaine qu'un message éviterait ?",
    "Une fonction semblable existe-t-elle déjà (ici, dans un autre domaine, dans beta1-common) ? L'ai-je cherchée ?",
    "Une fonction touchée fait-elle plusieurs choses ? Un cas de plus ajouté à une longue fonction devrait-il en être extrait ?",
    "Un nombre du jeu (durée, portée, quantité, seuil) est-il écrit en Rust au lieu du TOML du mod base (E-02) ? Une durée en ticks sans TICKS_PER_SECOND ?",
    "Ce système écrit-il des données d'un autre domaine ? Le domaine propriétaire devrait-il les écrire lui-même, sur un message ?",
    "La décision suivie est-elle citée par son identifiant (A-01…) là où le code la fait ? Le code la fait-il vraiment, ou une version plus facile ?",
    "Le déterminisme tient-il (même hash à 1 et 16 threads) ? Les tâches de fond rendent-elles à un tick fixé ?",
    "Qu'est-ce qui deviendrait faux si la cadence, le nombre de joueurs ou la taille du monde changeait ?",
    "Si je réécrivais ce module de zéro aujourd'hui, l'écrirais-je ainsi ? Sinon, quel petit pas l'en rapproche dans cette PR ?",
];

fn touchees<'a>(d: &'a Donnees, depot: &str, fichier: &str, plages: &[(usize, usize)]) -> Vec<&'a Fonction> {
    let mut v: Vec<&Fonction> = d
        .fonctions
        .iter()
        .filter(|f| f.depot == depot && f.fichier == fichier && !f.test)
        .filter(|f| plages.iter().any(|&(a, b)| a <= f.fin && b >= f.debut))
        .collect();
    // Une fonction englobée par une autre (fermeture, fonction locale) : garder la plus petite.
    v.sort_by_key(|f| (f.debut, std::cmp::Reverse(f.fin)));
    v
}

/// Fonctions touchées difficiles à lire, et ce qu'elles étaient avant la branche : la complexité
/// monte d'un cas à la fois, sans que la longueur alerte.
fn section_complexite(t: &mut String, racine: &Path, ancetre: &str, rs: &BTreeMap<&String, &Vec<(usize, usize)>>) {
    let mut lignes = Vec::new();
    for (f, plages) in rs.iter().filter(|(f, _)| f.starts_with("src/")) {
        let apres = complexite::lire(&std::fs::read_to_string(racine.join(f)).unwrap_or_default());
        let avant: BTreeMap<String, u32> = archeologie::contenu(racine, ancetre, f)
            .map(|s| complexite::lire(&s).into_iter().map(|m| (m.nom, m.complexite.cognitive)).collect())
            .unwrap_or_default();
        for m in apres {
            let touchee = plages.iter().any(|&(a, b)| a <= m.lignes.1 && b >= m.lignes.0);
            if touchee && m.complexite.cognitive >= COGNITIVE_VUE && !m.nom.starts_with("tests::") {
                let avant = avant.get(&m.nom).map(u32::to_string).unwrap_or_else(|| "nouvelle".into());
                lignes.push((m.complexite, format!("`{}` ({f}:{})", m.nom, m.lignes.0), avant));
            }
        }
    }
    if lignes.is_empty() {
        return;
    }
    lignes.sort_by(|(a, x, _), (b, y, _)| b.cognitive.cmp(&a.cognitive).then(x.cmp(y)));
    let _ = writeln!(t, "## Fonctions touchées difficiles à lire (complexité cognitive de {COGNITIVE_VUE} et plus)\n");
    let _ = writeln!(t, "| Fonction | Cognitive | Avant | Cyclomatique | Imbrication |");
    let _ = writeln!(t, "|---|---:|---:|---:|---:|");
    for (c, nom, avant) in lignes.iter().take(COMPLEXES_VUES) {
        let _ = writeln!(t, "| {nom} | {} | {avant} | {} | {} |", c.cognitive, c.cyclomatique, c.imbrication);
    }
    if lignes.len() > COMPLEXES_VUES {
        let _ = writeln!(t, "\nEt {} autre(s).", lignes.len() - COMPLEXES_VUES);
    }
    let _ = writeln!(t);
}

/// Modules touchés pris dans un cycle, par leurs appels ou par ce qu'ils se prennent.
fn section_cycles(
    t: &mut String,
    d: &Donnees,
    depot: &str,
    transversaux: &[String],
    rs: &BTreeMap<&String, &Vec<(usize, usize)>>,
) {
    let modules: BTreeSet<String> = rs.keys().map(|f| f.as_str()).filter_map(domaines::module).collect();
    let touche = |m: &str| {
        modules.iter().any(|x| x.strip_prefix(m).is_some_and(|reste| reste.is_empty() || reste.starts_with("::")))
    };
    let mut en_cycle = Vec::new();
    for (par, c) in domaines::cycles_du_depot(d, depot, transversaux) {
        let touches: Vec<&str> = c.iter().map(String::as_str).filter(|m| touche(m)).collect();
        if !touches.is_empty() {
            en_cycle.push(format!(
                "- cycle de {} modules par les {par} ({}) : touchés ici : **{}**",
                c.len(),
                c.join(", "),
                touches.join(", ")
            ));
        }
    }
    if !en_cycle.is_empty() {
        let _ = writeln!(t, "## Modules touchés pris dans un cycle\n\n{}\n", en_cycle.join("\n"));
    }
}

/// Données d'autres domaines écrites par les systèmes touchés.
fn section_ecritures(t: &mut String, d: &Donnees, depot: &str, fonctions_touchees: &[&Fonction]) {
    let ecritures = mesures::ecritures_hors_domaine(d, depot);
    let mut lignes_ecr = Vec::new();
    for e in &ecritures {
        for (m, systemes) in &e.etrangers {
            // Par chemin complet : `main::lancer` n'est pas le système `frappes::lancer`.
            let touches: Vec<&str> = systemes
                .iter()
                .filter(|s| fonctions_touchees.iter().any(|f| f.chemin == **s))
                .map(|s| s.rsplit("::").next().unwrap_or(s))
                .collect();
            if !touches.is_empty() {
                lignes_ecr.push(format!(
                    "- `{}` (domaine {}) écrite par {m} : {}",
                    e.donnee,
                    e.proprietaire,
                    touches.iter().map(|x| format!("`{x}`")).collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
    if !lignes_ecr.is_empty() {
        let _ =
            writeln!(t, "## Données d'autres domaines écrites par les systèmes touchés\n\n{}\n", lignes_ecr.join("\n"));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn revue(
    d: &Donnees,
    depot: &str,
    racine: &Path,
    base: &str,
    config: &Config,
    dette: &Dette,
    verdict: &Verdict,
    branche: &str,
) -> Result<String> {
    let s = &config.regles;
    let krate = depot.replace('-', "_");
    let changements = archeologie::changements(racine, base)?;
    let historique: Historique = archeologie::relever(racine, base).unwrap_or_default();
    let mut t = String::new();
    let _ = writeln!(t, "# Revue d'analyse : {depot}, {branche} (depuis {base})\n");

    let rs: BTreeMap<&String, &Vec<(usize, usize)>> =
        changements.iter().filter(|(f, _)| f.ends_with(".rs") && racine.join(f).exists()).collect();
    let autres = changements.len() - rs.len();
    let _ = writeln!(t, "{} fichier(s) Rust touché(s), {} autre(s).\n", rs.len(), autres);

    // Fichiers touchés : taille, retouches passées, fonctions touchées.
    let mut fonctions_touchees: Vec<&Fonction> = Vec::new();
    if !rs.is_empty() {
        let _ = writeln!(t, "## Fichiers touchés\n");
        let _ = writeln!(t, "| Fichier | Lignes | PR passées | Fonctions touchées | Plus longue touchée |");
        let _ = writeln!(t, "|---|---:|---:|---:|---|");
        for (f, plages) in &rs {
            let lignes = std::fs::read_to_string(racine.join(f)).map(|x| x.lines().count()).unwrap_or(0);
            let ft = touchees(d, depot, f, plages);
            let max = ft.iter().max_by_key(|x| x.lignes);
            let alerte = if lignes > s.fichier_max { " ⚠" } else { "" };
            let _ = writeln!(
                t,
                "| `{f}`{alerte} | {lignes} | {} | {} | {} |",
                historique.commits_de(f),
                ft.len(),
                max.map(|m| format!("`{}` ({} l.)", m.court(), m.lignes)).unwrap_or_default()
            );
            fonctions_touchees.extend(ft);
        }
        let _ = writeln!(t);
    }

    // Fonctions touchées trop longues.
    let longues: Vec<&&Fonction> = fonctions_touchees.iter().filter(|f| f.lignes > s.fonction_max).collect();
    if !longues.is_empty() {
        let _ = writeln!(t, "## Fonctions touchées au-delà de {} lignes\n", s.fonction_max);
        for f in longues {
            let dans = if dette.fonctions.contains_key(f.court()) { " (dette)" } else { "" };
            let _ = writeln!(t, "- `{}` ({}:{}) : {} lignes{dans}", f.court(), f.fichier, f.debut, f.lignes);
        }
        let _ = writeln!(t);
    }

    section_complexite(&mut t, racine, &archeologie::ancetre(racine, base)?, &rs);

    // Appels des fonctions touchées vers d'autres domaines de la crate.
    let chemins: BTreeSet<&str> = fonctions_touchees.iter().map(|f| f.chemin.as_str()).collect();
    let connues: BTreeSet<&str> = d.fonctions.iter().map(|f| f.chemin.as_str()).collect();
    let mut sortants: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for a in d.appels.iter().filter(|a| a.depot == depot && chemins.contains(a.appelant.as_str())) {
        if !matches!(a.genre.as_str(), "appel" | "reference") || !connues.contains(a.appele.as_str()) {
            continue;
        }
        if mesures::crate_de(&a.appele) != krate {
            continue;
        }
        let (ms, md) = (mesures::module_de(&a.appelant), mesures::module_de(&a.appele));
        if ms != md && !s.transversaux.contains(&md) {
            sortants
                .entry(mesures::court(&a.appelant).to_string())
                .or_default()
                .entry(md)
                .or_default()
                .insert(mesures::court(&a.appele).to_string());
        }
    }
    if !sortants.is_empty() {
        let _ = writeln!(t, "## Appels directs vers d'autres domaines, depuis les fonctions touchées\n");
        for (f, cibles) in &sortants {
            for (m, appeles) in cibles {
                let ex: Vec<&str> = appeles.iter().take(3).map(String::as_str).collect();
                let _ = writeln!(
                    t,
                    "- `{f}` → **{m}** : {}",
                    ex.iter().map(|x| format!("`{x}`")).collect::<Vec<_>>().join(", ")
                );
            }
        }
        let _ = writeln!(t);
    }

    section_cycles(&mut t, d, depot, &s.transversaux, &rs);
    section_ecritures(&mut t, d, depot, &fonctions_touchees);

    // Doublons des fonctions touchées (seuil plus bas : ce qui ressemble mérite un regard).
    let mut sources = Sources::new(BTreeMap::from([(depot.to_string(), racine.to_path_buf())]));
    let semblables: Vec<_> = mesures::doublons(d, &mut sources, s.doublon_lignes.min(12), 0.6, Some(depot))
        .into_iter()
        .filter(|p| chemins.contains(p.a.chemin.as_str()) || chemins.contains(p.b.chemin.as_str()))
        .collect();
    if !semblables.is_empty() {
        let _ = writeln!(t, "## Fonctions touchées qui ressemblent à d'autres\n");
        for p in semblables.iter().take(10) {
            let _ = writeln!(
                t,
                "- `{}` ({} l.) et `{}` ({} l.) : {:.0} %",
                p.a.court(),
                p.a.lignes,
                p.b.court(),
                p.b.lignes,
                p.similarite * 100.0
            );
        }
        let _ = writeln!(t);
    }

    // Règles.
    let _ = writeln!(t, "{}", regles::rapport(depot, verdict, dette));

    let _ = writeln!(t, "## Questions avant la PR\n");
    for (i, q) in QUESTIONS.iter().enumerate() {
        let _ = writeln!(t, "{}. {q}", i + 1);
    }
    Ok(t)
}
