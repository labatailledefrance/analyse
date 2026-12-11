//! Requêtes sur le graphe d'appels : appelés, appelants, plus court chemin, sous-graphe
//! exporté en Mermaid ou en DOT, et graphe ECS d'un domaine.
//!
//! Le graphe entier (des milliers de fonctions) n'est pas lisible en image : on le
//! questionne, puis on en extrait le morceau utile.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use anyhow::{Result, bail};
use duckdb::Connection;

use crate::base::requete;

#[derive(Debug, Clone, Default)]
pub struct Noeud {
    pub depot: String,
    pub fichier: String,
    pub ligne: String,
    pub lignes: String,
    pub test: bool,
}

#[derive(Debug, Clone)]
pub struct Lien {
    pub autre: String,
    pub genre: String,
    pub nombre: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Filtres {
    /// Garder les fonctions hors des dépôts relevés (std, Bevy…).
    pub externes: bool,
    /// Garder les fonctions de test.
    pub tests: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Sens {
    Appeles,
    Appelants,
    Deux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Mermaid,
    Dot,
}

pub struct Graphe {
    pub noeuds: HashMap<String, Noeud>,
    sortants: HashMap<String, Vec<Lien>>,
    entrants: HashMap<String, Vec<Lien>>,
    filtres: Filtres,
}

impl Graphe {
    pub fn charger(conn: &Connection, filtres: Filtres) -> Result<Graphe> {
        let (_, fonctions) =
            requete(conn, "SELECT chemin, depot, fichier, ligne_debut, lignes, test FROM v_fonctions")?;
        let mut noeuds = HashMap::new();
        for f in fonctions {
            let [chemin, depot, fichier, ligne, lignes, test] = <[String; 6]>::try_from(f).unwrap_or_default();
            noeuds.insert(chemin, Noeud { depot, fichier, ligne, lignes, test: test == "oui" });
        }
        let (_, appels) = requete(conn, "SELECT appelant, appele, genre, sum(nombre) FROM v_appels GROUP BY ALL")?;
        let mut g = Graphe { noeuds, sortants: HashMap::new(), entrants: HashMap::new(), filtres };
        for a in appels {
            let [de, vers, genre, nombre] = <[String; 4]>::try_from(a).unwrap_or_default();
            let nombre = nombre.parse().unwrap_or(1);
            g.sortants.entry(de.clone()).or_default().push(Lien { autre: vers.clone(), genre: genre.clone(), nombre });
            g.entrants.entry(vers).or_default().push(Lien { autre: de, genre, nombre });
        }
        for v in g.sortants.values_mut().chain(g.entrants.values_mut()) {
            v.sort_by(|a, b| a.autre.cmp(&b.autre).then(a.genre.cmp(&b.genre)));
        }
        Ok(g)
    }

    /// Nœud retenu par les filtres.
    fn visible(&self, chemin: &str) -> bool {
        match self.noeuds.get(chemin) {
            Some(n) => self.filtres.tests || !n.test,
            None => self.filtres.externes,
        }
    }

    fn liens(&self, chemin: &str, sens: Sens) -> Vec<&Lien> {
        let mut v: Vec<&Lien> = Vec::new();
        if matches!(sens, Sens::Appeles | Sens::Deux) {
            v.extend(self.sortants.get(chemin).into_iter().flatten());
        }
        if matches!(sens, Sens::Appelants | Sens::Deux) {
            v.extend(self.entrants.get(chemin).into_iter().flatten());
        }
        // Une contrainte d'ordre (`after`, `before`) n'est pas un appel.
        v.into_iter().filter(|l| l.genre != "ordre" && self.visible(&l.autre)).collect()
    }

    /// Chemin désigné par un motif : exact, puis suffixe (`zombies::peupler`), puis partie.
    pub fn resoudre(&self, motif: &str) -> Result<String> {
        let mut tous: BTreeSet<&str> = self.noeuds.keys().map(String::as_str).collect();
        if self.filtres.externes {
            tous.extend(self.entrants.keys().map(String::as_str));
        }
        if tous.contains(motif) {
            return Ok(motif.to_string());
        }
        let suffixe = format!("::{motif}");
        let mut v: Vec<&str> = tous.iter().copied().filter(|c| c.ends_with(&suffixe)).collect();
        if v.is_empty() {
            v = tous.iter().copied().filter(|c| c.contains(motif)).collect();
        }
        v.retain(|c| self.visible(c));
        match v.as_slice() {
            [un] => Ok(un.to_string()),
            [] => bail!("aucune fonction ne correspond à « {motif} »"),
            plusieurs => {
                let liste: Vec<String> = plusieurs.iter().take(30).map(|c| format!("  {c}")).collect();
                bail!(
                    "« {motif} » désigne {} fonctions ; préciser :\n{}{}",
                    plusieurs.len(),
                    liste.join("\n"),
                    if plusieurs.len() > 30 { "\n  …" } else { "" }
                )
            }
        }
    }

    fn etiquette(&self, chemin: &str) -> String {
        match self.noeuds.get(chemin) {
            Some(n) => format!("{chemin}  ({}:{}, {} lignes)", n.fichier, n.ligne, n.lignes),
            None => format!("{chemin}  (externe)"),
        }
    }

    /// Arbre des appelés ou des appelants, en texte indenté.
    pub fn arbre(&self, depart: &str, sens: Sens, profondeur: usize) -> String {
        let mut s = format!("{}\n", self.etiquette(depart));
        let mut deplies = HashSet::from([depart.to_string()]);
        self.arbre_rec(depart, sens, profondeur, 1, &mut deplies, &mut s);
        s
    }

    fn arbre_rec(
        &self,
        noeud: &str,
        sens: Sens,
        profondeur: usize,
        niveau: usize,
        deplies: &mut HashSet<String>,
        s: &mut String,
    ) {
        if niveau > profondeur {
            return;
        }
        for l in self.liens(noeud, sens) {
            let marque = if l.genre == "appel" { String::new() } else { format!("[{}] ", l.genre) };
            let deja = deplies.contains(&l.autre);
            let fois = if l.nombre > 1 { format!("  ×{}", l.nombre) } else { String::new() };
            let _ = writeln!(
                s,
                "{}{marque}{}{fois}{}",
                "  ".repeat(niveau),
                self.etiquette(&l.autre),
                if deja { "  ↺" } else { "" }
            );
            if !deja {
                deplies.insert(l.autre.clone());
                self.arbre_rec(&l.autre, sens, profondeur, niveau + 1, deplies, s);
            }
        }
    }

    /// Plus court chemin d'appels de `de` à `vers` (largeur d'abord).
    pub fn chemin(&self, de: &str, vers: &str) -> Option<Vec<(String, String)>> {
        let mut precedent: HashMap<String, (String, String)> = HashMap::new();
        let mut file = VecDeque::from([de.to_string()]);
        let mut vus = HashSet::from([de.to_string()]);
        while let Some(n) = file.pop_front() {
            if n == vers {
                // Chaque nœud avec le genre du lien qui y mène.
                let mut v = Vec::new();
                let mut c = n;
                while let Some((p, genre)) = precedent.get(&c) {
                    v.push((c.clone(), genre.clone()));
                    c = p.clone();
                }
                v.push((c, String::new()));
                v.reverse();
                return Some(v);
            }
            for l in self.liens(&n, Sens::Appeles) {
                if vus.insert(l.autre.clone()) {
                    precedent.insert(l.autre.clone(), (n.clone(), l.genre.clone()));
                    file.push_back(l.autre.clone());
                }
            }
        }
        None
    }

    pub fn afficher_chemin(&self, v: &[(String, String)]) -> String {
        let mut s = String::new();
        for (i, (c, genre)) in v.iter().enumerate() {
            if i > 0 {
                let _ = writeln!(s, "  └ {genre}");
            }
            let _ = writeln!(s, "{}", self.etiquette(c));
        }
        s
    }

    /// Sous-graphe autour d'un nœud : nœuds à `profondeur` liens au plus, et leurs liens.
    pub fn sous_graphe(
        &self,
        depart: &str,
        sens: Sens,
        profondeur: usize,
    ) -> (BTreeSet<String>, BTreeSet<(String, String, String)>) {
        let mut noeuds = BTreeSet::from([depart.to_string()]);
        let mut aretes = BTreeSet::new();
        let mut file = VecDeque::from([(depart.to_string(), 0)]);
        while let Some((n, d)) = file.pop_front() {
            if d >= profondeur {
                continue;
            }
            if matches!(sens, Sens::Appeles | Sens::Deux) {
                for l in self.liens(&n, Sens::Appeles) {
                    aretes.insert((n.clone(), l.autre.clone(), l.genre.clone()));
                    if noeuds.insert(l.autre.clone()) {
                        file.push_back((l.autre.clone(), d + 1));
                    }
                }
            }
            if matches!(sens, Sens::Appelants | Sens::Deux) {
                for l in self.liens(&n, Sens::Appelants) {
                    aretes.insert((l.autre.clone(), n.clone(), l.genre.clone()));
                    if noeuds.insert(l.autre.clone()) {
                        file.push_back((l.autre.clone(), d + 1));
                    }
                }
            }
        }
        (noeuds, aretes)
    }

    /// Groupe d'un nœud dans un export : son fichier, ou sa crate s'il est externe.
    fn groupe(&self, chemin: &str) -> String {
        match self.noeuds.get(chemin) {
            Some(n) => format!("{} {}", n.depot, n.fichier),
            None => format!("{} (externe)", chemin.split("::").next().unwrap_or(chemin)),
        }
    }

    pub fn exporter(
        &self,
        noeuds: &BTreeSet<String>,
        aretes: &BTreeSet<(String, String, String)>,
        format: Format,
        depart: &str,
    ) -> String {
        let ids: HashMap<&str, String> =
            noeuds.iter().enumerate().map(|(i, n)| (n.as_str(), format!("n{i}"))).collect();
        let mut groupes: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for n in noeuds {
            groupes.entry(self.groupe(n)).or_default().push(n);
        }
        let mut s = String::new();
        match format {
            Format::Mermaid => {
                s.push_str("flowchart LR\n");
                for (gi, (g, membres)) in groupes.iter().enumerate() {
                    let _ = writeln!(s, "  subgraph g{gi}[\"{}\"]", mermaid(g));
                    for n in membres {
                        let _ = writeln!(s, "    {}[\"{}\"]", ids[n], mermaid(&court(n)));
                    }
                    s.push_str("  end\n");
                }
                for (de, vers, genre) in aretes {
                    let fleche = match genre.as_str() {
                        "appel" => "-->".to_string(),
                        "reference" => "-.->".to_string(),
                        "plugin" | "systeme" => format!("== {genre} ==>"),
                        autre => format!("-. {autre} .->"),
                    };
                    let _ = writeln!(s, "  {} {fleche} {}", ids[de.as_str()], ids[vers.as_str()]);
                }
                let _ = writeln!(s, "  style {} stroke-width:3px", ids[depart]);
            }
            Format::Dot => {
                s.push_str("digraph appels {\n  rankdir=LR;\n  node [shape=box, fontname=\"monospace\"];\n");
                for (gi, (g, membres)) in groupes.iter().enumerate() {
                    let _ = writeln!(s, "  subgraph cluster_{gi} {{\n    label=\"{}\";", dot(g));
                    for n in membres {
                        let gras = if *n == depart { ", penwidth=3" } else { "" };
                        let _ = writeln!(s, "    {} [label=\"{}\"{gras}];", ids[n], dot(&court(n)));
                    }
                    s.push_str("  }\n");
                }
                for (de, vers, genre) in aretes {
                    let style = match genre.as_str() {
                        "appel" => String::new(),
                        "reference" => " [style=dashed]".to_string(),
                        autre => format!(" [style=bold, label=\"{autre}\"]"),
                    };
                    let _ = writeln!(s, "  {} -> {}{style};", ids[de.as_str()], ids[vers.as_str()]);
                }
                s.push_str("}\n");
            }
        }
        s
    }
}

/// Nom court d'un chemin pour un export : sans la crate, déjà portée par le groupe.
fn court(chemin: &str) -> String {
    match chemin.split_once("::") {
        Some((_, reste)) => reste.to_string(),
        None => chemin.to_string(),
    }
}

/// Échappement Mermaid : guillemets et chevrons (lus comme du HTML).
fn mermaid(s: &str) -> String {
    s.replace('"', "#quot;").replace('<', "#lt;").replace('>', "#gt;")
}

fn dot(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Graphe ECS des systèmes dont le chemin, ou la fonction qui les enregistre, contient le
/// motif ; `voisins` : avec les autres systèmes qui touchent les mêmes données.
pub fn ecs(conn: &Connection, motif: Option<&str>, voisins: bool, format: Option<Format>) -> Result<String> {
    let (_, systemes) = requete(
        conn,
        "SELECT DISTINCT systeme, coalesce(enregistre_par, ''), planification, coalesce(ensembles, ''),
                coalesce(apres, ''), coalesce(conditions, '')
         FROM v_systemes ORDER BY 2, 3, 4, 1",
    )?;
    let (_, acces) = requete(
        conn,
        "SELECT DISTINCT systeme, donnee, genre, mode FROM v_acces WHERE genre NOT IN ('local', 'entree') ORDER BY 1, 3, 2",
    )?;
    let correspond = |s: &[String]| motif.is_none_or(|m| s[0].contains(m) || s[1].contains(m));
    let mut retenus: BTreeSet<String> = systemes.iter().filter(|s| correspond(s)).map(|s| s[0].clone()).collect();
    if retenus.is_empty() {
        bail!("aucun système ne correspond");
    }
    if voisins {
        let donnees: HashSet<&str> =
            acces.iter().filter(|a| retenus.contains(&a[0]) && a[2] != "commandes").map(|a| a[1].as_str()).collect();
        retenus.extend(acces.iter().filter(|a| donnees.contains(a[1].as_str())).map(|a| a[0].clone()));
    }
    let mut par_systeme: BTreeMap<&str, Vec<&Vec<String>>> = BTreeMap::new();
    for a in acces.iter().filter(|a| retenus.contains(&a[0])) {
        par_systeme.entry(a[0].as_str()).or_default().push(a);
    }
    let Some(format) = format else {
        let mut s = String::new();
        let mut vus = HashSet::new();
        for sy in systemes.iter().filter(|s| retenus.contains(&s[0])) {
            if !vus.insert(&sy[0]) {
                continue;
            }
            let mut details = vec![sy[2].clone()];
            if !sy[3].is_empty() {
                details.push(sy[3].clone());
            }
            if !sy[4].is_empty() {
                details.push(format!("après {}", sy[4]));
            }
            if !sy[5].is_empty() {
                details.push(format!("si {}", sy[5]));
            }
            let _ = writeln!(s, "{}  [{}]  ← {}", sy[0], details.join(" · "), sy[1]);
            for a in par_systeme.get(sy[0].as_str()).into_iter().flatten() {
                let _ = writeln!(s, "    {:<12} {:<10} {}", a[3], a[2], a[1]);
            }
        }
        return Ok(s);
    };
    // Export : systèmes en rectangles, données en formes selon leur genre.
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut noeuds = String::new();
    let mut liens = String::new();
    for (sy, liste) in &par_systeme {
        let (si, nouveau) = id(format!("s:{sy}"), &mut ids);
        if nouveau {
            match format {
                Format::Mermaid => {
                    let _ = writeln!(noeuds, "  {si}[\"{}\"]", mermaid(&court(sy)));
                }
                Format::Dot => {
                    let _ = writeln!(noeuds, "  {si} [shape=box, label=\"{}\"];", dot(&court(sy)));
                }
            }
        }
        for a in liste {
            if a[2] == "commandes" {
                continue;
            }
            let (di, nouveau) = id(format!("d:{}", a[1]), &mut ids);
            let nom = a[1].rsplit("::").next().unwrap_or(&a[1]).to_string();
            let nom = if a[1].contains('<') { court(&a[1]) } else { nom };
            if nouveau {
                match format {
                    Format::Mermaid => {
                        let n = mermaid(&nom);
                        let forme = match a[2].as_str() {
                            "composant" => format!("([\"{n}\"])"),
                            "ressource" => format!("[(\"{n}\")]"),
                            "message" | "evenement" => format!(">\"{n}\"]"),
                            _ => format!("{{{{\"{n}\"}}}}"),
                        };
                        let _ = writeln!(noeuds, "  {di}{forme}");
                    }
                    Format::Dot => {
                        let forme = match a[2].as_str() {
                            "composant" => "ellipse",
                            "ressource" => "cylinder",
                            "message" | "evenement" => "cds",
                            _ => "hexagon",
                        };
                        let _ = writeln!(noeuds, "  {di} [shape={forme}, label=\"{}\"];", dot(&nom));
                    }
                }
            }
            let ecrit = matches!(a[3].as_str(), "ecriture" | "modification" | "exclusif");
            let filtre = matches!(a[3].as_str(), "avec" | "sans" | "existence" | "change");
            match format {
                Format::Mermaid => {
                    let l = if ecrit {
                        format!("  {si} --> {di}")
                    } else if filtre {
                        format!("  {di} -.-> {si}")
                    } else {
                        format!("  {di} --> {si}")
                    };
                    let _ = writeln!(liens, "{l}");
                }
                Format::Dot => {
                    let l = if ecrit {
                        format!("  {si} -> {di} [color=red];")
                    } else if filtre {
                        format!("  {di} -> {si} [style=dashed];")
                    } else {
                        format!("  {di} -> {si};")
                    };
                    let _ = writeln!(liens, "{l}");
                }
            }
        }
    }
    Ok(match format {
        Format::Mermaid => format!("flowchart LR\n{noeuds}{liens}"),
        Format::Dot => format!("digraph ecs {{\n  rankdir=LR;\n  node [fontname=\"monospace\"];\n{noeuds}{liens}}}\n"),
    })
}

/// Identifiant d'export d'un nœud ; vrai s'il est nouveau.
fn id(cle: String, ids: &mut HashMap<String, String>) -> (String, bool) {
    let n = ids.len();
    match ids.get(&cle) {
        Some(i) => (i.clone(), false),
        None => {
            let i = format!("n{n}");
            ids.insert(cle, i.clone());
            (i, true)
        }
    }
}

/// Couplage entre domaines : données écrites par les systèmes d'un module et lues par ceux
/// d'un autre. Ce sont les coutures à repenser en premier.
pub const COUPLAGE: &str = "
WITH a AS (
    SELECT depot, split_part(systeme, '::', 2) AS module, donnee, genre, mode
    FROM v_acces WHERE genre IN ('composant', 'ressource', 'message', 'evenement')
)
SELECT e.depot, e.module AS ecrit_par, l.module AS lu_par, count(DISTINCT e.donnee) AS donnees,
       string_agg(DISTINCT split_part(e.donnee, '::', -1), ', ') AS lesquelles
FROM a e JOIN a l ON e.depot = l.depot AND e.donnee = l.donnee AND e.module <> l.module
WHERE e.mode IN ('ecriture', 'modification')
  AND l.mode IN ('lecture', 'change', 'existence', 'avec', 'sans', 'declencheur')
GROUP BY ALL ORDER BY donnees DESC, 1, 2, 3";

#[cfg(test)]
mod tests {
    use super::*;

    fn graphe() -> Graphe {
        let mut g = Graphe {
            noeuds: HashMap::new(),
            sortants: HashMap::new(),
            entrants: HashMap::new(),
            filtres: Filtres { externes: false, tests: false },
        };
        for n in ["c::main", "c::app::app", "c::z::<P as Plugin>::build", "c::z::peupler", "c::tests::essai"] {
            g.noeuds.insert(n.into(), Noeud { test: n.contains("tests"), ..Noeud::default() });
        }
        for (de, vers, genre) in [
            ("c::main", "c::app::app", "appel"),
            ("c::app::app", "c::z::<P as Plugin>::build", "plugin"),
            ("c::z::<P as Plugin>::build", "c::z::peupler", "systeme"),
            ("c::z::peupler", "std::mem::take", "appel"),
            ("c::tests::essai", "c::z::peupler", "appel"),
        ] {
            g.sortants.entry(de.into()).or_default().push(Lien { autre: vers.into(), genre: genre.into(), nombre: 1 });
            g.entrants.entry(vers.into()).or_default().push(Lien { autre: de.into(), genre: genre.into(), nombre: 1 });
        }
        g
    }

    #[test]
    fn resolution_et_chemin() {
        let g = graphe();
        assert_eq!(g.resoudre("peupler").unwrap(), "c::z::peupler");
        assert!(g.resoudre("std::mem::take").is_err());
        let v = g.chemin("c::main", "c::z::peupler").unwrap();
        let noms: Vec<&str> = v.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(noms, ["c::main", "c::app::app", "c::z::<P as Plugin>::build", "c::z::peupler"]);
        let genres: Vec<&str> = v.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(genres, ["", "appel", "plugin", "systeme"]);
    }

    #[test]
    fn filtres() {
        let g = graphe();
        // Le test qui appelle `peupler` et `std` sont filtrés.
        let (n, _) = g.sous_graphe("c::z::peupler", Sens::Deux, 1);
        assert_eq!(n.len(), 2);
        let e = g.exporter(&n, &g.sous_graphe("c::z::peupler", Sens::Deux, 1).1, Format::Mermaid, "c::z::peupler");
        assert!(e.contains("#lt;P as Plugin#gt;::build"));
    }
}
