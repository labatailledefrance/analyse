//! Graphe ECS : les systèmes Bevy, leur planification, et ce qu'ils lisent et écrivent.
//!
//! Dans Bevy, nos fonctions s'appellent peu entre elles : l'ordonnanceur lance chaque
//! système, et les systèmes communiquent par les composants, les ressources et les
//! messages qu'ils partagent, comme des services reliés par un bus. Le graphe d'appels ne
//! montre donc qu'une partie du flux ; celui-ci montre le reste, d'après le code source :
//!
//! - **systèmes** : chaque entrée des `add_systems` (planification, ensembles, `after`,
//!   `before`, `run_if`, rang dans une `chain`) et des `add_observer`, avec la fonction qui
//!   l'enregistre (le `build` d'un plugin, le plus souvent) ;
//! - **ensembles** : les `configure_sets` (ordre des phases) ;
//! - **accès** : les paramètres de chaque système (`Query`, `Res`, `ResMut`,
//!   `MessageReader`, `MessageWriter`, `Commands`…), avec la donnée touchée et le mode.
//!   Les types sont résolus par l'index de rust-analyzer ; un `SystemParam` dérivé est
//!   déplié champ par champ, un alias (`type AuSol = Query<…>`) par le type qu'il nomme.

use std::collections::{HashMap, HashSet};

use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Expr, FnArg, GenericArgument, PathArguments, Type};

use crate::index::{Arete, IndexDepot};

#[derive(Debug, Clone)]
pub struct Systeme {
    pub systeme: String,
    pub enregistre_par: Option<String>,
    pub planification: String,
    pub ensembles: Vec<String>,
    pub apres: Vec<String>,
    pub avant: Vec<String>,
    pub conditions: Vec<String>,
    pub chaine: Option<u32>,
    pub rang: Option<u32>,
    pub fichier: String,
    pub ligne: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Acces {
    pub systeme: String,
    pub donnee: String,
    pub genre: &'static str,
    pub mode: &'static str,
    pub optionnel: bool,
    pub parametre: String,
}

#[derive(Debug, Clone)]
pub struct Ensemble {
    pub planification: String,
    pub ensemble: String,
    pub chaine: Option<u32>,
    pub rang: Option<u32>,
    pub apres: Vec<String>,
    pub avant: Vec<String>,
    pub fichier: String,
    pub ligne: u32,
}

#[derive(Default)]
pub struct Ecs {
    pub systemes: Vec<Systeme>,
    pub acces: Vec<Acces>,
    pub ensembles: Vec<Ensemble>,
    /// `build` → système (genre `systeme`), pour le graphe d'appels.
    pub aretes: Vec<Arete>,
    /// Fichiers que syn n'a pas pu lire.
    pub illisibles: Vec<String>,
}

/// Position d'un nœud de syn : (ligne à partir de 0, colonne en caractères), comme l'index.
fn position(s: proc_macro2::Span) -> (u32, u32) {
    let p = s.start();
    (p.line.saturating_sub(1) as u32, p.column as u32)
}

/// Texte source d'un nœud, espaces resserrés.
fn texte(source: &str, n: &impl Spanned) -> String {
    let r = n.span().byte_range();
    let brut = source.get(r).unwrap_or("?");
    brut.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, Default)]
struct Entree {
    texte: String,
    position: Option<(u32, u32)>,
    ensembles: Vec<String>,
    apres: Vec<String>,
    avant: Vec<String>,
    conditions: Vec<String>,
    chaine: Option<u32>,
    rang: Option<u32>,
    ligne: u32,
}

struct AppelPlanif {
    methode: String,
    englobante: Option<(u32, u32)>,
    planification: String,
    entrees: Vec<Entree>,
    /// Positions des systèmes nommés dans un `after` ou un `before`.
    ordres: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Fichier {
    appels: Vec<AppelPlanif>,
    fonctions: Vec<((u32, u32), syn::Signature)>,
    structs: Vec<((u32, u32), Vec<Type>)>,
    /// Alias de type : `type Lue = (…)`.
    alias: Vec<((u32, u32), Type)>,
}

struct Visiteur<'a> {
    source: &'a str,
    pile: Vec<(u32, u32)>,
    sortie: Fichier,
    chaines: &'a mut u32,
    ordres: Vec<(u32, u32)>,
}

impl Visiteur<'_> {
    fn entree(&self, e: &Expr, ident: Option<proc_macro2::Span>) -> Entree {
        let p = ident.map(position);
        Entree { texte: texte(self.source, e), position: p, ligne: position(e.span()).0 + 1, ..Entree::default() }
    }

    /// Entrées d'une configuration de systèmes ou d'ensembles.
    fn configs(&mut self, e: &Expr) -> Vec<Entree> {
        match e {
            Expr::Path(p) => vec![self.entree(e, p.path.segments.last().map(|s| s.ident.span()))],
            Expr::Tuple(t) => t.elems.iter().flat_map(|x| self.configs(x)).collect(),
            Expr::Paren(p) => self.configs(&p.expr),
            Expr::Group(g) => self.configs(&g.expr),
            Expr::Reference(r) => self.configs(&r.expr),
            Expr::MethodCall(m) => {
                let mut v = self.configs(&m.receiver);
                let args: Vec<String> = m.args.iter().map(|a| texte(self.source, a)).collect();
                let methode = m.method.to_string();
                if methode.starts_with("after") || methode.starts_with("before") {
                    for a in &m.args {
                        if let Expr::Path(p) = a
                            && let Some(seg) = p.path.segments.last()
                        {
                            self.ordres.push(position(seg.ident.span()));
                        }
                    }
                }
                match methode.as_str() {
                    "in_set" => v.iter_mut().for_each(|x| x.ensembles.extend(args.iter().cloned())),
                    "after" | "after_ignore_deferred" => {
                        v.iter_mut().for_each(|x| x.apres.extend(args.iter().cloned()))
                    }
                    "before" | "before_ignore_deferred" => {
                        v.iter_mut().for_each(|x| x.avant.extend(args.iter().cloned()))
                    }
                    "run_if" | "distributive_run_if" => {
                        v.iter_mut().for_each(|x| x.conditions.extend(args.iter().cloned()))
                    }
                    "chain" | "chain_ignore_deferred" => {
                        *self.chaines += 1;
                        let id = *self.chaines;
                        for (rang, x) in v.iter_mut().enumerate() {
                            if x.chaine.is_none() {
                                x.chaine = Some(id);
                                x.rang = Some(rang as u32);
                            }
                        }
                    }
                    _ => {}
                }
                v
            }
            Expr::Call(c) => match &*c.func {
                Expr::Path(p) => vec![self.entree(e, p.path.segments.last().map(|s| s.ident.span()))],
                _ => vec![self.entree(e, None)],
            },
            _ => vec![self.entree(e, None)],
        }
    }
}

impl<'ast> Visit<'ast> for Visiteur<'_> {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        let p = position(f.sig.ident.span());
        self.sortie.fonctions.push((p, f.sig.clone()));
        self.pile.push(p);
        syn::visit::visit_item_fn(self, f);
        self.pile.pop();
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        let p = position(f.sig.ident.span());
        self.sortie.fonctions.push((p, f.sig.clone()));
        self.pile.push(p);
        syn::visit::visit_impl_item_fn(self, f);
        self.pile.pop();
    }

    fn visit_item_struct(&mut self, s: &'ast syn::ItemStruct) {
        let champs = s.fields.iter().map(|c| c.ty.clone()).collect();
        self.sortie.structs.push((position(s.ident.span()), champs));
        syn::visit::visit_item_struct(self, s);
    }

    fn visit_item_type(&mut self, t: &'ast syn::ItemType) {
        self.sortie.alias.push((position(t.ident.span()), (*t.ty).clone()));
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        let methode = m.method.to_string();
        let args: Vec<&Expr> = m.args.iter().collect();
        let (planification, config) = match (methode.as_str(), args.as_slice()) {
            ("add_systems" | "configure_sets", [p, c]) => (Some(texte(self.source, *p)), Some(*c)),
            ("add_systems" | "configure_sets", [c]) => {
                (Some(format!("{}?", texte(self.source, &*m.receiver))), Some(*c))
            }
            ("add_observer", [c]) => (Some("observateur".to_string()), Some(*c)),
            _ => (None, None),
        };
        if let (Some(planification), Some(config)) = (planification, config) {
            let entrees = self.configs(config);
            let ordres = std::mem::take(&mut self.ordres);
            self.sortie.appels.push(AppelPlanif {
                methode,
                englobante: self.pile.last().copied(),
                planification,
                entrees,
                ordres,
            });
        }
        syn::visit::visit_expr_method_call(self, m);
    }
}

fn lire_fichier(source: &str, chaines: &mut u32) -> Option<Fichier> {
    let arbre = syn::parse_file(source).ok()?;
    let mut v = Visiteur { source, pile: Vec::new(), sortie: Fichier::default(), chaines, ordres: Vec::new() };
    v.visit_file(&arbre);
    Some(v.sortie)
}

/// Arguments de type d'un segment : `Query<A, B>` → [A, B].
fn generiques(seg: &syn::PathSegment) -> Vec<&Type> {
    match &seg.arguments {
        PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|g| match g {
                GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Classement des paramètres d'un système.
struct Classeur<'a> {
    index: &'a IndexDepot,
    fichiers: &'a [Option<Fichier>],
    /// Types dérivant `SystemParam` : chemin → (document, position du nom).
    params: &'a HashMap<String, (usize, (u32, u32))>,
    /// Alias de type du dépôt : chemin → (document, type nommé).
    alias: &'a HashMap<String, (usize, &'a Type)>,
    document: usize,
    systeme: String,
    parametre: String,
    sortie: Vec<Acces>,
}

impl<'a> Classeur<'a> {
    fn source(&self) -> &str {
        &self.index.documents[self.document].texte
    }

    /// Chemin d'un type d'après l'index, paramètres de type compris ; texte sinon.
    fn donnee(&self, t: &Type) -> String {
        if let Type::Path(p) = t
            && let Some(seg) = p.path.segments.last()
        {
            let (l, c) = position(seg.ident.span());
            if let Some(chemin) =
                self.index.symbole_a(self.document, l, c).and_then(|s| self.index.chemin(s, self.document))
            {
                let g = generiques(seg);
                if g.is_empty() {
                    return chemin;
                }
                let args: Vec<String> = g.iter().map(|x| texte(self.source(), *x)).collect();
                return format!("{chemin}<{}>", args.join(", "));
            }
        }
        texte(self.source(), t)
    }

    fn noter(&mut self, donnee: String, genre: &'static str, mode: &'static str, optionnel: bool) {
        let a =
            Acces { systeme: self.systeme.clone(), donnee, genre, mode, optionnel, parametre: self.parametre.clone() };
        if !self.sortie.contains(&a) {
            self.sortie.push(a);
        }
    }

    fn param(&mut self, t: &Type, optionnel: bool, profondeur: u32) {
        match t {
            Type::Reference(r) => {
                if let Type::Path(p) = &*r.elem
                    && p.path.segments.last().is_some_and(|s| s.ident == "World")
                {
                    let mode = if r.mutability.is_some() { "exclusif" } else { "lecture" };
                    self.noter("World".into(), "monde", mode, optionnel);
                } else {
                    let d = texte(self.source(), t);
                    self.noter(d, "autre", "autre", optionnel);
                }
            }
            Type::Tuple(tu) => tu.elems.iter().for_each(|e| self.param(e, optionnel, profondeur)),
            Type::Paren(p) => self.param(&p.elem, optionnel, profondeur),
            Type::Group(g) => self.param(&g.elem, optionnel, profondeur),
            Type::Path(p) => {
                let Some(seg) = p.path.segments.last() else { return };
                let g = generiques(seg);
                let premier = g.first().copied();
                let nom = seg.ident.to_string();
                match (nom.as_str(), premier) {
                    ("Query" | "Single" | "Populated", Some(d)) => {
                        self.donnees(d, optionnel);
                        if let Some(f) = g.get(1) {
                            self.filtres(f);
                        }
                    }
                    ("Res" | "NonSend", Some(r)) => self.noter(self.donnee(r), "ressource", "lecture", optionnel),
                    ("ResMut" | "NonSendMut", Some(r)) => {
                        self.noter(self.donnee(r), "ressource", "ecriture", optionnel)
                    }
                    ("Option", Some(x)) => self.param(x, true, profondeur),
                    ("MessageReader" | "EventReader", Some(m)) => {
                        self.noter(self.donnee(m), "message", "lecture", optionnel)
                    }
                    ("MessageWriter" | "EventWriter", Some(m)) => {
                        self.noter(self.donnee(m), "message", "ecriture", optionnel)
                    }
                    ("MessageMutator" | "EventMutator", Some(m)) => {
                        self.noter(self.donnee(m), "message", "modification", optionnel)
                    }
                    ("On" | "Trigger", Some(e)) => self.noter(self.donnee(e), "evenement", "declencheur", optionnel),
                    ("Commands" | "ParallelCommands", _) => {
                        self.noter("Commands".into(), "commandes", "structure", optionnel)
                    }
                    ("Local", Some(l)) => {
                        let d = texte(self.source(), l);
                        self.noter(d, "local", "local", optionnel)
                    }
                    ("ParamSet", Some(x)) => self.param(x, optionnel, profondeur),
                    ("In" | "InRef" | "InMut", _) => {
                        let d = texte(self.source(), t);
                        self.noter(d, "entree", "entree", optionnel)
                    }
                    ("Gizmos", _) => self.noter("Gizmos".into(), "rendu", "ecriture", optionnel),
                    _ => {
                        if !self.deplier(t, |c, nomme| c.param(nomme, optionnel, profondeur)) {
                            self.param_derive(t, optionnel, profondeur);
                        }
                    }
                }
            }
            _ => {
                let d = texte(self.source(), t);
                self.noter(d, "autre", "autre", optionnel);
            }
        }
    }

    /// Type que nomme l'alias `t`, et le document où il est écrit.
    fn alias(&self, t: &Type) -> Option<(usize, &'a Type)> {
        let chemin = self.donnee(t);
        self.alias.get(chemin.split('<').next().unwrap_or(&chemin)).copied()
    }

    /// Classe par `classer` ce que nomme l'alias `t`, là où il est écrit ; faux si `t` n'en est pas un.
    fn deplier(&mut self, t: &Type, classer: impl FnOnce(&mut Self, &'a Type)) -> bool {
        let Some((document, nomme)) = self.alias(t) else { return false };
        let ancien = std::mem::replace(&mut self.document, document);
        classer(self, nomme);
        self.document = ancien;
        true
    }

    /// `SystemParam` dérivé : ses champs, dans le document qui le définit.
    fn param_derive(&mut self, t: &Type, optionnel: bool, profondeur: u32) {
        let chemin = self.donnee(t);
        let base = chemin.split('<').next().unwrap_or(&chemin).to_string();
        if profondeur < 4
            && let Some(&(doc, pos)) = self.params.get(&base)
            && let Some(f) = &self.fichiers[doc]
            && let Some((_, champs)) = f.structs.iter().find(|(p, _)| *p == pos)
        {
            let ancien = self.document;
            self.document = doc;
            for c in champs {
                self.param(c, optionnel, profondeur + 1);
            }
            self.document = ancien;
            return;
        }
        self.noter(chemin, "autre", "autre", optionnel);
    }

    /// Données d'une requête : `&T`, `&mut T`, `Option<…>`, `Has<T>`, tuples…
    fn donnees(&mut self, d: &Type, optionnel: bool) {
        match d {
            Type::Reference(r) => {
                let mode = if r.mutability.is_some() { "ecriture" } else { "lecture" };
                let x = self.donnee(&r.elem);
                self.noter(x, "composant", mode, optionnel);
            }
            Type::Tuple(t) => t.elems.iter().for_each(|e| self.donnees(e, optionnel)),
            Type::Paren(p) => self.donnees(&p.elem, optionnel),
            Type::Path(p) => {
                let Some(seg) = p.path.segments.last() else { return };
                let g = generiques(seg);
                match (seg.ident.to_string().as_str(), g.first().copied()) {
                    ("Option", Some(x)) => self.donnees(x, true),
                    ("Has", Some(x)) => self.noter(self.donnee(x), "composant", "existence", optionnel),
                    ("Ref", Some(x)) => self.noter(self.donnee(x), "composant", "lecture", optionnel),
                    ("Mut", Some(x)) => self.noter(self.donnee(x), "composant", "ecriture", optionnel),
                    ("AnyOf", Some(x)) => self.donnees(x, true),
                    ("Entity" | "NameOrEntity", _) => {}
                    ("EntityRef", _) => self.noter("*".into(), "composant", "lecture", optionnel),
                    ("EntityMut", _) => self.noter("*".into(), "composant", "ecriture", optionnel),
                    _ => {
                        if !self.deplier(d, |c, nomme| c.donnees(nomme, optionnel)) {
                            self.noter(self.donnee(d), "composant", "autre", optionnel);
                        }
                    }
                }
            }
            _ => {
                let x = texte(self.source(), d);
                self.noter(x, "composant", "autre", optionnel);
            }
        }
    }

    /// Filtres d'une requête : `With<T>`, `Without<T>`, `Changed<T>`, `Or<…>`…
    fn filtres(&mut self, f: &Type) {
        match f {
            Type::Tuple(t) => t.elems.iter().for_each(|e| self.filtres(e)),
            Type::Paren(p) => self.filtres(&p.elem),
            Type::Path(p) => {
                let Some(seg) = p.path.segments.last() else { return };
                let g = generiques(seg);
                match (seg.ident.to_string().as_str(), g.first().copied()) {
                    ("With", Some(x)) => self.noter(self.donnee(x), "composant", "avec", false),
                    ("Without", Some(x)) => self.noter(self.donnee(x), "composant", "sans", false),
                    ("Changed" | "Added" | "Spawned", Some(x)) => {
                        self.noter(self.donnee(x), "composant", "change", false)
                    }
                    ("Or", Some(x)) => self.filtres(x),
                    _ => {
                        self.deplier(f, |c, nomme| c.filtres(nomme));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Graphe ECS d'un dépôt indexé.
pub fn extraire(index: &IndexDepot) -> Ecs {
    let mut ecs = Ecs::default();
    let mut chaines = 0;
    let fichiers: Vec<Option<Fichier>> = index
        .documents
        .iter()
        .map(|d| {
            let f = lire_fichier(&d.texte, &mut chaines);
            if f.is_none() {
                ecs.illisibles.push(d.fichier.clone());
            }
            f
        })
        .collect();
    let params: HashMap<String, (usize, (u32, u32))> = index
        .types
        .iter()
        .filter(|t| t.derives.iter().any(|d| d == "SystemParam"))
        .map(|t| (t.chemin.clone(), (t.document, t.position)))
        .collect();

    let alias: HashMap<String, (usize, &Type)> = fichiers
        .iter()
        .enumerate()
        .flat_map(|(i, f)| f.iter().flat_map(move |f| f.alias.iter().map(move |(p, t)| (i, *p, t))))
        .filter_map(|(i, (l, c), t)| Some((index.chemin(index.symbole_a(i, l, c)?, i)?, (i, t))))
        .collect();

    let mut classes = HashSet::new();
    for (i, f) in fichiers.iter().enumerate() {
        let Some(f) = f else { continue };
        let fichier = &index.documents[i].fichier;
        for a in &f.appels {
            let enregistre_par =
                a.englobante.and_then(|(l, c)| index.symbole_a(i, l, c)).and_then(|s| index.chemin(s, i));
            // `after(f)`, `before(f)` : contrainte d'ordre, pas un appel.
            if let Some(p) = &enregistre_par {
                for &(l, c) in &a.ordres {
                    if let Some(cible) = index.symbole_a(i, l, c).and_then(|s| index.chemin(s, i)) {
                        ecs.aretes.push(Arete {
                            appelant: p.clone(),
                            appele: cible,
                            genre: "ordre",
                            nombre: 1,
                            fichier: fichier.clone(),
                            ligne: l + 1,
                        });
                    }
                }
            }
            for e in &a.entrees {
                let symbole = e.position.and_then(|(l, c)| index.symbole_a(i, l, c));
                let nom = symbole.and_then(|s| index.chemin(s, i)).unwrap_or_else(|| e.texte.clone());
                if a.methode == "configure_sets" {
                    ecs.ensembles.push(Ensemble {
                        planification: a.planification.clone(),
                        ensemble: nom,
                        chaine: e.chaine,
                        rang: e.rang,
                        apres: e.apres.clone(),
                        avant: e.avant.clone(),
                        fichier: fichier.clone(),
                        ligne: e.ligne,
                    });
                    continue;
                }
                ecs.systemes.push(Systeme {
                    systeme: nom.clone(),
                    enregistre_par: enregistre_par.clone(),
                    planification: a.planification.clone(),
                    ensembles: e.ensembles.clone(),
                    apres: e.apres.clone(),
                    avant: e.avant.clone(),
                    conditions: e.conditions.clone(),
                    chaine: e.chaine,
                    rang: e.rang,
                    fichier: fichier.clone(),
                    ligne: e.ligne,
                });
                let Some(symbole) = symbole else { continue };
                if let Some(p) = &enregistre_par {
                    ecs.aretes.push(Arete {
                        appelant: p.clone(),
                        appele: nom.clone(),
                        genre: "systeme",
                        nombre: 1,
                        fichier: fichier.clone(),
                        ligne: e.ligne,
                    });
                }
                if !classes.insert(nom.clone()) {
                    continue;
                }
                // Signature du système, là où il est défini.
                let Some((doc, l, c)) = index.definition(symbole) else { continue };
                let Some(Some(fd)) = fichiers.get(doc) else { continue };
                let Some((_, sig)) = fd.fonctions.iter().find(|(p, _)| *p == (l, c)) else { continue };
                let mut classeur = Classeur {
                    index,
                    fichiers: &fichiers,
                    params: &params,
                    alias: &alias,
                    document: doc,
                    systeme: nom.clone(),
                    parametre: String::new(),
                    sortie: Vec::new(),
                };
                for arg in &sig.inputs {
                    if let FnArg::Typed(pt) = arg {
                        classeur.parametre = texte(&index.documents[doc].texte, &pt.pat);
                        classeur.param(&pt.ty, false, 0);
                    }
                }
                ecs.acces.extend(classeur.sortie);
            }
        }
    }
    ecs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Document, Occurrence};

    #[test]
    fn planification() {
        let source = r#"
impl Plugin for P {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, (a, b.after(a)).chain().in_set(Phase::Decision).run_if(actif))
            .configure_sets(FixedUpdate, (Phase::Entrees, Phase::Decision).chain())
            .add_observer(quand);
    }
}
fn a(q: Query<&mut T>) {}
"#;
        let mut n = 0;
        let f = lire_fichier(source, &mut n).unwrap();
        assert_eq!(f.fonctions.len(), 2);
        assert_eq!(f.appels.len(), 3);
        let s = &f.appels.iter().find(|a| a.methode == "add_systems").unwrap();
        assert_eq!(s.planification, "FixedUpdate");
        assert_eq!(s.englobante, Some((2, 7)));
        let noms: Vec<&str> = s.entrees.iter().map(|e| e.texte.as_str()).collect();
        assert_eq!(noms, ["a", "b"]);
        assert_eq!(s.entrees[1].apres, ["a"]);
        assert_eq!(s.entrees[1].rang, Some(1));
        assert_eq!(s.entrees[0].ensembles, ["Phase::Decision"]);
        assert_eq!(s.entrees[0].conditions, ["actif"]);
        assert_eq!(s.entrees[0].position, Some((3, 38)));
        let o = &f.appels.iter().find(|a| a.methode == "add_observer").unwrap();
        assert_eq!(o.planification, "observateur");
        let c = &f.appels.iter().find(|a| a.methode == "configure_sets").unwrap();
        assert_eq!(c.entrees[1].rang, Some(1));
    }

    /// Document dont chaque mot de `noms` a une occurrence ; ceux de `definis` y sont définis.
    fn document(fichier: &str, texte: &str, noms: &[&str], definis: &[&str]) -> Document {
        let lignes: Vec<String> = texte.lines().map(str::to_string).collect();
        let mut occurrences = Vec::new();
        for (l, ligne) in lignes.iter().enumerate() {
            for nom in noms {
                for (c, _) in ligne.match_indices(nom) {
                    let entier = |x: Option<char>| x.is_none_or(|x| !x.is_alphanumeric());
                    if !entier(ligne[..c].chars().next_back()) || !entier(ligne[c + nom.len()..].chars().next()) {
                        continue;
                    }
                    let suffixe = if nom.starts_with(char::is_lowercase) { "()." } else { "#" };
                    let definition = definis.contains(nom) && !ligne.contains("add_systems");
                    occurrences.push(Occurrence {
                        ligne: l as u32,
                        debut: c as u32,
                        fin: (c + nom.len()) as u32,
                        symbole: format!("rust-analyzer cargo jeu 0.1.0 {nom}{suffixe}"),
                        definition: definition && ligne.contains(&format!(" {nom}")),
                        englobe: None,
                    });
                }
            }
        }
        Document { fichier: fichier.into(), cible: None, texte: texte.into(), lignes, occurrences }
    }

    /// Un alias, même écrit dans un autre fichier, ne cache ni les lectures ni les écritures d'un système.
    #[test]
    fn alias_deplies() {
        let types = "pub type Lue = (&'static Vie, &'static mut Feu);\npub type Changees = Changed<Vie>;\n\
                     pub type AuSol<'w, 's> = Query<'w, 's, Lue, Changees>;\n";
        let systemes = "fn build(app: &mut App) {\n    app.add_systems(Update, (tirer, viser));\n}\n\
                        fn tirer(q: AuSol) {}\nfn viser(q: Query<Lue, Without<Mort>>) {}\n";
        let noms = ["Vie", "Feu", "Mort", "Lue", "Changees", "AuSol", "build", "tirer", "viser"];
        let index = IndexDepot::construire(vec![
            document("src/types.rs", types, &noms, &["Lue", "Changees", "AuSol"]),
            document("src/lib.rs", systemes, &noms, &["build", "tirer", "viser"]),
        ]);
        let ecs = extraire(&index);
        let acces = |systeme: &str| -> Vec<(&str, &str)> {
            ecs.acces.iter().filter(|a| a.systeme == systeme).map(|a| (a.donnee.as_str(), a.mode)).collect()
        };
        assert_eq!(acces("jeu::tirer"), [("jeu::Vie", "lecture"), ("jeu::Feu", "ecriture"), ("jeu::Vie", "change")]);
        assert_eq!(acces("jeu::viser"), [("jeu::Vie", "lecture"), ("jeu::Feu", "ecriture"), ("jeu::Mort", "sans")]);
    }
}
