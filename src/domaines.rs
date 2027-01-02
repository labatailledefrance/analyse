//! Dépendances entre domaines **par tout ce qu'ils se prennent** : types, champs, constantes, fonctions.
//!
//! Le graphe d'appels ne voit que les fonctions : deux modules qui se partagent leurs types sont liés autant que s'ils
//! s'appelaient, et un cycle peut n'être fait que de types. Chaque occurrence d'un symbole que définit un autre fichier
//! du dépôt est une dépendance, résolue par rust-analyzer (une réexportation mène à la vraie définition). Le code
//! d'essai (`#[cfg(test)]`, `#[test]`, fichiers des modules d'essai) est relevé à part : il ne lie pas le jeu.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItem, Item, Meta, Token};

use crate::index::{self, Document, IndexDepot, position};
use crate::mesures::{self, Dependance, Donnees, Noeud};
use crate::symbole::{self, Genre};

/// Symboles donnés en exemple d'un lien, au plus.
const EXEMPLES: usize = 4;
/// Domaines les plus demandés que montre le rapport.
const DEMANDES: usize = 15;

/// Module d'un fichier de la bibliothèque : `src/app/camera.rs` → `app::camera`, `src/app/mod.rs` → `app`.
pub fn module(fichier: &str) -> Option<String> {
    let p = fichier.strip_prefix("src/")?.strip_suffix(".rs")?;
    let p = p.strip_suffix("/mod").unwrap_or(p);
    Some(if matches!(p, "lib" | "main" | "mod") { String::new() } else { p.replace('/', "::") })
}

/// Condition d'un `cfg` qui n'est vraie qu'aux essais : `test`, seul ou dans un `all` ; un `any` demande que toutes ses
/// branches le soient.
fn demande_test(m: &Meta) -> bool {
    let Meta::List(l) = m else { return m.path().is_ident("test") };
    let Ok(branches) = l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else { return false };
    if l.path.is_ident("any") {
        !branches.is_empty() && branches.iter().all(demande_test)
    } else {
        (l.path.is_ident("all") || l.path.is_ident("cfg")) && branches.iter().any(demande_test)
    }
}

/// `#[test]`, ou un `#[cfg(…)]` qui ne laisse le code qu'aux essais.
fn d_essai(attributs: &[Attribute]) -> bool {
    attributs.iter().any(|a| demande_test(&a.meta))
}

fn attributs(i: &Item) -> &[Attribute] {
    match i {
        Item::Const(x) => &x.attrs,
        Item::Enum(x) => &x.attrs,
        Item::Fn(x) => &x.attrs,
        Item::Impl(x) => &x.attrs,
        Item::Macro(x) => &x.attrs,
        Item::Mod(x) => &x.attrs,
        Item::Static(x) => &x.attrs,
        Item::Struct(x) => &x.attrs,
        Item::Trait(x) => &x.attrs,
        Item::Type(x) => &x.attrs,
        Item::Use(x) => &x.attrs,
        _ => &[],
    }
}

/// Étendues du code d'essai d'un fichier, et ses modules d'essai (les leurs peuvent avoir un fichier).
#[derive(Default)]
struct Essais {
    etendues: Vec<((u32, u32), (u32, u32))>,
    modules: Vec<String>,
}

impl Essais {
    fn noter(&mut self, s: proc_macro2::Span) {
        let fin = s.end();
        self.etendues.push((position(s), (fin.line.saturating_sub(1) as u32, fin.column as u32)));
    }

    fn contient(&self, l: u32, c: u32) -> bool {
        self.etendues.iter().any(|(a, b)| (l, c) >= *a && (l, c) <= *b)
    }
}

impl<'ast> Visit<'ast> for Essais {
    fn visit_item(&mut self, i: &'ast Item) {
        if d_essai(attributs(i)) {
            self.noter(i.span());
            if let Item::Mod(m) = i {
                self.modules.push(m.ident.to_string());
            }
            return;
        }
        visit::visit_item(self, i);
    }

    fn visit_impl_item(&mut self, i: &'ast ImplItem) {
        if let ImplItem::Fn(f) = i
            && d_essai(&f.attrs)
        {
            self.noter(i.span());
            return;
        }
        visit::visit_impl_item(self, i);
    }
}

/// Code d'essai de chaque document, et modules (chemins entiers) qui ne sont que des essais.
fn essais(documents: &[Document]) -> (Vec<Essais>, BTreeSet<String>) {
    let mut modules = BTreeSet::new();
    let mut par_document = Vec::with_capacity(documents.len());
    for d in documents {
        let mut e = Essais::default();
        if let Ok(f) = syn::parse_file(&d.texte) {
            e.visit_file(&f);
        }
        if let Some(m) = module(&d.fichier) {
            modules.extend(e.modules.iter().map(|x| if m.is_empty() { x.clone() } else { format!("{m}::{x}") }));
        }
        par_document.push(e);
    }
    (par_document, modules)
}

/// `m` est-il un de ces modules, ou sous l'un d'eux ?
fn dans(m: &str, modules: &BTreeSet<String>) -> bool {
    modules.iter().any(|x| m.strip_prefix(x.as_str()).is_some_and(|r| r.is_empty() || r.starts_with("::")))
}

/// Dépendances entre les fichiers de la bibliothèque, regroupées par (module, module, symbole).
pub fn extraire(index: &IndexDepot) -> Vec<Dependance> {
    let (essais, modules_d_essai) = essais(&index.documents);
    let modules: Vec<Option<String>> =
        index.documents.iter().map(|d| if d.cible.is_none() { module(&d.fichier) } else { None }).collect();
    // Symbole → module qui le définit, et son nom ; rien pour un symbole d'ailleurs.
    let mut connus: HashMap<&str, Option<(String, String)>> = HashMap::new();
    let mut res: BTreeMap<(String, String, String, bool), Dependance> = BTreeMap::new();
    for (i, d) in index.documents.iter().enumerate() {
        let Some(de) = &modules[i] else { continue };
        let tout_essai = dans(de, &modules_d_essai);
        for o in d.occurrences.iter().filter(|o| !o.definition) {
            let connu = connus.entry(o.symbole.as_str()).or_insert_with(|| {
                let s = symbole::lire(&o.symbole)?;
                if matches!(s.genre(), Genre::Module | Genre::Meta | Genre::Autre) {
                    return None;
                }
                let m = index.documents_de(&o.symbole).iter().find_map(|&x| modules[x].clone())?;
                let chemin = s.chemin(None);
                let court = mesures::court(&chemin);
                let nom = court.strip_prefix(m.as_str()).map_or(court, |r| r.trim_start_matches("::"));
                Some((m, nom.to_string()))
            });
            let Some((vers, nom)) = connu else { continue };
            if vers == de {
                continue;
            }
            let test = tout_essai || dans(vers, &modules_d_essai) || essais[i].contient(o.ligne, o.debut);
            res.entry((de.clone(), vers.clone(), nom.clone(), test)).and_modify(|x| x.nombre += 1).or_insert_with(
                || Dependance {
                    de: de.clone(),
                    vers: vers.clone(),
                    symbole: nom.clone(),
                    test,
                    nombre: 1,
                    fichier: d.fichier.clone(),
                    ligne: o.ligne + 1,
                },
            );
        }
    }
    res.into_values().collect()
}

/// Domaines de la bibliothèque d'un dépôt, d'après ses fichiers, sans la racine ni les modules d'essai.
pub fn du_depot(racine: &Path) -> BTreeSet<String> {
    let mut essais = Essais::default();
    for f in ["src/lib.rs", "src/main.rs"] {
        if let Ok(f) = syn::parse_file(&std::fs::read_to_string(racine.join(f)).unwrap_or_default()) {
            essais.visit_file(&f);
        }
    }
    mesures::fichiers(racine, "src")
        .iter()
        .map(String::as_str)
        .filter(|f| index::cible(f).is_none())
        .filter_map(module)
        .map(|m| domaine(&m).to_string())
        .filter(|d| !d.is_empty() && !essais.modules.contains(d))
        .collect()
}

/// Lien entre deux domaines : ce que l'un prend à l'autre, et combien de fois.
pub type Liens = BTreeMap<(String, String), BTreeMap<String, u32>>;

/// Domaine d'un module : son premier segment.
pub fn domaine(m: &str) -> &str {
    m.split("::").next().unwrap_or(m)
}

/// Liens entre les domaines d'un dépôt, hors essais et hors racine de la crate.
pub fn liens(dependances: &[Dependance]) -> Liens {
    let mut l = Liens::new();
    for d in dependances.iter().filter(|d| !d.test) {
        let (a, b) = (domaine(&d.de), domaine(&d.vers));
        if a != b && !a.is_empty() && !b.is_empty() {
            *l.entry((a.into(), b.into())).or_default().entry(d.symbole.clone()).or_default() += d.nombre;
        }
    }
    l
}

/// Liens entre les sous-modules directs d'un domaine. Le module parent n'y est pas : il assemble ses enfants, qui
/// prennent ses types, et ce va-et-vient est l'usage de Rust.
pub fn liens_internes(dependances: &[Dependance], parent: &str) -> Liens {
    let enfant = |m: &str| -> Option<String> {
        let r = m.strip_prefix(parent)?.strip_prefix("::")?;
        Some(domaine(r).to_string())
    };
    let mut l = Liens::new();
    for d in dependances.iter().filter(|d| !d.test) {
        if let (Some(a), Some(b)) = (enfant(&d.de), enfant(&d.vers))
            && a != b
        {
            *l.entry((a, b)).or_default().entry(d.symbole.clone()).or_default() += d.nombre;
        }
    }
    l
}

/// Cycles de ces liens, sans les modules de `sans`.
pub fn cycles(l: &Liens, sans: &[String]) -> Vec<Vec<String>> {
    let n = |m: &String| -> Noeud { (String::new(), m.clone()) };
    let g: BTreeMap<(Noeud, Noeud), u32> = l.iter().map(|((a, b), s)| ((n(a), n(b)), s.values().sum())).collect();
    mesures::cycles(&g, "", sans)
}

/// Tous les cycles d'un dépôt : entre domaines, puis entre les sous-modules de chacun (`interface::fret`).
pub fn tous_les_cycles(dependances: &[Dependance], transversaux: &[String]) -> Vec<Vec<String>> {
    let mut res = cycles(&liens(dependances), transversaux);
    for p in parents(dependances) {
        for c in cycles(&liens_internes(dependances, &p), &[]) {
            res.push(c.iter().map(|m| format!("{p}::{m}")).collect());
        }
    }
    res
}

/// Ce qui lie les modules d'un cycle : leurs seuls appels, ou tout ce qu'ils se prennent.
pub const PAR_APPELS: &str = "appels";
pub const PAR_TYPES: &str = "types";

/// Cycles d'un dépôt par les appels, puis par les types (sous-modules compris), avec ce qui les lie.
pub fn cycles_du_depot(d: &Donnees, depot: &str, transversaux: &[String]) -> Vec<(&'static str, Vec<String>)> {
    let krate = depot.replace('-', "_");
    let appels = mesures::cycles(&mesures::graphe_modules(d, &krate), &krate, transversaux);
    let types = tous_les_cycles(d.dependances(depot), transversaux);
    appels.into_iter().map(|c| (PAR_APPELS, c)).chain(types.into_iter().map(|c| (PAR_TYPES, c))).collect()
}

/// Domaines qui ont des sous-modules.
fn parents(dependances: &[Dependance]) -> BTreeSet<String> {
    dependances
        .iter()
        .flat_map(|d| [&d.de, &d.vers])
        .filter_map(|m| m.split_once("::").map(|(p, _)| p.to_string()))
        .collect()
}

/// Les symboles les plus pris, et combien en tout.
fn exemples(s: &BTreeMap<String, u32>) -> String {
    let mut v: Vec<(&String, &u32)> = s.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let mut t = v.iter().take(EXEMPLES).map(|(n, _)| format!("`{n}`")).collect::<Vec<_>>().join(", ");
    if v.len() > EXEMPLES {
        let _ = write!(t, " et {} autre(s)", v.len() - EXEMPLES);
    }
    t
}

/// Cycles sans les modules de `sans`, et leurs liens à double sens ; `autour` : seulement ceux qui touchent ces modules.
fn section_cycles(t: &mut String, l: &Liens, sans: &[String], autour: Option<&[String]>) {
    let trouves = cycles(l, sans);
    if trouves.is_empty() {
        let _ = writeln!(t, "Aucun.");
    }
    let montre = |a: &String, b: &String| autour.is_none_or(|m| m.contains(a) || m.contains(b));
    for c in trouves {
        let _ = writeln!(t, "- **{} modules** : {}", c.len(), c.join(", "));
        let dedans = |m: &String| c.contains(m);
        for ((a, b), s) in l.iter().filter(|((a, b), _)| a < b && dedans(a) && dedans(b) && montre(a, b)) {
            if let Some(retour) = l.get(&(b.clone(), a.clone())) {
                let _ = writeln!(t, "  - {a} → {b} : {} ; {b} → {a} : {}", exemples(s), exemples(retour));
            }
        }
    }
}

/// Rapport des domaines d'un dépôt, en Markdown.
pub fn rapport(depot: &str, dependances: &[Dependance], transversaux: &[String]) -> String {
    let l = liens(dependances);
    let mut t = format!("# Domaines de {depot}, par tout ce qu'ils se prennent\n\n");
    let _ = writeln!(t, "## Cycles entre domaines, hors {}\n", transversaux.join(", "));
    section_cycles(&mut t, &l, transversaux, None);
    if !transversaux.is_empty() {
        let _ = writeln!(t, "\n## Cycles entre domaines, {} compris\n", transversaux.join(", "));
        section_cycles(&mut t, &l, &[], Some(transversaux));
    }

    let _ = writeln!(t, "\n## Ce que les domaines prennent aux modules transversaux\n");
    for x in transversaux {
        let clients: Vec<&BTreeMap<String, u32>> = l.iter().filter(|((_, b), _)| b == x).map(|(_, s)| s).collect();
        if clients.is_empty() {
            continue;
        }
        let mut pris: BTreeMap<String, u32> = BTreeMap::new();
        for s in clients.iter().flat_map(|c| c.keys()) {
            *pris.entry(s.clone()).or_default() += 1;
        }
        let mut pris: Vec<(String, u32)> = pris.into_iter().collect();
        pris.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let _ = writeln!(t, "- **{x}** : {} domaines en dépendent", clients.len());
        for (s, n) in pris.iter().take(DEMANDES) {
            let _ = writeln!(t, "  - `{s}` : {n}");
        }
    }

    let _ = writeln!(t, "\n## Cycles entre les sous-modules d'un domaine\n");
    for p in parents(dependances) {
        let li = liens_internes(dependances, &p);
        if !cycles(&li, &[]).is_empty() {
            let _ = writeln!(t, "### {p}\n");
            section_cycles(&mut t, &li, &[], None);
            t.push('\n');
        }
    }

    let _ = writeln!(t, "## Domaines les plus demandés\n");
    let mut demandes: BTreeMap<&String, usize> = BTreeMap::new();
    for (_, b) in l.keys() {
        *demandes.entry(b).or_default() += 1;
    }
    let mut demandes: Vec<(&String, usize)> = demandes.into_iter().collect();
    demandes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (m, n) in demandes.iter().take(DEMANDES) {
        let _ = writeln!(t, "- {m} : {n} domaines");
    }
    t
}

/// Lignes de `dependances.csv` : dépôt, module, module, symbole, essai, fois, où.
pub fn lignes_csv(depot: &str, dependances: &[Dependance]) -> Vec<Vec<String>> {
    dependances
        .iter()
        .map(|d| {
            vec![
                depot.to_string(),
                d.de.clone(),
                d.vers.clone(),
                d.symbole.clone(),
                d.test.to_string(),
                d.nombre.to_string(),
                format!("{}:{}", d.fichier, d.ligne),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Occurrence;

    fn d(de: &str, vers: &str, symbole: &str, test: bool) -> Dependance {
        let (de, vers, symbole) = (de.to_string(), vers.to_string(), symbole.to_string());
        Dependance { de, vers, symbole, test, nombre: 1, fichier: String::new(), ligne: 1 }
    }

    #[test]
    fn modules_des_fichiers() {
        assert_eq!(module("src/app/camera.rs").as_deref(), Some("app::camera"));
        assert_eq!(module("src/interface/mod.rs").as_deref(), Some("interface"));
        assert_eq!(module("src/lib.rs").as_deref(), Some(""));
        assert_eq!(module("tests/sante.rs"), None);
    }

    #[test]
    fn code_d_essai() {
        let t = "fn a() {}\n#[cfg(test)]\nmod essais;\n#[cfg(all(test, unix))]\nfn b() {}\n#[cfg(not(test))]\nfn c() {}\n\
                 impl X {\n    #[cfg(test)]\n    fn e() {}\n}\n";
        let mut e = Essais::default();
        e.visit_file(&syn::parse_file(t).unwrap());
        assert_eq!(e.modules, ["essais"]);
        assert!(!e.contient(0, 3) && e.contient(4, 3) && !e.contient(6, 3) && e.contient(9, 7));
        let m = BTreeSet::from(["app::essai".to_string()]);
        assert!(dans("app::essai", &m) && dans("app::essai::brest", &m) && !dans("app::essais", &m));
    }

    #[test]
    fn conditions_d_essai() {
        let essai = |t: &str| d_essai(attributs(&syn::parse_str::<Item>(&format!("{t} fn f() {{}}")).unwrap()));
        assert!(essai("#[test]") && essai("#[cfg(test)]") && essai("#[cfg(all(test, not(windows)))]"));
        assert!(!essai("#[cfg(any(test, unix))]") && !essai("#[cfg(not(test))]") && !essai("#[inline]"));
        assert!(!essai("#[cfg(feature = \"test\")]") && !essai("#[doc(test)]"));
    }

    #[test]
    fn cycle_par_les_types() {
        let v = [
            d("calques", "interface::barre", "Contenu", false),
            d("interface::gabarit", "calques", "Couche", false),
            d("app", "calques", "CalquesPlugin", false),
            d("calques", "app", "StateRes", false),
            d("sons", "calques", "Couche", false),
            d("calques", "sons", "essai", true),
        ];
        let t = ["app".to_string()];
        assert_eq!(cycles(&liens(&v), &t), [["calques", "interface"]]);
        assert_eq!(cycles(&liens(&v), &[]), [["app", "calques", "interface"]]);
        let r = rapport("x", &v, &t);
        assert!(r.contains("calques → interface : `Contenu` ; interface → calques : `Couche`"), "{r}");
        let (sans, avec) = r.split_once("## Cycles entre domaines, app compris").unwrap();
        assert!(sans.contains("**2 modules** : calques, interface"), "{r}");
        assert!(avec.contains("**3 modules** : app, calques, interface"), "{r}");
        assert!(avec.contains("app → calques : `CalquesPlugin` ; calques → app : `StateRes`"), "{r}");
        assert!(!avec.contains("calques → interface"), "{r}");
        assert!(r.contains("**app** : 1 domaines") && r.contains("`StateRes` : 1"), "{r}");
    }

    #[test]
    fn cycles_par_les_types_seuls() {
        let v = vec![d("a", "b", "T", false), d("b", "a", "U", false)];
        let d = Donnees { dependances: BTreeMap::from([("x".to_string(), v)]), ..Default::default() };
        assert_eq!(cycles_du_depot(&d, "x", &[]), [(PAR_TYPES, vec!["a".to_string(), "b".to_string()])]);
        assert!(cycles_du_depot(&d, "x", &["b".to_string()]).is_empty());
    }

    #[test]
    fn cycle_dans_un_domaine() {
        let v = [
            d("interface::fret", "interface::ordres", "A", false),
            d("interface::ordres::bulle", "interface::fret", "B", false),
            d("interface::fret", "interface", "Toast", false),
            d("interface", "interface::fret", "Fret", false),
        ];
        assert_eq!(tous_les_cycles(&v, &[]), [["interface::fret", "interface::ordres"]]);
    }

    #[test]
    fn dependances_d_un_index() {
        let s = |x: &str| format!("rust-analyzer cargo k 0.1.0 {x}");
        let occ = |ligne: u32, symbole: String, definition: bool| Occurrence {
            ligne,
            debut: 7,
            fin: 8,
            symbole,
            definition,
            englobe: None,
        };
        let doc = |fichier: &str, texte: &str, occurrences: Vec<Occurrence>| Document {
            fichier: fichier.into(),
            cible: None,
            texte: texte.into(),
            lignes: texte.lines().map(str::to_string).collect(),
            occurrences,
        };
        let index = IndexDepot::construire(vec![
            doc("src/a.rs", "struct T;\n", vec![occ(0, s("a/T#"), true)]),
            doc(
                "src/b.rs",
                "type X = T;\n#[cfg(test)]\ntype Y = T;\n",
                vec![occ(0, s("a/T#"), false), occ(0, s("a/"), false), occ(2, s("a/T#"), false)],
            ),
        ]);
        let v = extraire(&index);
        let vues: Vec<(&str, &str, &str, bool)> =
            v.iter().map(|x| (x.de.as_str(), x.vers.as_str(), x.symbole.as_str(), x.test)).collect();
        assert_eq!(vues, [("b", "a", "T", false), ("b", "a", "T", true)]);
    }
}
