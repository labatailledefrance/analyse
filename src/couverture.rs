//! Couverture : ce que les essais, ou une partie rejouée, font vraiment tourner.
//!
//! Le relevé vient de `cargo llvm-cov`, au format LCOV : pour chaque ligne qui porte du code, le
//! nombre de fois où elle a été passée. Seules les lignes des fonctions du dépôt comptent, celles
//! de ses essais non : un essai se couvre toujours lui-même. Croisé avec le graphe d'appels et la
//! complexité, il montre trois choses : les domaines peu éprouvés, les fonctions que rien ne fait
//! tourner (sans appelant : du code mort), et les fonctions difficiles à lire dont la moitié n'a
//! jamais servi, là où un défaut se cacherait le mieux.

use std::path::Path;

use anyhow::{Context, Result, bail};
use duckdb::Connection;

use crate::base;

/// Complexité cognitive à partir de laquelle une fonction à moitié passée est montrée.
const COMPLEXE: u32 = 10;

/// Une ligne de code, et combien de fois elle a été passée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Fichier, depuis la racine du dépôt.
    pub fichier: String,
    /// Ligne, à partir de 1.
    pub ligne: u32,
    pub passages: u64,
}

/// Lit un relevé LCOV : les lignes des fichiers du dépôt `racine`, celles des dépendances non.
pub fn lire(texte: &str, racine: &Path) -> Result<Vec<Passage>> {
    let mut fichier: Option<String> = None;
    let mut res = Vec::new();
    for (n, l) in texte.lines().enumerate() {
        if let Some(f) = l.strip_prefix("SF:") {
            let relatif = Path::new(f).strip_prefix(racine).ok();
            fichier = relatif.map(|x| x.to_string_lossy().into_owned());
        } else if l == "end_of_record" {
            fichier = None;
        } else if let (Some(d), Some(f)) = (l.strip_prefix("DA:"), &fichier) {
            let mut champs = d.split(',');
            let (ligne, passages) = (champs.next(), champs.next());
            let lue = ligne.and_then(|x| x.parse().ok()).zip(passages.and_then(|x| x.parse().ok()));
            let (ligne, passages) = lue.with_context(|| format!("relevé LCOV, ligne {} : « {l} »", n + 1))?;
            res.push(Passage { fichier: f.clone(), ligne, passages });
        }
    }
    if res.is_empty() {
        bail!("relevé LCOV sans aucune ligne de {}", racine.display());
    }
    Ok(res)
}

/// Texte SQL du nom d'un dépôt.
fn texte(nom: &str) -> String {
    format!("'{}'", nom.replace('\'', "''"))
}

/// Ce que le dernier relevé d'un dépôt montre, en Markdown ; au plus `nombre` fonctions par liste.
pub fn rapport(conn: &Connection, depot: &str, nombre: u32) -> Result<String> {
    let nom = texte(depot);
    let tableau = |sql: &str| base::requete(conn, sql).map(|(c, l)| base::tableau(&c, &l));
    let total = base::requete(
        conn,
        &format!(
            "SELECT coalesce(sum(passees), 0), coalesce(sum(mesurees), 0),
                    round(100 * sum(passees) / sum(mesurees), 1)
             FROM v_fonctions_couvertes WHERE depot = {nom}"
        ),
    )?;
    let [passees, mesurees, part] = total.1.first().map(Vec::as_slice).unwrap_or_default() else {
        bail!("couverture de {depot} illisible");
    };
    let modules = tableau(&format!(
        "SELECT regexp_extract(fichier, '^src/([^/.]+)', 1) AS module, sum(mesurees) AS lignes,
                sum(passees) AS passees, round(100 * sum(passees) / sum(mesurees), 1) AS part,
                count(*) FILTER (WHERE passees = 0) AS fonctions_jamais_passees
         FROM v_fonctions_couvertes WHERE depot = {nom}
         GROUP BY module ORDER BY sum(mesurees) - sum(passees) DESC, module"
    ))?;
    let jamais = tableau(&format!(
        "SELECT f.chemin, f.fichier || ':' || f.ligne_debut AS ou, f.mesurees AS lignes, f.cognitive,
                (SELECT count(DISTINCT a.appelant) FROM v_appels a
                 WHERE a.appele = f.chemin AND a.genre <> 'ordre' AND a.appelant <> f.chemin) AS appelants
         FROM v_fonctions_couvertes f WHERE f.depot = {nom} AND f.passees = 0
         ORDER BY f.mesurees DESC, f.chemin LIMIT {nombre}"
    ))?;
    let complexes = tableau(&format!(
        "SELECT chemin, fichier || ':' || ligne_debut AS ou, mesurees AS lignes, passees, cognitive
         FROM v_fonctions_couvertes
         WHERE depot = {nom} AND passees > 0 AND 2 * passees < mesurees AND cognitive >= {COMPLEXE}
         ORDER BY cognitive * (mesurees - passees) DESC, chemin LIMIT {nombre}"
    ))?;
    Ok(format!(
        "# Couverture : {depot}\n\n\
         {passees} lignes passées sur {mesurees} ({part} %), dans les fonctions du code, essais à part.\n\n\
         ## Par module\n\n{modules}\n\
         ## Fonctions jamais passées\n\n\
         Sans appelant, c'est sans doute du code mort ; avec, un cas que rien n'éprouve.\n\n{jamais}\n\
         ## Fonctions difficiles à lire, passées à moins de moitié\n\n{complexes}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{Revision, ecrire_couverture, nouveau_releve, ouvrir};

    const LCOV: &str = "TN:
SF:/travail/jeu/src/feu.rs
FN:3,_RNvCs_3feu
FNDA:2,_RNvCs_3feu
DA:3,2
DA:4,2
DA:5,0
DA:10,0
DA:11,0
LF:5
LH:2
end_of_record
SF:/registre/bevy/src/lib.rs
DA:1,9
end_of_record
";

    #[test]
    fn seules_les_lignes_du_depot_sont_lues() {
        let v = lire(LCOV, Path::new("/travail/jeu")).unwrap();
        assert_eq!(v.len(), 5);
        assert_eq!(v[0], Passage { fichier: "src/feu.rs".into(), ligne: 3, passages: 2 });
        assert!(lire(LCOV, Path::new("/ailleurs")).is_err(), "rien de ce dépôt");
        assert!(lire("SF:/x/a.rs\nDA:trois,1\n", Path::new("/x")).is_err());
    }

    /// Une base où `jeu` a trois fonctions : une passée en partie, une jamais, et un essai.
    fn base_de_jeu() -> Connection {
        let conn = ouvrir(Path::new(":memory:")).unwrap();
        let r = Revision { revision: Some("aa".into()), branche: None, modifie: false };
        let g = nouveau_releve(&conn, "jeu", "graphe", &r).unwrap();
        for (chemin, debut, fin, essai) in [
            ("jeu::feu::bruler", 3, 5, false),
            ("jeu::feu::eteindre", 10, 11, false),
            ("jeu::feu::tests::x", 20, 21, true),
        ] {
            conn.execute(
                "INSERT INTO fonctions (releve, chemin, fichier, ligne_debut, ligne_fin, lignes, test)
                 VALUES (?, ?, 'src/feu.rs', ?, ?, 2, ?)",
                duckdb::params![g, chemin, debut, fin, essai],
            )
            .unwrap();
            conn.execute("INSERT INTO complexites VALUES (?, ?, 5, 12, 2)", duckdb::params![g, chemin]).unwrap();
        }
        let c = nouveau_releve(&conn, "jeu", "couverture", &r).unwrap();
        ecrire_couverture(&conn, c, &lire(LCOV, Path::new("/travail/jeu")).unwrap()).unwrap();
        conn
    }

    #[test]
    fn le_rapport_montre_ce_que_rien_ne_fait_tourner() {
        let conn = base_de_jeu();
        let r = rapport(&conn, "jeu", 10).unwrap();
        assert!(r.contains("2 lignes passées sur 5 (40"), "{r}");
        let jamais = r.split("## Fonctions jamais passées").nth(1).unwrap();
        let (jamais, _) = jamais.split_once("## Fonctions difficiles").unwrap();
        assert!(jamais.contains("jeu::feu::eteindre") && !jamais.contains("bruler"), "{r}");
        assert!(!r.contains("tests::x"), "un essai n'est pas du code : {r}");
        // Aux deux tiers passée, elle n'est pas de celles qu'on montre.
        assert!(!r.split("moins de moitié").nth(1).unwrap().contains("bruler"), "{r}");
    }

    #[test]
    fn seul_le_dernier_releve_compte() {
        let conn = base_de_jeu();
        let r = Revision { revision: Some("bb".into()), branche: None, modifie: false };
        let c = nouveau_releve(&conn, "jeu", "couverture", &r).unwrap();
        let tout = LCOV.replace(",0\n", ",1\n");
        ecrire_couverture(&conn, c, &lire(&tout, Path::new("/travail/jeu")).unwrap()).unwrap();
        assert!(rapport(&conn, "jeu", 10).unwrap().contains("5 lignes passées sur 5 (100"));
    }
}
