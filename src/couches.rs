//! Couches d'un dépôt, du bas vers le haut : un domaine ne prend rien (types, champs, constantes, fonctions) à une
//! couche au-dessus de la sienne.
//!
//! `analyse.toml` les déclare dans l'ordre, chacune avec ses domaines. La racine de la crate (`lib.rs`, `main.rs`)
//! assemble tout : elle prend partout, n'est dans aucune couche, et personne ne lui prend rien. Un lien qui remonte
//! n'entre jamais dans la dette. Le temps d'un découpage, une couche entière peut être dite pas encore vérifiée
//! (`verifiee = false`) ; jamais un lien en particulier.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::domaines::domaine;
use crate::mesures::Dependance;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Couche {
    pub nom: String,
    /// Provisoire, le temps d'un découpage : à `false`, ce que ses domaines prennent au-dessus est compté et non refusé.
    #[serde(default = "verifiee_par_defaut")]
    pub verifiee: bool,
    pub domaines: Vec<String>,
}

fn verifiee_par_defaut() -> bool {
    true
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Bilan {
    pub infractions: Vec<String>,
    /// Couches pas encore vérifiées, et ce qui leur manque.
    pub provisoires: Vec<String>,
}

/// Couche de chaque domaine (la première qui le nomme), et les erreurs de rangement.
fn ranger<'a>(couches: &'a [Couche], existants: &BTreeSet<String>) -> (BTreeMap<&'a str, usize>, Vec<String>) {
    let mut rangs: BTreeMap<&str, usize> = BTreeMap::new();
    let mut erreurs = Vec::new();
    for (i, c) in couches.iter().enumerate() {
        if couches[..i].iter().any(|x| x.nom == c.nom) {
            erreurs.push(format!("la couche {} est déclarée deux fois", c.nom));
        }
        for d in &c.domaines {
            if let Some(&avant) = rangs.get(d.as_str()) {
                erreurs.push(format!("{d} est rangé deux fois : couche {}, puis couche {}", couches[avant].nom, c.nom));
                continue;
            }
            rangs.insert(d, i);
            if !existants.contains(d) {
                erreurs.push(format!("{d} (couche {}) n'existe pas ou plus : le retirer d'analyse.toml", c.nom));
            }
        }
    }
    for d in existants.iter().filter(|d| !rangs.contains_key(d.as_str())) {
        erreurs.push(format!("{d} n'est dans aucune couche : le ranger dans analyse.toml"));
    }
    (rangs, erreurs)
}

/// Liens qui remontent : (domaine, domaine) → symbole → où il est pris (la première fois).
type Remontees<'a> = BTreeMap<(&'a str, &'a str), BTreeMap<&'a str, String>>;

/// La racine de la crate est au-dessus de toutes les couches (`sommet`). Un domaine sans couche est déjà signalé.
fn remontees<'a>(rangs: &BTreeMap<&str, usize>, sommet: usize, dependances: &'a [Dependance]) -> Remontees<'a> {
    let mut res = Remontees::new();
    for d in dependances.iter().filter(|d| !d.test) {
        let (de, vers) = (domaine(&d.de), domaine(&d.vers));
        let rang_vers = if vers.is_empty() { Some(sommet) } else { rangs.get(vers).copied() };
        if let (Some(&a), Some(b)) = (rangs.get(de), rang_vers)
            && b > a
        {
            res.entry((de, vers))
                .or_default()
                .entry(d.symbole.as_str())
                .or_insert_with(|| format!("{}:{}", d.fichier, d.ligne));
        }
    }
    res
}

/// Les couches tiennent-elles ? `existants` : les domaines du dépôt. Sans couche déclarée, rien à vérifier.
pub fn verifier(couches: &[Couche], existants: &BTreeSet<String>, dependances: &[Dependance]) -> Bilan {
    if couches.is_empty() {
        return Bilan::default();
    }
    let (rangs, mut infractions) = ranger(couches, existants);
    let mut remontent = vec![0; couches.len()];
    for ((de, vers), symboles) in remontees(&rangs, couches.len(), dependances) {
        let couche = &couches[rangs[de]];
        remontent[rangs[de]] += 1;
        if !couche.verifiee {
            continue;
        }
        let dessus = match rangs.get(vers) {
            Some(&i) => format!("{vers} (couche {}, au-dessus)", couches[i].nom),
            None => "la racine de la crate (au-dessus de toutes les couches)".to_string(),
        };
        let pris: Vec<String> = symboles.iter().map(|(s, ou)| format!("`{s}` ({ou})")).collect();
        infractions.push(format!(
            "{de} (couche {}) prend à {dessus} : {} ; le ranger plus bas, ou passer par un message",
            couche.nom,
            pris.join(", ")
        ));
    }
    let provisoires = couches
        .iter()
        .zip(remontent)
        .filter(|(c, _)| !c.verifiee)
        .map(|(c, n)| match n {
            0 => format!("{} : aucun lien ne remonte, retirer `verifiee = false`", c.nom),
            n => format!("{} : {n} lien(s) entre domaines remontent encore", c.nom),
        })
        .collect();
    Bilan { infractions, provisoires }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn couche(nom: &str, domaines: &[&str]) -> Couche {
        Couche { nom: nom.into(), verifiee: true, domaines: domaines.iter().map(|d| d.to_string()).collect() }
    }

    fn existants(noms: &[&str]) -> BTreeSet<String> {
        noms.iter().map(|n| n.to_string()).collect()
    }

    fn d(de: &str, vers: &str, symbole: &str, test: bool, ligne: u32) -> Dependance {
        let fichier = format!("src/{}.rs", de.replace("::", "/"));
        Dependance { de: de.into(), vers: vers.into(), symbole: symbole.into(), test, nombre: 1, fichier, ligne }
    }

    fn trois() -> Vec<Couche> {
        vec![couche("socle", &["charte", "sol"]), couche("etat", &["state"]), couche("composition", &["app"])]
    }

    const TOUS: &[&str] = &["app", "charte", "sol", "state"];

    #[test]
    fn un_lien_qui_remonte() {
        let v = [
            d("app", "state", "StateRes", false, 1),
            d("state::liaison", "sol", "Sol", false, 2),
            d("sol", "charte", "TEINTE", false, 3),
            d("sol::herbe", "state::liaison", "ModifierEtat", false, 4),
            d("sol", "state", "StateRes", false, 5),
            d("charte", "app", "essai", true, 6),
        ];
        let b = verifier(&trois(), &existants(TOUS), &v);
        assert_eq!(
            b.infractions,
            ["sol (couche socle) prend à state (couche etat, au-dessus) : `ModifierEtat` (src/sol/herbe.rs:4), \
              `StateRes` (src/sol.rs:5) ; le ranger plus bas, ou passer par un message"]
        );
        assert!(b.provisoires.is_empty());
    }

    #[test]
    fn la_racine_est_au_dessus_de_tout() {
        let v = [d("app", "", "VERSION", false, 1), d("", "sol", "Sol", false, 2)];
        let b = verifier(&trois(), &existants(TOUS), &v);
        assert_eq!(b.infractions.len(), 1);
        assert!(b.infractions[0].starts_with("app (couche composition) prend à la racine"), "{:?}", b.infractions);
    }

    #[test]
    fn rangement_faux() {
        let mut c = trois();
        c.push(couche("etat", &["sol", "fantome"]));
        let b = verifier(&c, &existants(&["app", "charte", "sol", "state", "neuf"]), &[]);
        assert_eq!(
            b.infractions,
            [
                "la couche etat est déclarée deux fois",
                "sol est rangé deux fois : couche socle, puis couche etat",
                "fantome (couche etat) n'existe pas ou plus : le retirer d'analyse.toml",
                "neuf n'est dans aucune couche : le ranger dans analyse.toml",
            ]
        );
    }

    #[test]
    fn couche_pas_encore_verifiee() {
        let mut c = trois();
        (c[0].verifiee, c[1].verifiee) = (false, false);
        let b = verifier(&c, &existants(&["app", "charte", "sol"]), &[d("sol", "app", "X", false, 1)]);
        // Le rangement, lui, reste vérifié.
        assert_eq!(b.infractions, ["state (couche etat) n'existe pas ou plus : le retirer d'analyse.toml"]);
        assert_eq!(
            b.provisoires,
            [
                "socle : 1 lien(s) entre domaines remontent encore",
                "etat : aucun lien ne remonte, retirer `verifiee = false`"
            ]
        );
    }

    #[test]
    fn sans_couches() {
        assert_eq!(verifier(&[], &existants(TOUS), &[d("sol", "app", "X", false, 1)]), Bilan::default());
    }
}
