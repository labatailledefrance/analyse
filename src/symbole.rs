//! Symboles SCIP de rust-analyzer, traduits en chemins lisibles.
//!
//! Un symbole SCIP s'écrit `<outil> <gestionnaire> <paquet> <version> <descripteurs>`, par
//! exemple `rust-analyzer cargo beta1-server 0.1.0 zombies/impl#[ZombiesPlugin][Plugin]build().`.
//! Son chemin est `beta1_server::zombies::<ZombiesPlugin as Plugin>::build`. Le chemin ne
//! porte pas la version : c'est la clé commune de toute la base. Une référence du serveur à
//! `beta1_common::geo::Pos` rejoint ainsi la définition relevée dans l'index de
//! `beta1-common`, comme une jointure sur un nom DNS plutôt que sur une adresse.

/// Un descripteur, c'est-à-dire un maillon du chemin d'un symbole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Descripteur {
    /// Module : `nom/`.
    Espace(String),
    /// Type, trait ou bloc `impl` : `nom#`.
    Type(String),
    /// Champ, constante, variante : `nom.`.
    Terme(String),
    /// Fonction ou méthode : `nom().`, `nom(+1).`.
    Methode(String),
    /// Paramètre de type, ou type d'un bloc `impl` : `[nom]`.
    ParamType(String),
    /// Paramètre : `(nom)`.
    Param(String),
    /// Derive, attribut : `nom:`.
    Meta(String),
    /// Macro : `nom!`.
    Macro(String),
}

/// Symbole global (les symboles `local N` n'en sont pas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbole {
    pub paquet: String,
    pub descripteurs: Vec<Descripteur>,
}

/// Nature d'un symbole, d'après son dernier descripteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Genre {
    Fonction,
    Methode,
    Type,
    Module,
    Terme,
    Meta,
    Macro,
    Autre,
}

impl Genre {
    pub fn texte(self) -> &'static str {
        match self {
            Genre::Fonction => "fonction",
            Genre::Methode => "methode",
            Genre::Type => "type",
            Genre::Module => "module",
            Genre::Terme => "terme",
            Genre::Meta => "meta",
            Genre::Macro => "macro",
            Genre::Autre => "autre",
        }
    }

    pub fn est_fonction(self) -> bool {
        matches!(self, Genre::Fonction | Genre::Methode)
    }
}

/// Lit un symbole ; `None` pour un symbole local ou illisible.
pub fn lire(s: &str) -> Option<Symbole> {
    let mut parties = s.splitn(5, ' ');
    let outil = parties.next()?;
    if outil == "local" {
        return None;
    }
    let _gestionnaire = parties.next()?;
    let paquet = parties.next()?.to_string();
    let _version = parties.next()?;
    let reste = parties.next()?;
    Some(Symbole { paquet, descripteurs: descripteurs(reste)? })
}

fn est_car_nom(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '+' | '-' | '$')
}

/// Nom simple, ou entre accents graves (un accent grave doublé y est échappé).
fn lire_nom(c: &[char], i: &mut usize) -> Option<String> {
    let mut nom = String::new();
    if c.get(*i) == Some(&'`') {
        *i += 1;
        loop {
            match c.get(*i)? {
                '`' if c.get(*i + 1) == Some(&'`') => {
                    nom.push('`');
                    *i += 2;
                }
                '`' => {
                    *i += 1;
                    return Some(nom);
                }
                &x => {
                    nom.push(x);
                    *i += 1;
                }
            }
        }
    }
    while let Some(&x) = c.get(*i) {
        if !est_car_nom(x) {
            break;
        }
        nom.push(x);
        *i += 1;
    }
    Some(nom)
}

fn jusqua(c: &[char], i: &mut usize, fin: char) -> Option<String> {
    let mut s = String::new();
    loop {
        let x = *c.get(*i)?;
        *i += 1;
        if x == fin {
            return Some(s);
        }
        s.push(x);
    }
}

fn descripteurs(reste: &str) -> Option<Vec<Descripteur>> {
    let c: Vec<char> = reste.chars().collect();
    let mut i = 0;
    let mut v = Vec::new();
    while i < c.len() {
        match c[i] {
            '[' => {
                i += 1;
                let nom = if c.get(i) == Some(&'`') {
                    let n = lire_nom(&c, &mut i)?;
                    jusqua(&c, &mut i, ']')?;
                    n
                } else {
                    jusqua(&c, &mut i, ']')?
                };
                v.push(Descripteur::ParamType(nom));
            }
            '(' => {
                i += 1;
                v.push(Descripteur::Param(jusqua(&c, &mut i, ')')?));
            }
            _ => {
                let nom = lire_nom(&c, &mut i)?;
                let suffixe = *c.get(i)?;
                i += 1;
                v.push(match suffixe {
                    '/' => Descripteur::Espace(nom),
                    '#' => Descripteur::Type(nom),
                    '.' => Descripteur::Terme(nom),
                    ':' => Descripteur::Meta(nom),
                    '!' => Descripteur::Macro(nom),
                    '(' => {
                        jusqua(&c, &mut i, ')')?;
                        if c.get(i) == Some(&'.') {
                            i += 1;
                        }
                        Descripteur::Methode(nom)
                    }
                    _ => return None,
                });
            }
        }
    }
    Some(v)
}

/// Bloc `impl` qui contient le dernier descripteur : (type, trait éventuel), noms courts.
fn bloc_impl(d: &[Descripteur]) -> Option<(usize, String, Option<String>)> {
    let i = d.iter().rposition(|x| matches!(x, Descripteur::Type(n) if n == "impl"))?;
    let t = match d.get(i + 1) {
        Some(Descripteur::ParamType(t)) => t.clone(),
        _ => return None,
    };
    let tr = match d.get(i + 2) {
        Some(Descripteur::ParamType(tr)) => Some(tr.clone()),
        _ => None,
    };
    Some((i, t, tr))
}

/// Nom d'un trait sans ses paramètres : `PartialEq<Self>` → `PartialEq`.
pub fn sans_generiques(nom: &str) -> &str {
    nom.split('<').next().unwrap_or(nom)
}

impl Symbole {
    /// Crate du symbole, au format des chemins Rust.
    pub fn krate(&self) -> String {
        self.paquet.replace('-', "_")
    }

    /// Chemin lisible ; `cible` désigne une cible autre que la bibliothèque (binaire,
    /// test d'intégration…), dont les symboles à la racine ont le même nom que ceux de la
    /// bibliothèque : `beta1_server[tests/sante]::total`.
    pub fn chemin(&self, cible: Option<&str>) -> String {
        let mut tete = self.krate();
        if let Some(c) = cible {
            tete = format!("{tete}[{c}]");
        }
        let mut parties = vec![tete];
        let d = &self.descripteurs;
        let mut i = 0;
        while i < d.len() {
            match &d[i] {
                Descripteur::Espace(n) if n == "crate" => {}
                Descripteur::Type(n) if n == "impl" => {
                    let t = match d.get(i + 1) {
                        Some(Descripteur::ParamType(t)) => {
                            i += 1;
                            t.clone()
                        }
                        _ => "impl".to_string(),
                    };
                    match d.get(i + 1) {
                        Some(Descripteur::ParamType(tr)) => {
                            i += 1;
                            parties.push(format!("<{t} as {tr}>"));
                        }
                        _ => parties.push(t),
                    }
                }
                Descripteur::Espace(n)
                | Descripteur::Type(n)
                | Descripteur::Terme(n)
                | Descripteur::Methode(n)
                | Descripteur::Meta(n)
                | Descripteur::Macro(n) => parties.push(n.clone()),
                Descripteur::ParamType(_) | Descripteur::Param(_) => {}
            }
            i += 1;
        }
        parties.join("::")
    }

    pub fn genre(&self) -> Genre {
        let d = &self.descripteurs;
        match d.last() {
            Some(Descripteur::Methode(_)) => {
                if d[..d.len() - 1].iter().any(|x| matches!(x, Descripteur::Type(_))) {
                    Genre::Methode
                } else {
                    Genre::Fonction
                }
            }
            Some(Descripteur::Type(n)) if n != "impl" => Genre::Type,
            Some(Descripteur::Espace(_)) => Genre::Module,
            Some(Descripteur::Terme(_)) => Genre::Terme,
            Some(Descripteur::Meta(_)) => Genre::Meta,
            Some(Descripteur::Macro(_)) => Genre::Macro,
            _ => Genre::Autre,
        }
    }

    /// Dernier nom du chemin.
    pub fn nom(&self) -> String {
        match self.descripteurs.iter().rev().find(|x| !matches!(x, Descripteur::Param(_) | Descripteur::ParamType(_))) {
            Some(
                Descripteur::Espace(n)
                | Descripteur::Type(n)
                | Descripteur::Terme(n)
                | Descripteur::Methode(n)
                | Descripteur::Meta(n)
                | Descripteur::Macro(n),
            ) => n.clone(),
            _ => String::new(),
        }
    }

    /// Méthode d'un `impl Trait for Type` : (trait sans paramètres, méthode, chemin du type).
    pub fn impl_de_trait(&self) -> Option<(String, String, String)> {
        let Some(Descripteur::Methode(m)) = self.descripteurs.last() else { return None };
        let (i, t, tr) = bloc_impl(&self.descripteurs)?;
        let tr = tr?;
        let mut type_seul = Symbole { paquet: self.paquet.clone(), descripteurs: self.descripteurs[..i].to_vec() };
        type_seul.descripteurs.push(Descripteur::Type(t));
        Some((sans_generiques(&tr).to_string(), m.clone(), type_seul.chemin(None)))
    }

    /// Méthode déclarée dans un trait (hors bloc `impl`) : (trait, méthode).
    pub fn methode_de_trait(&self) -> Option<(String, String)> {
        let d = &self.descripteurs;
        let Some(Descripteur::Methode(m)) = d.last() else { return None };
        if bloc_impl(d).is_some() {
            return None;
        }
        match d.get(d.len().checked_sub(2)?) {
            Some(Descripteur::Type(t)) => Some((t.clone(), m.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chemin(s: &str) -> String {
        lire(s).unwrap().chemin(None)
    }

    #[test]
    fn chemins() {
        assert_eq!(chemin("rust-analyzer cargo beta1-server 0.1.0 corps/Tombe#"), "beta1_server::corps::Tombe");
        assert_eq!(
            chemin("rust-analyzer cargo beta1-server 0.1.0 corps/impl#[CorpsDeTile]total()."),
            "beta1_server::corps::CorpsDeTile::total"
        );
        assert_eq!(
            chemin("rust-analyzer cargo beta1-server 0.1.0 zombies/impl#[ZombiesPlugin][Plugin]build()."),
            "beta1_server::zombies::<ZombiesPlugin as Plugin>::build"
        );
        assert_eq!(
            chemin("rust-analyzer cargo beta1-server 0.1.0 zombies/impl#[Etat][`PartialEq<Self>`]eq()."),
            "beta1_server::zombies::<Etat as PartialEq<Self>>::eq"
        );
        assert_eq!(
            chemin("rust-analyzer cargo std https://github.com/rust-lang/rust/library/std collections/"),
            "std::collections"
        );
        assert_eq!(chemin("rust-analyzer cargo beta1-common 0.51.0 crate/"), "beta1_common");
        assert_eq!(chemin("rust-analyzer cargo bevy_ecs_macros 0.20.1 Message:"), "bevy_ecs_macros::Message");
        assert!(lire("local 12").is_none());
    }

    #[test]
    fn cibles() {
        let s = lire("rust-analyzer cargo beta1-server 0.1.0 total().").unwrap();
        assert_eq!(s.chemin(Some("tests/sante")), "beta1_server[tests/sante]::total");
        assert_eq!(s.genre(), Genre::Fonction);
    }

    #[test]
    fn genres_et_traits() {
        let m = lire("rust-analyzer cargo beta1-server 0.1.0 zombies/impl#[ZombiesPlugin][Plugin]build().").unwrap();
        assert_eq!(m.genre(), Genre::Methode);
        assert_eq!(
            m.impl_de_trait(),
            Some(("Plugin".into(), "build".into(), "beta1_server::zombies::ZombiesPlugin".into()))
        );
        let t = lire("rust-analyzer cargo bevy_app 0.20.1 plugin/Plugin#build().").unwrap();
        assert_eq!(t.methode_de_trait(), Some(("Plugin".into(), "build".into())));
        assert_eq!(t.impl_de_trait(), None);
        let f = lire("rust-analyzer cargo beta1-server 0.1.0 app/app().").unwrap();
        assert_eq!(f.genre(), Genre::Fonction);
        assert_eq!(f.nom(), "app");
        let ty = lire("rust-analyzer cargo beta1-server 0.1.0 app/Phase#").unwrap();
        assert_eq!(ty.genre(), Genre::Type);
    }
}
