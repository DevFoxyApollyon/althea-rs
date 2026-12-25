//! Porta de `commands/rank.js` e `services/rankService.js`: `/rank` e `!rank`.
//!
//! Ranking da staff (aceitas, recusadas, análises, reivindicadas e a nota média das
//! avaliações) por mês, semana (desde segunda) ou dia, com páginas, troca de período e
//! exportação em TXT. A mensagem some depois de 10 minutos.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::{StreamExt as _, TryStreamExt as _};
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteractionCollector, ComponentInteractionDataKind, CreateActionRow,
    CreateAttachment, CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, EditMessage, GuildId, Message, RoleId, Timestamp, UserId,
};

use crate::estado::{Contexto, Dados, Erro};
use crate::util::{
    data_brasilia_ms, inicio_da_semana_segunda_ms, inicio_do_dia_ms, inicio_do_mes_ms,
};

const POR_PAGINA: usize = 6;
const VIDA: Duration = Duration::from_secs(600);
const ESPERA: Duration = Duration::from_secs(15);
const VALIDADE_CACHE: Duration = Duration::from_secs(60);
const COR: u32 = 0x2f_31_36;
const MEDALHAS: [&str; 3] = ["🥇", "🥈", "🥉"];

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Ranking)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ESPERAS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Período do ranking.
#[derive(Clone, Copy, PartialEq, Eq, Debug, poise::ChoiceParameter)]
pub enum Periodo {
    #[name = "Mensal"]
    Month,
    #[name = "Semanal"]
    Week,
    #[name = "Hoje"]
    Day,
}

impl Periodo {
    pub fn chave(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Week => "week",
            Self::Day => "day",
        }
    }

    pub fn rotulo(self) -> &'static str {
        match self {
            Self::Month => "Mensal",
            Self::Week => "Semanal",
            Self::Day => "Hoje",
        }
    }

    /// `resolvePeriod` do `!rank`: apelidos em português; sem apelido, mensal.
    pub fn do_texto(t: &str) -> Self {
        match t.to_lowercase().as_str() {
            "semanal" | "semana" | "week" => Self::Week,
            "hoje" | "dia" | "day" => Self::Day,
            _ => Self::Month,
        }
    }

    pub fn inicio(self, agora_ms: i64) -> i64 {
        match self {
            Self::Month => inicio_do_mes_ms(agora_ms),
            Self::Week => inicio_da_semana_segunda_ms(agora_ms),
            Self::Day => inicio_do_dia_ms(agora_ms),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Qualidade {
    pub media: f64,
    pub avaliacoes: i64,
}

#[derive(Clone, Debug)]
pub struct Linha {
    pub user_id: String,
    pub nome: String,
    pub mencao: String,
    pub aceitas: i64,
    pub recusadas: i64,
    pub analises: i64,
    pub reivindicacoes: i64,
    pub qualidade: Option<Qualidade>,
}

#[derive(Clone, Debug)]
pub struct Ranking {
    pub periodo: Periodo,
    pub inicio_ms: i64,
    pub fim_ms: i64,
    pub hoje: (u64, u64, u64),
    pub qualidade: Option<Qualidade>,
    pub linhas: Vec<Linha>,
}

impl Ranking {
    fn totais(&self) -> (i64, i64, i64, i64) {
        self.linhas.iter().fold((0, 0, 0, 0), |t, l| {
            (
                t.0 + l.aceitas,
                t.1 + l.recusadas,
                t.2 + l.analises,
                t.3 + l.reivindicacoes,
            )
        })
    }

    fn paginas(&self) -> usize {
        self.linhas.len().div_ceil(POR_PAGINA).max(1)
    }
}

pub fn emoji_nota(n: f64) -> &'static str {
    if n >= 9.0 {
        "🌟"
    } else if n >= 7.0 {
        "✅"
    } else if n >= 5.0 {
        "⚠️"
    } else {
        "❌"
    }
}

pub fn rotulo_nota(n: f64) -> &'static str {
    if n >= 9.0 {
        "Excelente"
    } else if n >= 7.0 {
        "Bom"
    } else if n >= 5.0 {
        "Regular"
    } else if n >= 3.0 {
        "Ruim"
    } else {
        "Péssimo"
    }
}

/// `toFixed(1)`: meio arredonda para cima (8.25 → 8.3), como no JS.
pub fn um_decimal(x: f64) -> String {
    format!("{:.1}", (x * 10.0).round() / 10.0)
}

pub fn texto_qualidade(q: Option<Qualidade>) -> String {
    match q {
        None => "⭐ *Sem avaliações no período*".into(),
        Some(q) => format!(
            "{} **{}/10** · {} · {} {}",
            emoji_nota(q.media),
            um_decimal(q.media),
            rotulo_nota(q.media),
            q.avaliacoes,
            if q.avaliacoes == 1 {
                "avaliação"
            } else {
                "avaliações"
            }
        ),
    }
}

fn numero(d: &Document, campo: &str) -> i64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

fn real(d: &Document, campo: &str) -> f64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => f64::from(*n),
        Some(Bson::Int64(n)) => *n as f64,
        Some(Bson::Double(n)) => *n,
        _ => 0.0,
    }
}

/// `getActionsForPeriod`: ações por staff, da maior soma para a menor.
pub(crate) async fn acoes(
    dados: &Dados,
    guild: u64,
    inicio: i64,
    fim: i64,
) -> Result<Vec<Document>, mongodb::error::Error> {
    let soma = |acao: &str| doc! { "$sum": { "$cond": [{ "$eq": ["$action", acao] }, 1, 0] } };
    dados
        .banco
        .principal("moderationactions")
        .aggregate(vec![
            doc! { "$match": { "guildId": guild.to_string(), "timestamp": { "$gte": DateTime::from_millis(inicio), "$lt": DateTime::from_millis(fim) } } },
            doc! { "$group": {
                "_id": "$moderatorId",
                "aceitas": soma("aceita"), "recusadas": soma("recusada"),
                "analises": soma("analise"), "reivindicacoes": soma("reivindicacao"),
                "ultimaAcao": { "$max": "$timestamp" },
            } },
            doc! { "$addFields": { "total": { "$add": ["$aceitas", "$recusadas", "$analises", "$reivindicacoes"] } } },
            doc! { "$sort": { "total": -1 } },
        ])
        .await?
        .try_collect()
        .await
}

pub(crate) async fn carregar(
    ctx: &serenity::Context,
    dados: &Dados,
    guild: GuildId,
    periodo: Periodo,
) -> Result<Ranking, Erro> {
    let chave = format!("{guild}:{}", periodo.chave());
    if let Some((em, r)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&chave)
        && em.elapsed() < VALIDADE_CACHE
    {
        return Ok(r.clone());
    }
    let agora = DateTime::now().timestamp_millis();
    let inicio = periodo.inicio(agora);
    let lista = acoes(dados, guild.get(), inicio, agora + 1).await?;
    let col = dados.banco.denuncias();
    let dia = inicio_do_dia_ms(agora);
    let faixa = doc! { "guildId": guild.to_string(), "createdAt": { "$gte": DateTime::from_millis(dia), "$lt": DateTime::from_millis(dia + 86_400_000) } };
    let total = col.count_documents(faixa.clone()).await.unwrap_or(0);
    let mut com_dono = faixa;
    com_dono.insert("claimedBy", doc! { "$ne": Bson::Null });
    let reivindicadas = col.count_documents(com_dono).await.unwrap_or(0);
    let notas: Vec<Document> = match col
        .aggregate(vec![
            doc! { "$match": {
                "guildId": guild.to_string(), "feedbackNota": { "$ne": Bson::Null }, "feedbackStaffId": { "$ne": Bson::Null },
                "feedbackEm": { "$gte": DateTime::from_millis(inicio), "$lte": DateTime::from_millis(agora) },
            } },
            doc! { "$group": { "_id": "$feedbackStaffId", "media": { "$avg": "$feedbackNota" }, "avaliacoes": { "$sum": 1 } } },
        ])
        .await
    {
        Ok(c) => c.filter_map(|r| async move { r.ok() }).collect().await,
        Err(erro) => {
            tracing::error!(%erro, "erro ao buscar qualidade de atendimento");
            vec![]
        }
    };
    let mut por_staff: HashMap<String, Qualidade> = HashMap::new();
    let (mut avaliacoes, mut soma) = (0i64, 0.0);
    for n in &notas {
        let q = Qualidade {
            media: real(n, "media"),
            avaliacoes: numero(n, "avaliacoes"),
        };
        avaliacoes += q.avaliacoes;
        soma += q.media * q.avaliacoes as f64;
        if let Ok(id) = n.get_str("_id") {
            por_staff.insert(id.to_owned(), q);
        }
    }
    let qualidade = (avaliacoes > 0).then_some(Qualidade {
        media: soma / avaliacoes as f64,
        avaliacoes,
    });
    let mut linhas = Vec::new();
    for a in &lista {
        let Ok(id) = a.get_str("_id") else { continue };
        if id.is_empty() {
            continue;
        }
        let membro = match id.parse::<u64>() {
            Ok(n) => guild.member(ctx, UserId::new(n)).await.ok(),
            Err(_) => None,
        };
        linhas.push(Linha {
            user_id: id.to_owned(),
            nome: membro
                .as_ref()
                .map_or_else(|| format!("Ex-membro ({id})"), |m| m.user.name.clone()),
            mencao: if membro.is_some() {
                format!("<@{id}>")
            } else {
                format!("~~<@{id}>~~ *(saiu)*")
            },
            aceitas: numero(a, "aceitas"),
            recusadas: numero(a, "recusadas"),
            analises: numero(a, "analises"),
            reivindicacoes: numero(a, "reivindicacoes"),
            qualidade: por_staff.get(id).copied(),
        });
    }
    let r = Ranking {
        periodo,
        inicio_ms: inicio,
        fim_ms: agora,
        hoje: (total, reivindicadas, total.saturating_sub(reivindicadas)),
        qualidade,
        linhas,
    };
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(chave, (Instant::now(), r.clone()));
    Ok(r)
}

/// `buildEmbed`.
pub fn embed(r: &Ranking, pagina: usize, some_em_s: i64) -> CreateEmbed {
    let inicio = pagina * POR_PAGINA;
    let fatia: Vec<&Linha> = r.linhas.iter().skip(inicio).take(POR_PAGINA).collect();
    let (aceitas, recusadas, analises, _) = r.totais();
    let decididas = aceitas + recusadas;
    let taxa = if decididas > 0 {
        format!(
            "{}%",
            ((aceitas as f64 / decididas as f64) * 100.0).round() as i64
        )
    } else {
        "—".into()
    };
    let mut e = CreateEmbed::new()
        .colour(COR)
        .title(format!("🏆 Ranking {} • Staff", r.periodo.rotulo()))
        .description(format!(
            "*Período: {} até {}*\n🕒 *Esta mensagem some <t:{some_em_s}:R>*{}",
            data_brasilia_ms(r.inicio_ms),
            data_brasilia_ms(r.fim_ms),
            if fatia.is_empty() {
                "\n\n*Nenhuma ação registrada neste período.*"
            } else {
                ""
            }
        ));
    for (i, l) in fatia.iter().enumerate() {
        let pos = inicio + i;
        e = e.field(
            format!("{} {}º • {}", MEDALHAS.get(pos).copied().unwrap_or("▪️"), pos + 1, l.nome),
            format!(
                "{}\n✅ **{}** aceitas · ❌ **{}** recusadas\n🔎 **{}** análises · 📌 **{}** reivindicadas\n{}",
                l.mencao,
                l.aceitas,
                l.recusadas,
                l.analises,
                l.reivindicacoes,
                texto_qualidade(l.qualidade)
            ),
            false,
        );
    }
    e.field(
        "📈 Resumo",
        format!("✅ {aceitas} · ❌ {recusadas} · 🔎 {analises}\nAprovação: **{taxa}**"),
        true,
    )
    .field(
        "⭐ Qualidade geral",
        r.qualidade.map_or("*Sem avaliações*".to_owned(), |q| {
            format!(
                "{} **{}/10**\n{} avaliações",
                emoji_nota(q.media),
                um_decimal(q.media),
                q.avaliacoes
            )
        }),
        true,
    )
    .footer(CreateEmbedFooter::new(format!(
        "Página {} de {} • {} moderador(es)",
        pagina + 1,
        r.paginas(),
        r.linhas.len()
    )))
    .timestamp(Timestamp::now())
}

/// `buildComponents`.
pub fn componentes(p: Periodo, pagina: usize, paginas: usize) -> Vec<CreateActionRow> {
    let opcoes = [Periodo::Month, Periodo::Week, Periodo::Day]
        .into_iter()
        .map(|x| CreateSelectMenuOption::new(x.rotulo(), x.chave()).default_selection(x == p))
        .collect();
    vec![
        CreateActionRow::SelectMenu(
            CreateSelectMenu::new(
                "rank_period",
                CreateSelectMenuKind::String { options: opcoes },
            )
            .placeholder("Trocar período"),
        ),
        CreateActionRow::Buttons(vec![
            CreateButton::new("rank_prev")
                .emoji('◀')
                .style(ButtonStyle::Secondary)
                .disabled(pagina == 0),
            CreateButton::new("rank_next")
                .emoji('▶')
                .style(ButtonStyle::Secondary)
                .disabled(pagina + 1 >= paginas),
            CreateButton::new("rank_export")
                .label("Exportar TXT")
                .emoji('📄')
                .style(ButtonStyle::Primary),
        ]),
    ]
}

/// `buildTxt`.
pub fn txt(r: &Ranking, servidor: &str, agora_ms: i64) -> String {
    let q = |x: Option<Qualidade>| {
        x.map_or("Sem avaliações".to_owned(), |x| {
            format!(
                "{}/10 ({}) - {} avaliações",
                um_decimal(x.media),
                rotulo_nota(x.media),
                x.avaliacoes
            )
        })
    };
    let (aceitas, recusadas, analises, _) = r.totais();
    let mut linhas = vec![
        format!(
            "RANKING {} - {}",
            r.periodo.rotulo().to_uppercase(),
            servidor.to_uppercase()
        ),
        format!(
            "Período: {} até {}",
            data_brasilia_ms(r.inicio_ms),
            data_brasilia_ms(r.fim_ms)
        ),
        format!("Gerado em: {}", data_brasilia_ms(agora_ms)),
        String::new(),
        "--- RESUMO ---".into(),
        format!("Aceitas: {aceitas} | Recusadas: {recusadas} | Análises: {analises}"),
        format!("Qualidade geral: {}", q(r.qualidade)),
        format!(
            "Denúncias hoje: {} | Reivindicadas: {} | Pendentes: {}",
            r.hoje.0, r.hoje.1, r.hoje.2
        ),
        String::new(),
        "--- RANKING INDIVIDUAL ---".into(),
        "====================================================".into(),
    ];
    for (i, l) in r.linhas.iter().enumerate() {
        linhas.extend([
            format!("{}º LUGAR: {}", i + 1, l.nome),
            format!("ID: {}", l.user_id),
            format!("Aceitas: {}", l.aceitas),
            format!("Recusadas: {}", l.recusadas),
            format!("Análises: {}", l.analises),
            format!("Reivindicações: {}", l.reivindicacoes),
            format!("Qualidade: {}", q(l.qualidade)),
            "====================================================".into(),
        ]);
    }
    linhas.join("\n")
}

/// Data UTC `AAAA-MM-DD` (`toISOString().slice(0, 10)`).
fn data_iso(ms: i64) -> String {
    let t = Timestamp::from_millis(ms).unwrap_or_else(|_| Timestamp::now());
    t.to_string().chars().take(10).collect()
}

/// `onCooldown`: segundos que faltam, ou marca o uso agora.
fn em_espera(user: u64) -> Option<u128> {
    let mut e = ESPERAS.lock().unwrap_or_else(|x| x.into_inner());
    if let Some(ultimo) = e.get(&user)
        && ultimo.elapsed() < ESPERA
    {
        return Some((ESPERA - ultimo.elapsed()).as_millis().div_ceil(1000));
    }
    e.insert(user, Instant::now());
    None
}

/// Mostra o ranking de atendimento da staff.
#[poise::command(slash_command, guild_only, rename = "rank")]
pub async fn rank(
    ctx: Contexto<'_>,
    #[description = "Período do ranking (padrão: mensal)"] periodo: Option<Periodo>,
) -> Result<(), Erro> {
    executar(ctx, periodo.unwrap_or(Periodo::Month)).await
}

/// `!rank [mensal|semanal|hoje]`.
#[poise::command(prefix_command, guild_only, rename = "rank")]
pub async fn rank_prefixo(ctx: Contexto<'_>) -> Result<(), Erro> {
    let args = match ctx {
        poise::Context::Prefix(p) => p.args,
        poise::Context::Application(_) => "",
    };
    let p = args
        .split_whitespace()
        .next()
        .map_or(Periodo::Month, Periodo::do_texto);
    executar(ctx, p).await
}

async fn negar(ctx: Contexto<'_>, texto: &str) -> Result<(), Erro> {
    ctx.send(
        poise::CreateReply::default()
            .content(texto)
            .ephemeral(true)
            .reply(true)
            .allowed_mentions(serenity::CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

async fn executar(ctx: Contexto<'_>, mut periodo: Periodo) -> Result<(), Erro> {
    let Some(guild) = ctx.guild_id() else {
        return Ok(());
    };
    let dados = ctx.data();
    let config = match dados.banco.config_do_servidor(guild.get()).await {
        Ok(c) => c,
        Err(erro) => {
            tracing::error!(%erro, "erro ao verificar permissões do ranking");
            return negar(
                ctx,
                "❌ Não foi possível verificar sua permissão para acessar o ranking.",
            )
            .await;
        }
    };
    let cargos: Vec<RoleId> = ctx
        .author_member()
        .await
        .map(|m| m.roles.clone())
        .unwrap_or_default();
    let pode = config.as_ref().is_some_and(|c| {
        [c.cargos.administrador, c.cargos.responsavel_admin]
            .into_iter()
            .flatten()
            .any(|r| cargos.contains(&RoleId::new(r)))
    });
    if !pode {
        return negar(
            ctx,
            "❌ Apenas os cargos Administrador e Responsável Admin podem acessar o ranking.",
        )
        .await;
    }
    let user = ctx.author().id;
    if let Some(falta) = em_espera(user.get()) {
        return negar(
            ctx,
            &format!("⏳ Aguarde **{falta}s** para usar o ranking novamente."),
        )
        .await;
    }
    let resposta = ctx
        .send(
            poise::CreateReply::default()
                .content(format!(
                    "⏳ Gerando ranking **{}**...",
                    periodo.rotulo().to_lowercase()
                ))
                .reply(true)
                .allowed_mentions(serenity::CreateAllowedMentions::new()),
        )
        .await?;
    let mut msg: Message = resposta.into_message().await?;
    let sctx = ctx.serenity_context();
    let mut r = match carregar(sctx, dados, guild, periodo).await {
        Ok(r) => r,
        Err(erro) => {
            tracing::error!(%erro, "erro ao gerar ranking");
            let _ = msg
                .edit(
                    sctx,
                    EditMessage::new()
                        .content("❌ Erro ao gerar ranking. Tente novamente em instantes."),
                )
                .await;
            return Ok(());
        }
    };
    let some_em = (DateTime::now().timestamp_millis() + VIDA.as_millis() as i64) / 1000;
    let mut pagina = 0usize;
    msg.edit(
        sctx,
        EditMessage::new()
            .content("")
            .embed(embed(&r, pagina, some_em))
            .components(componentes(periodo, pagina, r.paginas())),
    )
    .await?;
    let fim = tokio::time::Instant::now() + VIDA;
    let servidor = sctx
        .cache
        .guild(guild)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    loop {
        let falta = fim.saturating_duration_since(tokio::time::Instant::now());
        if falta.is_zero() {
            break;
        }
        let Some(i) = ComponentInteractionCollector::new(sctx)
            .message_id(msg.id)
            .timeout(falta)
            .next()
            .await
        else {
            break;
        };
        if i.user.id != user {
            let _ = i
                .create_response(
                    sctx,
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content("❌ Apenas quem usou o comando pode interagir.")
                            .ephemeral(true),
                    ),
                )
                .await;
            continue;
        }
        let resultado: Result<(), serenity::Error> = async {
            match i.data.custom_id.as_str() {
                "rank_export" => {
                    i.create_response(
                        sctx,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .add_file(CreateAttachment::bytes(
                                    txt(&r, &servidor, DateTime::now().timestamp_millis())
                                        .into_bytes(),
                                    format!(
                                        "ranking_{}_{}.txt",
                                        r.periodo.chave(),
                                        data_iso(r.fim_ms)
                                    ),
                                ))
                                .ephemeral(true),
                        ),
                    )
                    .await
                }
                "rank_period" => {
                    i.create_response(sctx, CreateInteractionResponse::Acknowledge)
                        .await?;
                    if let ComponentInteractionDataKind::StringSelect { values } = &i.data.kind
                        && let Some(v) = values.first()
                    {
                        periodo = match v.as_str() {
                            "week" => Periodo::Week,
                            "day" => Periodo::Day,
                            _ => Periodo::Month,
                        };
                    }
                    pagina = 0;
                    if let Ok(novo) = carregar(sctx, dados, guild, periodo).await {
                        r = novo;
                    }
                    i.edit_response(
                        sctx,
                        serenity::EditInteractionResponse::new()
                            .content("")
                            .embed(embed(&r, pagina, some_em))
                            .components(componentes(periodo, pagina, r.paginas())),
                    )
                    .await
                    .map(|_| ())
                }
                "rank_prev" | "rank_next" => {
                    pagina = if i.data.custom_id == "rank_prev" {
                        pagina.saturating_sub(1)
                    } else {
                        (pagina + 1).min(r.paginas() - 1)
                    };
                    i.create_response(
                        sctx,
                        CreateInteractionResponse::UpdateMessage(
                            CreateInteractionResponseMessage::new()
                                .content("")
                                .embed(embed(&r, pagina, some_em))
                                .components(componentes(periodo, pagina, r.paginas())),
                        ),
                    )
                    .await
                }
                _ => Ok(()),
            }
        }
        .await;
        if let Err(erro) = resultado {
            tracing::error!(%erro, "erro na interação do ranking");
        }
    }
    let _ = msg.delete(sctx).await;
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    fn exemplo() -> Ranking {
        let l = |id: &str, a, r| Linha {
            user_id: id.into(),
            nome: format!("n{id}"),
            mencao: format!("<@{id}>"),
            aceitas: a,
            recusadas: r,
            analises: 1,
            reivindicacoes: 2,
            qualidade: None,
        };
        Ranking {
            periodo: Periodo::Week,
            inicio_ms: 1_797_217_200_000,
            fim_ms: 1_797_481_377_000,
            hoje: (5, 3, 2),
            qualidade: Some(Qualidade {
                media: 8.25,
                avaliacoes: 4,
            }),
            linhas: (0..7).map(|i| l(&i.to_string(), 3, 1)).collect(),
        }
    }

    #[test]
    fn textos_iguais_ao_node() {
        assert_eq!(Periodo::do_texto("Semana"), Periodo::Week);
        assert_eq!(Periodo::do_texto("mês"), Periodo::Month);
        assert_eq!(Periodo::do_texto("hoje"), Periodo::Day);
        assert_eq!(texto_qualidade(None), "⭐ *Sem avaliações no período*");
        assert_eq!(
            texto_qualidade(Some(Qualidade {
                media: 9.0,
                avaliacoes: 1
            })),
            "🌟 **9.0/10** · Excelente · 1 avaliação"
        );
        assert_eq!(rotulo_nota(2.0), "Péssimo");
        let r = exemplo();
        assert_eq!(r.paginas(), 2);
        assert_eq!(r.totais(), (21, 7, 7, 14));
        let t = txt(&r, "Brasil", r.fim_ms);
        assert!(t.starts_with("RANKING SEMANAL - BRASIL\nPeríodo: 14/12/2026 até 17/12/2026\n"));
        assert!(t.contains("Qualidade geral: 8.3/10 (Bom) - 4 avaliações"));
        assert!(t.contains("1º LUGAR: n0\nID: 0\nAceitas: 3"));
        assert_eq!(data_iso(r.fim_ms), "2026-12-17");
    }
}
