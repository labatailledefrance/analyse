//! Mesures de structure, depuis les derniers relevés de la base et les sources des dépôts :
//! fonctions et fichiers longs, graphe des modules et ses cycles, données écrites hors de leur
//! domaine, fonctions presque identiques, motifs interdits, code sans appelant.
//!
//! Un **module** est le premier segment du chemin après la crate
//! (`beta1_server::unites::combat::tirer` → `unites`) : l'unité de domaine du projet, un
//! plugin Bevy par domaine.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use duckdb::Connection;
use regex::Regex;

use crate::complexite::Complexite;

#[derive(Debug, Clone)]
pub struct Fonction {
    pub depot: String,
    pub chemin: String,
    pub cible: String,
    pub fichier: String,
    pub debut: usize,
    pub fin: usize,
    pub lignes: usize,
    pub test: bool,
    /// Rien pour une fonction faite par une macro.
    pub complexite: Option<Complexite>,
}

impl Fonction {
    /// Code de la bibliothèque, hors tests et hors autres cibles (binaires, tests, benches).
    pub fn du_code(&self) -> bool {
        !self.test && self.cible.is_empty() && self.fichier.starts_with("src/")
    }
    /// Chemin sans la crate (`unites::combat::tirer`).
    pub fn court(&self) -> &str {
        court(&self.chemin)
    }
}

#[derive(Debug, Clone)]
pub struct Appel {
    pub depot: String,
    pub appelant: String,
    pub appele: String,
    pub genre: String,
    pub nombre: u32,
}

#[derive(Debug, Clone)]
pub struct Acces {
    pub depot: String,
    pub systeme: String,
    pub donnee: String,
    pub genre: String,
    pub mode: String,
}

/// Un module se sert d'un symbole qu'un autre définit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependance {
    /// Modules, par leur fichier (`app::camera` ; vide : la racine de la crate).
    pub de: String,
    pub vers: String,
    /// Nom du symbole pris, type compris (`camera::VueRes`, `Terrain::hauteur`).
    pub symbole: String,
    pub test: bool,
    pub nombre: u32,
    pub fichier: String,
    pub ligne: u32,
}

/// Les derniers relevés de chaque dépôt.
#[derive(Debug, Default)]
pub struct Donnees {
    pub fonctions: Vec<Fonction>,
    pub appels: Vec<Appel>,
    pub acces: Vec<Acces>,
    /// Type → derives (`Component; Reflect`…).
    pub types: BTreeMap<String, String>,
    pub systemes: BTreeSet<String>,
    /// Dépôt → ce que ses modules se prennent.
    pub dependances: BTreeMap<String, Vec<Dependance>>,
}

impl Donnees {
    /// Dépendances entre les modules d'un dépôt.
    pub fn dependances(&self, depot: &str) -> &[Dependance] {
        self.dependances.get(depot).map_or(&[], Vec::as_slice)
    }
}

pub fn charger(conn: &Connection) -> Result<Donnees> {
    let mut d = Donnees::default();
    let mut stmt = conn.prepare(
        "SELECT depot, chemin, coalesce(cible, ''), fichier, ligne_debut, ligne_fin, lignes, coalesce(test, false),
                cyclomatique, cognitive, imbrication
         FROM v_fonctions LEFT JOIN v_complexites USING (depot, chemin)",
    )?;
    let lignes = stmt.query_map([], |r| {
        let complexite = match (r.get::<_, Option<i64>>(8)?, r.get::<_, Option<i64>>(9)?, r.get::<_, Option<i64>>(10)?)
        {
            (Some(cyclomatique), Some(cognitive), Some(imbrication)) => Some(Complexite {
                cyclomatique: cyclomatique as u32,
                cognitive: cognitive as u32,
                imbrication: imbrication as u32,
            }),
            _ => None,
        };
        Ok(Fonction {
            depot: r.get(0)?,
            chemin: r.get(1)?,
            cible: r.get(2)?,
            fichier: r.get(3)?,
            debut: r.get::<_, i64>(4)? as usize,
            fin: r.get::<_, i64>(5)? as usize,
            lignes: r.get::<_, i64>(6)? as usize,
            test: r.get(7)?,
            complexite,
        })
    })?;
    for f in lignes {
        d.fonctions.push(f?);
    }
    let mut stmt = conn
        .prepare("SELECT depot, appelant, appele, genre, coalesce(nombre, 1) FROM v_appels WHERE genre <> 'ordre'")?;
    let lignes = stmt.query_map([], |r| {
        Ok(Appel {
            depot: r.get(0)?,
            appelant: r.get(1)?,
            appele: r.get(2)?,
            genre: r.get(3)?,
            nombre: r.get::<_, i64>(4)? as u32,
        })
    })?;
    for a in lignes {
        d.appels.push(a?);
    }
    let mut stmt = conn.prepare("SELECT depot, systeme, donnee, genre, mode FROM v_acces")?;
    let lignes = stmt.query_map([], |r| {
        Ok(Acces { depot: r.get(0)?, systeme: r.get(1)?, donnee: r.get(2)?, genre: r.get(3)?, mode: r.get(4)? })
    })?;
    for a in lignes {
        d.acces.push(a?);
    }
    let mut stmt = conn.prepare("SELECT chemin, coalesce(derives, '') FROM v_types")?;
    let lignes = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for t in lignes {
        let (c, dv) = t?;
        d.types.insert(c, dv);
    }
    let mut stmt = conn.prepare("SELECT systeme FROM v_systemes")?;
    let lignes = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for s in lignes {
        d.systemes.insert(s?);
    }
    let mut stmt =
        conn.prepare("SELECT depot, de, vers, symbole, test, nombre, fichier, ligne FROM v_dependances ORDER BY ALL")?;
    let lignes = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Dependance {
                de: r.get(1)?,
                vers: r.get(2)?,
                symbole: r.get(3)?,
                test: r.get(4)?,
                nombre: r.get::<_, i64>(5)? as u32,
                fichier: r.get(6)?,
                ligne: r.get::<_, i64>(7)? as u32,
            },
        ))
    })?;
    for x in lignes {
        let (depot, x) = x?;
        d.dependances.entry(depot).or_default().push(x);
    }
    Ok(d)
}

/// Crate d'un chemin (`beta1_server`), sans la cible.
pub fn crate_de(chemin: &str) -> &str {
    chemin.split([':', '[']).next().unwrap_or("")
}

/// Chemin sans la crate.
pub fn court(chemin: &str) -> &str {
    chemin.split_once("::").map(|x| x.1).unwrap_or(chemin)
}

/// Module d'un chemin : premier segment après la crate ; la cible pour un binaire, un test,
/// un bench (`tests`, `benches`, `main`).
pub fn module_de(chemin: &str) -> String {
    let (tete, reste) = chemin.split_once("::").unwrap_or((chemin, ""));
    if let Some(i) = tete.find('[') {
        let cible = tete[i + 1..].trim_end_matches(']');
        return match cible.split('/').next() {
            Some("tests") => "tests".into(),
            Some("benches") => "benches".into(),
            _ => cible.to_string(),
        };
    }
    let seg = reste.split([':', '<']).next().unwrap_or("");
    if seg.is_empty() { "racine".into() } else { seg.to_string() }
}

/// Module d'un fichier de `src/` (`src/zombies/rangees.rs` → `zombies`).
pub fn module_du_fichier(fichier: &str) -> String {
    let p = fichier.strip_prefix("src/").unwrap_or(fichier);
    let seg = p.split('/').next().unwrap_or(p);
    seg.strip_suffix(".rs").unwrap_or(seg).to_string()
}

/// Fonctions du code d'un dépôt plus longues que `seuil`, de la plus longue à la plus courte.
pub fn fonctions_longues<'a>(d: &'a Donnees, depot: &str, seuil: usize) -> Vec<&'a Fonction> {
    let mut v: Vec<&Fonction> =
        d.fonctions.iter().filter(|f| f.depot == depot && f.du_code() && f.lignes > seuil).collect();
    v.sort_by(|a, b| b.lignes.cmp(&a.lignes).then(a.chemin.cmp(&b.chemin)));
    v
}

/// Fonctions du code d'un dépôt dont la complexité cognitive atteint `seuil`, de la plus difficile
/// à lire à la plus simple.
pub fn fonctions_complexes<'a>(d: &'a Donnees, depot: &str, seuil: u32) -> Vec<(&'a Fonction, Complexite)> {
    let mut v: Vec<(&Fonction, Complexite)> = d
        .fonctions
        .iter()
        .filter(|f| f.depot == depot && f.du_code())
        .filter_map(|f| f.complexite.filter(|c| c.cognitive >= seuil).map(|c| (f, c)))
        .collect();
    v.sort_by(|(a, x), (b, y)| y.cognitive.cmp(&x.cognitive).then(a.chemin.cmp(&b.chemin)));
    v
}

/// Lien entre deux modules : (crate, module).
pub type Noeud = (String, String);

/// Graphe des modules d'une crate : appels directs (appel, référence, implémentation) du code
/// de la crate vers les fonctions relevées, entre modules différents, pondérés par leur nombre.
/// Le liage par `add_plugins` et `add_systems` n'est pas une dépendance de domaine. Une
/// implémentation dépend de son trait, pas l'inverse : le lien d'une méthode de trait vers
/// une implémentation compte du module de l'implémentation vers celui du trait.
pub fn graphe_modules(d: &Donnees, krate: &str) -> BTreeMap<(Noeud, Noeud), u32> {
    let fonctions: HashMap<&str, &Fonction> = d.fonctions.iter().map(|f| (f.chemin.as_str(), f)).collect();
    let mut g: BTreeMap<(Noeud, Noeud), u32> = BTreeMap::new();
    for a in &d.appels {
        if !matches!(a.genre.as_str(), "appel" | "reference" | "implementation") {
            continue;
        }
        let (Some(fs), Some(fd)) = (fonctions.get(a.appelant.as_str()), fonctions.get(a.appele.as_str())) else {
            continue;
        };
        if !fs.du_code() || fd.test || crate_de(&a.appelant) != krate {
            continue;
        }
        let mut s = (krate.to_string(), module_de(&a.appelant));
        let mut t = (crate_de(&a.appele).to_string(), module_de(&a.appele));
        if a.genre == "implementation" {
            std::mem::swap(&mut s, &mut t);
        }
        if s != t {
            *g.entry((s, t)).or_default() += a.nombre.max(1);
        }
    }
    g
}

/// Lignes de fonctions de chaque module d'une crate.
pub fn taille_modules(d: &Donnees, krate: &str) -> BTreeMap<String, usize> {
    let mut t = BTreeMap::new();
    for f in d.fonctions.iter().filter(|f| f.du_code() && crate_de(&f.chemin) == krate) {
        *t.entry(module_de(&f.chemin)).or_default() += f.lignes;
    }
    t
}

/// Cycles du graphe des modules d'une crate (composantes fortement connexes de plus d'un
/// module), sans les modules de `sans` ; modules triés, plus grands cycles d'abord.
pub fn cycles(graphe: &BTreeMap<(Noeud, Noeud), u32>, krate: &str, sans: &[String]) -> Vec<Vec<String>> {
    let garde = |m: &String| !sans.iter().any(|x| x == m);
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (s, t) in graphe.keys() {
        if s.0 == krate && t.0 == krate && garde(&s.1) && garde(&t.1) {
            adj.entry(s.1.clone()).or_default().push(t.1.clone());
            adj.entry(t.1.clone()).or_default();
        }
    }
    // Tarjan, récursif : quelques centaines de modules au plus.
    struct Etat<'a> {
        adj: &'a BTreeMap<String, Vec<String>>,
        index: HashMap<&'a str, usize>,
        bas: HashMap<&'a str, usize>,
        pile: Vec<&'a str>,
        sur_pile: BTreeSet<&'a str>,
        compteur: usize,
        res: Vec<Vec<String>>,
    }
    fn visiter<'a>(e: &mut Etat<'a>, v: &'a str) {
        e.index.insert(v, e.compteur);
        e.bas.insert(v, e.compteur);
        e.compteur += 1;
        e.pile.push(v);
        e.sur_pile.insert(v);
        let adj = e.adj;
        for w in adj.get(v).map(|x| x.as_slice()).unwrap_or(&[]) {
            let w = w.as_str();
            if !e.index.contains_key(w) {
                visiter(e, w);
                let b = e.bas[v].min(e.bas[w]);
                e.bas.insert(v, b);
            } else if e.sur_pile.contains(w) {
                let b = e.bas[v].min(e.index[w]);
                e.bas.insert(v, b);
            }
        }
        if e.bas[v] == e.index[v] {
            let mut comp = Vec::new();
            while let Some(w) = e.pile.pop() {
                e.sur_pile.remove(w);
                comp.push(w.to_string());
                if w == v {
                    break;
                }
            }
            if comp.len() > 1 {
                comp.sort();
                e.res.push(comp);
            }
        }
    }
    let mut e = Etat {
        adj: &adj,
        index: HashMap::new(),
        bas: HashMap::new(),
        pile: Vec::new(),
        sur_pile: BTreeSet::new(),
        compteur: 0,
        res: Vec::new(),
    };
    for v in adj.keys() {
        if !e.index.contains_key(v.as_str()) {
            visiter(&mut e, v);
        }
    }
    let mut res = e.res;
    res.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    res
}

/// Donnée (composant ou ressource) écrite par des systèmes d'un autre module que le sien.
#[derive(Debug, Clone)]
pub struct Ecriture {
    /// Chemin sans la crate (`zombies::Zombies`).
    pub donnee: String,
    pub proprietaire: String,
    /// Module étranger → systèmes qui écrivent, par leur chemin complet (deux systèmes de
    /// modules différents peuvent porter le même nom).
    pub etrangers: BTreeMap<String, BTreeSet<String>>,
}

impl Ecriture {
    /// Clés de la dette : une par module étranger (`zombies::Zombies <- nucleaire`).
    pub fn cles(&self) -> Vec<String> {
        self.etrangers.keys().map(|m| format!("{} <- {m}", self.donnee)).collect()
    }
}

/// Composants et ressources écrits hors de leur domaine, dans un dépôt. Les messages, faits
/// pour communiquer entre domaines, sont exclus.
pub fn ecritures_hors_domaine(d: &Donnees, depot: &str) -> Vec<Ecriture> {
    let mut par_donnee: BTreeMap<&str, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for a in d.acces.iter().filter(|a| a.depot == depot) {
        if !matches!(a.genre.as_str(), "composant" | "ressource")
            || !matches!(a.mode.as_str(), "ecriture" | "modification" | "structure" | "exclusif")
        {
            continue;
        }
        par_donnee
            .entry(a.donnee.as_str())
            .or_default()
            .entry(module_de(&a.systeme))
            .or_default()
            .insert(a.systeme.clone());
    }
    let mut res = Vec::new();
    for (donnee, ecrivains) in par_donnee {
        let Some(derives) = d.types.get(donnee) else { continue };
        if !(derives.contains("Component") || derives.contains("Resource")) {
            continue;
        }
        let proprietaire = module_de(donnee);
        let etrangers: BTreeMap<String, BTreeSet<String>> =
            ecrivains.into_iter().filter(|(m, _)| *m != proprietaire && m != "tests" && m != "benches").collect();
        if !etrangers.is_empty() {
            res.push(Ecriture { donnee: court(donnee).to_string(), proprietaire, etrangers });
        }
    }
    res
}

/// Deux fonctions de même forme.
#[derive(Debug, Clone)]
pub struct Doublon {
    pub a: Fonction,
    pub b: Fonction,
    pub similarite: f64,
}

impl Doublon {
    pub fn cle(&self) -> String {
        format!("{} ~ {}", self.a.court(), self.b.court())
    }
}

/// Mots-clés gardés tels quels quand les noms en minuscules sont remplacés par un même jeton.
const MOTS_CLES: &[&str] = &[
    "let", "mut", "fn", "if", "else", "for", "in", "match", "return", "while", "loop", "self", "as", "ref", "break",
    "continue", "move", "impl", "where", "use", "pub", "const", "static", "struct", "enum", "true", "false",
];

/// Jetons du corps d'une fonction, commentaires retirés et noms en minuscules (variables,
/// champs, fonctions locales) remplacés par un même jeton : la forme du code, pas ses noms.
fn jetons(texte: &str) -> Vec<String> {
    let mut v = Vec::new();
    for ligne in texte.lines() {
        let code = ligne.split("//").next().unwrap_or("");
        let mut it = code.chars().peekable();
        while let Some(&c) = it.peek() {
            if c.is_whitespace() {
                it.next();
            } else if c.is_alphabetic() || c == '_' {
                let mut s = String::new();
                while let Some(&c) = it.peek() {
                    if c.is_alphanumeric() || c == '_' {
                        s.push(c);
                        it.next();
                    } else {
                        break;
                    }
                }
                let minuscule = s.chars().next().is_some_and(|c| c.is_lowercase() || c == '_');
                v.push(if minuscule && !MOTS_CLES.contains(&s.as_str()) { "ID".into() } else { s });
            } else if c.is_ascii_digit() {
                let mut s = String::new();
                while let Some(&c) = it.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                        s.push(c);
                        it.next();
                    } else {
                        break;
                    }
                }
                v.push(s);
            } else {
                v.push(c.to_string());
                it.next();
            }
        }
    }
    v
}

/// FNV-1a 64 bits : le même résultat à chaque exécution et sur chaque machine.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, octets: &[u8]) {
        for &o in octets {
            self.0 ^= u64::from(o);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn hacher<T: Hash + ?Sized>(x: &T) -> u64 {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    x.hash(&mut h);
    h.finish()
}

/// Sources lues une fois chacune.
#[derive(Default)]
pub struct Sources {
    racines: BTreeMap<String, PathBuf>,
    textes: BTreeMap<(String, String), Vec<String>>,
}

impl Sources {
    pub fn new(racines: BTreeMap<String, PathBuf>) -> Sources {
        Sources { racines, textes: BTreeMap::new() }
    }
    pub fn connait(&self, depot: &str) -> bool {
        self.racines.contains_key(depot)
    }
    /// Lignes `debut..=fin` (1 en premier) d'un fichier d'un dépôt.
    pub fn lignes(&mut self, depot: &str, fichier: &str, debut: usize, fin: usize) -> Option<String> {
        let cle = (depot.to_string(), fichier.to_string());
        if !self.textes.contains_key(&cle) {
            let racine = self.racines.get(depot)?;
            let t = std::fs::read_to_string(racine.join(fichier)).ok()?;
            self.textes.insert(cle.clone(), t.lines().map(str::to_string).collect());
        }
        let l = self.textes.get(&cle)?;
        let a = debut.saturating_sub(1).min(l.len());
        let b = fin.min(l.len());
        Some(l[a..b].join("\n"))
    }
}

/// Fonctions presque identiques (similarité de Jaccard des suites de cinq jetons, trouvées par
/// MinHash) parmi les fonctions du code des dépôts dont on a les sources, d'au moins
/// `lignes_min` lignes. `dans` : ne garder que les paires dont une fonction est de ce dépôt.
pub fn doublons(d: &Donnees, sources: &mut Sources, lignes_min: usize, seuil: f64, dans: Option<&str>) -> Vec<Doublon> {
    const NB: usize = 64;
    const BANDES: usize = 16;
    const R: usize = NB / BANDES;
    let graines: Vec<u64> = (0..NB as u64).map(|i| hacher(&(i, 0x5eed_u64))).collect();
    let mut sig: Vec<(&Fonction, Vec<u64>, BTreeSet<u64>)> = Vec::new();
    for f in d.fonctions.iter().filter(|f| f.du_code() && f.lignes >= lignes_min) {
        if !sources.connait(&f.depot) {
            continue;
        }
        let Some(texte) = sources.lignes(&f.depot, &f.fichier, f.debut, f.fin) else { continue };
        let j = jetons(&texte);
        if j.len() < 40 {
            continue;
        }
        let grammes: BTreeSet<u64> = j.windows(5).map(hacher).collect();
        let s: Vec<u64> = graines
            .iter()
            .map(|g| grammes.iter().map(|x| (x ^ g).wrapping_mul(0x9E37_79B9_7F4A_7C15)).min().unwrap_or(u64::MAX))
            .collect();
        sig.push((f, s, grammes));
    }
    let mut seaux: HashMap<(usize, Vec<u64>), Vec<usize>> = HashMap::new();
    for (i, (_, s, _)) in sig.iter().enumerate() {
        for b in 0..BANDES {
            seaux.entry((b, s[b * R..(b + 1) * R].to_vec())).or_default().push(i);
        }
    }
    let mut vus: BTreeSet<(usize, usize)> = BTreeSet::new();
    for ids in seaux.values() {
        if ids.len() < 2 || ids.len() > 50 {
            continue;
        }
        for (k, &x) in ids.iter().enumerate() {
            for &y in &ids[k + 1..] {
                vus.insert((x.min(y), x.max(y)));
            }
        }
    }
    let mut res = Vec::new();
    for (x, y) in vus {
        let (fa, _, ga) = &sig[x];
        let (fb, _, gb) = &sig[y];
        if fa.chemin == fb.chemin {
            continue;
        }
        if let Some(dep) = dans
            && fa.depot != dep
            && fb.depot != dep
        {
            continue;
        }
        let inter = ga.intersection(gb).count() as f64;
        let union = ga.union(gb).count() as f64;
        let sim = if union > 0.0 { inter / union } else { 0.0 };
        if sim >= seuil {
            let (a, b) = if fa.chemin <= fb.chemin { (fa, fb) } else { (fb, fa) };
            res.push(Doublon { a: (*a).clone(), b: (*b).clone(), similarite: (sim * 100.0).round() / 100.0 });
        }
    }
    res.sort_by(|p, q| {
        let poids = |d: &Doublon| d.similarite * d.a.lignes.min(d.b.lignes) as f64;
        poids(q).total_cmp(&poids(p)).then(p.cle().cmp(&q.cle()))
    });
    res
}

/// Motif interdit d'une règle (`ticks-en-dur`…), sur chaque ligne de code (hors
/// commentaires) des fichiers Rust de `dossiers`.
#[derive(Debug, Clone)]
pub struct Motif {
    pub nom: String,
    pub motif: Regex,
    /// Si présent : le motif ne compte que si les commentaires juste au-dessus (doc,
    /// attributs compris) le vérifient aussi (une constante dont la doc dit « ticks »).
    pub contexte: Option<Regex>,
    /// Les lignes qui le vérifient ne comptent pas.
    pub exclure: Option<Regex>,
    pub message: String,
    pub dossiers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Occurrence {
    pub motif: String,
    pub fichier: String,
    pub ligne: usize,
    pub texte: String,
}

impl Occurrence {
    /// Clé stable de la dette : le motif, le fichier et le texte de la ligne (pas son numéro,
    /// qui bouge à chaque modification au-dessus).
    pub fn cle(&self) -> String {
        format!("{} {}: {}", self.motif, self.fichier, self.texte)
    }
}

/// Une ligne qui porte `analyse: autorise <motif>` en commentaire, ou dont la ligne du
/// dessus le porte, est permise : l'exception est écrite là où elle est, avec sa raison.
fn autorise(lignes: &[&str], i: usize, motif: &str) -> bool {
    let porte = |l: &str| {
        l.split_once("//").is_some_and(|(_, c)| {
            c.split_once("analyse: autorise").is_some_and(|(_, r)| r.split_whitespace().next() == Some(motif))
        })
    };
    porte(lignes[i]) || (i > 0 && porte(lignes[i - 1]))
}

fn fichiers_rust(racine: &Path, dossier: &str, res: &mut Vec<PathBuf>) {
    let Ok(entrees) = std::fs::read_dir(racine.join(dossier)) else { return };
    let mut entrees: Vec<_> = entrees.flatten().map(|e| e.path()).collect();
    entrees.sort();
    for p in entrees {
        if p.is_dir() {
            if let Ok(rel) = p.strip_prefix(racine) {
                fichiers_rust(racine, &rel.to_string_lossy(), res);
            }
        } else if p.extension().is_some_and(|e| e == "rs") {
            res.push(p);
        }
    }
}

/// Fichiers Rust d'un dossier du dépôt (récursif), chemins relatifs au dépôt, triés.
pub fn fichiers(racine: &Path, dossier: &str) -> Vec<String> {
    let mut v = Vec::new();
    fichiers_rust(racine, dossier, &mut v);
    v.iter().filter_map(|p| p.strip_prefix(racine).ok().map(|r| r.to_string_lossy().to_string())).collect()
}

pub fn chercher_motifs(racine: &Path, motifs: &[Motif]) -> Result<Vec<Occurrence>> {
    let mut res = Vec::new();
    for m in motifs {
        let mut vus = BTreeSet::new();
        for dossier in &m.dossiers {
            for f in fichiers(racine, dossier) {
                if !vus.insert(f.clone()) {
                    continue;
                }
                let texte = std::fs::read_to_string(racine.join(&f)).with_context(|| f.clone())?;
                let lignes: Vec<&str> = texte.lines().collect();
                for (i, l) in lignes.iter().enumerate() {
                    let code = l.split("//").next().unwrap_or("");
                    if !m.motif.is_match(code)
                        || m.exclure.as_ref().is_some_and(|x| x.is_match(code))
                        || autorise(&lignes, i, &m.nom)
                    {
                        continue;
                    }
                    if let Some(ctx) = &m.contexte {
                        let mut j = i;
                        let mut doc = String::new();
                        while j > 0 {
                            let p = lignes[j - 1].trim_start();
                            if p.starts_with("//") || p.starts_with("#[") {
                                doc.push_str(p);
                                doc.push('\n');
                                j -= 1;
                            } else {
                                break;
                            }
                        }
                        if !ctx.is_match(&doc) {
                            continue;
                        }
                    }
                    res.push(Occurrence {
                        motif: m.nom.clone(),
                        fichier: f.clone(),
                        ligne: i + 1,
                        texte: l.trim().to_string(),
                    });
                }
            }
        }
    }
    res.sort();
    Ok(res)
}

/// Essais d'un dépôt : les fonctions `#[test]`, des modules de `src/` comme de `tests/` et
/// `benches/` (un dépôt qui ne range ses essais que dans ses modules en a aussi).
pub fn essais(racine: &Path) -> usize {
    ["src", "tests", "benches"]
        .iter()
        .flat_map(|d| fichiers(racine, d))
        .filter_map(|f| std::fs::read_to_string(racine.join(f)).ok())
        .map(|t| t.lines().filter(|l| l.trim_start().starts_with("#[test]")).count())
        .sum()
}

/// Fichiers Rust de `src/` plus longs que `seuil` lignes.
pub fn fichiers_longs(racine: &Path, seuil: usize) -> Vec<(String, usize)> {
    let mut v: Vec<(String, usize)> = fichiers(racine, "src")
        .into_iter()
        .filter_map(|f| {
            let n = std::fs::read_to_string(racine.join(&f)).ok()?.lines().count();
            (n > seuil).then_some((f, n))
        })
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// Fonctions du code qu'aucun dépôt relevé n'appelle, hors systèmes, implémentations de traits
/// et méthodes que le langage appelle seul. Candidats, à vérifier : un appel par une macro
/// échappe à l'index.
pub fn sans_appelant<'a>(d: &'a Donnees, depot: &str) -> Vec<&'a Fonction> {
    const IMPLICITES: &[&str] = &[
        "main",
        "build",
        "default",
        "fmt",
        "from",
        "drop",
        "eq",
        "cmp",
        "partial_cmp",
        "hash",
        "clone",
        "deref",
        "deref_mut",
        "next",
    ];
    let appeles: BTreeSet<&str> = d.appels.iter().map(|a| a.appele.as_str()).collect();
    let mut v: Vec<&Fonction> = d
        .fonctions
        .iter()
        .filter(|f| {
            let nom = f.chemin.rsplit("::").next().unwrap_or("");
            f.depot == depot
                && f.du_code()
                && !appeles.contains(f.chemin.as_str())
                && !d.systemes.contains(&f.chemin)
                && !f.chemin.contains(" as ")
                && !IMPLICITES.contains(&nom)
        })
        .collect();
    v.sort_by(|a, b| b.lignes.cmp(&a.lignes).then(a.chemin.cmp(&b.chemin)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn essais_des_modules_et_de_tests() {
        let d = std::env::temp_dir().join(format!("analyse-essais-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join("tests")).unwrap();
        let module =
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {}\n    #[test]\n    fn b() {}\n}\n";
        std::fs::write(d.join("src/lib.rs"), module).unwrap();
        std::fs::write(d.join("tests/x.rs"), "#[test]\nfn c() {}\n// #[test] en commentaire\n").unwrap();
        assert_eq!(essais(&d), 3);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn implementation_vers_le_trait() {
        let f = |chemin: &str| Fonction {
            depot: "d".into(),
            chemin: chemin.into(),
            cible: String::new(),
            fichier: "src/x.rs".into(),
            debut: 1,
            fin: 2,
            lignes: 2,
            test: false,
            complexite: None,
        };
        let a = |appelant: &str, appele: &str, genre: &str| Appel {
            depot: "d".into(),
            appelant: appelant.into(),
            appele: appele.into(),
            genre: genre.into(),
            nombre: 1,
        };
        // `codec` définit un trait que `protocol` implémente, et `protocol` appelle `codec`.
        let d = Donnees {
            fonctions: vec![f("k::codec::Codec::lire"), f("k::protocol::<X as Codec>::lire"), f("k::protocol::decode")],
            appels: vec![
                a("k::codec::Codec::lire", "k::protocol::<X as Codec>::lire", "implementation"),
                a("k::protocol::decode", "k::codec::Codec::lire", "appel"),
            ],
            ..Default::default()
        };
        let g = graphe_modules(&d, "k");
        let n = |m: &str| ("k".to_string(), m.to_string());
        assert_eq!(g.keys().cloned().collect::<Vec<_>>(), [(n("protocol"), n("codec"))]);
        assert!(cycles(&g, "k", &[]).is_empty(), "pas de cycle : l'implémentation dépend du trait");
    }

    #[test]
    fn modules() {
        assert_eq!(module_de("beta1_server::unites::combat::tirer"), "unites");
        assert_eq!(module_de("beta1_server[main]::main"), "main");
        assert_eq!(module_de("beta1_server[tests/sante]::x"), "tests");
        assert_eq!(module_de("beta1_server::<Foo as Bar>::f"), "racine");
        assert_eq!(module_du_fichier("src/zombies/rangees.rs"), "zombies");
        assert_eq!(module_du_fichier("src/app.rs"), "app");
    }

    #[test]
    fn jetons_sans_noms() {
        let a = jetons("let x = foo(1); // commentaire\nx + Y");
        assert_eq!(a, vec!["let", "ID", "=", "ID", "(", "1", ")", ";", "ID", "+", "Y"]);
    }

    #[test]
    fn exception_ecrite() {
        let l = ["// analyse: autorise ticks-en-dur : 20 kt de référence", "let k = kt / 20.0;"];
        assert!(autorise(&l, 1, "ticks-en-dur"));
        assert!(!autorise(&l, 1, "autre"));
    }

    #[test]
    fn cycle_simple() {
        let n = |m: &str| ("c".to_string(), m.to_string());
        let mut g = BTreeMap::new();
        g.insert((n("a"), n("b")), 1);
        g.insert((n("b"), n("a")), 1);
        g.insert((n("b"), n("c")), 1);
        assert_eq!(cycles(&g, "c", &[]), vec![vec!["a".to_string(), "b".to_string()]]);
        assert!(cycles(&g, "c", &["a".to_string()]).is_empty());
    }
}
