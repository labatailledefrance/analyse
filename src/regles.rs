//! Règles d'architecture d'un dépôt, vérifiées en CI et avant chaque PR.
//!
//! `analyse.toml`, à la racine du dépôt, fixe les seuils et les motifs interdits. Les
//! infractions présentes quand une règle arrive sont la **dette**, rangée par l'outil dans
//! `analyse-dette.toml` : elle ne fait pas échouer la vérification, mais ne peut que
//! rétrécir. Toute infraction hors de la dette (une nouvelle fonction trop longue, une
//! fonction de la dette qui grandit, une donnée écrite par un nouveau domaine, un nouveau
//! cycle, un 20 Hz en dur…) fait échouer `analyse regles`. Une exception légitime à un
//! motif s'écrit dans le code, là où elle est : `// analyse: autorise <motif> : raison`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::couches::{self, Couche};
use crate::domaines;
use crate::mesures::{self, Donnees, Motif, Sources};

pub const CONFIG: &str = "analyse.toml";
pub const DETTE: &str = "analyse-dette.toml";
/// Règle des couches : la seule dont les infractions n'entrent jamais dans la dette.
pub const COUCHE: &str = "couche";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Seuils {
    /// Lignes au plus d'une fonction (hors tests).
    pub fonction_max: usize,
    /// Lignes au plus d'un fichier de `src/`.
    pub fichier_max: usize,
    /// Modules hors du calcul des cycles : racine de composition (`app`) et modules
    /// transversaux qui connaissent tous les domaines par construction (instantanés…).
    pub transversaux: Vec<String>,
    /// Les cycles se cherchent par tout ce que les modules se prennent (types, champs, constantes), entre les
    /// sous-modules d'un domaine aussi, et non par leurs seuls appels.
    pub cycles_par_types: bool,
    /// Similarité à partir de laquelle deux fonctions sont des doublons.
    pub doublon_min: f64,
    /// Lignes au moins des fonctions comparées.
    pub doublon_lignes: usize,
}

impl Default for Seuils {
    fn default() -> Self {
        Seuils {
            fonction_max: 150,
            fichier_max: 2000,
            transversaux: vec!["app".into(), "main".into(), "lib".into(), "racine".into()],
            cycles_par_types: false,
            doublon_min: 0.8,
            doublon_lignes: 15,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotifConfig {
    pub nom: String,
    pub motif: String,
    #[serde(default)]
    pub contexte: Option<String>,
    /// Lignes qui vérifient ce motif-ci ne comptent pas (la définition de la constante même…).
    #[serde(default)]
    pub exclure: Option<String>,
    pub message: String,
    #[serde(default = "dossiers_par_defaut")]
    pub dossiers: Vec<String>,
}

fn dossiers_par_defaut() -> Vec<String> {
    vec!["src".into()]
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub regles: Seuils,
    #[serde(default)]
    pub motifs: Vec<MotifConfig>,
    /// Couches, du bas vers le haut ; aucune : pas de vérification.
    #[serde(default)]
    pub couches: Vec<Couche>,
}

impl Config {
    pub fn lire(depot: &Path) -> Result<Config> {
        let p = depot.join(CONFIG);
        if !p.exists() {
            return Ok(Config::default());
        }
        let t = std::fs::read_to_string(&p).with_context(|| p.display().to_string())?;
        toml::from_str(&t).with_context(|| p.display().to_string())
    }

    pub fn motifs(&self) -> Result<Vec<Motif>> {
        self.motifs
            .iter()
            .map(|m| {
                Ok(Motif {
                    nom: m.nom.clone(),
                    motif: Regex::new(&m.motif).with_context(|| format!("motif {}", m.nom))?,
                    contexte: m
                        .contexte
                        .as_deref()
                        .map(Regex::new)
                        .transpose()
                        .with_context(|| format!("contexte {}", m.nom))?,
                    exclure: m
                        .exclure
                        .as_deref()
                        .map(Regex::new)
                        .transpose()
                        .with_context(|| format!("exclure {}", m.nom))?,
                    message: m.message.clone(),
                    dossiers: m.dossiers.clone(),
                })
            })
            .collect()
    }
}

/// Infractions acceptées. Les listes passent avant les tables, comme TOML le veut.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Dette {
    /// `donnée <- module étranger`.
    pub ecritures: Vec<String>,
    /// Cycles de modules (chacun trié).
    pub cycles: Vec<Vec<String>>,
    /// `fonction ~ fonction`.
    pub doublons: Vec<String>,
    /// `motif fichier: texte de la ligne`.
    pub motifs: Vec<String>,
    /// Fonction → lignes au plus.
    pub fonctions: BTreeMap<String, usize>,
    /// Fichier → lignes au plus.
    pub fichiers: BTreeMap<String, usize>,
}

impl Dette {
    pub fn lire(depot: &Path) -> Result<Dette> {
        let p = depot.join(DETTE);
        if !p.exists() {
            return Ok(Dette::default());
        }
        let t = std::fs::read_to_string(&p).with_context(|| p.display().to_string())?;
        toml::from_str(&t).with_context(|| p.display().to_string())
    }

    pub fn ecrire(&self, depot: &Path) -> Result<()> {
        let mut t = String::from(
            "# Dette d'architecture acceptée, écrite par `analyse regles --dette` : infractions aux règles\n\
             # d'analyse.toml présentes quand elles sont arrivées. Elle ne fait pas échouer la CI mais ne\n\
             # peut que rétrécir : rien n'y entre sans `--accepter`, et ce qui est corrigé en sort.\n\n",
        );
        t.push_str(&toml::to_string_pretty(self).context("dette")?);
        let p = depot.join(DETTE);
        std::fs::write(&p, t).with_context(|| p.display().to_string())
    }

    pub fn total(&self) -> usize {
        self.ecritures.len()
            + self.cycles.len()
            + self.doublons.len()
            + self.motifs.len()
            + self.fonctions.len()
            + self.fichiers.len()
    }
}

/// Une infraction hors de la dette.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Infraction {
    pub regle: &'static str,
    pub message: String,
}

/// Résultat des règles sur un dépôt.
#[derive(Debug, Default)]
pub struct Verdict {
    pub infractions: Vec<Infraction>,
    /// Entrées de la dette qui n'ont plus lieu d'être (corrigées, ou plus petites).
    pub resorbees: Vec<String>,
    /// Couches pas encore vérifiées (provisoire).
    pub provisoires: Vec<String>,
    /// Toutes les infractions présentes, sous forme de dette.
    pub actuelle: Dette,
    /// La dette rétrécie : celle d'avant, sans ce qui est résorbé, aux tailles actuelles.
    pub retrecie: Dette,
}

/// Le cycle `c` est-il contenu dans un cycle de la dette ?
fn cycle_couvert(c: &[String], dette: &[Vec<String>]) -> bool {
    dette.iter().any(|d| c.iter().all(|m| d.contains(m)))
}

/// Fonctions et fichiers longs : un nouveau au-delà du seuil, ou un de la dette qui grandit.
fn verifier_tailles(d: &Donnees, depot: &str, racine: &Path, s: &Seuils, dette: &Dette, v: &mut Verdict) {
    // Fonctions longues : une nouvelle au-delà du seuil, ou une de la dette qui grandit.
    for f in mesures::fonctions_longues(d, depot, s.fonction_max) {
        let cle = f.court().to_string();
        v.actuelle.fonctions.insert(cle.clone(), f.lignes);
        match dette.fonctions.get(&cle) {
            Some(&max) if f.lignes <= max => {
                v.retrecie.fonctions.insert(cle, f.lignes);
            }
            Some(&max) => v.infractions.push(Infraction {
                regle: "fonction-longue",
                message: format!(
                    "{cle} ({}:{}) a grandi : {} lignes, {max} dans la dette",
                    f.fichier, f.debut, f.lignes
                ),
            }),
            None => v.infractions.push(Infraction {
                regle: "fonction-longue",
                message: format!(
                    "{cle} ({}:{}) : {} lignes, au-delà de {} : la découper",
                    f.fichier, f.debut, f.lignes, s.fonction_max
                ),
            }),
        }
    }
    for (cle, max) in &dette.fonctions {
        match v.actuelle.fonctions.get(cle) {
            None => v.resorbees.push(format!("fonction {cle}")),
            Some(&n) if n < *max => v.resorbees.push(format!("fonction {cle} : {max} → {n} lignes")),
            _ => {}
        }
    }

    // Fichiers longs.
    for (f, n) in mesures::fichiers_longs(racine, s.fichier_max) {
        v.actuelle.fichiers.insert(f.clone(), n);
        match dette.fichiers.get(&f) {
            Some(&max) if n <= max => {
                v.retrecie.fichiers.insert(f, n);
            }
            Some(&max) => v.infractions.push(Infraction {
                regle: "fichier-long",
                message: format!("{f} a grandi : {n} lignes, {max} dans la dette"),
            }),
            None => v.infractions.push(Infraction {
                regle: "fichier-long",
                message: format!("{f} : {n} lignes, au-delà de {} : le découper", s.fichier_max),
            }),
        }
    }
    for (f, max) in &dette.fichiers {
        match v.actuelle.fichiers.get(f) {
            None => v.resorbees.push(format!("fichier {f}")),
            Some(&n) if n < *max => v.resorbees.push(format!("fichier {f} : {max} → {n} lignes")),
            _ => {}
        }
    }
}

/// Données écrites hors de leur domaine.
fn verifier_ecritures(d: &Donnees, depot: &str, dette: &Dette, v: &mut Verdict) {
    for e in mesures::ecritures_hors_domaine(d, depot) {
        for (cle, (module, systemes)) in e.cles().into_iter().zip(e.etrangers.iter()) {
            v.actuelle.ecritures.push(cle.clone());
            if dette.ecritures.contains(&cle) {
                v.retrecie.ecritures.push(cle);
            } else {
                let systemes: Vec<&str> = systemes.iter().map(|s| s.rsplit("::").next().unwrap_or(s)).collect();
                v.infractions.push(Infraction {
                    regle: "ecriture-hors-domaine",
                    message: format!(
                        "{} (domaine {}) écrite par {module} ({}) : passer par un message que {} applique",
                        e.donnee,
                        e.proprietaire,
                        systemes.join(", "),
                        e.proprietaire
                    ),
                });
            }
        }
    }
    for cle in &dette.ecritures {
        if !v.actuelle.ecritures.contains(cle) {
            v.resorbees.push(format!("écriture {cle}"));
        }
    }
}

/// Cycles entre modules, par les appels ou par tout ce qu'ils se prennent.
fn verifier_cycles(d: &Donnees, depot: &str, s: &Seuils, dette: &Dette, v: &mut Verdict) {
    let krate = depot.replace('-', "_");
    let cycles = if s.cycles_par_types {
        domaines::tous_les_cycles(d.dependances(depot), &s.transversaux)
    } else {
        mesures::cycles(&mesures::graphe_modules(d, &krate), &krate, &s.transversaux)
    };
    for c in cycles {
        v.actuelle.cycles.push(c.clone());
        if cycle_couvert(&c, &dette.cycles) {
            v.retrecie.cycles.push(c);
        } else {
            v.infractions.push(Infraction {
                regle: "cycle",
                message: format!("nouveau cycle entre modules : {} (chacun dépend des autres)", c.join(", ")),
            });
        }
    }
    for c in &dette.cycles {
        let couvert = v.actuelle.cycles.iter().any(|a| a == c);
        if !couvert {
            let reste: Vec<&Vec<String>> =
                v.actuelle.cycles.iter().filter(|a| a.iter().all(|m| c.contains(m))).collect();
            if reste.is_empty() {
                v.resorbees.push(format!("cycle {}", c.join(", ")));
            } else {
                v.resorbees.push(format!("cycle {} réduit", c.join(", ")));
            }
        }
    }
}

/// Liens qui remontent d'une couche à une autre, et domaines mal rangés.
fn verifier_couches(d: &Donnees, depot: &str, racine: &Path, couches: &[Couche], v: &mut Verdict) {
    if couches.is_empty() {
        return;
    }
    let bilan = couches::verifier(couches, &domaines::du_depot(racine), d.dependances(depot));
    v.infractions.extend(bilan.infractions.into_iter().map(|message| Infraction { regle: COUCHE, message }));
    v.provisoires = bilan.provisoires;
}

pub fn verifier(d: &Donnees, depot: &str, racine: &Path, config: &Config, dette: &Dette) -> Result<Verdict> {
    let s = &config.regles;
    let mut v = Verdict::default();

    verifier_tailles(d, depot, racine, s, dette, &mut v);
    verifier_ecritures(d, depot, dette, &mut v);
    verifier_cycles(d, depot, s, dette, &mut v);
    verifier_couches(d, depot, racine, &config.couches, &mut v);

    // Doublons dans le dépôt.
    let mut sources = Sources::new(BTreeMap::from([(depot.to_string(), racine.to_path_buf())]));
    for p in mesures::doublons(d, &mut sources, s.doublon_lignes, s.doublon_min, Some(depot)) {
        let cle = p.cle();
        v.actuelle.doublons.push(cle.clone());
        if dette.doublons.contains(&cle) {
            v.retrecie.doublons.push(cle);
        } else {
            v.infractions.push(Infraction {
                regle: "doublon",
                message: format!(
                    "{} ({}:{}) et {} ({}:{}) sont identiques à {:.0} % : réutiliser l'une, ou extraire le commun",
                    p.a.court(),
                    p.a.fichier,
                    p.a.debut,
                    p.b.court(),
                    p.b.fichier,
                    p.b.debut,
                    p.similarite * 100.0
                ),
            });
        }
    }
    for cle in &dette.doublons {
        if !v.actuelle.doublons.contains(cle) {
            v.resorbees.push(format!("doublon {cle}"));
        }
    }

    // Motifs interdits.
    let motifs = config.motifs()?;
    let messages: BTreeMap<&str, &str> = motifs.iter().map(|m| (m.nom.as_str(), m.message.as_str())).collect();
    for o in mesures::chercher_motifs(racine, &motifs)? {
        let cle = o.cle();
        v.actuelle.motifs.push(cle.clone());
        if dette.motifs.contains(&cle) {
            v.retrecie.motifs.push(cle);
        } else {
            v.infractions.push(Infraction {
                regle: "motif",
                message: format!(
                    "{}:{} [{}] {} — `{}`",
                    o.fichier,
                    o.ligne,
                    o.motif,
                    messages.get(o.motif.as_str()).unwrap_or(&""),
                    o.texte
                ),
            });
        }
    }
    for cle in &dette.motifs {
        if !v.actuelle.motifs.contains(cle) {
            v.resorbees.push(format!("motif {cle}"));
        }
    }

    v.infractions.sort();
    v.resorbees.sort();
    let mut vu = BTreeSet::new();
    v.actuelle.ecritures.retain(|x| vu.insert(x.clone()));
    Ok(v)
}

/// Rapport du verdict, en Markdown.
pub fn rapport(depot: &str, v: &Verdict, dette: &Dette) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "## Règles d'architecture : {depot}\n");
    if v.infractions.is_empty() {
        let _ = writeln!(t, "Aucune infraction hors de la dette.");
    } else {
        let _ = writeln!(t, "**{} infraction(s)** hors de la dette :\n", v.infractions.len());
        for i in &v.infractions {
            let _ = writeln!(t, "- [{}] {}", i.regle, i.message);
        }
    }
    if !v.provisoires.is_empty() {
        let _ = writeln!(t, "\nCouches pas encore vérifiées (`verifiee = false`, provisoire) :\n");
        for p in &v.provisoires {
            let _ = writeln!(t, "- {p}");
        }
    }
    let _ = writeln!(t, "\nDette : {} entrée(s), dont {} résorbée(s).", dette.total(), v.resorbees.len());
    if !v.resorbees.is_empty() {
        let _ = writeln!(t, "\nRésorbé (à retirer de la dette : `analyse regles --dette`) :\n");
        for r in &v.resorbees {
            let _ = writeln!(t, "- {r}");
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn couches_de_la_configuration() {
        let t = "[[couches]]\nnom = \"socle\"\ndomaines = [\"sol\"]\n\n\
                 [[couches]]\nnom = \"etat\"\nverifiee = false\ndomaines = [\"state\"]\n";
        let c: Config = toml::from_str(t).unwrap();
        let lues: Vec<(&str, bool)> = c.couches.iter().map(|c| (c.nom.as_str(), c.verifiee)).collect();
        assert_eq!(lues, [("socle", true), ("etat", false)]);
        // Aucun réglage n'accepte un lien en particulier.
        assert!(toml::from_str::<Config>(&format!("{t}accepte = [\"state <- app\"]\n")).is_err());
        assert!(toml::from_str::<Config>("[regles]\nfonction_max = 100\n").unwrap().couches.is_empty());
    }

    #[test]
    fn couches_d_un_depot() {
        let r = std::env::temp_dir().join(format!("analyse-couches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("src/sol")).unwrap();
        std::fs::write(r.join("src/lib.rs"), "pub mod sol;\npub mod state;\n#[cfg(test)]\nmod essais;\n").unwrap();
        for f in ["sol/mod.rs", "sol/herbe.rs", "state.rs", "essais.rs"] {
            std::fs::write(r.join("src").join(f), "").unwrap();
        }
        let lien = mesures::Dependance {
            de: "sol::herbe".into(),
            vers: "state".into(),
            symbole: "StateRes".into(),
            test: false,
            nombre: 1,
            fichier: "src/sol/herbe.rs".into(),
            ligne: 7,
        };
        let d = Donnees { dependances: BTreeMap::from([("x".to_string(), vec![lien])]), ..Default::default() };
        let t =
            "[[couches]]\nnom = \"socle\"\ndomaines = [\"sol\"]\n[[couches]]\nnom = \"etat\"\ndomaines = [\"state\"]\n";
        let mut c: Config = toml::from_str(t).unwrap();
        let v = verifier(&d, "x", &r, &c, &Dette::default()).unwrap();
        assert_eq!(v.infractions.len(), 1, "{:?}", v.infractions);
        assert_eq!(v.infractions[0].regle, COUCHE);
        assert!(v.infractions[0].message.contains("`StateRes` (src/sol/herbe.rs:7)"));
        // Rien n'en passe dans la dette.
        assert_eq!((v.actuelle.total(), v.retrecie.total()), (0, 0));
        c.couches[0].verifiee = false;
        let v = verifier(&d, "x", &r, &c, &Dette::default()).unwrap();
        assert!(v.infractions.is_empty() && rapport("x", &v, &Dette::default()).contains("- socle : 1 lien(s)"));
        c.couches.clear();
        let v = verifier(&d, "x", &r, &c, &Dette::default()).unwrap();
        assert!(v.infractions.is_empty() && v.provisoires.is_empty());
        std::fs::remove_dir_all(&r).unwrap();
    }
}
