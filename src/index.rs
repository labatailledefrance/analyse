//! Graphe d'appels d'un dépôt, tiré de l'index SCIP de rust-analyzer.
//!
//! rust-analyzer résout chaque nom du code (imports, méthodes, traits) comme le
//! compilateur, et l'export SCIP en donne, pour chaque fichier, toutes les occurrences
//! avec leur symbole, et pour chaque définition l'étendue de l'élément entier. Une
//! fonction appelle une autre quand une occurrence du symbole de la seconde tombe dans
//! l'étendue de la première ; c'est un **appel** si le nom est suivi de parenthèses, une
//! **référence** sinon (fonction passée en valeur : un système donné à `add_systems`, un
//! `map(f)`).
//!
//! Deux liens sont ajoutés, que rust-analyzer ne donne pas :
//! - **implémentation** : une méthode de trait vers chacune de ses implémentations (appel
//!   possible par dispatch) ;
//! - **plugin** : une fonction qui nomme un type `Plugin` de Bevy vers son `build` (et
//!   `finish`, `cleanup`) : c'est Bevy qui les appelle, depuis `add_plugins`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use protobuf::Message as _;
use scip::types::{Index, PositionEncoding};

use crate::symbole::{self, Genre};

/// Rôle « définition » d'une occurrence SCIP.
const DEFINITION: i32 = 1;

/// Étendue : lignes à partir de 0, colonnes en caractères.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Plage {
    pub l0: u32,
    pub c0: u32,
    pub l1: u32,
    pub c1: u32,
}

/// Position d'un nœud de syn, comme celles de l'index : (ligne à partir de 0, colonne en
/// caractères).
pub fn position(s: proc_macro2::Span) -> (u32, u32) {
    let p = s.start();
    (p.line.saturating_sub(1) as u32, p.column as u32)
}

impl Plage {
    fn contient(&self, l: u32, c: u32) -> bool {
        (l, c) >= (self.l0, self.c0) && (l, c) <= (self.l1, self.c1)
    }
}

#[derive(Debug, Clone)]
pub struct Occurrence {
    pub ligne: u32,
    pub debut: u32,
    pub fin: u32,
    pub symbole: String,
    pub definition: bool,
    pub englobe: Option<Plage>,
}

#[derive(Debug)]
pub struct Document {
    /// Chemin relatif au dépôt.
    pub fichier: String,
    /// Cible autre que la bibliothèque (binaire, test d'intégration…), d'après le chemin.
    pub cible: Option<String>,
    pub texte: String,
    pub lignes: Vec<String>,
    pub occurrences: Vec<Occurrence>,
}

#[derive(Debug, Clone)]
pub struct Fonction {
    pub chemin: String,
    pub symbole: String,
    pub nom: String,
    pub genre: &'static str,
    pub paquet: String,
    pub cible: Option<String>,
    pub fichier: String,
    pub ligne_debut: u32,
    pub ligne_fin: u32,
    pub test: bool,
    /// Document et position du nom (pour retrouver sa définition dans l'arbre de syn).
    pub document: usize,
    pub position: (u32, u32),
}

#[derive(Debug, Clone)]
pub struct Arete {
    pub appelant: String,
    pub appele: String,
    pub genre: &'static str,
    pub nombre: u32,
    pub fichier: String,
    pub ligne: u32,
}

#[derive(Debug, Clone)]
pub struct TypeDefini {
    pub chemin: String,
    pub nom: String,
    pub derives: Vec<String>,
    pub fichier: String,
    pub ligne: u32,
    /// Document et position du nom (pour retrouver sa définition dans l'arbre de syn).
    pub document: usize,
    pub position: (u32, u32),
}

/// Index d'un dépôt, prêt à être écrit dans la base.
pub struct IndexDepot {
    pub documents: Vec<Document>,
    pub fonctions: Vec<Fonction>,
    pub aretes: Vec<Arete>,
    pub types: Vec<TypeDefini>,
    /// Symbole → documents qui le définissent.
    definitions: HashMap<String, Vec<usize>>,
    /// (document, ligne, colonne de début) → symbole de l'occurrence.
    positions: HashMap<(usize, u32, u32), String>,
}

/// Cible d'un fichier d'après son chemin : `None` pour la bibliothèque.
pub fn cible(fichier: &str) -> Option<String> {
    let sans_rs = fichier.strip_suffix(".rs").unwrap_or(fichier);
    if fichier == "src/main.rs" {
        return Some("main".into());
    }
    if fichier == "build.rs" {
        return Some("build".into());
    }
    for racine in ["src/bin/", "tests/", "examples/", "benches/"] {
        if let Some(reste) = sans_rs.strip_prefix(racine) {
            let nom = reste.split('/').next().unwrap_or(reste);
            let dossier = racine.trim_end_matches('/').trim_start_matches("src/");
            return Some(format!("{dossier}/{nom}"));
        }
    }
    None
}

/// Chaîne Rust épinglée par le dépôt (`rust-toolchain.toml`).
fn chaine(depot: &Path) -> Option<String> {
    let texte = std::fs::read_to_string(depot.join("rust-toolchain.toml")).ok()?;
    texte.lines().find_map(|l| {
        let (cle, valeur) = l.split_once('=')?;
        (cle.trim() == "channel").then(|| valeur.trim().trim_matches('"').to_string())
    })
}

/// Un outil de la chaîne du dépôt, ou celui du `PATH` sans chaîne épinglée.
fn outil(depot: &Path, nom: &str) -> Command {
    let Some(c) = chaine(depot) else { return Command::new(nom) };
    let mut commande = Command::new("rustup");
    commande.args(["run", &c, nom]);
    commande
}

/// Refuse d'indexer un dépôt dont `Cargo.lock` ne suit pas `Cargo.toml` : rust-analyzer n'y résoudrait pas les
/// dépendances, et les liens qui passent par elles (systèmes et accès de Bevy) manqueraient sans un mot. Les règles
/// verraient alors de la dette « résorbée » qui ne l'est pas.
pub fn verifier_verrou(depot: &Path) -> Result<()> {
    if !depot.join("Cargo.toml").exists() {
        return Ok(());
    }
    let sortie = outil(depot, "cargo")
        .args(["metadata", "--locked", "--format-version", "1", "--manifest-path"])
        .arg(depot.join("Cargo.toml"))
        .output()
        .context("lancement de cargo metadata")?;
    if !sortie.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&sortie.stderr));
        bail!("{} : dépendances illisibles ; si Cargo.lock est en retard, `cargo update -p <crate>`", depot.display());
    }
    Ok(())
}

/// Produit l'index SCIP du dépôt avec le rust-analyzer de sa chaîne (installé au besoin).
pub fn produire_scip(depot: &Path, sortie: &Path) -> Result<()> {
    if let Some(c) = chaine(depot) {
        let present = outil(depot, "rust-analyzer").arg("--version").output().is_ok_and(|o| o.status.success());
        if !present {
            eprintln!("rust-analyzer absent de la chaîne {c} : installation");
            let ok = Command::new("rustup")
                .args(["component", "add", "rust-analyzer", "--toolchain", &c])
                .status()
                .context("rustup")?;
            if !ok.success() {
                bail!("rustup component add rust-analyzer --toolchain {c} a échoué");
            }
        }
    }
    // Journal de rust-analyzer montré seulement en cas d'échec : il signale en erreur des
    // définitions issues de macros, sans conséquence sur l'index.
    let sortie_ra = outil(depot, "rust-analyzer")
        .arg("-q")
        .arg("scip")
        .arg(depot)
        .arg("--exclude-vendored-libraries")
        .arg("--output")
        .arg(sortie)
        .output()
        .context("lancement de rust-analyzer")?;
    if !sortie_ra.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&sortie_ra.stderr));
        bail!("rust-analyzer scip a échoué sur {}", depot.display());
    }
    Ok(())
}

/// Colonne SCIP (dans l'encodage de l'index) → colonne en caractères.
fn colonne(ligne: &str, c: i32, encodage: PositionEncoding) -> u32 {
    let c = c.max(0) as usize;
    let n = match encodage {
        PositionEncoding::UTF8CodeUnitOffsetFromLineStart => {
            let mut fin = c.min(ligne.len());
            while !ligne.is_char_boundary(fin) {
                fin -= 1;
            }
            ligne[..fin].chars().count()
        }
        PositionEncoding::UTF16CodeUnitOffsetFromLineStart => {
            let mut unites = 0;
            let mut n = 0;
            for ch in ligne.chars() {
                if unites >= c {
                    break;
                }
                unites += ch.len_utf16();
                n += 1;
            }
            n
        }
        _ => c,
    };
    n as u32
}

fn plage(r: &[i32], lignes: &[String], encodage: PositionEncoding) -> Option<Plage> {
    let ligne = |l: i32| lignes.get(l.max(0) as usize).map(String::as_str).unwrap_or("");
    let (l0, c0, l1, c1) = match *r {
        [l0, c0, c1] => (l0, c0, l0, c1),
        [l0, c0, l1, c1] => (l0, c0, l1, c1),
        _ => return None,
    };
    Some(Plage {
        l0: l0 as u32,
        c0: colonne(ligne(l0), c0, encodage),
        l1: l1 as u32,
        c1: colonne(ligne(l1), c1, encodage),
    })
}

/// Lit l'index SCIP ; les sources sont relues depuis le dépôt.
pub fn lire_scip(depot: &Path, fichier: &Path) -> Result<Vec<Document>> {
    let octets = std::fs::read(fichier).with_context(|| fichier.display().to_string())?;
    let index = Index::parse_from_bytes(&octets).context("index SCIP illisible")?;
    let mut documents = Vec::new();
    for d in index.documents {
        if !d.relative_path.ends_with(".rs") {
            continue;
        }
        let source: PathBuf = depot.join(&d.relative_path);
        let Ok(texte) = std::fs::read_to_string(&source) else { continue };
        let lignes: Vec<String> = texte.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
        let encodage = d.position_encoding.enum_value_or_default();
        let mut occurrences = Vec::with_capacity(d.occurrences.len());
        for o in &d.occurrences {
            if o.symbol.is_empty() || o.symbol.starts_with("local ") {
                continue;
            }
            let Some(p) = plage(&o.range, &lignes, encodage) else { continue };
            occurrences.push(Occurrence {
                ligne: p.l0,
                debut: p.c0,
                fin: p.c1,
                symbole: o.symbol.clone(),
                definition: o.symbol_roles & DEFINITION != 0,
                englobe: plage(&o.enclosing_range, &lignes, encodage),
            });
        }
        documents.push(Document {
            cible: cible(&d.relative_path),
            fichier: d.relative_path,
            texte,
            lignes,
            occurrences,
        });
    }
    documents.sort_by(|a, b| a.fichier.cmp(&b.fichier));
    Ok(documents)
}

/// Le nom est-il appelé (suivi de parenthèses, turbofish compris) ?
fn est_appel(lignes: &[String], ligne: u32, fin: u32) -> bool {
    let mut texte: String =
        lignes.get(ligne as usize).map(|l| l.chars().skip(fin as usize).collect()).unwrap_or_default();
    // Un appel peut continuer à la ligne suivante (rustfmt coupe les turbofish longs).
    for suite in lignes.iter().skip(ligne as usize + 1).take(3) {
        texte.push(' ');
        texte.push_str(suite);
    }
    let mut c = texte.trim_start();
    if let Some(reste) = c.strip_prefix("::") {
        let reste = reste.trim_start();
        if let Some(generiques) = reste.strip_prefix('<') {
            let mut profondeur = 1;
            let mut fin = None;
            for (i, ch) in generiques.char_indices() {
                match ch {
                    '<' => profondeur += 1,
                    '>' => {
                        profondeur -= 1;
                        if profondeur == 0 {
                            fin = Some(i + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            match fin {
                Some(f) => c = generiques[f..].trim_start(),
                None => return false,
            }
        } else {
            return false;
        }
    }
    c.starts_with('(')
}

/// Fonction de test : test d'intégration, module `tests` ou fonction `#[test]`.
fn est_test(chemin: &str, cible: Option<&str>, lignes: &[String], ligne_nom: u32) -> bool {
    if cible.is_some_and(|c| c.starts_with("tests/") || c.starts_with("benches/")) {
        return true;
    }
    if chemin.contains("::tests::") {
        return true;
    }
    // Attributs au-dessus du nom.
    let fin = (ligne_nom as usize).min(lignes.len());
    let debut = (ligne_nom.saturating_sub(3) as usize).min(fin);
    lignes[debut..fin].iter().any(|l| l.trim_start().starts_with("#[test"))
}

impl IndexDepot {
    pub fn construire(documents: Vec<Document>) -> IndexDepot {
        let mut definitions: HashMap<String, Vec<usize>> = HashMap::new();
        let mut positions = HashMap::new();
        for (i, d) in documents.iter().enumerate() {
            for o in &d.occurrences {
                positions.insert((i, o.ligne, o.debut), o.symbole.clone());
                if o.definition {
                    let v = definitions.entry(o.symbole.clone()).or_default();
                    if !v.contains(&i) {
                        v.push(i);
                    }
                }
            }
        }
        let mut index = IndexDepot {
            documents,
            fonctions: Vec::new(),
            aretes: Vec::new(),
            types: Vec::new(),
            definitions,
            positions,
        };
        index.relever();
        index
    }

    /// Chemin d'un symbole vu depuis un document.
    pub fn chemin(&self, symbole: &str, depuis: usize) -> Option<String> {
        let s = symbole::lire(symbole)?;
        Some(s.chemin(self.cible_de(symbole, depuis).as_deref()))
    }

    /// Cible du symbole : celle du document qui le définit (une fonction d'un test
    /// d'intégration porte le nom de sa cible) ; la bibliothèque si plusieurs.
    fn cible_de(&self, symbole: &str, depuis: usize) -> Option<String> {
        let docs = self.definitions.get(symbole)?;
        if docs.contains(&depuis) {
            return self.documents[depuis].cible.clone();
        }
        if docs.iter().any(|&d| self.documents[d].cible.is_none()) {
            return None;
        }
        docs.first().and_then(|&d| self.documents[d].cible.clone())
    }

    /// Symbole de l'occurrence qui commence à cette position.
    pub fn symbole_a(&self, document: usize, ligne: u32, colonne: u32) -> Option<&str> {
        self.positions.get(&(document, ligne, colonne)).map(String::as_str)
    }

    /// Documents qui définissent un symbole ; vide : il vient d'ailleurs.
    pub fn documents_de(&self, symbole: &str) -> &[usize] {
        self.definitions.get(symbole).map_or(&[], Vec::as_slice)
    }

    /// Définition d'un symbole : (document, ligne, colonne du nom).
    pub fn definition(&self, symbole: &str) -> Option<(usize, u32, u32)> {
        let docs = self.definitions.get(symbole)?;
        for &d in docs {
            if let Some(o) = self.documents[d].occurrences.iter().find(|o| o.definition && o.symbole == symbole) {
                return Some((d, o.ligne, o.debut));
            }
        }
        None
    }

    fn relever(&mut self) {
        // Fonctions définies, et leurs étendues par document.
        let mut etendues: Vec<Vec<(Plage, String)>> = vec![Vec::new(); self.documents.len()];
        let mut types_par_doc: Vec<Vec<(Plage, usize)>> = vec![Vec::new(); self.documents.len()];
        let mut vus = HashSet::new();
        for (i, d) in self.documents.iter().enumerate() {
            for o in d.occurrences.iter().filter(|o| o.definition) {
                let Some(s) = symbole::lire(&o.symbole) else { continue };
                let genre = s.genre();
                let p = o.englobe.unwrap_or(Plage { l0: o.ligne, c0: o.debut, l1: o.ligne, c1: o.fin });
                let chemin = s.chemin(d.cible.as_deref());
                if genre.est_fonction() {
                    etendues[i].push((p, chemin.clone()));
                    if vus.insert(chemin.clone()) {
                        self.fonctions.push(Fonction {
                            test: est_test(&chemin, d.cible.as_deref(), &d.lignes, o.ligne),
                            chemin,
                            symbole: o.symbole.clone(),
                            nom: s.nom(),
                            genre: genre.texte(),
                            paquet: s.paquet.clone(),
                            cible: d.cible.clone(),
                            fichier: d.fichier.clone(),
                            ligne_debut: p.l0 + 1,
                            ligne_fin: p.l1 + 1,
                            document: i,
                            position: (o.ligne, o.debut),
                        });
                    }
                } else if genre == Genre::Type {
                    types_par_doc[i].push((p, self.types.len()));
                    self.types.push(TypeDefini {
                        chemin,
                        nom: s.nom(),
                        derives: Vec::new(),
                        fichier: d.fichier.clone(),
                        ligne: o.ligne + 1,
                        document: i,
                        position: (o.ligne, o.debut),
                    });
                }
            }
        }

        // Derives (`#[derive(Component)]`…) : dans l'étendue du type qui suit.
        for (i, d) in self.documents.iter().enumerate() {
            for o in d.occurrences.iter().filter(|o| !o.definition) {
                let Some(s) = symbole::lire(&o.symbole) else { continue };
                if s.genre() != Genre::Meta {
                    continue;
                }
                let nom = s.nom();
                if nom == "derive" {
                    continue;
                }
                let interieur = types_par_doc[i]
                    .iter()
                    .filter(|(p, _)| p.contient(o.ligne, o.debut))
                    .max_by_key(|(p, _)| (p.l0, p.c0));
                if let Some(&(_, t)) = interieur
                    && !self.types[t].derives.contains(&nom)
                {
                    self.types[t].derives.push(nom);
                }
            }
        }

        // Appels et références, regroupés par (appelant, appelé, genre).
        let mut aretes: BTreeMap<(String, String, &'static str), Arete> = BTreeMap::new();
        let mut ajouter =
            |appelant: String, appele: String, genre: &'static str, fichier: &str, ligne: u32| {
                aretes
                    .entry((appelant.clone(), appele.clone(), genre))
                    .and_modify(|a| a.nombre += 1)
                    .or_insert(Arete { appelant, appele, genre, nombre: 1, fichier: fichier.to_string(), ligne });
            };
        // Types `Plugin` : chemin du type → méthodes de son `impl Plugin`.
        let mut plugins: HashMap<String, Vec<String>> = HashMap::new();
        for f in &self.fonctions {
            if let Some(s) = symbole::lire(&f.symbole)
                && let Some((tr, m, t)) = s.impl_de_trait()
                && tr == "Plugin"
                && matches!(m.as_str(), "build" | "finish" | "cleanup")
            {
                plugins.entry(t).or_default().push(f.chemin.clone());
            }
        }
        // Méthodes de trait vues (définies ici ou appelées) : (trait, méthode) → chemins.
        let mut methodes_de_trait: HashMap<(String, String), HashSet<String>> = HashMap::new();
        for (i, d) in self.documents.iter().enumerate() {
            let mut fonctions: Vec<&(Plage, String)> = etendues[i].iter().collect();
            fonctions.sort_by_key(|(p, _)| (p.l0, p.c0));
            for o in &d.occurrences {
                let Some(s) = symbole::lire(&o.symbole) else { continue };
                let genre = s.genre();
                if let Some(cle) = s.methode_de_trait() {
                    let chemin = s.chemin(self.cible_de(&o.symbole, i).as_deref());
                    methodes_de_trait.entry(cle).or_default().insert(chemin);
                }
                if o.definition || !(genre.est_fonction() || genre == Genre::Type) {
                    continue;
                }
                // Opérateurs (`!`, `*`, `[]`, `+`, `?`) : rust-analyzer les résout vers les
                // méthodes de leurs traits ; ce ne sont pas des appels écrits.
                let premier = d.lignes.get(o.ligne as usize).and_then(|l| l.chars().nth(o.debut as usize));
                if !premier.is_some_and(|c| c.is_alphabetic() || c == '_') {
                    continue;
                }
                // Fonction la plus intérieure qui contient l'occurrence.
                let Some((_, appelant)) =
                    fonctions.iter().filter(|(p, _)| p.contient(o.ligne, o.debut)).max_by_key(|(p, _)| (p.l0, p.c0))
                else {
                    continue;
                };
                let chemin = s.chemin(self.cible_de(&o.symbole, i).as_deref());
                if genre == Genre::Type {
                    for m in plugins.get(&chemin).into_iter().flatten() {
                        ajouter(appelant.clone(), m.clone(), "plugin", &d.fichier, o.ligne + 1);
                    }
                    continue;
                }
                let g = if est_appel(&d.lignes, o.ligne, o.fin) { "appel" } else { "reference" };
                ajouter(appelant.clone(), chemin, g, &d.fichier, o.ligne + 1);
            }
        }
        // Méthode de trait → implémentations définies ici.
        for f in &self.fonctions {
            let Some(s) = symbole::lire(&f.symbole) else { continue };
            let Some((tr, m, _)) = s.impl_de_trait() else { continue };
            for t in methodes_de_trait.get(&(tr, m)).into_iter().flatten() {
                ajouter(t.clone(), f.chemin.clone(), "implementation", &f.fichier, f.ligne_debut);
            }
        }
        self.aretes = aretes.into_values().collect();
    }

    /// Ajoute une arête (le graphe ECS y relie un `build` à ses systèmes et à ceux qu'il
    /// ordonne) ; une arête `systeme` ou `ordre` remplace la `reference` qui la double.
    pub fn ajouter_arete(&mut self, arete: Arete) {
        if matches!(arete.genre, "systeme" | "ordre") {
            self.aretes
                .retain(|a| !(a.genre == "reference" && a.appelant == arete.appelant && a.appele == arete.appele));
        }
        if let Some(a) = self
            .aretes
            .iter_mut()
            .find(|a| a.appelant == arete.appelant && a.appele == arete.appele && a.genre == arete.genre)
        {
            a.nombre += 1;
        } else {
            self.aretes.push(arete);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un dépôt sans dépendance, dont le verrou connaît la version `verrou`.
    fn depot(nom: &str, verrou: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("analyse-{}-{nom}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/lib.rs"), "").unwrap();
        let paquet = "[package]\nname = \"essai\"\nversion = \"1.0.0\"\nedition = \"2024\"\n\n[workspace]\n";
        std::fs::write(d.join("Cargo.toml"), paquet).unwrap();
        let verrou = format!("version = 4\n\n[[package]]\nname = \"essai\"\nversion = \"{verrou}\"\n");
        std::fs::write(d.join("Cargo.lock"), verrou).unwrap();
        d
    }

    #[test]
    fn verrou_en_retard_refuse() {
        let (juste, retard) = (depot("juste", "1.0.0"), depot("retard", "0.9.0"));
        assert!(verifier_verrou(&juste).is_ok());
        assert!(verifier_verrou(&retard).is_err());
        assert!(verifier_verrou(&juste.join("src")).is_ok(), "un dossier sans Cargo.toml n'a rien à vérifier");
        for d in [juste, retard] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn cibles() {
        assert_eq!(cible("src/lib.rs"), None);
        assert_eq!(cible("src/zombies/mod.rs"), None);
        assert_eq!(cible("src/main.rs").as_deref(), Some("main"));
        assert_eq!(cible("src/bin/sources.rs").as_deref(), Some("bin/sources"));
        assert_eq!(cible("tests/sante.rs").as_deref(), Some("tests/sante"));
        assert_eq!(cible("tests/commun/mod.rs").as_deref(), Some("tests/commun"));
    }

    #[test]
    fn appels() {
        let l = |s: &str| vec![s.to_string()];
        assert!(est_appel(&l("    avancer(tick);"), 0, 11));
        assert!(est_appel(&l("x.collect::<Vec<_>>()"), 0, 9));
        assert!(!est_appel(&l("add_systems(FixedFirst, avancer);"), 0, 31));
        assert!(!est_appel(&l("Phase::Decision"), 0, 5));
        let deux = vec!["    let v = f::<".to_string(), "    Vec<u8>>(3);".to_string()];
        assert!(est_appel(&deux, 0, 13));
    }

    #[test]
    fn colonnes() {
        let ligne = "let é = f(1);";
        // `f` : octet 11 en UTF-8, caractère 10.
        assert_eq!(colonne(ligne, 11, PositionEncoding::UTF8CodeUnitOffsetFromLineStart), 10);
        assert_eq!(colonne(ligne, 10, PositionEncoding::UTF16CodeUnitOffsetFromLineStart), 10);
    }
}
