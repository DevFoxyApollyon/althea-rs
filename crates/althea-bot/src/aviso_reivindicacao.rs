//! Denúncia reivindicada e parada (`jobs/avisoReivindicacao.js`). A cada minuto:
//! - passou o tempo do aviso (painel, padrão 15 min): aviso no tópico (some em
//!   10 min), no Log Admin e por DM a quem reivindicou;
//! - passou o tempo da análise automática (painel, padrão 30 min): a denúncia vai
//!   para análise sozinha, com aviso no tópico (some em 5 min).
//!
//! As mensagens temporárias ficam marcadas na denúncia, para serem apagadas
//! mesmo se o bot reiniciar antes da hora.

use std::time::{Duration, SystemTime};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::TryStreamExt;
use mongodb::options::ReturnDocument;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Context, CreateEmbed, CreateEmbedFooter, CreateMessage, MessageId, UserId,
};

use crate::estado::Dados;

const TTL_AVISO: Duration = Duration::from_secs(10 * 60);
const TTL_ANALISE: Duration = Duration::from_secs(5 * 60);
const INTERVALO: Duration = Duration::from_secs(60);
const MINIMO_AVISO_MIN: i64 = 5;
const MINIMO_ANALISE_MIN: i64 = 5;
const NAO_INFORMADO: &str = "Não informado";

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

fn texto(d: &Document, k: &str) -> String {
    match d.get(k) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Null) | None => String::new(),
        Some(o) => o.to_string(),
    }
}

fn ou_nao_informado(s: String) -> String {
    if s.is_empty() {
        NAO_INFORMADO.to_owned()
    } else {
        s
    }
}

fn id(d: &Document, k: &str) -> Option<u64> {
    d.get_str(k).ok().and_then(|v| v.parse().ok())
}

/// `toLocaleString('pt-BR', { timeZone: 'America/Sao_Paulo' })`.
fn reivindicada_em(d: &Document) -> String {
    match d.get_datetime("claimedAt") {
        Ok(t) => {
            let st = SystemTime::from(*t);
            format!(
                "{}, {}",
                crate::util::data_brasilia(st),
                crate::util::hora_brasilia(st)
            )
        }
        Err(_) => NAO_INFORMADO.to_owned(),
    }
}

/// Apaga a mensagem depois do tempo (se o bot reiniciar antes, a limpeza pelo
/// banco apaga).
fn apagar_depois(ctx: &Context, canal: ChannelId, msg: MessageId, ttl: Duration) {
    let http = ctx.http.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ttl).await;
        if let Err(erro) = canal.delete_message(&http, msg).await
            && crate::comandos::finalizar::codigo(&erro) != Some(10_008)
        {
            tracing::error!("[AvisoReivindicacao] Falha ao remover aviso: {erro}");
        }
    });
}

async fn mandar_temporario(
    ctx: &Context,
    canal: ChannelId,
    embed: CreateEmbed,
    usuario: u64,
    ttl: Duration,
) -> Result<MessageId, serenity::Error> {
    let m = canal
        .send_message(
            &ctx.http,
            CreateMessage::new().embed(embed).allowed_mentions(
                serenity::CreateAllowedMentions::new().users([UserId::new(usuario)]),
            ),
        )
        .await?;
    apagar_depois(ctx, canal, m.id, ttl);
    Ok(m.id)
}

/// `limparAvisosExpirados` / `limparAvisosAnaliseExpirados`.
async fn limpar_expirados(
    ctx: &Context,
    dados: &Dados,
    campo_msg: &str,
    campo_exp: &str,
    avisar: bool,
) {
    let col = dados.banco.denuncias();
    let avisos: Vec<Document> = match col
        .find(doc! { campo_msg: { "$nin": [Bson::Null, ""] }, campo_exp: { "$ne": Bson::Null, "$lte": DateTime::now() } })
        .projection(doc! { "_id": 1, "threadId": 1, campo_msg: 1 })
        .limit(100)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return,
    };
    for a in avisos {
        if let (Some(t), Some(m)) = (id(&a, "threadId"), id(&a, campo_msg))
            && let Err(erro) = ChannelId::new(t)
                .delete_message(&ctx.http, MessageId::new(m))
                .await
            && avisar
            && crate::comandos::finalizar::codigo(&erro) != Some(10_008)
        {
            tracing::error!("[AvisoReivindicacao] Falha ao remover aviso expirado: {erro}");
        }
        if let Some(i) = a.get("_id") {
            let _ = col
                .update_one(
                    doc! { "_id": i.clone() },
                    doc! { "$unset": { campo_msg: 1, campo_exp: 1 } },
                )
                .await;
        }
    }
}

async fn guilds_com(dados: &Dados, campo: &str) -> Vec<Bson> {
    dados
        .banco
        .principal("configs")
        .distinct("guildId", doc! { campo: false })
        .await
        .unwrap_or_default()
}

async fn candidatas(dados: &Dados, fora: Vec<Bson>, minimo_min: i64, marca: &str) -> Vec<Document> {
    let limite = DateTime::from_millis(agora_ms() - minimo_min * 60_000);
    match dados
        .banco
        .denuncias()
        .find(doc! {
            "guildId": { "$nin": fora }, "status": "reivindicacao",
            "claimedBy": { "$nin": [Bson::Null, ""] },
            "claimedAt": { "$ne": Bson::Null, "$lte": limite },
            marca: Bson::Null,
        })
        .projection(doc! { "_id": 1, "guildId": 1, "threadId": 1, "channelId": 1, "messageId": 1, "claimedBy": 1, "claimedAt": 1, "acusado": 1, "motivo": 1 })
        .sort(doc! { "claimedAt": 1 })
        .limit(100)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn passou(d: &Document, minutos: u64) -> bool {
    let limite = agora_ms() - i64::try_from(minutos).unwrap_or(i64::MAX / 120_000) * 60_000;
    d.get_datetime("claimedAt")
        .is_ok_and(|t| t.timestamp_millis() <= limite)
}

async fn avisar(ctx: &Context, dados: &Dados) {
    let fora = guilds_com(dados, "avisoReivindicacao").await;
    let col = dados.banco.denuncias();
    for c in candidatas(dados, fora, MINIMO_AVISO_MIN, "claimedReminderSentAt").await {
        let Some(guild) = id(&c, "guildId") else {
            continue;
        };
        let Ok(Some(config)) = dados.banco.config_do_servidor(guild).await else {
            continue;
        };
        if !config.aviso_reivindicacao {
            continue;
        }
        let minutos = config.minutos_aviso_reivindicacao();
        if !passou(&c, minutos) {
            continue;
        }
        let Some(cid) = c.get("_id").cloned() else {
            continue;
        };
        let marcada = col
            .find_one_and_update(
                doc! { "_id": cid.clone(), "status": "reivindicacao", "claimedReminderSentAt": Bson::Null },
                doc! { "$set": { "claimedReminderSentAt": DateTime::now() } },
            )
            .return_document(ReturnDocument::After)
            .await;
        if !matches!(marcada, Ok(Some(_))) {
            continue;
        }
        let quem = texto(&c, "claimedBy");
        let staff = format!("<@{quem}>");
        let topico_txt = format!("<#{}>", texto(&c, "threadId"));
        let link = if ctx.cache.guild(serenity::GuildId::new(guild)).is_some() {
            format!(
                "https://discord.com/channels/{guild}/{}/{}",
                texto(&c, "channelId"),
                texto(&c, "messageId")
            )
        } else {
            String::new()
        };
        let acessar = if link.is_empty() {
            "Link indisponível".to_owned()
        } else {
            format!("[Abrir denúncia]({link})")
        };
        let em = reivindicada_em(&c);
        let motivo: String = ou_nao_informado(texto(&c, "motivo"))
            .chars()
            .take(1024)
            .collect();
        let acusado = ou_nao_informado(texto(&c, "acusado"));

        let no_topico = CreateEmbed::new()
            .colour(0x00F1_C40F)
            .title("⚠️ Denúncia aguardando análise")
            .description(format!("{staff}, esta denúncia foi reivindicada há mais de **{minutos} minutos** e ainda não foi colocada em análise."))
            .field("Responsável", &staff, true)
            .field("Reivindicada em", &em, true)
            .field("Próxima ação", "Verifique o caso e coloque a denúncia em análise.", false)
            .footer(CreateEmbedFooter::new("Este aviso será removido automaticamente em 10 minutos."))
            .timestamp(serenity::Timestamp::now());
        let no_log = CreateEmbed::new()
            .colour(0x00E6_7E22)
            .title("⚠️ Denúncia sem resposta")
            .description(format!(
                "Uma denúncia foi reivindicada, mas continua sem análise após {minutos} minutos."
            ))
            .field("Responsável", &staff, true)
            .field("Tópico", &topico_txt, true)
            .field("Acusado", &acusado, true)
            .field("Motivo", &motivo, false)
            .field("Reivindicada em", &em, true)
            .field("Acessar denúncia", &acessar, true)
            .footer(CreateEmbedFooter::new(
                "Registro de acompanhamento da moderação.",
            ))
            .timestamp(serenity::Timestamp::now());
        let na_dm = CreateEmbed::new()
            .colour(0x00F1_C40F)
            .title("⚠️ Denúncia aguardando sua análise")
            .description(format!("Você reivindicou esta denúncia há mais de **{minutos} minutos**, mas ela ainda não foi colocada em análise."))
            .field("Acusado", &acusado, true)
            .field("Reivindicada em", &em, true)
            .field("Motivo", &motivo, false)
            .field("Acessar denúncia", &acessar, false)
            .footer(CreateEmbedFooter::new("Verifique o caso e coloque a denúncia em análise."))
            .timestamp(serenity::Timestamp::now());

        let quem_id: u64 = quem.parse().unwrap_or(0);
        let topico = async {
            match id(&c, "threadId") {
                Some(t) if quem_id > 0 => {
                    mandar_temporario(ctx, ChannelId::new(t), no_topico, quem_id, TTL_AVISO)
                        .await
                        .ok()
                }
                _ => None,
            }
        };
        let log = async {
            match config.canais.log {
                Some(l) => ChannelId::new(l)
                    .send_message(&ctx.http, CreateMessage::new().embed(no_log))
                    .await
                    .is_ok(),
                None => false,
            }
        };
        // A DM é só um reforço: com o Discord bloqueando as DMs do bot, é pulada.
        let dm = async {
            if quem_id == 0 {
                return false;
            }
            if dados.dms.pausada() {
                return true;
            }
            let r = async {
                let canal = UserId::new(quem_id).create_dm_channel(ctx).await?;
                canal
                    .id
                    .send_message(&ctx.http, CreateMessage::new().embed(na_dm))
                    .await
            }
            .await;
            match r {
                Ok(_) => true,
                Err(erro) => {
                    let cod = crate::comandos::finalizar::codigo(&erro);
                    dados.dms.registrar_erro(cod);
                    cod.is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c))
                }
            }
        };
        let (msg, log_ok, dm_ok) = tokio::join!(topico, log, dm);
        if let Some(m) = msg {
            let expira = DateTime::from_millis(agora_ms() + 10 * 60_000);
            let _ = col
                .update_one(
                    doc! { "_id": cid.clone() },
                    doc! { "$set": { "claimedWarningMessageId": m.to_string(), "claimedWarningExpiresAt": expira } },
                )
                .await;
        }
        if msg.is_none() || !log_ok || !dm_ok {
            tracing::error!("[AvisoReivindicacao] Falha ao enviar alerta da denúncia {cid}");
        }
    }
}

/// `colocarReivindicacoesEmAnalise`.
async fn analisar_sozinhas(ctx: &Context, dados: &Dados) {
    let fora = guilds_com(dados, "analiseAutomatica").await;
    let col = dados.banco.denuncias();
    for c in candidatas(dados, fora, MINIMO_ANALISE_MIN, "autoAnalysisAt").await {
        let Some(guild) = id(&c, "guildId") else {
            continue;
        };
        let Ok(Some(config)) = dados.banco.config_do_servidor(guild).await else {
            continue;
        };
        if !config.analise_automatica {
            continue;
        }
        let minutos = config.minutos_analise_automatica();
        if !passou(&c, minutos) {
            continue;
        }
        let Some(cid) = c.get("_id").cloned() else {
            continue;
        };
        let reservada = col
            .find_one_and_update(
                doc! { "_id": cid.clone(), "status": "reivindicacao", "autoAnalysisAt": Bson::Null },
                doc! { "$set": { "autoAnalysisAt": DateTime::now() } },
            )
            .return_document(ReturnDocument::After)
            .await;
        let Ok(Some(reservada)) = reservada else {
            continue;
        };
        if !crate::comandos::status_denuncia::processar_analise_automatica(
            ctx, dados, &reservada, &config,
        )
        .await
        {
            let _ = col
                .update_one(
                    doc! { "_id": cid },
                    doc! { "$unset": { "autoAnalysisAt": 1 } },
                )
                .await;
            continue;
        }
        let quem = texto(&c, "claimedBy");
        let staff = format!("<@{quem}>");
        let embed = CreateEmbed::new()
            .colour(0x0034_98DB)
            .title("🔎 Denúncia colocada em análise automaticamente")
            .description(format!("A denúncia ficou mais de **{minutos} minutos** sem análise após ser reivindicada. Ela foi encaminhada automaticamente para análise de {staff}."))
            .field("Responsável", &staff, true)
            .field("Tópico", format!("<#{}>", texto(&c, "threadId")), true)
            .field("Acusado", ou_nao_informado(texto(&c, "acusado")), true)
            .field("Reivindicada em", reivindicada_em(&c), true)
            .field("Ação", "O fluxo normal do botão de análise foi executado.", true)
            .footer(CreateEmbedFooter::new("Status alterado automaticamente pelo sistema."))
            .timestamp(serenity::Timestamp::now());
        let (Some(t), Ok(q)) = (id(&c, "threadId"), quem.parse::<u64>()) else {
            continue;
        };
        if let Ok(m) = mandar_temporario(ctx, ChannelId::new(t), embed, q, TTL_ANALISE).await {
            let expira = DateTime::from_millis(agora_ms() + 5 * 60_000);
            let _ = col
                .update_one(
                    doc! { "_id": cid },
                    doc! { "$set": { "autoAnalysisMessageId": m.to_string(), "autoAnalysisExpiresAt": expira } },
                )
                .await;
        }
    }
}

/// `verificarReivindicacoesSemAnalise`.
pub async fn verificar(ctx: &Context, dados: &Dados) {
    limpar_expirados(
        ctx,
        dados,
        "claimedWarningMessageId",
        "claimedWarningExpiresAt",
        true,
    )
    .await;
    limpar_expirados(
        ctx,
        dados,
        "autoAnalysisMessageId",
        "autoAnalysisExpiresAt",
        false,
    )
    .await;
    avisar(ctx, dados).await;
    analisar_sozinhas(ctx, dados).await;
}

pub fn iniciar(ctx: Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        crate::agendador::agendar(
            "avisoReivindicacao",
            INTERVALO,
            Some(INTERVALO),
            move || {
                let ctx = ctx.clone();
                async move {
                    verificar(&ctx, dados).await;
                    Ok(())
                }
            },
        );
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn data_e_tempo() {
        // 2026-01-01T03:00:00Z = 01/01/2026 00:00:00 em Brasília.
        let d = doc! { "claimedAt": DateTime::from_millis(1_767_236_400_000) };
        assert_eq!(reivindicada_em(&d), "01/01/2026, 00:00:00");
        assert_eq!(reivindicada_em(&doc! {}), NAO_INFORMADO);
        let velha = doc! { "claimedAt": DateTime::from_millis(agora_ms() - 16 * 60_000) };
        assert!(passou(&velha, 15));
        assert!(!passou(&velha, 30));
        assert!(!passou(&doc! {}, 15));
        assert_eq!(ou_nao_informado(String::new()), NAO_INFORMADO);
    }
}
