//! Porta de `jobs/rankJobs.js`.
//!
//! - Todo dia às 23:55 (Brasília): ranking mensal acumulado no canal de log e no
//!   canal `topDaily`, com o TXT anexado e os botões Baixar/Copiar por 15 minutos.
//! - Dia 1º às 00:05: copia as ações dos meses anteriores para
//!   `moderationactions_arquivo` e só depois as tira de `moderationactions`.

use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, ComponentInteractionCollector, Context, CreateActionRow,
    CreateAllowedMentions, CreateAttachment, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, CreateWebhook,
    ExecuteWebhook, GuildId, Timestamp, UserId,
};

use crate::estado::Dados;
use crate::util::{data_brasilia_ms, hora_brasilia, inicio_do_dia_ms, inicio_do_mes_ms};

const COLECAO_ARQUIVO_RANKING: &str = "moderationactions_arquivo";
const VIDA_DOS_BOTOES: Duration = Duration::from_secs(15 * 60);
const SEPARADOR: &str = "═══════════════════════════════";

/// Uma linha do ranking: quem e quanto fez no mês.
#[derive(Debug, Clone, PartialEq)]
pub struct Staff {
    pub id: String,
    pub tag: String,
    pub total: i64,
    pub aceitas: i64,
    pub recusadas: i64,
    pub analises: i64,
    pub reivindicacoes: i64,
}

fn medalha(i: usize) -> &'static str {
    ["🥇", "🥈", "🥉"].get(i).copied().unwrap_or("▫️")
}

fn cabecalho(i: usize, s: &Staff) -> String {
    let tag = if s.tag.is_empty() {
        "[Sem tag]"
    } else {
        &s.tag
    };
    let mencao = if s.id.is_empty() {
        String::new()
    } else {
        format!(" <@{}>", s.id)
    };
    format!("{} {}º Lugar | {tag}{mencao}", medalha(i), i + 1)
}

/// `generateRankTxt`.
pub fn texto(lista: &[Staff], inicio_ms: i64, agora_ms: i64) -> String {
    let agora = em_systemtime(agora_ms);
    let mut c = vec![
        "🏆 RANKING MENSAL DE DENÚNCIAS".to_owned(),
        format!(
            "Período: {} até {}",
            data_brasilia_ms(inicio_ms),
            data_brasilia_ms(agora_ms)
        ),
        format!(
            "Gerado em: {} às {} (Brasília)",
            data_brasilia_ms(agora_ms),
            hora_brasilia(agora)
        ),
        "\n=================================\n".to_owned(),
    ];
    for (i, s) in lista.iter().enumerate() {
        c.extend([
            cabecalho(i, s),
            format!("📊 Total: {}", s.total),
            format!("📝 Reivindicadas: {}", s.reivindicacoes),
            format!("✅ Aceitas: {}", s.aceitas),
            format!("❌ Recusadas: {}", s.recusadas),
            format!("🔎 Análises: {}", s.analises),
            "=================================".to_owned(),
        ]);
    }
    c.join("\n")
}

/// Descrição de `generateRankEmbed`. `hoje` = (total, reivindicadas, pendentes).
pub fn descricao(
    lista: &[Staff],
    inicio_ms: i64,
    agora_ms: i64,
    hoje: (u64, u64, u64),
    link: Option<&str>,
) -> String {
    let top = lista
        .iter()
        .take(10)
        .enumerate()
        .map(|(i, s)| {
            [
                cabecalho(i, s),
                format!("📊 Total: {}", s.total),
                format!("📝 Reivindicadas: {}", s.reivindicacoes),
                format!(
                    "✅ Aceitas: {} | ❌ Recusadas: {} | 🔎 Análises: {}",
                    s.aceitas, s.recusadas, s.analises
                ),
                SEPARADOR.to_owned(),
            ]
            .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut d = vec![
        format!(
            "*Ranking mensal acumulado de {} até {}*",
            data_brasilia_ms(inicio_ms),
            data_brasilia_ms(agora_ms)
        ),
        format!(
            "*Atualizado em {} às {}*\n",
            data_brasilia_ms(agora_ms),
            hora_brasilia(em_systemtime(agora_ms))
        ),
        format!("📫 **Denúncias hoje:** {}", hoje.0),
        format!("📝 **Reivindicadas hoje:** {}", hoje.1),
        format!("📊 **Pendentes hoje:** {}\n", hoje.2),
        top,
        format!(
            "\n⚠️ Top 10 exibido. Total de participantes: {}",
            lista.len()
        ),
    ];
    if let Some(url) = link {
        d.push(format!(
            "\n📥 [Clique aqui para baixar o ranking completo]({url})"
        ));
    }
    d.join("\n")
}

fn em_systemtime(ms: i64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64)
}

fn nome_do_arquivo(agora_ms: i64) -> String {
    format!(
        "ranking_mensal_{}.txt",
        data_brasilia_ms(agora_ms).replace('/', "-")
    )
}

fn numero(d: &Document, campo: &str) -> i64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// `getDailyStats`.
async fn hoje(dados: &Dados, guild: GuildId, agora_ms: i64) -> (u64, u64, u64) {
    let col = dados.banco.denuncias();
    let dia = inicio_do_dia_ms(agora_ms);
    let faixa = doc! { "guildId": guild.to_string(), "createdAt": { "$gte": DateTime::from_millis(dia), "$lt": DateTime::from_millis(dia + 86_400_000) } };
    let total = match col.count_documents(faixa.clone()).await {
        Ok(n) => n,
        Err(erro) => {
            tracing::error!(%erro, "ranking diário: erro ao contar denúncias de hoje");
            return (0, 0, 0);
        }
    };
    let mut com_dono = faixa;
    com_dono.insert("claimedBy", doc! { "$ne": Bson::Null });
    match col.count_documents(com_dono).await {
        Ok(r) => (total, r, total.saturating_sub(r)),
        Err(erro) => {
            tracing::error!(%erro, "ranking diário: erro ao contar reivindicadas de hoje");
            (0, 0, 0)
        }
    }
}

/// `uploadRankToWebhook`: guarda o TXT no canal `rankings-storage`/`rankings` e
/// devolve o link do anexo.
async fn guardar_no_webhook(
    ctx: &Context,
    guild: GuildId,
    rank: &str,
    agora_ms: i64,
) -> Option<String> {
    let canais = guild.channels(&ctx.http).await.ok()?;
    let canal = canais
        .values()
        .find(|c| c.name == "rankings-storage" || c.name == "rankings")?
        .id;
    let mut criar = CreateWebhook::new("Rankings Storage");
    if let Some(icone) = guild
        .to_partial_guild(&ctx.http)
        .await
        .ok()
        .and_then(|g| g.icon_url())
        && let Ok(avatar) = CreateAttachment::url(&ctx.http, &icone).await
    {
        criar = criar.avatar(&avatar);
    }
    let webhook = match canal.create_webhook(&ctx.http, criar).await {
        Ok(w) => w,
        Err(erro) => {
            tracing::error!(%erro, "ranking diário: erro ao criar webhook");
            return None;
        }
    };
    let enviado = webhook
        .execute(
            &ctx.http,
            true,
            ExecuteWebhook::new().add_file(CreateAttachment::bytes(
                rank.as_bytes().to_vec(),
                nome_do_arquivo(agora_ms),
            )),
        )
        .await;
    let url = match enviado {
        Ok(m) => m.and_then(|m| m.attachments.first().map(|a| a.url.clone())),
        Err(erro) => {
            tracing::error!(%erro, "ranking diário: erro ao enviar pelo webhook");
            None
        }
    };
    if let Err(erro) = webhook.delete(&ctx.http).await {
        tracing::error!(%erro, "ranking diário: erro ao apagar webhook");
    }
    url
}

/// `sendRankMessage`: manda e atende Baixar/Copiar por 15 minutos.
async fn mandar(ctx: &Context, canal: ChannelId, embed: CreateEmbed, rank: &str, agora_ms: i64) {
    let botoes = CreateActionRow::Buttons(vec![
        CreateButton::new("download_rank")
            .label("📥 Baixar Ranking")
            .style(ButtonStyle::Secondary),
        CreateButton::new("copy_rank")
            .label("📋 Copiar Ranking")
            .style(ButtonStyle::Primary),
    ]);
    let msg = CreateMessage::new()
        .content("📊 **Relatório Mensal Acumulado**")
        .embed(embed)
        .components(vec![botoes])
        .add_file(CreateAttachment::bytes(
            rank.as_bytes().to_vec(),
            nome_do_arquivo(agora_ms),
        ))
        .allowed_mentions(CreateAllowedMentions::new().all_users(true).all_roles(true));
    let enviada = match canal.send_message(&ctx.http, msg).await {
        Ok(m) => m,
        Err(erro) => {
            tracing::error!(%erro, %canal, "ranking diário: erro ao enviar");
            return;
        }
    };
    let ctx = ctx.clone();
    let rank = rank.to_owned();
    tokio::spawn(async move {
        let fim = tokio::time::Instant::now() + VIDA_DOS_BOTOES;
        loop {
            let resta = fim.saturating_duration_since(tokio::time::Instant::now());
            if resta.is_zero() {
                break;
            }
            let Some(i) = ComponentInteractionCollector::new(&ctx.shard)
                .message_id(enviada.id)
                .timeout(resta)
                .await
            else {
                break;
            };
            let resposta = match i.data.custom_id.as_str() {
                "download_rank" => CreateInteractionResponseMessage::new()
                    .add_file(CreateAttachment::bytes(
                        rank.as_bytes().to_vec(),
                        "ranking_mensal.txt",
                    ))
                    .ephemeral(true),
                "copy_rank" => CreateInteractionResponseMessage::new()
                    .content(format!(
                        "```{}```",
                        rank.chars().take(1900).collect::<String>()
                    ))
                    .ephemeral(true),
                _ => continue,
            };
            if let Err(erro) = i
                .create_response(&ctx.http, CreateInteractionResponse::Message(resposta))
                .await
            {
                tracing::error!(%erro, "ranking diário: erro ao responder botão");
            }
        }
    });
}

fn canal(config: &Document, nome: &str) -> Option<ChannelId> {
    config
        .get_document("channels")
        .ok()?
        .get_str(nome)
        .ok()?
        .parse::<u64>()
        .ok()
        .filter(|&n| n != 0)
        .map(ChannelId::new)
}

/// Uma rodada do ranking diário (o cron das 23:55).
async fn ranking_do_dia(ctx: &Context, dados: &Dados) -> Result<(), crate::estado::Erro> {
    let agora = DateTime::now().timestamp_millis();
    let inicio = inicio_do_mes_ms(agora);
    let configs: Vec<Document> = dados
        .banco
        .principal("configs")
        .find(doc! {})
        .projection(doc! { "guildId": 1, "channels": 1 })
        .await?
        .try_collect()
        .await?;
    for config in configs {
        let log = canal(&config, "log");
        let top = canal(&config, "topDaily");
        if log.is_none() && top.is_none() {
            continue;
        }
        let Some(guild) = config
            .get_str("guildId")
            .ok()
            .and_then(|g| g.parse::<u64>().ok())
            .filter(|&n| n != 0)
            .map(GuildId::new)
        else {
            continue;
        };
        let Ok(servidor) = guild.to_partial_guild(&ctx.http).await else {
            continue;
        };
        let mut lista = Vec::new();
        for a in crate::comandos::rank::acoes(dados, guild.get(), inicio, agora + 1).await? {
            let Ok(id) = a.get_str("_id") else { continue };
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            let membro = match id.parse::<u64>() {
                Ok(n) if n != 0 => guild.member(ctx, UserId::new(n)).await.ok(),
                _ => None,
            };
            lista.push(Staff {
                id: id.to_owned(),
                tag: membro.map_or_else(|| format!("[Ex-Membro: {id}]"), |m| m.user.tag()),
                total: numero(&a, "total"),
                aceitas: numero(&a, "aceitas"),
                recusadas: numero(&a, "recusadas"),
                analises: numero(&a, "analises"),
                reivindicacoes: numero(&a, "reivindicacoes"),
            });
        }
        let rank = texto(&lista, inicio, agora);
        let link = guardar_no_webhook(ctx, guild, &rank, agora).await;
        let hoje = hoje(dados, guild, agora).await;
        let mut embed = CreateEmbed::new()
            .color(0x2f_31_36)
            .title("🏆 Ranking Mensal de Denúncias")
            .description(descricao(&lista, inicio, agora, hoje, link.as_deref()))
            .timestamp(Timestamp::from_millis(agora).unwrap_or_else(|_| Timestamp::now()));
        let mut rodape = CreateEmbedFooter::new("Atualização diária automática");
        if let Some(icone) = servidor.icon_url() {
            rodape = rodape.icon_url(icone);
        }
        embed = embed.footer(rodape);
        if let Some(c) = log {
            mandar(ctx, c, embed.clone(), &rank, agora).await;
        }
        if let Some(c) = top {
            mandar(ctx, c, embed, &rank, agora).await;
        }
    }
    Ok(())
}

/// `arquivarAcoesDeMesesAnteriores`: copia antes de tirar; se a cópia falhar, nada sai.
pub async fn arquivar_meses_anteriores(
    banco: &crate::banco::Banco,
    agora_ms: i64,
) -> Result<u64, mongodb::error::Error> {
    let filtro = doc! { "timestamp": { "$lt": DateTime::from_millis(inicio_do_mes_ms(agora_ms)) } };
    let col = banco.principal("moderationactions");
    if col.count_documents(filtro.clone()).await? == 0 {
        return Ok(0);
    }
    let _: Vec<Document> = col
        .aggregate(vec![
            doc! { "$match": filtro.clone() },
            doc! { "$merge": { "into": COLECAO_ARQUIVO_RANKING, "on": "_id", "whenMatched": "keepExisting", "whenNotMatched": "insert" } },
        ])
        .await?
        .try_collect()
        .await?;
    Ok(col.delete_many(filtro).await?.deleted_count)
}

async fn dormir_ate(alvo_ms: i64) {
    let falta = alvo_ms - DateTime::now().timestamp_millis();
    if falta > 0 {
        tokio::time::sleep(Duration::from_millis(falta as u64)).await;
    }
}

/// `setupRankJobs` (uma vez, no Ready).
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        tokio::spawn(async move {
            loop {
                let agora = DateTime::now().timestamp_millis();
                dormir_ate(crate::util::proximo_horario_ms(agora, 0, 5, true)).await;
                match arquivar_meses_anteriores(&dados.banco, DateTime::now().timestamp_millis()).await {
                    Ok(n) => tracing::info!(
                        "[DATABASE] Reset mensal do ranking: {n} ação(ões) movida(s) para {COLECAO_ARQUIVO_RANKING}."
                    ),
                    Err(erro) => tracing::error!(
                        %erro,
                        "Erro no reset mensal do ranking (nada foi apagado)"
                    ),
                }
            }
        });
        tokio::spawn(async move {
            loop {
                let agora = DateTime::now().timestamp_millis();
                dormir_ate(crate::util::proximo_horario_ms(agora, 23, 55, false)).await;
                if let Err(erro) = ranking_do_dia(&ctx, dados).await {
                    tracing::error!(%erro, "ranking diário: falha");
                }
            }
        });
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    fn exemplo() -> Vec<Staff> {
        vec![
            Staff {
                id: "1".into(),
                tag: "ana".into(),
                total: 5,
                aceitas: 2,
                recusadas: 1,
                analises: 1,
                reivindicacoes: 1,
            },
            Staff {
                id: "2".into(),
                tag: "[Ex-Membro: 2]".into(),
                total: 1,
                aceitas: 1,
                recusadas: 0,
                analises: 0,
                reivindicacoes: 0,
            },
        ]
    }

    #[test]
    fn textos_iguais_ao_node() {
        let esperado: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/ranking_diario.json"))
                .expect("teste");
        let (inicio, agora) = (1_796_094_000_000, 1_797_562_200_000);
        assert_eq!(texto(&exemplo(), inicio, agora), esperado["txt"]);
        assert_eq!(
            descricao(
                &exemplo(),
                inicio,
                agora,
                (3, 2, 1),
                Some("https://x/y.txt")
            ),
            esperado["descricao"]
        );
    }

    #[tokio::test]
    async fn arquiva_so_meses_anteriores() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let base = uri.replace("/?", "/althea_rank_teste?");
        let banco = crate::banco::Banco::conectar(&base, None)
            .await
            .expect("conecta");
        let col = banco.principal("moderationactions");
        let arq = banco.principal(COLECAO_ARQUIVO_RANKING);
        col.drop().await.ok();
        arq.drop().await.ok();
        let agora = 1_797_562_200_000;
        let velho = DateTime::from_millis(inicio_do_mes_ms(agora) - 1);
        let novo = DateTime::from_millis(inicio_do_mes_ms(agora));
        col.insert_many(vec![
            doc! { "moderatorId": "1", "timestamp": velho },
            doc! { "moderatorId": "2", "timestamp": novo },
        ])
        .await
        .expect("teste");
        assert_eq!(
            arquivar_meses_anteriores(&banco, agora)
                .await
                .expect("teste"),
            1
        );
        assert_eq!(col.count_documents(doc! {}).await.expect("teste"), 1);
        assert_eq!(
            arq.count_documents(doc! { "moderatorId": "1" })
                .await
                .expect("teste"),
            1
        );
        assert_eq!(
            arquivar_meses_anteriores(&banco, agora)
                .await
                .expect("teste"),
            0
        );
    }
}
