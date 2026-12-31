//! Le lien d'un bot : un WebSocket qui ne bloque pas, pour que quelques fils en servent mille.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use beta1_common::protocol::ClientMessage;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Bytes, Message, WebSocket};

/// Attente au plus de l'ouverture.
const ATTENTE_OUVERTURE: Duration = Duration::from_secs(20);
/// Octets lus d'avance par un lien lent : le retard doit rester dans le réseau, pas dans le bot.
const LECTURE_LENTE: usize = 4096;
/// Octets lus d'avance par les autres : tungstenite en réserve 128 Kio, et mille bots sont sur la même machine.
const LECTURE: usize = 16 * 1024;
/// Débit gardé en réserve par un lien lent (s).
const RESERVE: f64 = 0.25;

/// Un lien qui ne lit que tant d'octets par seconde.
#[derive(Debug, Clone)]
struct Debit {
    par_seconde: f64,
    credit: f64,
    maj: Instant,
}

impl Debit {
    fn new(par_seconde: f64, t: Instant) -> Debit {
        Debit { par_seconde, credit: 0.0, maj: t }
    }

    /// Peut-il lire à `t` ?
    fn libre(&mut self, t: Instant) -> bool {
        self.credit += t.duration_since(self.maj).as_secs_f64() * self.par_seconde;
        self.credit = self.credit.min(self.par_seconde * RESERVE);
        self.maj = t;
        self.credit > 0.0
    }

    fn payer(&mut self, octets: usize) {
        self.credit -= octets as f64;
    }
}

/// Un lien ouvert.
pub struct Lien {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    debit: Option<Debit>,
}

/// Une lecture ou une écriture qui n'a rien pu faire pour l'instant.
fn attente(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if io.kind() == ErrorKind::WouldBlock)
}

impl Lien {
    /// Ouvre `url` et y dit `bonjour` ; `debit` : octets par seconde qu'il lit au plus.
    pub fn ouvrir(url: &str, bonjour: &ClientMessage, debit: Option<f64>) -> Result<Lien> {
        let requete = url.into_client_request().context("adresse")?;
        let defaut = if requete.uri().scheme_str() == Some("wss") { 443 } else { 80 };
        let hote = requete.uri().host().context("adresse sans hôte")?.trim_matches(['[', ']']).to_owned();
        let port = requete.uri().port_u16().unwrap_or(defaut);
        let tcp = TcpStream::connect((hote.as_str(), port)).context("connexion")?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(ATTENTE_OUVERTURE))?;
        tcp.set_write_timeout(Some(ATTENTE_OUVERTURE))?;
        let lecture = if debit.is_some() { LECTURE_LENTE } else { LECTURE };
        let config = WebSocketConfig::default().read_buffer_size(lecture);
        let (ws, _) = tungstenite::client_tls_with_config(requete, tcp, Some(config), None)
            .map_err(|e| anyhow!("poignée de main : {e}"))?;
        let mut lien = Lien { ws, debit: debit.map(|d| Debit::new(d, Instant::now())) };
        lien.envoyer(bonjour)?;
        let tcp = match lien.ws.get_ref() {
            MaybeTlsStream::Plain(s) => s,
            MaybeTlsStream::Rustls(s) => s.get_ref(),
            _ => bail!("flux inconnu"),
        };
        tcp.set_nonblocking(true)?;
        Ok(lien)
    }

    /// Le message suivant, s'il est arrivé (et si le débit du lien le laisse passer).
    pub fn lire(&mut self, t: Instant) -> Result<Option<Bytes>> {
        if self.debit.as_mut().is_some_and(|d| !d.libre(t)) {
            return Ok(None);
        }
        loop {
            match self.ws.read() {
                Ok(Message::Binary(b)) => {
                    if let Some(d) = &mut self.debit {
                        d.payer(b.len());
                    }
                    return Ok(Some(b));
                }
                Ok(Message::Close(_)) => bail!("fermé par le serveur"),
                // Les échos du serveur : tungstenite y répond à la lecture suivante.
                Ok(_) => {}
                Err(e) if attente(&e) => return Ok(None),
                Err(e) => return Err(anyhow!("lien coupé : {e}")),
            }
        }
    }

    /// Envoie `m` ; ce qui ne passe pas tout de suite part à l'envoi ou à l'écho suivant.
    pub fn envoyer(&mut self, m: &ClientMessage) -> Result<()> {
        match self.ws.send(Message::Binary(m.encode().into())) {
            Err(e) if !attente(&e) => Err(anyhow!("envoi : {e}")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_lien_lent_tient_son_debit() {
        let t = Instant::now();
        let mut d = Debit::new(10_000.0, t);
        let mut lus = 0;
        // Dix secondes, au pas de 10 ms, de messages de 1 500 octets toujours prêts.
        for k in 1..=1000 {
            if d.libre(t + Duration::from_millis(10 * k)) {
                d.payer(1500);
                lus += 1500;
            }
        }
        assert!((98_000..=102_000).contains(&lus), "{lus}");
        // Une minute de silence ne vaut pas une minute de rafale.
        assert!(d.libre(t + Duration::from_secs(70)));
        assert!(d.credit <= 2500.0);
    }
}
