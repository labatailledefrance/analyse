//! Ce que regarde un bot : un point, ou une caméra qui va d'un endroit à l'autre comme un joueur qui suit plusieurs
//! fronts. Elle ne dit sa vue qu'après [`RENVOI`] mètres, comme le client.

use beta1_common::geo::Pos;
use beta1_common::protocol::{ClientMessage, RAYON_MAX};
use beta1_common::rng::{hash3, uniform};

/// Déplacement qui fait renvoyer la vue (m) : celui du client.
const RENVOI: f32 = 25.0;

/// La caméra d'un bot.
#[derive(Debug, Clone)]
pub struct Camera {
    /// Point visé.
    pub centre: Pos,
    /// Milieu et rayon (m) du disque où elle reste.
    milieu: Pos,
    rayon: f32,
    /// Vitesse (m/s) ; 0 : elle ne bouge pas.
    vitesse: f32,
    graine: u64,
    /// Rang du but courant, qui suffit à le retrouver.
    but: u64,
    envoyee: Option<Pos>,
}

/// Point uniforme du disque de `rayon` mètres autour de `milieu`, tiré de `h`.
pub fn dans_le_disque(milieu: Pos, rayon: f32, h: u64) -> Pos {
    let r = rayon * uniform(hash3(h, 1, 0)).sqrt();
    let a = std::f32::consts::TAU * uniform(hash3(h, 2, 0));
    milieu.offset([r * a.cos(), r * a.sin()])
}

impl Camera {
    /// Une caméra posée au hasard à moins de `rayon` mètres de `milieu`.
    pub fn new(graine: u64, milieu: Pos, rayon: f32, vitesse: f32) -> Camera {
        let centre = dans_le_disque(milieu, rayon, hash3(graine, 0, 0));
        Camera { centre, milieu, rayon, vitesse, graine, but: 1, envoyee: None }
    }

    /// Avance de `dt` secondes vers son but, puis vers le suivant.
    pub fn avancer(&mut self, dt: f32) {
        let pas = self.vitesse * dt;
        if pas <= 0.0 {
            return;
        }
        let but = dans_le_disque(self.milieu, self.rayon, hash3(self.graine, self.but, 0));
        let [x, y] = self.centre.vector_to(but);
        let reste = x.hypot(y);
        if reste <= pas {
            self.centre = but;
            self.but += 1;
        } else {
            self.centre = self.centre.offset([x / reste * pas, y / reste * pas]);
        }
    }

    /// La vue à envoyer, si elle a assez bougé depuis la dernière.
    pub fn message(&mut self) -> Option<ClientMessage> {
        if self.envoyee.is_some_and(|e| e.distance(self.centre) < RENVOI) {
            return None;
        }
        self.envoyee = Some(self.centre);
        Some(ClientMessage::vue(self.centre, RAYON_MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUESSANT: Pos = Pos { tile: beta1_common::geo::TileId { ix: 100, iy: 6840 }, local: [0.0; 2] };

    #[test]
    fn posee_elle_ne_parle_qu_une_fois() {
        let mut c = Camera::new(1, OUESSANT, 500.0, 0.0);
        assert!(c.message().is_some());
        c.avancer(60.0);
        assert!(c.message().is_none());
    }

    #[test]
    fn en_survol_elle_reste_dans_son_disque() {
        let mut c = Camera::new(7, OUESSANT, 2000.0, 150.0);
        let (mut envois, mut buts) = (0, c.but);
        for _ in 0..6000 {
            let avant = c.centre;
            c.avancer(0.1);
            assert!(avant.distance(c.centre) < 15.1);
            assert!(OUESSANT.distance(c.centre) < 2001.0);
            envois += u32::from(c.message().is_some());
        }
        buts = c.but - buts;
        // 90 km en dix minutes : une vue tous les 30 m, et une trentaine d'endroits au moins.
        assert!((2500..=3600).contains(&envois), "{envois}");
        assert!(buts > 20, "{buts}");
    }
}
