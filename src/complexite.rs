//! Complexité des fonctions, lue dans l'arbre de syntaxe, sans compiler.
//!
//! - **Cyclomatique** (McCabe) : 1 plus le nombre de décisions (`if`, `for`, `while`,
//!   `let … else`, branches d'un `match` au-delà de la première, gardes, `&&`, `||`) : les cas
//!   qu'un essai complet devrait passer. Un `match` plat de soixante messages y pèse soixante.
//! - **Cognitive** (SonarSource) : l'effort de lecture. Chaque rupture du fil compte un, plus
//!   la profondeur où elle se trouve ; un `match` compte une fois quel que soit le nombre de ses
//!   branches, une suite de `&&` aussi. C'est elle qui dit quelle fonction découper.
//! - **Imbrication** : la plus grande profondeur atteinte.
//!
//! `?` ne compte pas : l'erreur remonte sans que la lecture s'arrête. Une fermeture compte avec la
//! fonction qui la contient, une fonction locale à part. Le contenu d'une macro (`matches!`,
//! `assert!`…) échappe à syn.

use std::collections::HashMap;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, Type};

use crate::index::{IndexDepot, position};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Complexite {
    pub cyclomatique: u32,
    pub cognitive: u32,
    pub imbrication: u32,
}

/// Une fonction d'un fichier, mesurée.
#[derive(Debug, Clone)]
pub struct Mesuree {
    /// Chemin dans le fichier : modules, type, fonction (`tests::simple`, `Vue::monde`).
    pub nom: String,
    /// Position du nom, comme dans l'index.
    pub position: (u32, u32),
    /// Du nom à l'accolade fermante, lignes à partir de 1.
    pub lignes: (usize, usize),
    pub complexite: Complexite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Logique {
    Et,
    Ou,
}

/// Ce qu'on sait de la fonction en cours de lecture.
#[derive(Default)]
struct Cadre {
    mesure: Complexite,
    profondeur: u32,
    /// Opérateur logique dont l'expression lue est un membre.
    logique: Option<Logique>,
}

#[derive(Default)]
struct Visiteur {
    chemin: Vec<String>,
    cadre: Cadre,
    sortie: Vec<Mesuree>,
}

impl Visiteur {
    fn fonction(&mut self, sig: &syn::Signature, entiere: Span, visiter: impl FnOnce(&mut Self)) {
        let dehors = std::mem::take(&mut self.cadre);
        self.nomme(sig.ident.to_string(), |v| {
            visiter(v);
            let mesure = Complexite { cyclomatique: v.cadre.mesure.cyclomatique + 1, ..v.cadre.mesure };
            v.sortie.push(Mesuree {
                nom: v.chemin.join("::"),
                position: position(sig.ident.span()),
                lignes: (sig.ident.span().start().line, entiere.end().line),
                complexite: mesure,
            });
        });
        self.cadre = dehors;
    }

    /// Visite sous un nom de plus dans le chemin.
    fn nomme(&mut self, nom: String, visiter: impl FnOnce(&mut Self)) {
        self.chemin.push(nom);
        visiter(self);
        self.chemin.pop();
    }

    /// Visite un niveau plus profond.
    fn dedans(&mut self, visiter: impl FnOnce(&mut Self)) {
        self.cadre.profondeur += 1;
        self.cadre.mesure.imbrication = self.cadre.mesure.imbrication.max(self.cadre.profondeur);
        visiter(self);
        self.cadre.profondeur -= 1;
    }

    /// Une rupture du fil de lecture, à la profondeur courante.
    fn rupture(&mut self) {
        self.cadre.mesure.cognitive += 1 + self.cadre.profondeur;
    }

    fn decisions(&mut self, nombre: usize) {
        self.cadre.mesure.cyclomatique += nombre as u32;
    }

    /// Un `if` ; `suite` : celui d'un `else if`, lu dans la foulée du précédent.
    fn si(&mut self, e: &syn::ExprIf, suite: bool) {
        self.decisions(1);
        if suite {
            self.cadre.mesure.cognitive += 1;
        } else {
            self.rupture();
        }
        self.visit_expr(&e.cond);
        self.dedans(|v| v.visit_block(&e.then_branch));
        match e.else_branch.as_ref().map(|(_, sinon)| &**sinon) {
            Some(Expr::If(i)) => self.si(i, true),
            Some(sinon) => {
                self.cadre.mesure.cognitive += 1;
                self.dedans(|v| v.visit_expr(sinon));
            }
            None => {}
        }
    }
}

/// Nom d'un type : le dernier segment de son chemin.
fn nom_du_type(t: &Type) -> String {
    match t {
        Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
        Type::Reference(r) => nom_du_type(&r.elem),
        _ => "_".into(),
    }
}

impl<'ast> Visit<'ast> for Visiteur {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        self.nomme(m.ident.to_string(), |v| visit::visit_item_mod(v, m));
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        self.nomme(t.ident.to_string(), |v| visit::visit_item_trait(v, t));
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        self.nomme(nom_du_type(&i.self_ty), |v| visit::visit_item_impl(v, i));
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.fonction(&f.sig, f.span(), |v| visit::visit_item_fn(v, f));
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.fonction(&f.sig, f.span(), |v| visit::visit_impl_item_fn(v, f));
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        self.fonction(&f.sig, f.span(), |v| visit::visit_trait_item_fn(v, f));
    }

    fn visit_expr(&mut self, e: &'ast Expr) {
        let logique = match e {
            Expr::Binary(b) => match b.op {
                BinOp::And(_) => Some(Logique::Et),
                BinOp::Or(_) => Some(Logique::Ou),
                _ => None,
            },
            // Des parenthèses ne coupent pas une suite.
            Expr::Paren(_) | Expr::Group(_) => self.cadre.logique,
            _ => None,
        };
        if matches!(e, Expr::Binary(_)) && logique.is_some() {
            self.decisions(1);
            if self.cadre.logique != logique {
                self.cadre.mesure.cognitive += 1;
            }
        }
        let autour = std::mem::replace(&mut self.cadre.logique, logique);
        visit::visit_expr(self, e);
        self.cadre.logique = autour;
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.si(e, false);
    }

    fn visit_local_init(&mut self, i: &'ast syn::LocalInit) {
        self.visit_expr(&i.expr);
        if let Some((_, sinon)) = &i.diverge {
            self.decisions(1);
            self.rupture();
            self.dedans(|v| v.visit_expr(sinon));
        }
    }

    fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
        self.decisions(m.arms.len().saturating_sub(1));
        self.rupture();
        self.visit_expr(&m.expr);
        self.dedans(|v| m.arms.iter().for_each(|a| v.visit_arm(a)));
    }

    fn visit_pat_guard(&mut self, g: &'ast syn::PatGuard) {
        self.decisions(1);
        self.cadre.mesure.cognitive += 1;
        visit::visit_pat_guard(self, g);
    }

    fn visit_expr_for_loop(&mut self, b: &'ast syn::ExprForLoop) {
        self.decisions(1);
        self.rupture();
        self.visit_expr(&b.expr);
        self.dedans(|v| v.visit_block(&b.body));
    }

    fn visit_expr_while(&mut self, b: &'ast syn::ExprWhile) {
        self.decisions(1);
        self.rupture();
        self.visit_expr(&b.cond);
        self.dedans(|v| v.visit_block(&b.body));
    }

    fn visit_expr_loop(&mut self, b: &'ast syn::ExprLoop) {
        self.rupture();
        self.dedans(|v| v.visit_block(&b.body));
    }

    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        self.dedans(|v| visit::visit_expr_closure(v, c));
    }

    fn visit_expr_break(&mut self, b: &'ast syn::ExprBreak) {
        self.cadre.mesure.cognitive += u32::from(b.label.is_some());
        visit::visit_expr_break(self, b);
    }

    fn visit_expr_continue(&mut self, c: &'ast syn::ExprContinue) {
        self.cadre.mesure.cognitive += u32::from(c.label.is_some());
    }
}

/// Fonctions d'un fichier Rust, mesurées ; aucune si syn ne lit pas le fichier.
pub fn lire(source: &str) -> Vec<Mesuree> {
    let Ok(arbre) = syn::parse_file(source) else { return Vec::new() };
    let mut v = Visiteur::default();
    v.visit_file(&arbre);
    v.sortie
}

/// Complexité de chaque fonction de l'index, par son chemin. Une fonction faite par une macro
/// n'en a pas.
pub fn relever(index: &IndexDepot) -> Vec<(String, Complexite)> {
    let documents: Vec<HashMap<(u32, u32), Complexite>> = index
        .documents
        .iter()
        .map(|d| lire(&d.texte).into_iter().map(|m| (m.position, m.complexite)).collect())
        .collect();
    index.fonctions.iter().filter_map(|f| Some((f.chemin.clone(), *documents[f.document].get(&f.position)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (cyclomatique, cognitive, imbrication) de la seule fonction de `source`.
    fn mesure(source: &str) -> (u32, u32, u32) {
        let v = lire(source);
        assert_eq!(v.len(), 1, "{v:?}");
        let c = v[0].complexite;
        (c.cyclomatique, c.cognitive, c.imbrication)
    }

    #[test]
    fn sans_decision() {
        assert_eq!(mesure("fn f(x: u32) -> u32 { x + 1 }"), (1, 0, 0));
        assert_eq!(mesure("fn f() -> R { a()?; b()?; Ok(()) }"), (1, 0, 0));
    }

    #[test]
    fn suite_de_si() {
        // Un `if`, un `else if`, un `else` : trois ruptures, deux décisions.
        assert_eq!(mesure("fn f() { if a { x() } else if b { y() } else { z() } }"), (3, 3, 1));
    }

    #[test]
    fn imbrication_plus_chere() {
        // for (1), if (2), if (3).
        assert_eq!(mesure("fn f() { for x in v { if a { if b { y() } } } }"), (4, 6, 3));
        // Les mêmes à plat : un de chaque.
        assert_eq!(mesure("fn f() { for x in v { y() } if a { y() } if b { y() } }"), (4, 3, 1));
    }

    #[test]
    fn aiguillage_plat() {
        assert_eq!(mesure("fn f() { match x { A => a(), B => b(), C if c => c(), _ => {} } }"), (5, 2, 1));
    }

    #[test]
    fn suites_logiques() {
        assert_eq!(mesure("fn f() -> bool { a && b && (c && d) }"), (4, 1, 0));
        assert_eq!(mesure("fn f() -> bool { a && b || c }"), (3, 2, 0));
        // L'argument d'un appel commence une autre suite.
        assert_eq!(mesure("fn f() -> bool { a && g(b && c) }"), (3, 2, 0));
        assert_eq!(mesure("fn f() { if let Some(x) = y && x > 1 { z() } }"), (3, 2, 1));
    }

    #[test]
    fn sorties_anticipees() {
        assert_eq!(mesure("fn f() { let Some(x) = y else { return }; g(x) }"), (2, 1, 1));
        assert_eq!(mesure("fn f() { 'a: loop { loop { break 'a } } }"), (1, 4, 2));
    }

    #[test]
    fn fermetures_et_fonctions_locales() {
        assert_eq!(mesure("fn f() { v.map(|x| if x { 1 } else { 2 }) }"), (2, 3, 2));
        let v = lire("impl T for X<u8> { fn f() { fn g() { if a { b() } } g() } }\nmod m { fn h() {} }");
        let noms: Vec<(&str, u32)> = v.iter().map(|m| (m.nom.as_str(), m.complexite.cognitive)).collect();
        assert_eq!(noms, [("X::f::g", 1), ("X::f", 0), ("m::h", 0)]);
    }

    #[test]
    fn positions_et_lignes() {
        let v = lire("/// Doc.\npub fn f() {\n    g()\n}\n");
        assert_eq!(v[0].position, (1, 7));
        assert_eq!(v[0].lignes, (2, 4));
        assert!(lire("fn f( {").is_empty());
    }
}
