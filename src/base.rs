//! Base d'analyse : un fichier DuckDB, où chaque outil écrit ses relevés.
//!
//! Un **relevé** est le passage d'un outil sur un dépôt, à un commit donné. Les relevés
//! s'accumulent, comme des métriques horodatées : on peut comparer deux versions. Les
//! vues `v_*` ne gardent que le dernier relevé de chaque dépôt ; c'est ce qu'interrogent
//! les commandes. La clé commune à toutes les tables est le **chemin** d'une fonction ou
//! d'un type (`beta1_server::zombies::peupler`), sans version.

use std::path::Path;

use anyhow::{Context, Result};
use duckdb::types::Value;
use duckdb::{Connection, params};

use crate::complexite::Complexite;
use crate::couverture::Passage;
use crate::ecs::Ecs;
use crate::index::IndexDepot;
use crate::mesures::Dependance;

const SCHEMA: &str = r#"
CREATE SEQUENCE IF NOT EXISTS releves_id;
CREATE TABLE IF NOT EXISTS releves (
    id INTEGER PRIMARY KEY DEFAULT nextval('releves_id'),
    depot VARCHAR NOT NULL,
    outil VARCHAR NOT NULL,
    revision VARCHAR,
    branche VARCHAR,
    modifie BOOLEAN,
    date TIMESTAMP DEFAULT current_localtimestamp()
);
-- Fonctions et méthodes définies dans le dépôt.
CREATE TABLE IF NOT EXISTS fonctions (
    releve INTEGER, chemin VARCHAR, symbole VARCHAR, nom VARCHAR, genre VARCHAR,
    paquet VARCHAR, cible VARCHAR, fichier VARCHAR, ligne_debut INTEGER, ligne_fin INTEGER,
    lignes INTEGER, test BOOLEAN
);
-- Liens entre fonctions : appel, reference (fonction passée en valeur), implementation
-- (méthode de trait vers une implémentation), plugin (add_plugins vers build), systeme
-- (build vers un système qu'il enregistre), ordre (build vers un système nommé dans un
-- after ou un before : pas un appel). `appele` peut être hors du dépôt.
CREATE TABLE IF NOT EXISTS appels (
    releve INTEGER, appelant VARCHAR, appele VARCHAR, genre VARCHAR, nombre INTEGER,
    fichier VARCHAR, ligne INTEGER
);
-- Types définis, avec leurs derives (Component, Resource, Message, SystemSet…).
CREATE TABLE IF NOT EXISTS types (
    releve INTEGER, chemin VARCHAR, nom VARCHAR, derives VARCHAR, fichier VARCHAR, ligne INTEGER
);
-- Systèmes enregistrés (add_systems, add_observer) ; listes séparées par « ; ».
CREATE TABLE IF NOT EXISTS systemes (
    releve INTEGER, systeme VARCHAR, enregistre_par VARCHAR, planification VARCHAR,
    ensembles VARCHAR, apres VARCHAR, avant VARCHAR, conditions VARCHAR, chaine INTEGER,
    rang INTEGER, fichier VARCHAR, ligne INTEGER
);
-- Ce que chaque système touche : genre (composant, ressource, message, evenement,
-- commandes, monde, local, entree, rendu, autre) et mode (lecture, ecriture, avec, sans,
-- change, existence, modification, declencheur, structure, exclusif, local, entree, autre).
CREATE TABLE IF NOT EXISTS acces (
    releve INTEGER, systeme VARCHAR, donnee VARCHAR, genre VARCHAR, mode VARCHAR,
    optionnel BOOLEAN, parametre VARCHAR
);
-- Ensembles configurés (configure_sets) : l'ordre des phases.
CREATE TABLE IF NOT EXISTS ensembles (
    releve INTEGER, planification VARCHAR, ensemble VARCHAR, chaine INTEGER, rang INTEGER,
    apres VARCHAR, avant VARCHAR, fichier VARCHAR, ligne INTEGER
);
-- Archéologie git : par fichier Rust, commits, lignes ajoutées et retirées, dates.
CREATE TABLE IF NOT EXISTS git_fichiers (
    releve INTEGER, fichier VARCHAR, commits INTEGER, ajouts BIGINT, retraits BIGINT,
    premier VARCHAR, dernier VARCHAR
);
-- Paires de fichiers modifiés par les mêmes commits.
CREATE TABLE IF NOT EXISTS git_paires (releve INTEGER, a VARCHAR, b VARCHAR, ensemble INTEGER);
-- Commits qui touchent du Rust : décisions citées par le titre et modules de src/ modifiés,
-- listes séparées par « ; » ; instant en secondes Unix.
CREATE TABLE IF NOT EXISTS git_commits (
    releve INTEGER, revision VARCHAR, instant BIGINT, titre VARCHAR, decisions VARCHAR,
    modules VARCHAR, fichiers INTEGER
);
-- Complexité des fonctions, lue par syn : à part des fonctions, qu'une macro peut faire sans
-- que syn les voie.
CREATE TABLE IF NOT EXISTS complexites (
    releve INTEGER, chemin VARCHAR, cyclomatique INTEGER, cognitive INTEGER, imbrication INTEGER
);
-- Ce qu'un module (un fichier) prend à un autre : type, champ, constante, fonction ; essais à part.
CREATE TABLE IF NOT EXISTS dependances (
    releve INTEGER, de VARCHAR, vers VARCHAR, symbole VARCHAR, test BOOLEAN, nombre INTEGER,
    fichier VARCHAR, ligne INTEGER
);
-- Couverture (cargo llvm-cov) : passages sur chaque ligne de code du dépôt.
CREATE TABLE IF NOT EXISTS couvertures (releve INTEGER, fichier VARCHAR, ligne INTEGER, passages UBIGINT);
CREATE OR REPLACE VIEW v_git_commits AS
    SELECT r.depot, t.* FROM git_commits t
    JOIN (SELECT max(id) AS id, depot FROM releves WHERE outil = 'archeologie' GROUP BY depot) r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_git_fichiers AS
    SELECT r.depot, t.* FROM git_fichiers t
    JOIN (SELECT max(id) AS id, depot FROM releves WHERE outil = 'archeologie' GROUP BY depot) r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_git_paires AS
    SELECT r.depot, t.* FROM git_paires t
    JOIN (SELECT max(id) AS id, depot FROM releves WHERE outil = 'archeologie' GROUP BY depot) r ON t.releve = r.id;
CREATE OR REPLACE VIEW releves_courants AS
    SELECT max(id) AS id, depot FROM releves WHERE outil = 'graphe' GROUP BY depot;
CREATE OR REPLACE VIEW v_fonctions AS
    SELECT r.depot, t.* FROM fonctions t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_complexites AS
    SELECT r.depot, t.* FROM complexites t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_dependances AS
    SELECT r.depot, t.* FROM dependances t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_couvertures AS
    SELECT r.depot, t.* FROM couvertures t
    JOIN (SELECT max(id) AS id, depot FROM releves WHERE outil = 'couverture' GROUP BY depot) r ON t.releve = r.id;
-- Fonctions du code (ni essais, ni exemples) : lignes mesurées, lignes passées au moins une fois.
CREATE OR REPLACE VIEW v_fonctions_couvertes AS
    SELECT f.depot, f.chemin, f.fichier, f.ligne_debut, coalesce(any_value(x.cognitive), 0) AS cognitive,
           count(DISTINCT c.ligne) AS mesurees, count(DISTINCT c.ligne) FILTER (WHERE c.passages > 0) AS passees
    FROM v_fonctions f
    JOIN v_couvertures c
      ON c.depot = f.depot AND c.fichier = f.fichier AND c.ligne BETWEEN f.ligne_debut AND f.ligne_fin
    LEFT JOIN v_complexites x ON x.depot = f.depot AND x.chemin = f.chemin
    WHERE NOT f.test AND f.fichier LIKE 'src/%'
    GROUP BY f.depot, f.chemin, f.fichier, f.ligne_debut;
CREATE OR REPLACE VIEW v_appels AS
    SELECT r.depot, t.* FROM appels t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_types AS
    SELECT r.depot, t.* FROM types t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_systemes AS
    SELECT r.depot, t.* FROM systemes t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_acces AS
    SELECT r.depot, t.* FROM acces t JOIN releves_courants r ON t.releve = r.id;
CREATE OR REPLACE VIEW v_ensembles AS
    SELECT r.depot, t.* FROM ensembles t JOIN releves_courants r ON t.releve = r.id;
"#;

pub fn ouvrir(chemin: &Path) -> Result<Connection> {
    if let Some(d) = chemin.parent() {
        std::fs::create_dir_all(d).with_context(|| d.display().to_string())?;
    }
    let conn = Connection::open(chemin).with_context(|| chemin.display().to_string())?;
    conn.execute_batch(SCHEMA).context("schéma de la base")?;
    Ok(conn)
}

pub struct Revision {
    pub revision: Option<String>,
    pub branche: Option<String>,
    pub modifie: bool,
}

pub fn nouveau_releve(conn: &Connection, depot: &str, outil: &str, r: &Revision) -> Result<i64> {
    let id = conn.query_row(
        "INSERT INTO releves (depot, outil, revision, branche, modifie) VALUES (?, ?, ?, ?, ?) RETURNING id",
        params![depot, outil, r.revision, r.branche, r.modifie],
        |row| row.get(0),
    )?;
    Ok(id)
}

fn liste(v: &[String]) -> Option<String> {
    (!v.is_empty()).then(|| v.join("; "))
}

/// Écrit la complexité des fonctions d'un relevé.
pub fn ecrire_complexites(conn: &Connection, releve: i64, complexites: &[(String, Complexite)]) -> Result<()> {
    let mut a = conn.appender("complexites")?;
    for (chemin, c) in complexites {
        a.append_row(params![releve, chemin, c.cyclomatique, c.cognitive, c.imbrication])?;
    }
    a.flush()?;
    Ok(())
}

/// Écrit les dépendances entre modules d'un relevé.
pub fn ecrire_dependances(conn: &Connection, releve: i64, dependances: &[Dependance]) -> Result<()> {
    let mut a = conn.appender("dependances")?;
    for d in dependances {
        a.append_row(params![releve, d.de, d.vers, d.symbole, d.test, d.nombre, d.fichier, d.ligne])?;
    }
    a.flush()?;
    Ok(())
}

/// Écrit le graphe d'appels et le graphe ECS d'un relevé.
pub fn ecrire_graphe(conn: &Connection, releve: i64, index: &IndexDepot, ecs: &Ecs) -> Result<()> {
    let mut a = conn.appender("fonctions")?;
    for f in &index.fonctions {
        a.append_row(params![
            releve,
            f.chemin,
            f.symbole,
            f.nom,
            f.genre,
            f.paquet,
            f.cible,
            f.fichier,
            f.ligne_debut,
            f.ligne_fin,
            f.ligne_fin - f.ligne_debut + 1,
            f.test
        ])?;
    }
    a.flush()?;
    let mut a = conn.appender("appels")?;
    for e in &index.aretes {
        a.append_row(params![releve, e.appelant, e.appele, e.genre, e.nombre, e.fichier, e.ligne])?;
    }
    a.flush()?;
    let mut a = conn.appender("types")?;
    for t in &index.types {
        a.append_row(params![releve, t.chemin, t.nom, liste(&t.derives), t.fichier, t.ligne])?;
    }
    a.flush()?;
    let mut a = conn.appender("systemes")?;
    for s in &ecs.systemes {
        a.append_row(params![
            releve,
            s.systeme,
            s.enregistre_par,
            s.planification,
            liste(&s.ensembles),
            liste(&s.apres),
            liste(&s.avant),
            liste(&s.conditions),
            s.chaine,
            s.rang,
            s.fichier,
            s.ligne
        ])?;
    }
    a.flush()?;
    let mut a = conn.appender("acces")?;
    for x in &ecs.acces {
        a.append_row(params![releve, x.systeme, x.donnee, x.genre, x.mode, x.optionnel, x.parametre])?;
    }
    a.flush()?;
    let mut a = conn.appender("ensembles")?;
    for e in &ecs.ensembles {
        a.append_row(params![
            releve,
            e.planification,
            e.ensemble,
            e.chaine,
            e.rang,
            liste(&e.apres),
            liste(&e.avant),
            e.fichier,
            e.ligne
        ])?;
    }
    a.flush()?;
    Ok(())
}

/// Écrit l'archéologie git d'un relevé.
pub fn ecrire_archeologie(conn: &Connection, releve: i64, h: &crate::archeologie::Historique) -> Result<()> {
    let mut a = conn.appender("git_fichiers")?;
    for f in &h.fichiers {
        a.append_row(params![releve, f.fichier, f.commits, f.ajouts, f.retraits, f.premier, f.dernier])?;
    }
    a.flush()?;
    let mut a = conn.appender("git_paires")?;
    for p in &h.paires {
        a.append_row(params![releve, p.a, p.b, p.ensemble])?;
    }
    a.flush()?;
    let mut a = conn.appender("git_commits")?;
    for c in &h.changements {
        a.append_row(params![
            releve,
            c.revision,
            c.instant,
            c.titre,
            liste(&c.decisions),
            liste(&c.modules),
            c.fichiers
        ])?;
    }
    a.flush()?;
    Ok(())
}

/// Écrit la couverture d'un relevé.
pub fn ecrire_couverture(conn: &Connection, releve: i64, passages: &[Passage]) -> Result<()> {
    let mut a = conn.appender("couvertures")?;
    for p in passages {
        a.append_row(params![releve, p.fichier, p.ligne, p.passages])?;
    }
    a.flush()?;
    Ok(())
}

/// Révision et état du dernier relevé du graphe d'un dépôt. Un relevé sans complexités ou sans dépendances vient
/// d'une version de l'outil qui ne les mesurait pas : il est donné comme modifié, donc à refaire.
pub fn dernier_releve(conn: &Connection, depot: &str) -> Result<Option<(Option<String>, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT revision, coalesce(modifie, false) OR NOT EXISTS (SELECT 1 FROM complexites c WHERE c.releve = r.id)
                OR NOT EXISTS (SELECT 1 FROM dependances d WHERE d.releve = r.id)
         FROM releves r WHERE depot = ? AND outil = 'graphe' ORDER BY id DESC LIMIT 1",
    )?;
    let mut rows = stmt.query(params![depot])?;
    Ok(match rows.next()? {
        Some(r) => Some((r.get(0)?, r.get(1)?)),
        None => None,
    })
}

fn valeur(v: Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Boolean(b) => if b { "oui" } else { "non" }.into(),
        Value::TinyInt(n) => n.to_string(),
        Value::SmallInt(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::BigInt(n) => n.to_string(),
        Value::HugeInt(n) => n.to_string(),
        Value::UTinyInt(n) => n.to_string(),
        Value::USmallInt(n) => n.to_string(),
        Value::UInt(n) => n.to_string(),
        Value::UBigInt(n) => n.to_string(),
        Value::Float(x) => x.to_string(),
        Value::Double(x) => x.to_string(),
        Value::Text(s) | Value::Enum(s) => s,
        Value::List(l) | Value::Array(l) => format!("[{}]", l.into_iter().map(valeur).collect::<Vec<_>>().join(", ")),
        autre => format!("{autre:?}"),
    }
}

/// Résultat d'une requête : noms des colonnes et lignes, en texte.
pub fn requete(conn: &Connection, sql: &str) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let colonnes = rows.as_ref().map(|s| s.column_names()).unwrap_or_default();
    let mut lignes = Vec::new();
    while let Some(row) = rows.next()? {
        let mut l = Vec::with_capacity(colonnes.len());
        for i in 0..colonnes.len() {
            l.push(valeur(row.get::<_, Value>(i)?));
        }
        lignes.push(l);
    }
    Ok((colonnes, lignes))
}

/// Tableau aligné, en Markdown (lisible dans un terminal et collable dans une note).
pub fn tableau(colonnes: &[String], lignes: &[Vec<String>]) -> String {
    let mut largeurs: Vec<usize> = colonnes.iter().map(|c| c.chars().count()).collect();
    for l in lignes {
        for (i, c) in l.iter().enumerate() {
            largeurs[i] = largeurs[i].max(c.chars().count());
        }
    }
    let ligne = |cellules: &[String]| {
        let c: Vec<String> = cellules
            .iter()
            .enumerate()
            .map(|(i, x)| format!("{x}{}", " ".repeat(largeurs[i] - x.chars().count())))
            .collect();
        format!("| {} |\n", c.join(" | "))
    };
    let mut s = ligne(colonnes);
    let tirets: Vec<String> = largeurs.iter().map(|&n| "-".repeat(n)).collect();
    s.push_str(&format!("|-{}-|\n", tirets.join("-|-")));
    for l in lignes {
        s.push_str(&ligne(l));
    }
    s
}
