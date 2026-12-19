//! Archéologie git : par fichier Rust, les commits qui l'ont modifié (sur `main`, une PR
//! fusionnée en squash chacun), les lignes ajoutées et retirées, la première et la dernière
//! date ; et les paires de fichiers modifiés par les mêmes commits (couplage par l'historique,
//! que le graphe d'appels ne montre pas toujours).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Un commit de plus de fichiers Rust ne dit rien du couplage (format, renommage, import).
const FICHIERS_MAX_PAR_COMMIT: usize = 25;
/// Une paire n'est gardée qu'à partir de ce nombre de commits communs.
const PAIRE_MIN: u32 = 3;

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

#[derive(Debug, Default)]
pub struct Historique {
    pub commits: usize,
    pub fichiers: Vec<FichierGit>,
    pub paires: Vec<PaireGit>,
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
        .args(["log", reference, "--no-merges", "--numstat", "--format=@%H\t%cs"])
        .output()
        .context("git log")?;
    if !sortie.status.success() {
        bail!("git log {reference} a échoué dans {} : {}", depot.display(), String::from_utf8_lossy(&sortie.stderr));
    }
    let texte = String::from_utf8_lossy(&sortie.stdout);
    let mut fichiers: BTreeMap<String, FichierGit> = BTreeMap::new();
    let mut paires: BTreeMap<(String, String), u32> = BTreeMap::new();
    let mut commits = 0;
    let mut date = String::new();
    let mut touches: Vec<String> = Vec::new();
    let mut clore = |touches: &mut Vec<String>| {
        touches.sort();
        touches.dedup();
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
        if let Some(entete) = ligne.strip_prefix('@') {
            clore(&mut touches);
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
    clore(&mut touches);
    let mut paires: Vec<PaireGit> = paires
        .into_iter()
        .filter(|(_, n)| *n >= PAIRE_MIN)
        .map(|((a, b), ensemble)| PaireGit { a, b, ensemble })
        .collect();
    paires.sort_by(|x, y| y.ensemble.cmp(&x.ensemble).then(x.a.cmp(&y.a)).then(x.b.cmp(&y.b)));
    Ok(Historique { commits, fichiers: fichiers.into_values().collect(), paires })
}

/// Fichiers et lignes modifiés depuis l'ancêtre commun de `base` et de HEAD, arbre de travail
/// compris (ce qui partira dans la PR, commité ou non) : les plages de lignes nouvelles ou
/// changées de chaque fichier. Un fichier nouveau non suivi compte en entier.
pub fn changements(depot: &Path, base: &str) -> Result<BTreeMap<String, Vec<(usize, usize)>>> {
    let ancetre = Command::new("git")
        .arg("-C")
        .arg(depot)
        .args(["merge-base", base, "HEAD"])
        .output()
        .context("git merge-base")?;
    if !ancetre.status.success() {
        bail!("git merge-base {base} HEAD a échoué : {}", String::from_utf8_lossy(&ancetre.stderr));
    }
    let ancetre = String::from_utf8_lossy(&ancetre.stdout).trim().to_string();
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
