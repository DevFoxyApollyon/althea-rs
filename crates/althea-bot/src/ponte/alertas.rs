//! Alertas da ponte com a gamemode: porta de `services/ponteSamp/alertasGm.js` (selo
//! inválido, IP bloqueado, pedido devolvido demais) e de `jobs/alertaGamemode.js`
//! (gamemode sem buscar pedidos e pausada há muito tempo).
//!
//! Nada aqui derruba o worker: todo erro só vai para o log.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ChannelId, Context, CreateMessage, UserId};

use super::punicao::ponte_ligada;
use super::troca::numero;
use crate::estado::Dados;

const OFFLINE_MS: i64 = 5 * 60 * 1000;
/// Fora do ar há mais disto: além do Log Admin, uma DM ao dono do bot.
const OFFLINE_DM_MS: i64 = 30 * 60 * 1000;
const INTERVALO: Duration = Duration::from_secs(60);
/// PAUSADO há mais disto: aviso no Log Admin (a include 1.0.2 retoma sozinha em 5 min).
const PAUSA_LONGA_MS: i64 = 15 * 60 * 1000;
static LIGADO: AtomicBool = AtomicBool::new(false);

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

fn embed(cor: u32, titulo: &str, descricao: &str, rodape: Option<&str>) -> Value {
    let mut e = json!({
        "color": cor, "title": titulo, "description": descricao,
        "timestamp": DateTime::now().try_to_rfc3339_string().unwrap_or_default(),
    });
    if let Some(r) = rodape {
        e["footer"] = json!({ "text": r });
    }
    e
}

async fn enviar(ctx: &Context, canal: ChannelId, embed: Value) -> bool {
    let corpo = json!({ "embeds": [embed], "allowed_mentions": { "parse": [] } });
    match ctx.http.send_message(canal, vec![], &corpo).await {
        Ok(_) => true,
        Err(erro) => {
            tracing::warn!("Falha ao avisar no canal {canal}: {erro}");
            false
        }
    }
}

async fn log_admin(dados: &Dados, guild: &str) -> Option<ChannelId> {
    let g = guild.parse::<u64>().ok()?;
    let c = dados.banco.config_do_servidor(g).await.ok().flatten()?;
    c.canais.log.map(ChannelId::new)
}

/// `canalDeAlertas`: o canal de alertas da ponte ou, vazio, o Log Admin.
async fn canal_de_alertas(dados: &Dados, guild: &str) -> Option<ChannelId> {
    if guild.is_empty() {
        return None;
    }
    let proprio = match dados.banco.secundaria("ponteservidores") {
        Some(s) => s
            .find_one(doc! { "guildId": guild })
            .projection(doc! { "canalAlertasId": 1 })
            .await
            .ok()
            .flatten()
            .map(|s| txt(&s, "canalAlertasId"))
            .and_then(|c| c.parse::<u64>().ok())
            .filter(|c| *c != 0),
        None => None,
    };
    match proprio {
        Some(c) => Some(ChannelId::new(c)),
        None => log_admin(dados, guild).await,
    }
}

async fn enviar_no_canal(ctx: &Context, dados: &Dados, guild: &str, e: Value) -> bool {
    match canal_de_alertas(dados, guild).await {
        Some(canal) => enviar(ctx, canal, e).await,
        None => false,
    }
}

/// `avisarDono`: DM ao `OWNER_DISCORD_ID` (respeita a pausa de DMs).
pub async fn avisar_dono(ctx: &Context, dados: &Dados, texto: &str) -> bool {
    let Some(dono) = std::env::var("OWNER_DISCORD_ID")
        .ok()
        .and_then(|d| d.trim().parse::<u64>().ok())
        .filter(|d| *d != 0)
    else {
        return false;
    };
    if dados.dms.pausada() {
        return false;
    }
    let texto: String = texto.chars().take(2000).collect();
    let r = async {
        let dm = UserId::new(dono).create_dm_channel(ctx).await?;
        dm.id
            .send_message(ctx, CreateMessage::new().content(texto))
            .await
    }
    .await;
    match r {
        Ok(_) => true,
        Err(erro) => {
            let codigo = match &erro {
                serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => {
                    Some(r.error.code)
                }
                _ => None,
            };
            dados.dms.registrar_erro(codigo);
            tracing::warn!("Não foi possível avisar o dono por DM: {erro}");
            false
        }
    }
}

/// `alertarSeloInvalido`: a conexão já foi pausada pela API.
pub async fn alertar_selo_invalido(
    ctx: &Context,
    dados: &Dados,
    conexao: &Document,
    pedido: &Document,
) {
    let guild = txt(conexao, "guildId");
    let finais = match txt(conexao, "ultimos4") {
        u if u.is_empty() => "????".to_owned(),
        u => u,
    };
    let pid = pedido
        .get_object_id("_id")
        .map_or("?".to_owned(), |o| o.to_hex());
    let texto = format!(
        "🚨 **Ponte com a gamemode:** a conexão **{}** (guild {guild}, …{finais}) recusou o selo do pedido `{pid}`. A conexão foi **pausada**. Confira a credencial antes de retomar (`/ponte gamemode retomar`); se houver suspeita de vazamento, use `/ponte gamemode renovar`.",
        txt(conexao, "nome")
    );
    avisar_dono(ctx, dados, &texto).await;
    enviar_no_canal(
        ctx,
        dados,
        &guild,
        embed(0xC0_39_2B, "🚨 Selo inválido na gamemode", &texto, None),
    )
    .await;
}

/// `alertarIpBloqueado`: sem guild (credencial inexistente), só o dono fica sabendo.
pub async fn alertar_ip_bloqueado(
    ctx: &Context,
    dados: &Dados,
    ip: &str,
    guild: &str,
    minutos: i64,
) {
    let texto = format!(
        "🚨 **Ponte com a gamemode:** o IP `{ip}` errou a autenticação várias vezes e ficou **bloqueado por {minutos} minutos**. Se for o servidor do jogo, confira o relógio (NTP) e o arquivo `althea_credenciais.txt`."
    );
    let e = embed(
        0xE6_7E_22,
        "🔒 IP bloqueado na API da gamemode",
        &texto,
        None,
    );
    if !enviar_no_canal(ctx, dados, guild, e).await {
        avisar_dono(ctx, dados, &texto).await;
    }
}

/// `alertarDevolucoes`: pedido devolvido mais de 5 vezes virou erro.
pub async fn alertar_devolucoes(ctx: &Context, dados: &Dados, pedido: &Document) {
    let conta = numero(pedido, "conta");
    let alvo = if conta != 0 {
        conta.to_string()
    } else {
        txt(pedido, "nick")
    };
    let pid = pedido
        .get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let texto = format!(
        "O pedido `{pid}` ({} `{alvo}`) foi devolvido {} vezes (último código: `{}`) e **não foi aplicado**. Confira a gamemode (`rcon althea status`) e envie de novo pelo embed da punição.",
        txt(pedido, "tipo"),
        numero(pedido, "devolucoes"),
        txt(pedido, "codigo")
    );
    enviar_no_canal(
        ctx,
        dados,
        &txt(pedido, "guildId"),
        embed(
            0xE6_7E_22,
            "⛔ Pedido devolvido demais pela gamemode",
            &texto,
            None,
        ),
    )
    .await;
}

/// Uma gamemode respondendo PAUSADO.
#[derive(Debug, Clone)]
struct Pausa {
    desde: i64,
    guild: String,
    nome: String,
    avisado_em: Option<i64>,
    voltou_em: Option<i64>,
}

/// conexaoId → pausa. Na memória: depois de um reinício a contagem recomeça.
static PAUSAS: LazyLock<Mutex<HashMap<String, Pausa>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn pausas() -> std::sync::MutexGuard<'static, HashMap<String, Pausa>> {
    PAUSAS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `registrarRespostaDaGamemode`: chamado a cada resposta da gamemode.
pub fn registrar_resposta(conexao: &Document, codigo: &str, agora: i64) {
    let Ok(id) = conexao.get_object_id("_id").map(|o| o.to_hex()) else {
        return;
    };
    let mut mapa = pausas();
    if codigo == "PAUSADO" {
        if mapa.get(&id).is_none_or(|p| p.voltou_em.is_some()) {
            mapa.insert(
                id,
                Pausa {
                    desde: agora,
                    guild: txt(conexao, "guildId"),
                    nome: txt(conexao, "nome"),
                    avisado_em: None,
                    voltou_em: None,
                },
            );
        }
        return;
    }
    let Some(atual) = mapa.get_mut(&id) else {
        return;
    };
    if atual.avisado_em.is_some() {
        // O aviso de "voltou" sai no próximo minuto.
        atual.voltou_em = Some(agora);
    } else {
        mapa.remove(&id);
    }
}

fn minutos(ms: i64) -> i64 {
    ((ms as f64 / 60_000.0).round() as i64).max(1)
}

/// O que `conferir_pausas` tem a avisar, já tirado do mapa.
#[derive(Debug, PartialEq)]
enum AvisoDePausa {
    Voltou {
        guild: String,
        nome: String,
        min: i64,
    },
    Longa {
        guild: String,
        nome: String,
        min: i64,
    },
}

fn pausas_a_avisar(agora: i64) -> Vec<AvisoDePausa> {
    let mut mapa = pausas();
    let mut avisos = Vec::new();
    let mut voltaram = Vec::new();
    for (id, p) in mapa.iter_mut() {
        if let Some(v) = p.voltou_em {
            voltaram.push(id.clone());
            avisos.push(AvisoDePausa::Voltou {
                guild: p.guild.clone(),
                nome: p.nome.clone(),
                min: minutos(v - p.desde),
            });
            continue;
        }
        if p.avisado_em.is_none() && agora - p.desde >= PAUSA_LONGA_MS {
            p.avisado_em = Some(agora);
            avisos.push(AvisoDePausa::Longa {
                guild: p.guild.clone(),
                nome: p.nome.clone(),
                min: minutos(agora - p.desde),
            });
        }
    }
    for id in voltaram {
        mapa.remove(&id);
    }
    avisos
}

fn nome_da_guild(ctx: &Context, guild: &str) -> String {
    guild
        .parse::<u64>()
        .ok()
        .and_then(|g| ctx.cache.guild(g).map(|g| g.name.clone()))
        .unwrap_or_else(|| guild.to_owned())
}

async fn avisar(ctx: &Context, dados: &Dados, guild: &str, e: Value) {
    if let Some(canal) = log_admin(dados, guild).await {
        enviar(ctx, canal, e).await;
    }
}

/// `conferirPausas`.
async fn conferir_pausas(ctx: &Context, dados: &Dados, agora: i64) {
    for aviso in pausas_a_avisar(agora) {
        match aviso {
            AvisoDePausa::Voltou { guild, nome, min } => {
                tracing::info!(
                    "Gamemode \"{nome}\" ({}) saiu da pausa depois de ~{min} min.",
                    nome_da_guild(ctx, &guild)
                );
                let texto = format!(
                    "A gamemode **{nome}** voltou a aplicar punições depois de ~{min} min pausada."
                );
                avisar(
                    ctx,
                    dados,
                    &guild,
                    embed(0x2E_CC_71, "▶️ Gamemode saiu da pausa", &texto, None),
                )
                .await;
            }
            AvisoDePausa::Longa { guild, nome, min } => {
                tracing::warn!(
                    "Gamemode \"{nome}\" ({}) pausada há {min} min.",
                    nome_da_guild(ctx, &guild)
                );
                let texto = [
                    format!("A gamemode **{nome}** responde **PAUSADO** há **{min} min**: as punições voltam para a fila e nada é aplicado."),
                    String::new(),
                    "Com a include 1.0.2 a pausa volta sozinha em 5 min; pausa longa é alguém pausando de novo (`rcon althea pausar`) ou include antiga.".into(),
                    "Para retomar: `rcon althea retomar` no servidor do jogo.".into(),
                ]
                .join("\n");
                avisar(
                    ctx,
                    dados,
                    &guild,
                    embed(
                        0xE6_7E_22,
                        "⏸️ Gamemode pausada há muito tempo",
                        &texto,
                        Some("Painel da ponte › Controle"),
                    ),
                )
                .await;
                notificar_dono(
                    dados,
                    "Gamemode pausada",
                    &format!("{nome} está pausada há {min} min."),
                )
                .await;
            }
        }
    }
}

/// `notificarDono`: notificação do navegador para o `OWNER_DISCORD_ID`.
async fn notificar_dono(dados: &Dados, titulo: &str, corpo: &str) {
    let dono = std::env::var("OWNER_DISCORD_ID")
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !dono.is_empty() {
        crate::site::push::enviar_push(
            dados,
            &[dono],
            titulo,
            corpo,
            "/admin#controle",
            "gamemode-offline",
        )
        .await;
    }
}

/// `ultimaRecusa`: por que ela pode estar sem buscar.
async fn ultima_recusa(dados: &Dados, conexao: &str, desde: DateTime) -> Option<String> {
    let uso = dados
        .banco
        .secundaria("ponteusos")?
        .find_one(doc! { "acao": "gm_auth_falhou", "detalhes.conexaoId": conexao, "em": { "$gte": desde } })
        .sort(doc! { "em": -1 })
        .await
        .ok()
        .flatten()?;
    let codigo = uso
        .get_document("detalhes")
        .ok()
        .map(|d| txt(d, "codigo"))
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "?".into());
    let ip = match txt(&uso, "ip") {
        i if i.is_empty() => "?".to_owned(),
        i => i,
    };
    let explicacao = match codigo.as_str() {
        "IP" => Some(format!(
            "o IP {ip} não está na trava por IP da credencial. Libere o IP na aba Controle do painel da ponte."
        )),
        "GUILD_INATIVA" => Some("a ponte foi desativada neste servidor.".into()),
        "REVOGADA" => Some("a credencial foi revogada.".into()),
        "ASSINATURA" => Some(
            "a assinatura não confere: o arquivo de credenciais da gamemode pode estar errado."
                .into(),
        ),
        "RELOGIO" => Some("o relógio do servidor do jogo está errado.".into()),
        "CREDENCIAL" => Some("a credencial não existe mais.".into()),
        _ => None,
    };
    Some(format!(
        "Última recusa: **{codigo}**{}",
        explicacao.map(|e| format!(" ({e})")).unwrap_or_default()
    ))
}

/// Hora da DM ao dono: 30 min sem buscar, uma vez por queda. Com o bot ligado há menos de
/// 5 min não vale: quem estava fora era o bot.
fn dm_de_offline(parada: i64, ja_enviada: bool, ligado_ha: i64) -> bool {
    parada >= OFFLINE_DM_MS && !ja_enviada && ligado_ha >= OFFLINE_MS
}

/// `conferirGamemodes`: credencial ativa 5 min sem buscar pedidos avisa uma vez; quando
/// volta, avisa que voltou. A marca fica no banco (`alertaOfflineEm`).
async fn conferir_gamemodes(ctx: &Context, dados: &Dados, agora: i64, inicio_do_bot: i64) {
    let (Some(servidores), Some(conexoes)) = (
        dados.banco.secundaria("ponteservidores"),
        dados.banco.secundaria("ponteconexoesgm"),
    ) else {
        return;
    };
    let guilds: Vec<String> = match servidores
        .find(doc! { "ativo": true, "gm.pausado": { "$ne": true } })
        .projection(doc! { "guildId": 1 })
        .await
    {
        Ok(c) => c
            .try_collect::<Vec<Document>>()
            .await
            .unwrap_or_default()
            .iter()
            .map(|s| txt(s, "guildId"))
            .collect(),
        Err(erro) => {
            tracing::warn!("Falha ao conferir as gamemodes: {erro}");
            return;
        }
    };
    if guilds.is_empty() {
        return;
    }
    let lista: Vec<Document> = match conexoes
        .find(doc! { "guildId": { "$in": guilds }, "status": "ativa", "pausada": { "$ne": true }, "ultimoContatoEm": { "$ne": Bson::Null } })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(erro) => {
            tracing::warn!("Falha ao conferir as gamemodes: {erro}");
            return;
        }
    };
    for c in lista {
        let Ok(contato) = c.get_datetime("ultimoContatoEm").copied() else {
            continue;
        };
        let parada = agora - contato.timestamp_millis();
        let guild = txt(&c, "guildId");
        let nome = txt(&c, "nome");
        let alerta = c.get_datetime("alertaOfflineEm").ok().copied();
        let id = c.get("_id").cloned().unwrap_or(Bson::Null);
        let dm_enviada = matches!(c.get("dmOfflineEm"), Some(Bson::DateTime(_)));
        if dm_de_offline(parada, dm_enviada, agora - inicio_do_bot) {
            // Marca antes de mandar: DM fechada não vira uma tentativa por minuto.
            let marcada = conexoes
                .update_one(
                    doc! { "_id": id.clone(), "dmOfflineEm": Bson::Null },
                    doc! { "$set": { "dmOfflineEm": DateTime::from_millis(agora) } },
                )
                .await
                .is_ok_and(|r| r.modified_count > 0);
            if marcada {
                let texto = format!(
                    "🔌 A gamemode **{nome}** ({}) está fora do ar há **{} min**. As punições aceitas esperam na fila até ela voltar.",
                    nome_da_guild(ctx, &guild),
                    minutos(parada)
                );
                avisar_dono(ctx, dados, &texto).await;
            }
        } else if dm_enviada && parada < OFFLINE_MS {
            let desmarcada = conexoes
                .update_one(
                    doc! { "_id": id.clone(), "dmOfflineEm": { "$ne": Bson::Null } },
                    doc! { "$set": { "dmOfflineEm": Bson::Null } },
                )
                .await
                .is_ok_and(|r| r.modified_count > 0);
            if desmarcada {
                let texto = format!(
                    "✅ A gamemode **{nome}** ({}) voltou.",
                    nome_da_guild(ctx, &guild)
                );
                avisar_dono(ctx, dados, &texto).await;
            }
        }
        // Bot recém-ligado: as gamemodes ficaram sem buscar porque o BOT estava fora do ar.
        if parada >= OFFLINE_MS && alerta.is_none() && agora - inicio_do_bot < OFFLINE_MS {
            continue;
        }
        if parada >= OFFLINE_MS && alerta.is_none() {
            let marcada = conexoes
                .update_one(
                    doc! { "_id": id.clone(), "alertaOfflineEm": Bson::Null },
                    doc! { "$set": { "alertaOfflineEm": DateTime::from_millis(agora) } },
                )
                .await
                .map(|r| r.modified_count)
                .unwrap_or(0);
            if marcada == 0 {
                continue;
            }
            let id_hex = c
                .get_object_id("_id")
                .map(|o| o.to_hex())
                .unwrap_or_default();
            let motivo = ultima_recusa(dados, &id_hex, contato).await;
            tracing::warn!(
                "Gamemode \"{nome}\" ({}) sem buscar pedidos há {} min.",
                nome_da_guild(ctx, &guild),
                minutos(parada)
            );
            let ip = txt(&c, "ultimoIp");
            let mut linhas = vec![
                format!("A gamemode **{nome}** não busca pedidos há **{} min**. Punições aceitas ficam na fila até ela voltar.", minutos(parada)),
                String::new(),
                motivo.unwrap_or_else(|| "Sem recusa registrada: o servidor do jogo pode estar desligado ou sem internet.".into()),
            ];
            if !ip.is_empty() {
                linhas.push(format!("Último contato de `{ip}`."));
            }
            avisar(
                ctx,
                dados,
                &guild,
                embed(
                    0xE6_7E_22,
                    "🔌 Gamemode sem conectar",
                    &linhas.join("\n"),
                    Some("Painel da ponte › Controle"),
                ),
            )
            .await;
            notificar_dono(
                dados,
                "Gamemode sem conectar",
                &format!("{nome} não busca pedidos há {} min.", minutos(parada)),
            )
            .await;
        } else if parada < OFFLINE_MS
            && let Some(alerta) = alerta
        {
            let _ = conexoes
                .update_one(
                    doc! { "_id": id },
                    doc! { "$set": { "alertaOfflineEm": Bson::Null } },
                )
                .await;
            let fora = agora - alerta.timestamp_millis() + OFFLINE_MS;
            tracing::info!(
                "Gamemode \"{nome}\" ({}) voltou a buscar pedidos.",
                nome_da_guild(ctx, &guild)
            );
            let texto = format!(
                "A gamemode **{nome}** voltou a buscar pedidos depois de ~{} min. A fila segue normal.",
                minutos(fora)
            );
            avisar(
                ctx,
                dados,
                &guild,
                embed(0x2E_CC_71, "✅ Gamemode conectada de novo", &texto, None),
            )
            .await;
            notificar_dono(
                dados,
                "Gamemode conectada de novo",
                &format!("{nome} voltou a buscar pedidos."),
            )
            .await;
        }
    }
}

/// `iniciarAlertaGamemode`: a cada minuto, com a ponte ligada.
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    if !ponte_ligada() || LIGADO.swap(true, Ordering::SeqCst) {
        return;
    }
    let inicio = agora_ms();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(INTERVALO).await;
            let agora = agora_ms();
            conferir_gamemodes(&ctx, dados, agora, inicio).await;
            conferir_pausas(&ctx, dados, agora).await;
        }
    });
}

#[cfg(test)]
mod testes {
    use super::*;
    use althea_mongo::bson::oid::ObjectId;

    #[test]
    fn dm_uma_vez_depois_de_meia_hora() {
        assert!(!dm_de_offline(OFFLINE_DM_MS - 1, false, OFFLINE_DM_MS));
        assert!(dm_de_offline(OFFLINE_DM_MS, false, OFFLINE_DM_MS));
        assert!(!dm_de_offline(OFFLINE_DM_MS, true, OFFLINE_DM_MS));
        assert!(!dm_de_offline(OFFLINE_DM_MS * 9, false, OFFLINE_MS - 1));
    }

    #[test]
    fn pausa_longa_avisa_uma_vez_e_volta() {
        let agora = 1_800_000_000_000;
        let conexao = doc! { "_id": ObjectId::new(), "guildId": "9", "nome": "Teste" };
        registrar_resposta(&conexao, "PAUSADO", agora);
        registrar_resposta(&conexao, "PAUSADO", agora + 60_000);
        let id = conexao.get_object_id("_id").expect("id").to_hex();
        let doze = pausas_a_avisar(agora + 12 * 60_000);
        assert!(
            !doze
                .iter()
                .any(|a| matches!(a, AvisoDePausa::Longa { guild, .. } if guild == "9"))
        );
        let longa = pausas_a_avisar(agora + PAUSA_LONGA_MS);
        assert!(longa.contains(&AvisoDePausa::Longa {
            guild: "9".into(),
            nome: "Teste".into(),
            min: 15
        }));
        assert!(
            pausas_a_avisar(agora + PAUSA_LONGA_MS + 60_000)
                .iter()
                .all(|a| !matches!(a, AvisoDePausa::Longa { guild, .. } if guild == "9"))
        );
        registrar_resposta(&conexao, "OK", agora + PAUSA_LONGA_MS + 120_000);
        let voltou = pausas_a_avisar(agora + PAUSA_LONGA_MS + 180_000);
        assert!(voltou.contains(&AvisoDePausa::Voltou {
            guild: "9".into(),
            nome: "Teste".into(),
            min: 17
        }));
        assert!(!pausas().contains_key(&id));
        // Pausa curta: volta antes do aviso e some sem avisar.
        registrar_resposta(&conexao, "PAUSADO", agora);
        registrar_resposta(&conexao, "OK", agora + 60_000);
        assert!(!pausas().contains_key(&id));
        assert_eq!(minutos(10), 1);
    }
}
