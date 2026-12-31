//! Un bot : un joueur sans écran. Il se connecte, regarde, suit quelques unités comme s'il les avait choisies, donne
//! des ordres si on le lui demande, et compte tout ce que le serveur lui envoie. Il ne décode que ce qui le fait agir :
//! mille bots ne doivent pas prendre au serveur les cœurs qu'on mesure.

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use beta1_common::geo::Pos;
use beta1_common::messages::{self, SERVEUR};
use beta1_common::protocol::{ClientMessage, Consigne, FINGERPRINT, ServerMessage, UniteVue};
use beta1_common::rng::{hash3, uniform};

use crate::camera::{Camera, dans_le_disque};
use crate::lien::Lien;
use crate::releve::{Fenetre, Profil, Releve};

/// Messages lus au plus d'un bot avant de passer au suivant.
const MESSAGES_PAR_TOUR: usize = 32;
/// Entre deux pas de la caméra : une image à 20 par seconde.
const PAS_CAMERA: Duration = Duration::from_millis(50);
/// Il garde sa sélection ce temps-là.
const SELECTION: Duration = Duration::from_secs(30);
/// Un ordre dont on ne voit pas l'effet en ce délai n'en a pas eu.
const ATTENTE_ORDRE: Duration = Duration::from_secs(5);
/// Portée d'un ordre autour du point visé (m).
const PORTEE_ORDRE: f32 = 300.0;
/// Écart (m) entre le but demandé et celui que montre l'état : la case praticable la plus proche.
const ECART_BUT: f32 = 30.0;

/// Ce que font tous les bots.
#[derive(Debug, Clone)]
pub struct Reglages {
    pub url: String,
    pub graine: u64,
    /// Où regarder ; vide : là où le serveur place la caméra.
    pub centres: Vec<Pos>,
    /// Rayon du disque où chacun regarde (m).
    pub dispersion: f32,
    /// Vitesse d'une caméra en survol (m/s).
    pub vitesse: f32,
    /// Unités suivies par chacun.
    pub suivies: usize,
    /// Entre deux ordres d'un même bot ; `None` : aucun ordre.
    pub ordres: Option<Duration>,
    /// Ce que lit un lien lent (octets par seconde).
    pub debit: f64,
    pub fenetre: Fenetre,
}

/// Un ordre dont on attend l'effet.
#[derive(Debug, Clone, Copy)]
struct EnRoute {
    unite: u32,
    but: Pos,
    parti: Instant,
}

/// Un joueur sans écran.
pub struct Bot<'a> {
    reglages: &'a Reglages,
    graine: u64,
    arrivee: Instant,
    lien: Option<Lien>,
    camera: Option<Camera>,
    /// Dernier pas de la caméra.
    pas: Instant,
    /// Unités sous sa caméra : le serveur n'en dit que ce qui change.
    unites: Vec<UniteVue>,
    selection: Vec<u32>,
    /// Quand il l'a faite ; `None` : à faire.
    choisie: Option<Instant>,
    /// La sélection n'est pas encore dite au serveur.
    a_dire: bool,
    prochain_ordre: Option<Instant>,
    en_route: Option<EnRoute>,
    releve: Releve,
}

impl<'a> Bot<'a> {
    pub fn new(reglages: &'a Reglages, profil: Profil, arrivee: Instant) -> Bot<'a> {
        let graine = hash3(reglages.graine, u64::from(profil.joueur), 0);
        // Les premiers ordres s'étalent sur une période : pas tous au même tick.
        let premier = |p: Duration| reglages.fenetre.debut + p.mul_f32(uniform(hash3(graine, 3, 0)));
        Bot {
            reglages,
            graine,
            arrivee,
            lien: None,
            camera: None,
            pas: arrivee,
            unites: Vec::new(),
            selection: Vec::new(),
            choisie: None,
            a_dire: false,
            prochain_ordre: reglages.ordres.map(premier),
            en_route: None,
            releve: Releve::new(profil, reglages.fenetre),
        }
    }

    /// Fait vivre le bot à `t` ; vrai s'il a eu quelque chose à lire.
    pub fn avancer(&mut self, t: Instant) -> bool {
        if self.releve.parti.is_some() || t < self.arrivee {
            return false;
        }
        let suite = match self.lien.take() {
            None => self.arriver().map(|l| (l, true)),
            Some(mut l) => self.jouer(&mut l, t).map(|lu| (l, lu)),
        };
        match suite {
            Ok((lien, lu)) => {
                self.lien = Some(lien);
                lu
            }
            Err(e) => {
                self.releve.parti = Some(format!("{e:#}"));
                false
            }
        }
    }

    /// Le relevé, une fois l'essai fini.
    pub fn finir(self) -> Releve {
        self.releve
    }

    fn arriver(&self) -> Result<Lien> {
        let debit = self.releve.profil.lent.then_some(self.reglages.debit);
        Lien::ouvrir(&self.reglages.url, &ClientMessage::Hello { fingerprint: FINGERPRINT }, debit)
    }

    fn jouer(&mut self, lien: &mut Lien, t: Instant) -> Result<bool> {
        let mut lu = false;
        for _ in 0..MESSAGES_PAR_TOUR {
            let Some(m) = lien.lire(t)? else { break };
            self.recevoir(&m, t)?;
            lu = true;
        }
        for m in self.envois(t) {
            lien.envoyer(&m)?;
        }
        Ok(lu)
    }

    fn recevoir(&mut self, m: &[u8], t: Instant) -> Result<()> {
        let rang = messages::rang(m, &SERVEUR);
        self.releve.compter(rang, m.len(), t);
        if !matches!(SERVEUR[rang], "welcome" | "rejected" | "state" | "liaison" | "ordre_perdu" | "unites") {
            return Ok(());
        }
        match ServerMessage::decode(m).map_err(|_| anyhow!("message « {} » illisible", SERVEUR[rang]))? {
            ServerMessage::Welcome { camera, .. } => self.camera = Some(self.poser_camera(camera)),
            ServerMessage::Rejected { reason } => bail!("refusé : {reason:?}"),
            ServerMessage::State { tick, .. } => self.releve.etat(tick, t),
            ServerMessage::Liaison { niveau } => self.releve.niveau = self.releve.niveau.max(niveau),
            ServerMessage::OrdrePerdu { .. } => self.releve.ordres.perdus += 1,
            ServerMessage::Unites { unites, .. } => {
                let mut vues = std::mem::take(&mut self.unites);
                unites.recevoir(&mut vues);
                self.regarder(&vues, t);
                self.unites = vues;
            }
            _ => {}
        }
        Ok(())
    }

    fn poser_camera(&self, depart: Pos) -> Camera {
        let centres = &self.reglages.centres;
        let k = self.releve.profil.joueur as usize;
        let milieu = if centres.is_empty() { depart } else { centres[k % centres.len()] };
        let vitesse = if self.releve.profil.survol { self.reglages.vitesse } else { 0.0 };
        Camera::new(self.graine, milieu, self.reglages.dispersion, vitesse)
    }

    /// Les unités sous sa caméra : son ordre a-t-il pris, et qui suivre ?
    fn regarder(&mut self, unites: &[UniteVue], t: Instant) {
        if let Some(o) = self.en_route
            && unites.iter().any(|u| u.numero == o.unite && u.but.is_some_and(|b| b.distance(o.but) < ECART_BUT))
        {
            self.releve.ordres.vus.push(t.duration_since(o.parti).as_millis() as u32);
            self.en_route = None;
        }
        if self.choisie.is_none() && !unites.is_empty() {
            // Des numéros qui se suivent : le plus souvent, un même groupe.
            let n = self.reglages.suivies.min(unites.len());
            let debut = hash3(self.graine, 4, unites[0].numero.into()) as usize % (unites.len() - n + 1);
            self.selection = unites[debut..debut + n].iter().map(|u| u.numero).collect();
            (self.choisie, self.a_dire) = (Some(t), true);
        }
    }

    /// Ce qu'il envoie à `t` : sa vue, sa sélection, un ordre.
    fn envois(&mut self, t: Instant) -> Vec<ClientMessage> {
        let Some(camera) = &mut self.camera else { return Vec::new() };
        let mut envois = Vec::new();
        let dt = t.duration_since(self.pas);
        if dt >= PAS_CAMERA {
            self.pas = t;
            camera.avancer(dt.as_secs_f32());
            envois.extend(camera.message());
        }
        let centre = camera.centre;
        if self.choisie.is_some_and(|c| t.duration_since(c) >= SELECTION) {
            self.choisie = None;
        }
        if std::mem::take(&mut self.a_dire) {
            envois.push(ClientMessage::Suivre { unites: self.selection.clone() });
        }
        if self.en_route.is_some_and(|o| t.duration_since(o.parti) >= ATTENTE_ORDRE) {
            self.releve.ordres.sans_effet += 1;
            self.en_route = None;
        }
        envois.extend(self.ordonner(centre, t));
        envois
    }

    /// Une de ses unités rejoint un point proche, s'il est temps et que l'ordre d'avant est jugé.
    fn ordonner(&mut self, centre: Pos, t: Instant) -> Option<ClientMessage> {
        let periode = self.reglages.ordres?;
        if self.prochain_ordre.is_none_or(|p| t < p) || self.en_route.is_some() || self.selection.is_empty() {
            return None;
        }
        self.prochain_ordre = Some(t + periode);
        self.releve.ordres.donnes += 1;
        let h = hash3(self.graine, 5, self.releve.ordres.donnes.into());
        let unite = self.selection[h as usize % self.selection.len()];
        let but = dans_le_disque(centre, PORTEE_ORDRE, h).normalized();
        self.en_route = Some(EnRoute { unite, but, parti: t });
        Some(ClientMessage::Ordre { unites: vec![unite], consigne: Consigne::Rejoindre { but } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beta1_common::geo::TileId;
    use beta1_common::protocol::Depart;
    use std::net::{TcpListener, TcpStream};
    use tungstenite::{Message, WebSocket};

    const OUESSANT: Pos = Pos { tile: TileId { ix: 100, iy: 6840 }, local: [0.0; 2] };

    fn reglages(url: String) -> Reglages {
        Reglages {
            url,
            graine: 1,
            centres: Vec::new(),
            dispersion: 100.0,
            vitesse: 0.0,
            suivies: 2,
            ordres: None,
            debit: 30_000.0,
            fenetre: Fenetre { debut: Instant::now(), duree: 60 },
        }
    }

    /// Un serveur d'un seul joueur, mené par `f` après le `Hello`.
    fn serveur(f: impl FnOnce(&mut WebSocket<TcpStream>) + Send + 'static) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut ws = tungstenite::accept(l.accept().unwrap().0).unwrap();
            let bonjour = ClientMessage::decode(&ws.read().unwrap().into_data()).unwrap();
            assert_eq!(bonjour, ClientMessage::Hello { fingerprint: FINGERPRINT });
            f(&mut ws);
            // Écouter jusqu'au départ du bot : une prise fermée trop tôt perdrait ce qu'il n'a pas encore lu.
            while ws.read().is_ok() {}
        });
        url
    }

    fn dire(ws: &mut WebSocket<TcpStream>, m: &ServerMessage) {
        ws.send(Message::Binary(m.encode().into())).unwrap();
    }

    /// Fait vivre le bot jusqu'à `fini`, dix secondes au plus.
    fn vivre(bot: &mut Bot, fini: impl Fn(&Bot) -> bool) {
        let debut = Instant::now();
        while !fini(bot) {
            assert!(debut.elapsed() < Duration::from_secs(10), "{:?}", bot.releve);
            bot.avancer(Instant::now());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn il_regarde_compte_et_voit_la_porte() {
        let url = serveur(|ws| {
            let bienvenue = ServerMessage::Welcome {
                tick: 5,
                heure: 0,
                vitesse: 1,
                camera: OUESSANT,
                depart: Depart { publication: "0a".into(), densite: 0.0, zones: 1, sans_zombie: Vec::new() },
                catalogue: Vec::new(),
                affichage: Vec::new(),
            };
            dire(ws, &bienvenue);
            let vue = ClientMessage::decode(&ws.read().unwrap().into_data()).unwrap();
            let ClientMessage::Vue { centre, .. } = vue else { panic!("{vue:?}") };
            assert!(centre.distance(OUESSANT) <= 100.0);
            for tick in [6, 8, 10] {
                dire(ws, &ServerMessage::State { tick, joueurs: 1, cadence: 100 });
            }
            ws.close(None).unwrap();
        });
        let r = reglages(url);
        let mut bot = Bot::new(&r, Profil::default(), Instant::now());
        vivre(&mut bot, |b| b.releve.parti.is_some());
        let mut releve = bot.finir();
        assert_eq!(releve.parti.take().as_deref(), Some("fermé par le serveur"));
        let rapport = crate::releve::rapport(&[releve]);
        assert!(rapport.contains("| state |"), "{rapport}");
    }

    #[test]
    fn un_serveur_plein_le_dit() {
        let url = serveur(|ws| {
            dire(ws, &ServerMessage::Rejected { reason: beta1_common::protocol::RejectReason::Full });
        });
        let r = reglages(url);
        let mut bot = Bot::new(&r, Profil::default(), Instant::now());
        vivre(&mut bot, |b| b.releve.parti.is_some());
        assert_eq!(bot.finir().parti.as_deref(), Some("refusé : Full"));
    }

    #[test]
    fn un_ordre_par_periode_a_une_unite_choisie() {
        let r = Reglages { ordres: Some(Duration::from_secs(10)), ..reglages(String::new()) };
        let mut bot = Bot::new(&r, Profil::default(), r.fenetre.debut);
        let t = |s| r.fenetre.debut + Duration::from_secs(s);
        bot.camera = Some(bot.poser_camera(OUESSANT));
        // Rien à commander tant qu'il n'a choisi personne.
        assert!(!bot.envois(t(10)).iter().any(|m| matches!(m, ClientMessage::Ordre { .. })));
        (bot.selection, bot.choisie) = (vec![7, 9], Some(t(10)));
        let envois = bot.envois(t(11));
        let Some(ClientMessage::Ordre { unites, consigne: Consigne::Rejoindre { but } }) = envois.last() else {
            panic!("{envois:?}")
        };
        assert!([7, 9].contains(&unites[0]) && but.distance(OUESSANT) <= 400.0);
        // Le suivant attend sa période ; l'effet du premier, jamais vu, est compté.
        assert!(bot.envois(t(17)).is_empty());
        assert_eq!((bot.releve.ordres.donnes, bot.releve.ordres.sans_effet), (1, 1));
        assert_eq!(bot.envois(t(21)).len(), 1);
    }
}
