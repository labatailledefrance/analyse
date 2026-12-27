//! Archéologie git : par fichier Rust, les commits qui l'ont modifié (sur `main`, une PR
//! fusionnée en squash chacun), les lignes ajoutées et retirées, la première et la dernière
//! date ; et les paires de fichiers modifiés par les mêmes commits (couplage par l'historique,
//! que le graphe d'appels ne montre pas toujours).
//!
//! Deux lectures croisent ces relevés : les **points chauds**, fichiers souvent modifiés et
//! difficiles à lire (`POINTS_CHAUDS`), et les **chantiers**, modules de dépôts différents que
//! les mêmes décisions font bouger ensemble (`CHANTIERS`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use regex::Regex;

use crate::mesures;

/// Un commit de plus de fichiers Rust ne dit rien du couplage (format, renommage, import).
const FICHIERS_MAX_PAR_COMMIT: usize = 25;
/// Une paire n'est gardée qu'à partir de ce nombre de commits communs.
const PAIRE_MIN: u32 = 3;

/// Fichiers souvent modifiés et difficiles à lire : là où découper rapporte le plus.
pub const POINTS_CHAUDS: &str = "
SELECT g.depot, g.fichier, g.commits, g.ajouts + g.retraits AS lignes_changees, f.lignes, f.cognitive,
       f.fonction, f.fonction_cognitive, g.commits * f.cognitive AS chaleur
FROM v_git_fichiers g JOIN (
    SELECT depot, fichier, sum(lignes) AS lignes, sum(cognitive) AS cognitive,
           arg_max(chemin, cognitive) AS fonction, max(cognitive) AS fonction_cognitive
    FROM v_fonctions JOIN v_complexites USING (depot, chemin)
    WHERE NOT test AND fichier LIKE 'src/%'
    GROUP BY depot, fichier
) f USING (depot, fichier)
WHERE f.cognitive > 0
ORDER BY chaleur DESC, g.depot, g.fichier";

/// Modules de dépôts différents modifiés pour les mêmes décisions, à deux jours près : le titre
/// d'un commit cite les décisions qu'il réalise (G-06, D-03…), seul lien qui traverse les
/// dépôts. `ensemble` : changements communs, comptés du côté qui en a le moins ; `part` : leur
/// part dans les changements du module le moins modifié des deux. Un commit de plus de
/// vingt-cinq fichiers Rust ne dit rien du couplage.
pub const CHANTIERS: &str = "
WITH c AS (
    SELECT depot, revision, instant, string_split(decisions, '; ') AS decisions, string_split(modules, '; ') AS modules
    FROM v_git_commits WHERE decisions IS NOT NULL AND modules IS NOT NULL AND fichiers <= 25
), m AS (
    SELECT depot, revision, instant, decisions, unnest(modules) AS module FROM c
), total AS (
    SELECT depot, module, count(*) AS commits FROM m GROUP BY depot, module
), p AS (
    SELECT a.depot AS da, a.module AS ma, b.depot AS db, b.module AS mb,
           least(count(DISTINCT a.revision), count(DISTINCT b.revision)) AS ensemble
    FROM m a JOIN m b
      ON a.depot < b.depot AND abs(a.instant - b.instant) <= 172800 AND list_has_any(a.decisions, b.decisions)
    GROUP BY da, ma, db, mb
)
SELECT p.da || ':' || p.ma AS a, ta.commits AS commits_a, p.db || ':' || p.mb AS b, tb.commits AS commits_b,
       p.ensemble, round(p.ensemble / least(ta.commits, tb.commits), 2) AS part
FROM p JOIN total ta ON ta.depot = p.da AND ta.module = p.ma JOIN total tb ON tb.depot = p.db AND tb.module = p.mb
WHERE p.ensemble >= 4
ORDER BY p.ensemble * part DESC, a, b";

#[derive(Debug, Clone, Default)]
pub struct FichierGit {
    pub fichier: String,
    pub commits: u32,
    pub ajouts: u64,
    pub retraits: u64,
    pub premier: String,
    pub dernier: String,
}

#[derive(Debug, Clone)]
pub struct PaireGit {
    pub a: String,
    pub b: String,
    pub ensemble: u32,
}

/// Un commit qui touche du Rust.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changement {
    pub revision: String,
    /// Secondes Unix.
    pub instant: i64,
    pub titre: String,
    /// Décisions que le titre cite (A-01…), triées.
    pub decisions: Vec<String>,
    /// Modules de `src/` modifiés, triés.
    pub modules: Vec<String>,
    pub fichiers: u32,
}

impl Changement {
    /// D'après l'en-tête d'un commit (`révision, jour, instant, titre`, séparés par des
    /// tabulations) et ses fichiers Rust.
    fn lire(entete: &str, fichiers: &[String], decision: &Regex) -> Changement {
        let mut champs = entete.splitn(4, '\t');
        let revision = champs.next().unwrap_or("").to_string();
        let instant = champs.nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
        let titre = champs.next().unwrap_or("").to_string();
        let decisions: BTreeSet<String> = decision.find_iter(&titre).map(|m| m.as_str().to_string()).collect();
        let modules: BTreeSet<String> =
            fichiers.iter().filter(|f| f.starts_with("src/")).map(|f| mesures::module_du_fichier(f)).collect();
        Changement {
            revision,
            instant,
            titre,
            decisions: decisions.into_iter().collect(),
            modules: modules.into_iter().collect(),
            fichiers: fichiers.len() as u32,
        }
    }
}

#[derive(Debug, Default)]
pub struct Historique {
    pub commits: usize,
    pub fichiers: Vec<FichierGit>,
    pub paires: Vec<PaireGit>,
    pub changements: Vec<Changement>,
}

impl Historique {
    /// Commits qui ont modifié `fichier` (0 s'il n'en a aucun).
    pub fn commits_de(&self, fichier: &str) -> u32 {
        self.fichiers.iter().find(|f| f.fichier == fichier).map(|f| f.commits).unwrap_or(0)
    }
}

/// Relève l'historique de `reference` (HEAD, origin/main…) dans le dépôt.
pub fn relever(depot: &Path, reference: &str) -> Result<Historique> {
    let sortie = Command::new("git")
        .arg("-C")
        .arg(depot)
        .args(["log", reference, "--no-merges", "--numstat", "--format=@%H\t%cs\t%ct\t%s"])
        .output()
        .context("git log")?;
    if !sortie.status.success() {
        bail!("git log {reference} a échoué dans {} : {}", depot.display(), String::from_utf8_lossy(&sortie.stderr));
    }
    lire(&String::from_utf8_lossy(&sortie.stdout))
}

/// Historique d'après la sortie de `git log --numstat`.
fn lire(texte: &str) -> Result<Historique> {
    let decision = Regex::new(r"\b[A-H]-\d{2}\b")?;
    let mut fichiers: BTreeMap<String, FichierGit> = BTreeMap::new();
    let mut paires: BTreeMap<(String, String), u32> = BTreeMap::new();
    let mut commits = 0;
    let mut changements = Vec::new();
    let mut entete = "";
    let mut date = String::new();
    let mut touches: Vec<String> = Vec::new();
    let mut clore = |entete: &str, touches: &mut Vec<String>| {
        touches.sort();
        touches.dedup();
        if !touches.is_empty() {
            changements.push(Changement::lire(entete, touches, &decision));
        }
        if (2..=FICHIERS_MAX_PAR_COMMIT).contains(&touches.len()) {
            for (i, a) in touches.iter().enumerate() {
                for b in &touches[i + 1..] {
                    *paires.entry((a.clone(), b.clone())).or_default() += 1;
                }
            }
        }
        touches.clear();
    };
    for ligne in texte.lines() {
        if let Some(suivant) = ligne.strip_prefix('@') {
            clore(entete, &mut touches);
            entete = suivant;
            commits += 1;
            date = entete.split('\t').nth(1).unwrap_or("").to_string();
            continue;
        }
        let mut parties = ligne.splitn(3, '\t');
        let (Some(ajout), Some(retrait), Some(f)) = (parties.next(), parties.next(), parties.next()) else {
            continue;
        };
        if !f.ends_with(".rs") || f.contains(" => ") {
            continue;
        }
        touches.push(f.to_string());
        let e = fichiers.entry(f.to_string()).or_insert_with(|| FichierGit {
            fichier: f.to_string(),
            premier: date.clone(),
            dernier: date.clone(),
            ..Default::default()
        });
        e.commits += 1;
        e.ajouts += ajout.parse::<u64>().unwrap_or(0);
        e.retraits += retrait.parse::<u64>().unwrap_or(0);
        if date < e.premier {
            e.premier = date.clone();
        }
        if date > e.dernier {
            e.dernier = date.clone();
        }
    }
    clore(entete, &mut touches);
    let mut paires: Vec<PaireGit> = paires
        .into_iter()
        .filter(|(_, n)| *n >= PAIRE_MIN)
        .map(|((a, b), ensemble)| PaireGit { a, b, ensemble })
        .collect();
    paires.sort_by(|x, y| y.ensemble.cmp(&x.ensemble).then(x.a.cmp(&y.a)).then(x.b.cmp(&y.b)));
    Ok(Historique { commits, fichiers: fichiers.into_values().collect(), paires, changements })
}

/// Ancêtre commun de `base` et de HEAD.
pub fn ancetre(depot: &Path, base: &str) -> Result<String> {
    let sortie = Command::new("git")
        .arg("-C")
        .arg(depot)
        .args(["merge-base", base, "HEAD"])
        .output()
        .context("git merge-base")?;
    if !sortie.status.success() {
        bail!("git merge-base {base} HEAD a échoué : {}", String::from_utf8_lossy(&sortie.stderr));
    }
    Ok(String::from_utf8_lossy(&sortie.stdout).trim().to_string())
}

/// Contenu d'un fichier à une révision ; rien s'il n'y était pas.
pub fn contenu(depot: &Path, revision: &str, fichier: &str) -> Option<String> {
    let sortie = Command::new("git").arg("-C").arg(depot).arg("show").arg(format!("{revision}:{fichier}")).output();
    let sortie = sortie.ok().filter(|s| s.status.success())?;
    Some(String::from_utf8_lossy(&sortie.stdout).into_owned())
}

/// Fichiers et lignes modifiés depuis l'ancêtre commun de `base` et de HEAD, arbre de travail
/// compris (ce qui partira dans la PR, commité ou non) : les plages de lignes nouvelles ou
/// changées de chaque fichier. Un fichier nouveau non suivi compte en entier.
pub fn changements(depot: &Path, base: &str) -> Result<BTreeMap<String, Vec<(usize, usize)>>> {
    let ancetre = ancetre(depot, base)?;
    let sortie = Command::new("git")
        .arg("-C")
        .arg(depot)
        .args(["diff", "--unified=0", "--no-color", &ancetre])
        .output()
        .context("git diff")?;
    if !sortie.status.success() {
        bail!("git diff {ancetre} a échoué : {}", String::from_utf8_lossy(&sortie.stderr));
    }
    let mut res: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut courant: Option<String> = None;
    for ligne in String::from_utf8_lossy(&sortie.stdout).lines() {
        if let Some(f) = ligne.strip_prefix("+++ ") {
            courant = f.strip_prefix("b/").map(str::to_string);
            if let Some(c) = &courant {
                res.entry(c.clone()).or_default();
            }
        } else if let (Some(hunk), Some(f)) = (ligne.strip_prefix("@@ "), &courant) {
            // @@ -a,b +c,d @@ : lignes c à c+d-1 du côté de la branche.
            let Some(nouveau) = hunk.split(' ').find(|p| p.starts_with('+')) else { continue };
            let mut nd = nouveau[1..].split(',');
            let debut: usize = nd.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let nombre: usize = nd.next().and_then(|x| x.parse().ok()).unwrap_or(1);
            if nombre > 0 {
                res.entry(f.clone()).or_default().push((debut, debut + nombre - 1));
            } else {
                // Lignes retirées seulement : la fonction autour est touchée quand même.
                res.entry(f.clone()).or_default().push((debut.max(1), debut.max(1)));
            }
        }
    }
    let nouveaux = Command::new("git")
        .arg("-C")
        .arg(depot)
        .args(["ls-files", "--others", "--exclude-standard"])
        .output()
        .context("git ls-files")?;
    for f in String::from_utf8_lossy(&nouveaux.stdout).lines() {
        let n = std::fs::read_to_string(depot.join(f)).map(|t| t.lines().count()).unwrap_or(0);
        res.insert(f.to_string(), vec![(1, n.max(1))]);
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOURNAL: &str = "@aa\t2026-12-27\t200\tRembarquement (G-06, D-03, G-06) (#2)

3\t1\tsrc/navires.rs
2\t0\tsrc/unites/mod.rs
4\t0\ttests/navires.rs
1\t1\tREADME.md
@bb\t2026-12-26\t100\tNotes\tavec tabulation

5\t5\tREADME.md
@cc\t2026-12-25\t50\tNavires

10\t0\tsrc/navires.rs
";

    #[test]
    fn commits_et_fichiers() {
        let h = lire(JOURNAL).unwrap();
        assert_eq!(h.commits, 3);
        assert_eq!(h.commits_de("src/navires.rs"), 2);
        let f = h.fichiers.iter().find(|f| f.fichier == "src/navires.rs").unwrap();
        assert_eq!((f.ajouts, f.retraits), (13, 1));
        assert_eq!((f.premier.as_str(), f.dernier.as_str()), ("2026-12-25", "2026-12-27"));
    }

    #[test]
    fn decisions_et_modules_des_commits() {
        let h = lire(JOURNAL).unwrap();
        assert_eq!(h.changements.len(), 2, "un commit sans Rust n'en est pas un");
        let c = &h.changements[0];
        assert_eq!((c.revision.as_str(), c.instant, c.fichiers), ("aa", 200, 3));
        assert_eq!(c.decisions, ["D-03", "G-06"]);
        assert_eq!(c.modules, ["navires", "unites"]);
        assert!(h.changements[1].decisions.is_empty());
    }
}
