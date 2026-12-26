//! Ce qu'un bot mesure, et le rapport de tous : débit par joueur face aux 60 ko/s visés (H-05), par type de message,
//! régularité des états, ordres pris en compte, liens que le serveur a ralentis.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

use beta1_common::messages::SERVEUR;
use beta1_common::protocol::{NiveauLiaison, TICKS_PER_SECOND};

/// Débit visé par joueur (octets par seconde), quelle que soit sa vue (H-05).
const BUDGET: u32 = 60_000;

/// Quand on mesure : une fois tout le monde arrivé.
#[derive(Debug, Clone, Copy)]
pub struct Fenetre {
    pub debut: Instant,
    /// Durée (s).
    pub duree: u32,
}

impl Fenetre {
    /// Seconde de mesure de l'instant `t` ; `None` : avant ou après.
    fn seconde(&self, t: Instant) -> Option<u32> {
        let s = t.checked_duration_since(self.debut)?.as_secs();
        u32::try_from(s).ok().filter(|&s| s < self.duree)
    }

    pub fn fin(&self) -> Instant {
        self.debut + Duration::from_secs(self.duree.into())
    }
}

/// Octets et messages d'un type, pendant une seconde.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ligne {
    seconde: u32,
    /// Rang du type dans [`SERVEUR`].
    message: u8,
    octets: u32,
    messages: u32,
}

/// Ce qu'est le bot dans l'essai.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Profil {
    pub joueur: u32,
    /// Sa caméra se déplace.
    pub survol: bool,
    /// Son lien ne lit que tant d'octets par seconde.
    pub lent: bool,
}

/// Les ordres d'un bot.
#[derive(Debug, Clone, Default)]
pub struct Ordres {
    pub donnes: u32,
    /// Délai entre l'envoi et l'état où l'unité a ce but (ms).
    pub vus: Vec<u32>,
    /// Jamais vus : un autre ordre l'a emporté, ou le serveur ne l'a pas pris.
    pub sans_effet: u32,
    /// Dits perdus par le serveur (débit, charge).
    pub perdus: u32,
}

/// Le relevé d'un bot.
#[derive(Debug, Clone)]
pub struct Releve {
    pub profil: Profil,
    fenetre: Fenetre,
    /// Pourquoi il n'est plus en jeu.
    pub parti: Option<String>,
    lignes: Vec<Ligne>,
    /// Première ligne de la seconde en cours.
    seconde: usize,
    /// Délais entre deux états (ms).
    intervalles: Vec<u32>,
    /// Premier et dernier états de la mesure.
    etats: Option<[(u64, Instant); 2]>,
    /// Le pire que le serveur ait dit de son lien.
    pub niveau: NiveauLiaison,
    pub ordres: Ordres,
}

impl Releve {
    pub fn new(profil: Profil, fenetre: Fenetre) -> Releve {
        Releve {
            profil,
            fenetre,
            parti: None,
            lignes: Vec::new(),
            seconde: 0,
            intervalles: Vec::new(),
            etats: None,
            niveau: NiveauLiaison::Libre,
            ordres: Ordres::default(),
        }
    }

    /// Compte un message reçu à `t`.
    pub fn compter(&mut self, message: usize, octets: usize, t: Instant) {
        let Some(seconde) = self.fenetre.seconde(t) else { return };
        if self.lignes.last().is_none_or(|l| l.seconde != seconde) {
            self.seconde = self.lignes.len();
        }
        let message = message as u8;
        let ligne = match self.lignes[self.seconde..].iter().position(|l| l.message == message) {
            Some(k) => self.seconde + k,
            None => {
                self.lignes.push(Ligne { seconde, message, ..Ligne::default() });
                self.lignes.len() - 1
            }
        };
        self.lignes[ligne].octets += octets as u32;
        self.lignes[ligne].messages += 1;
    }

    /// L'état du tick `tick` est arrivé à `t`.
    pub fn etat(&mut self, tick: u64, t: Instant) {
        if self.fenetre.seconde(t).is_none() {
            return;
        }
        match &mut self.etats {
            None => self.etats = Some([(tick, t); 2]),
            Some([_, dernier]) => {
                self.intervalles.push(t.duration_since(dernier.1).as_millis() as u32);
                *dernier = (tick, t);
            }
        }
    }

    /// Octets reçus à chaque seconde de la mesure.
    fn debits(&self) -> Vec<u32> {
        let mut d = vec![0; self.fenetre.duree as usize];
        self.lignes.iter().for_each(|l| d[l.seconde as usize] += l.octets);
        d
    }

    /// Vitesse du temps du jeu vue par ce bot : 1 = le temps réel.
    fn vitesse(&self) -> Option<f64> {
        let [(tick0, t0), (tick1, t1)] = self.etats?;
        let reel = t1.duration_since(t0).as_secs_f64();
        (reel > 0.0).then(|| (tick1 - tick0) as f64 / f64::from(TICKS_PER_SECOND) / reel)
    }
}

/// Quantile `q` d'une liste triée ; 0 si elle est vide.
fn quantile(tries: &[u32], q: f64) -> u32 {
    let k = (tries.len() as f64 * q).ceil() as usize;
    tries.get(k.saturating_sub(1)).copied().unwrap_or_default()
}

/// Moyenne et quantiles, en milliers, d'une liste d'octets par seconde.
fn debit(nom: &str, mut d: Vec<u32>) -> String {
    d.sort_unstable();
    let k = |v: u32| f64::from(v) / 1000.0;
    let moyenne = d.iter().map(|&v| f64::from(v)).sum::<f64>() / d.len().max(1) as f64 / 1000.0;
    let trop = d.len() - d.partition_point(|&v| v <= BUDGET);
    format!(
        "| {nom} | {moyenne:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} % |\n",
        k(quantile(&d, 0.5)),
        k(quantile(&d, 0.95)),
        k(quantile(&d, 0.99)),
        k(quantile(&d, 1.0)),
        100.0 * trop as f64 / d.len().max(1) as f64
    )
}

/// Quels joueurs entrent dans un groupe du rapport.
type Garde = fn(&Profil) -> bool;

/// Le rapport de tous les bots, en Markdown.
pub fn rapport(releves: &[Releve]) -> String {
    let presents: Vec<&Releve> = releves.iter().filter(|r| r.parti.is_none()).collect();
    let mut s = format!("{} joueurs, {} encore en jeu à la fin\n", releves.len(), presents.len());
    let mut raisons: BTreeMap<&str, usize> = BTreeMap::new();
    releves.iter().filter_map(|r| r.parti.as_deref()).for_each(|p| *raisons.entry(p).or_default() += 1);
    raisons.iter().for_each(|(p, n)| s += &format!("- {n} partis : {p}\n"));

    s += "\n| Débit par joueur (ko/s) | moyenne | p50 | p95 | p99 | max | au-delà de 60 |\n|---|---|---|---|---|---|---|\n";
    let groupes: [(&str, Garde); 4] = [
        ("tous", |_| true),
        ("caméra posée", |p| !p.survol && !p.lent),
        ("en survol", |p| p.survol && !p.lent),
        ("lien lent", |p| p.lent),
    ];
    for (nom, garde) in groupes {
        let d: Vec<u32> = presents.iter().filter(|r| garde(&r.profil)).flat_map(|r| r.debits()).collect();
        if !d.is_empty() {
            s += &debit(nom, d);
        }
    }
    s += &types(&presents);
    s += &regularite(&presents);
    s += &ordres(releves);
    s
}

/// Ce que pèse chaque type de message.
fn types(presents: &[&Releve]) -> String {
    let mut par_type = [[0u64; 2]; SERVEUR.len()];
    for l in presents.iter().flat_map(|r| &r.lignes) {
        let [octets, messages] = &mut par_type[usize::from(l.message)];
        *octets += u64::from(l.octets);
        *messages += u64::from(l.messages);
    }
    let total: u64 = par_type.iter().map(|t| t[0]).sum();
    let secondes: f64 = presents.iter().map(|r| f64::from(r.fenetre.duree)).sum::<f64>().max(1.0);
    let duree = presents.first().map_or(1.0, |r| f64::from(r.fenetre.duree.max(1)));
    let mut rangs: Vec<usize> = (0..SERVEUR.len()).filter(|&k| par_type[k][1] > 0).collect();
    rangs.sort_by_key(|&k| (std::cmp::Reverse(par_type[k][0]), k));
    let mut s = format!("\nTotal : {:.1} Mbit/s\n", total as f64 * 8.0 / duree / 1e6);
    s += "\n| Message | ko/s par joueur | part | messages/s | octets par message |\n|---|---|---|---|---|\n";
    for k in rangs {
        let [octets, messages] = par_type[k].map(|v| v as f64);
        let _ = writeln!(
            s,
            "| {} | {:.2} | {:.1} % | {:.2} | {:.0} |",
            SERVEUR[k],
            octets / secondes / 1000.0,
            100.0 * octets / total.max(1) as f64,
            messages / secondes,
            octets / messages
        );
    }
    s
}

/// Régularité des états, vitesse du temps, liens ralentis.
fn regularite(presents: &[&Releve]) -> String {
    let mut i: Vec<u32> = presents.iter().filter(|r| !r.profil.lent).flat_map(|r| r.intervalles.clone()).collect();
    i.sort_unstable();
    let [p50, p99, max] = [0.5, 0.99, 1.0].map(|q| quantile(&i, q));
    let mut s = format!("\nUn état toutes les {p50} ms (p99 {p99}, max {max}), liens lents à part\n");
    let v: Vec<f64> = presents.iter().filter(|r| !r.profil.lent).filter_map(|r| r.vitesse()).collect();
    if !v.is_empty() {
        let _ = writeln!(s, "Vitesse du temps : ×{:.3}", v.iter().sum::<f64>() / v.len() as f64);
    }
    for niveau in NiveauLiaison::TOUS.into_iter().skip(1) {
        let [lents, autres] =
            [true, false].map(|lent| presents.iter().filter(|r| r.niveau == niveau && r.profil.lent == lent).count());
        if lents + autres > 0 {
            let _ = writeln!(s, "Liens ralentis jusqu'à {niveau:?} : {lents} lents, {autres} autres");
        }
    }
    s
}

/// Ce que sont devenus les ordres.
fn ordres(releves: &[Releve]) -> String {
    let donnes: u32 = releves.iter().map(|r| r.ordres.donnes).sum();
    if donnes == 0 {
        return String::new();
    }
    let mut vus: Vec<u32> = releves.iter().flat_map(|r| r.ordres.vus.clone()).collect();
    vus.sort_unstable();
    let sans_effet: u32 = releves.iter().map(|r| r.ordres.sans_effet).sum();
    let perdus: u32 = releves.iter().map(|r| r.ordres.perdus).sum();
    format!(
        "\nOrdres : {donnes} donnés, {} vus en {} ms (p99 {}), {sans_effet} sans effet vu, {perdus} dits perdus\n",
        vus.len(),
        quantile(&vus, 0.5),
        quantile(&vus, 0.99)
    )
}

/// Écrit chaque seconde de chaque joueur, par type de message, en CSV : à lire avec `analyse sql` (`read_csv`).
pub fn ecrire(releves: &[Releve], vers: &mut impl Write) -> std::io::Result<()> {
    writeln!(vers, "joueur,survol,lent,seconde,message,octets,messages")?;
    for r in releves {
        let Profil { joueur, survol, lent } = r.profil;
        for l in &r.lignes {
            let nom = SERVEUR[usize::from(l.message)];
            writeln!(vers, "{joueur},{survol},{lent},{},{nom},{},{}", l.seconde, l.octets, l.messages)?;
        }
    }
    vers.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fenetre() -> Fenetre {
        Fenetre { debut: Instant::now(), duree: 3 }
    }

    #[test]
    fn quantiles() {
        let v: Vec<u32> = (1..=100).collect();
        assert_eq!([0.0, 0.5, 0.99, 1.0].map(|q| quantile(&v, q)), [1, 50, 99, 100]);
        assert_eq!(quantile(&[], 0.5), 0);
    }

    #[test]
    fn comptes_par_seconde_et_par_type() {
        let f = fenetre();
        let a = |ms| f.debut + Duration::from_millis(ms);
        let mut r = Releve::new(Profil::default(), f);
        r.compter(3, 10, a(0));
        r.compter(4, 500, a(100));
        r.compter(3, 10, a(200));
        r.compter(3, 10, a(2500));
        // Hors de la mesure.
        r.compter(3, 10, a(3000));
        assert_eq!(r.debits(), [520, 0, 10]);
        let l = |seconde, message, octets, messages| Ligne { seconde, message, octets, messages };
        assert_eq!(r.lignes, [l(0, 3, 20, 2), l(0, 4, 500, 1), l(2, 3, 10, 1)]);
        let mut csv = Vec::new();
        ecrire(&[r], &mut csv).unwrap();
        let csv = String::from_utf8(csv).unwrap();
        assert_eq!(csv.lines().nth(2), Some("0,false,false,0,zombies,500,1"));
    }

    #[test]
    fn rapport_de_deux_joueurs() {
        let f = fenetre();
        let mut r = Releve::new(Profil { survol: true, ..Profil::default() }, f);
        for k in 0..30u64 {
            let t = f.debut + Duration::from_millis(100 * k);
            r.compter(3, 100, t);
            r.compter(4, 9_900, t);
            r.etat(1000 + 2 * k, t);
        }
        let mut perdu = Releve::new(Profil { joueur: 1, ..Profil::default() }, f);
        perdu.parti = Some("fermé par le serveur".into());
        let s = rapport(&[r, perdu]);
        assert!(s.starts_with("2 joueurs, 1 encore en jeu à la fin\n- 1 partis : fermé par le serveur\n"), "{s}");
        // 100 ko chaque seconde : au-delà du budget, toujours.
        assert!(s.contains("| en survol | 100.0 | 100.0 | 100.0 | 100.0 | 100.0 | 100.0 % |"), "{s}");
        assert!(!s.contains("caméra posée"), "{s}");
        assert!(s.contains("| zombies | 99.00 | 99.0 % | 10.00 | 9900 |"), "{s}");
        assert!(s.contains("Un état toutes les 100 ms (p99 100, max 100)"), "{s}");
        assert!(s.contains("Vitesse du temps : ×1.000"), "{s}");
        assert!(!s.contains("Ordres"), "{s}");
    }
}
