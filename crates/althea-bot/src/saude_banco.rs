//! Banco (MongoDB) instável (`utils/saudeBanco.js`): avisa no Log administrativo
//! de cada servidor quando um banco fica fora do ar por mais de 1 minuto, e de
//! novo quando ele volta. O driver em Rust não tem os eventos de conexão do
//! mongoose: um ping a cada 15 s faz esse papel. A repetição de operações que o
//! `comRepeticao` fazia é a do próprio driver (leituras e gravações repetíveis).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::doc;
use mongodb::Database;
use poise::serenity_prelude as serenity;

use crate::estado::Dados;

const AVISAR_APOS: Duration = Duration::from_secs(60);
const ATUALIZAR_CANAIS: Duration = Duration::from_secs(10 * 60);
const CONFERIR_A_CADA: Duration = Duration::from_secs(15);
const PING_MAXIMO: Duration = Duration::from_secs(3);

/// Canal do Log Admin de cada servidor, guardado enquanto o banco está no ar.
static CANAIS: LazyLock<Mutex<HashMap<u64, u64>>> = LazyLock::new(Mutex::default);

async fn atualizar_canais(ctx: &serenity::Context, dados: &Dados) {
    let guilds: Vec<u64> = ctx.cache.guilds().iter().map(|g| g.get()).collect();
    for g in guilds {
        if let Ok(Some(c)) = dados.banco.config_do_servidor(g).await
            && let Some(log) = c.canais.log
        {
            CANAIS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(g, log);
        }
    }
}

/// `avisarNoLog`: manda um embed "🗄️ Banco de dados" em cada Log Admin conhecido.
pub async fn avisar_no_log(ctx: &serenity::Context, texto: &str, cor: u32) {
    let canais: std::collections::BTreeSet<u64> = CANAIS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .copied()
        .collect();
    for canal in canais {
        let embed = serenity::CreateEmbed::new()
            .colour(cor)
            .title("🗄️ Banco de dados")
            .description(texto)
            .timestamp(serenity::Timestamp::now());
        let _ = serenity::ChannelId::new(canal)
            .send_message(
                &ctx.http,
                serenity::CreateMessage::new()
                    .embed(embed)
                    .allowed_mentions(serenity::CreateAllowedMentions::new()),
            )
            .await;
    }
}

/// Ping com limite de 3 s: o tempo em ms, ou `None` se não respondeu.
pub async fn ping(db: &Database) -> Option<u64> {
    let inicio = Instant::now();
    match tokio::time::timeout(PING_MAXIMO, db.run_command(doc! { "ping": 1 })).await {
        Ok(Ok(_)) => Some(u64::try_from(inicio.elapsed().as_millis()).unwrap_or(u64::MAX)),
        _ => None,
    }
}

/// Estado de um banco entre um ping e outro.
#[derive(Default)]
pub struct Vigia {
    fora_desde: Option<Instant>,
    avisado: bool,
}

pub enum Mudanca {
    Caiu,
    Voltou { minutos: u64 },
}

impl Vigia {
    /// Registra o resultado de um ping e diz se é hora de avisar.
    pub fn conferir(&mut self, no_ar: bool, agora: Instant) -> Option<Mudanca> {
        match (no_ar, self.fora_desde) {
            (false, None) => {
                self.fora_desde = Some(agora);
                None
            }
            (false, Some(desde)) if !self.avisado && agora.duration_since(desde) >= AVISAR_APOS => {
                self.avisado = true;
                Some(Mudanca::Caiu)
            }
            (true, Some(desde)) => {
                let minutos = (agora.duration_since(desde).as_secs() + 30) / 60;
                self.fora_desde = None;
                std::mem::take(&mut self.avisado).then_some(Mudanca::Voltou {
                    minutos: minutos.max(1),
                })
            }
            _ => None,
        }
    }
}

fn vigiar(ctx: serenity::Context, db: Database, nome: &'static str) {
    tokio::spawn(async move {
        let mut vigia = Vigia::default();
        loop {
            tokio::time::sleep(CONFERIR_A_CADA).await;
            let no_ar = ping(&db).await.is_some();
            match vigia.conferir(no_ar, Instant::now()) {
                Some(Mudanca::Caiu) => {
                    tracing::warn!("[Banco] Banco {nome} fora do ar há mais de 1 minuto.");
                    avisar_no_log(&ctx, &format!("⚠️ O banco **{nome}** está fora do ar há mais de 1 minuto. Botões, painel e envios ao jogo podem falhar até ele voltar. O bot tenta reconectar sozinho."), 0x00E6_7E22).await;
                }
                Some(Mudanca::Voltou { minutos }) => {
                    tracing::info!("[Banco] Banco {nome} voltou depois de {minutos} min.");
                    avisar_no_log(
                        &ctx,
                        &format!(
                            "✅ O banco **{nome}** voltou depois de {minutos} min fora do ar."
                        ),
                        0x002E_CC71,
                    )
                    .await;
                }
                None => {}
            }
        }
    });
}

pub fn iniciar(ctx: serenity::Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        vigiar(ctx.clone(), dados.banco.db_principal().clone(), "principal");
        if let Some(s) = dados.banco.db_secundario() {
            vigiar(ctx.clone(), s.clone(), "secundário");
        }
        let c = ctx.clone();
        tokio::spawn(async move { atualizar_canais(&c, dados).await });
        crate::agendador::agendar("canaisDoAlertaBanco", ATUALIZAR_CANAIS, None, move || {
            let ctx = ctx.clone();
            async move {
                atualizar_canais(&ctx, dados).await;
                Ok(())
            }
        });
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn avisa_depois_de_um_minuto_e_quando_volta() {
        let mut v = Vigia::default();
        let t0 = Instant::now();
        assert!(v.conferir(true, t0).is_none());
        assert!(v.conferir(false, t0).is_none());
        assert!(v.conferir(false, t0 + Duration::from_secs(30)).is_none());
        assert!(matches!(
            v.conferir(false, t0 + Duration::from_secs(61)),
            Some(Mudanca::Caiu)
        ));
        assert!(v.conferir(false, t0 + Duration::from_secs(90)).is_none());
        assert!(matches!(
            v.conferir(true, t0 + Duration::from_secs(185)),
            Some(Mudanca::Voltou { minutos: 3 })
        ));
        // Piscou menos de 1 minuto: nem avisa que caiu nem que voltou.
        assert!(v.conferir(false, t0 + Duration::from_secs(200)).is_none());
        assert!(v.conferir(true, t0 + Duration::from_secs(220)).is_none());
    }
}
