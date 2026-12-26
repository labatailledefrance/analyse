//! Bots de charge de La Bataille de France : des centaines de joueurs sans écran dans un seul programme, sur le vrai
//! protocole, pour mesurer ce que le serveur leur envoie face aux 60 ko/s par joueur visés (H-05) et ce qu'ils lui
//! coûtent. À lancer contre un serveur qu'on administre.

mod bot;
mod camera;
mod lien;
mod releve;

use std::io::BufWriter;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use beta1_common::geo::Pos;
use beta1_common::rng::{hash3, uniform};
use clap::Parser;

use bot::{Bot, Reglages};
use releve::{Fenetre, Profil, Releve};

/// Sommeil d'un fil dont aucun bot n'a rien reçu.
const PAUSE: Duration = Duration::from_millis(2);
/// Fils au plus sans réglage : le serveur mesuré tourne souvent sur la même machine.
const FILS: usize = 4;

/// Des joueurs sans écran, sur le vrai protocole.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Adresse du serveur : `ws://hôte:7425` en direct, `wss://hôte/ws` à travers l'ingress.
    url: String,
    /// Joueurs.
    #[arg(long, default_value_t = 10)]
    joueurs: u32,
    /// Durée de la mesure (s), une fois tout le monde arrivé.
    #[arg(long, default_value_t = 60)]
    duree: u32,
    /// Attente entre la dernière arrivée et la mesure (s).
    #[arg(long, default_value_t = 10)]
    chauffe: u32,
    /// Arrivées par seconde.
    #[arg(long, default_value_t = 20.0)]
    arrivees: f64,
    /// Part des joueurs dont la caméra se déplace.
    #[arg(long, default_value_t = 0.3)]
    survol: f32,
    /// Vitesse d'une caméra qui se déplace (m/s).
    #[arg(long, default_value_t = 150.0)]
    vitesse: f32,
    /// Point que l'on regarde, `X,Y` en Lambert-93 (m) ; répété, les joueurs s'y répartissent. Sans lui : la vue de
    /// départ du serveur.
    #[arg(long = "centre", value_parser = point)]
    centres: Vec<Pos>,
    /// Rayon du disque où chacun regarde autour de son point (m).
    #[arg(long, default_value_t = 2000.0)]
    dispersion: f32,
    /// Unités suivies par joueur, comme s'il les avait choisies (32 au plus).
    #[arg(long, default_value_t = 8)]
    suivies: usize,
    /// Ordres par minute et par joueur : de vraies unités se déplacent.
    #[arg(long, default_value_t = 0.0)]
    ordres: f64,
    /// Joueurs dont le lien ne suit pas.
    #[arg(long, default_value_t = 0)]
    lents: u32,
    /// Ce que lit un lien lent (ko/s).
    #[arg(long, default_value_t = 20.0)]
    debit: f64,
    /// Fils du programme.
    #[arg(long)]
    fils: Option<usize>,
    /// Graine des caméras, des sélections et des ordres.
    #[arg(long, default_value_t = 1)]
    graine: u64,
    /// Fichier CSV où écrire chaque seconde de chaque joueur, par type de message.
    #[arg(long)]
    releve: Option<PathBuf>,
}

/// Un point `X,Y` en Lambert-93 (m).
fn point(s: &str) -> Result<Pos> {
    let (x, y) = s.split_once(',').context("attendu : X,Y")?;
    let (x, y): (f64, f64) = (x.trim().parse()?, y.trim().parse()?);
    let (ix, iy) = ((x / 1000.0).floor(), (y / 1000.0).floor());
    Ok(Pos::new(ix as i32, iy as i32, (x - ix * 1000.0 - 500.0) as f32, (y - iy * 1000.0 - 500.0) as f32))
}

/// Fait vivre ces bots jusqu'à `fin`.
fn faire_jouer(mut bots: Vec<Bot>, fin: Instant) -> Vec<Releve> {
    loop {
        let t = Instant::now();
        if t >= fin {
            return bots.into_iter().map(Bot::finir).collect();
        }
        let mut lu = false;
        for b in &mut bots {
            lu |= b.avancer(Instant::now());
        }
        if !lu {
            std::thread::sleep(PAUSE);
        }
    }
}

/// Ce que fait le joueur `joueur` : les liens lents d'abord, puis la part voulue de survols, au hasard.
fn profil(args: &Args, joueur: u32) -> Profil {
    let survol = uniform(hash3(args.graine, u64::from(joueur), 1)) < args.survol;
    Profil { joueur, survol, lent: joueur < args.lents }
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.joueurs == 0 || args.duree == 0 || args.arrivees <= 0.0 || args.debit <= 0.0 {
        bail!("il faut au moins un joueur, une seconde de mesure, et des débits positifs");
    }
    if args.suivies > beta1_common::protocol::MAX_SUIVIES {
        bail!("{} unités suivies au plus", beta1_common::protocol::MAX_SUIVIES);
    }
    let depart = Instant::now();
    let arrivee = |k: u32| depart + Duration::from_secs_f64(f64::from(k) / args.arrivees);
    let debut = arrivee(args.joueurs) + Duration::from_secs(args.chauffe.into());
    let reglages = Reglages {
        url: args.url.clone(),
        graine: args.graine,
        centres: args.centres.clone(),
        dispersion: args.dispersion,
        vitesse: args.vitesse,
        suivies: args.suivies,
        ordres: (args.ordres > 0.0).then(|| Duration::from_secs_f64(60.0 / args.ordres)),
        debit: args.debit * 1000.0,
        fenetre: Fenetre { debut, duree: args.duree },
    };
    let fils = args.fils.unwrap_or(FILS).clamp(1, args.joueurs as usize);
    let mut lots: Vec<Vec<Bot>> = (0..fils).map(|_| Vec::new()).collect();
    for k in 0..args.joueurs {
        lots[k as usize % fils].push(Bot::new(&reglages, profil(&args, k), arrivee(k)));
    }
    eprintln!("mesure dans {:.0} s, pendant {} s", (debut - depart).as_secs_f64(), args.duree);

    let fin = reglages.fenetre.fin();
    let releves = std::thread::scope(|s| {
        let fils: Vec<_> = lots.into_iter().map(|lot| s.spawn(move || faire_jouer(lot, fin))).collect();
        fils.into_iter()
            .map(|f| f.join().map_err(|_| anyhow!("un fil s'est arrêté : mesure perdue")))
            .collect::<Result<Vec<_>>>()
    })?
    .concat();
    println!("{}", releve::rapport(&releves));
    if let Some(f) = &args.releve {
        let sortie = std::fs::File::create(f).with_context(|| f.display().to_string())?;
        releve::ecrire(&releves, &mut BufWriter::new(sortie))?;
        eprintln!("relevé : {}", f.display());
    }
    if releves.iter().all(|r| r.parti.is_some()) {
        bail!("aucun joueur n'est resté en jeu");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_point_en_lambert_93() {
        let p = point("100250, 6840750").unwrap();
        assert_eq!((p.tile.ix, p.tile.iy, p.local), (100, 6840, [-250.0, 250.0]));
        assert!(point("100250").is_err());
    }

    #[test]
    fn la_part_de_survols_est_tenue() {
        let args = Args::parse_from(["bots", "ws://x", "--lents", "3"]);
        let p: Vec<Profil> = (0..1000).map(|k| profil(&args, k)).collect();
        assert_eq!(p.iter().filter(|p| p.lent).count(), 3);
        assert!((250..350).contains(&p.iter().filter(|p| p.survol).count()));
    }
}
