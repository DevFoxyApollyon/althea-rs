//! Porta de `Handlers/memberEvents.js` e de `syncUserOnNicknameChange`
//! (`utils/userSyncAndNotify.js`), e de `jobs/nicknamePoller.js` e
//! `jobs/Limparcontasduplicadas.js`: o vínculo entre o Discord e a conta do jogo
//! (coleção `usuarios`, banco secundário) segue o apelido no servidor.

use std::collections::HashMap;
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{Context, EditMember, GuildId, GuildMemberUpdateEvent, Member, UserId};

use crate::estado::Dados;
use crate::util::extrair_conta_do_nickname;

const INTERVALO_POLLER: Duration = Duration::from_secs(5 * 60);
const PAUSA_ITEM: Duration = Duration::from_millis(300);
const PAUSA_GUILD: Duration = Duration::from_millis(500);

/// `BOT_ALVO_ID`: o(s) bot(s) de registro que trocam o apelido (separados por vírgula).
fn bots_alvo() -> Vec<u64> {
    std::env::var("BOT_ALVO_ID")
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

/// Conta pelo fim do apelido (`/(\d{3,})$/`), do `syncUserOnNicknameChange`.
pub fn conta_no_fim(nick: &str) -> Option<String> {
    let digitos: String = nick
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (digitos.len() >= 3).then_some(digitos)
}

fn nick_da_entrada(e: &serenity::AuditLogEntry) -> Option<Option<String>> {
    e.changes.as_ref()?.iter().find_map(|c| match c {
        serenity::audit_log::Change::Nick { new, .. } => Some(new.clone()),
        _ => None,
    })
}

async fn registro_de_apelidos(
    ctx: &Context,
    guild: GuildId,
    limite: u8,
) -> Option<serenity::AuditLogs> {
    guild
        .audit_logs(
            &ctx.http,
            Some(serenity::audit_log::Action::Member(
                serenity::audit_log::MemberAction::Update,
            )),
            None,
            None,
            Some(limite),
        )
        .await
        .ok()
}

/// `guildMemberUpdate`.
pub async fn atualizado(
    ctx: &Context,
    dados: &Dados,
    antigo: Option<&Member>,
    e: &GuildMemberUpdateEvent,
) {
    let Some(col) = dados.banco.usuarios() else {
        return;
    };
    let mudou = antigo.is_none_or(|a| a.nick != e.nick);
    if !mudou {
        return;
    }
    let filtro = doc! { "guildId": e.guild_id.to_string(), "userId": e.user.id.to_string() };
    if let Some(conta) = e.nick.as_deref().and_then(conta_no_fim)
        && let Err(erro) = col
            .update_one(
                filtro.clone(),
                doc! { "$set": { "username": &e.user.name, "nickname": e.nick.clone(), "conta": conta, "updatedAt": DateTime::now() } },
            )
            .upsert(true)
            .await
    {
        tracing::warn!(%erro, "Não foi possível atualizar nick do usuário");
    }
    let alvos = bots_alvo();
    let mut achou = false;
    for tentativa in 1..=3u64 {
        tokio::time::sleep(Duration::from_secs(tentativa)).await;
        let Some(r) = registro_de_apelidos(ctx, e.guild_id, 5).await else {
            continue;
        };
        let agora = DateTime::now().timestamp_millis();
        achou = r.entries.iter().any(|x| {
            x.target_id.map(|t| t.get()) == Some(e.user.id.get())
                && alvos.contains(&x.user_id.get())
                && agora - x.id.created_at().unix_timestamp() * 1000 < 15_000
        });
        if achou {
            break;
        }
    }
    if !achou {
        return;
    }
    let atual = e.nick.clone().unwrap_or_else(|| e.user.name.clone());
    let conta = extrair_conta_do_nickname(Some(&atual));
    let mut set =
        doc! { "username": &e.user.name, "nickname": e.nick.clone(), "updatedAt": DateTime::now() };
    if let Some(c) = &conta {
        set.insert("conta", c);
    }
    match col
        .update_one(filtro, doc! { "$set": set })
        .upsert(true)
        .await
    {
        Ok(_) => tracing::info!(
            user = %e.user.name, id = %e.user.id,
            antes = antigo.and_then(|a| a.nick.clone()).unwrap_or_else(|| "nenhum".into()),
            depois = e.nick.clone().unwrap_or_else(|| "nenhum".into()),
            conta = conta.unwrap_or_default(),
            "nickname registrado"
        ),
        Err(erro) => tracing::warn!(%erro, "Erro ao sincronizar nickname"),
    }
}

/// `guildMemberAdd`: devolve o apelido salvo.
pub async fn entrou(ctx: &Context, dados: &Dados, m: &Member) {
    let Some(col) = dados.banco.usuarios() else {
        return;
    };
    let Some(nick) = col
        .find_one(doc! { "guildId": m.guild_id.to_string(), "userId": m.user.id.to_string() })
        .await
        .ok()
        .flatten()
        .and_then(|u| u.get_str("nickname").ok().map(str::to_owned))
        .filter(|n| !n.is_empty())
    else {
        return;
    };
    match m
        .guild_id
        .edit_member(
            &ctx.http,
            m.user.id,
            EditMember::new()
                .nickname(&nick)
                .audit_log_reason("Nickname restaurado automaticamente"),
        )
        .await
    {
        Ok(_) => tracing::info!(user = %m.user.name, %nick, "nickname restaurado"),
        Err(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)))
            if r.error.code == 50013 =>
        {
            tracing::warn!(user = %m.user.name, "Sem permissão para restaurar nickname");
        }
        Err(erro) => tracing::error!(%erro, "Erro ao restaurar nickname"),
    }
}

/// `guildBanAdd` e `guildMemberRemove`: quem tirou o dono fica bloqueado no bot.
pub async fn saiu(ctx: &Context, dados: &Dados, guild: GuildId, user: UserId, ban: bool) {
    if let Some(id) =
        crate::bloqueio::bloquear_quem_tirou_o_dono(ctx, &dados.banco, guild, user, ban).await
    {
        tracing::warn!(
            "{id} {} o dono do bot e foi bloqueado no bot.",
            if ban { "baniu" } else { "expulsou" }
        );
    }
}

// ---------- jobs ----------

fn conta_de(d: &Document) -> Option<String> {
    match d.get("conta") {
        Some(Bson::String(s)) => Some(s.clone()),
        Some(Bson::Null) | None => None,
        Some(b) => Some(b.to_string()),
    }
}

/// `repararContasComDiscordId`: conta igual ao ID do Discord é refeita pelo apelido.
async fn reparar_contas(ctx: &Context, dados: &Dados) {
    let Some(col) = dados.banco.usuarios() else {
        return;
    };
    let registros: Vec<Document> = match col
        .find(doc! { "$or": [ { "$expr": { "$eq": ["$conta", "$userId"] } }, { "conta": { "$regex": "^\\d{17,19}$" } } ] })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return,
    };
    if registros.is_empty() {
        tracing::info!("[REPARO] Nenhum registro corrompido encontrado.");
        return;
    }
    let alvos = bots_alvo();
    let (mut reparados, mut removidos) = (0, 0);
    let mut registros_por_guild: HashMap<String, Option<serenity::AuditLogs>> = HashMap::new();
    for r in registros {
        let Ok(oid) = r.get_object_id("_id") else {
            continue;
        };
        let user = r.get_str("userId").unwrap_or_default().to_owned();
        let apagar = |motivo: &'static str| {
            let col = col.clone();
            let user = user.clone();
            async move {
                let _ = col.delete_one(doc! { "_id": oid }).await;
                tracing::warn!("🗑️ [REPARO] Removido userId={user}: {motivo}");
            }
        };
        let guild = r
            .get_str("guildId")
            .ok()
            .and_then(|g| g.parse::<u64>().ok())
            .filter(|&n| n != 0)
            .map(GuildId::new)
            .filter(|g| ctx.cache.guild(*g).is_some());
        let Some(guild) = guild else {
            apagar("servidor não encontrado.").await;
            removidos += 1;
            continue;
        };
        let chave = guild.to_string();
        if !registros_por_guild.contains_key(&chave) {
            let lido = registro_de_apelidos(ctx, guild, 100).await;
            registros_por_guild.insert(chave.clone(), lido);
        }
        let Some(Some(auditoria)) = registros_por_guild.get(&chave) else {
            apagar("não foi possível consultar o histórico.").await;
            removidos += 1;
            continue;
        };
        let entrada = auditoria.entries.iter().find(|e| {
            alvos.contains(&e.user_id.get())
                && e.target_id.map(|t| t.to_string()) == Some(user.clone())
                && nick_da_entrada(e).is_some()
        });
        let (nick, conta) = match entrada {
            None => {
                let membro = match user.parse::<u64>() {
                    Ok(n) if n != 0 => guild.member(ctx, UserId::new(n)).await.ok(),
                    _ => None,
                };
                let atual = membro.map(|m| m.nick.clone().unwrap_or_else(|| m.user.name.clone()));
                let conta = extrair_conta_do_nickname(atual.as_deref());
                if conta.is_none() {
                    apagar("conta não encontrada no nickname.").await;
                    removidos += 1;
                    tokio::time::sleep(PAUSA_ITEM).await;
                    continue;
                }
                (atual, conta)
            }
            Some(e) => {
                let nick = nick_da_entrada(e).flatten();
                let conta = extrair_conta_do_nickname(nick.as_deref());
                if conta.is_none() {
                    apagar("histórico sem conta válida.").await;
                    removidos += 1;
                    tokio::time::sleep(PAUSA_ITEM).await;
                    continue;
                }
                (nick, conta)
            }
        };
        match col
            .update_one(
                doc! { "_id": oid },
                doc! { "$set": { "conta": conta.clone(), "nickname": nick, "updatedAt": DateTime::now() } },
            )
            .await
        {
            Ok(_) => {
                reparados += 1;
                tracing::info!("🔧 [REPARO] Reparado userId={user}: conta={}.", conta.unwrap_or_default());
            }
            Err(erro) => tracing::error!(%erro, "[REPARO] Erro ao reparar userId {user}"),
        }
        tokio::time::sleep(PAUSA_ITEM).await;
    }
    tracing::info!("[REPARO] Concluído — {reparados} reparado(s) | {removidos} removido(s)");
}

/// `verificarNicknames`: apelidos trocados pelo bot de registro e membros em cache.
async fn verificar_apelidos(ctx: &Context, dados: &Dados) {
    let Some(col) = dados.banco.usuarios() else {
        return;
    };
    let alvos = bots_alvo();
    let (mut novos, mut atualizados, mut corrigidas) = (0, 0, 0);
    let guilds = ctx.cache.guilds();
    for (i, guild) in guilds.iter().enumerate() {
        let feito: Result<(), mongodb::error::Error> = async {
            let g = guild.to_string();
            if let Some(r) = registro_de_apelidos(ctx, *guild, 100).await {
                let mut ultimas: Vec<(String, Option<String>)> = Vec::new();
                for e in &r.entries {
                    if !alvos.contains(&e.user_id.get()) {
                        continue;
                    }
                    let (Some(alvo), Some(nick)) = (e.target_id, nick_da_entrada(e)) else {
                        continue;
                    };
                    let alvo = alvo.to_string();
                    if !ultimas.iter().any(|(u, _)| *u == alvo) {
                        ultimas.push((alvo, nick));
                    }
                }
                if !ultimas.is_empty() {
                    let ids: Vec<&str> = ultimas.iter().map(|(u, _)| u.as_str()).collect();
                    let existentes: Vec<Document> = col
                        .find(doc! { "guildId": &g, "userId": { "$in": ids } })
                        .await?
                        .try_collect()
                        .await?;
                    let por_user: HashMap<String, Document> = existentes
                        .into_iter()
                        .filter_map(|d| d.get_str("userId").ok().map(|u| (u.to_owned(), d.clone())))
                        .collect();
                    for (user, nick) in ultimas {
                        let existente = por_user.get(&user);
                        let salvo = existente.and_then(|d| d.get_str("nickname").ok()).map(str::to_lowercase);
                        if salvo == nick.as_deref().map(str::to_lowercase) {
                            continue;
                        }
                        let conta = nick.as_deref().and_then(|n| extrair_conta_do_nickname(Some(n)));
                        let conta = match (conta, existente.and_then(conta_de)) {
                            (Some(c), _) => c,
                            (None, Some(c)) => c,
                            (None, None) => continue,
                        };
                        let username = match user.parse::<u64>() {
                            Ok(n) if n != 0 => guild
                                .member(ctx, UserId::new(n))
                                .await
                                .map(|m| m.user.name.clone())
                                .unwrap_or_else(|_| "Desconhecido".into()),
                            _ => "Desconhecido".into(),
                        };
                        col.update_one(
                            doc! { "guildId": &g, "userId": &user },
                            doc! { "$set": { "username": &username, "nickname": nick.unwrap_or_else(|| username.clone()), "conta": conta, "updatedAt": DateTime::now() } },
                        )
                        .upsert(true)
                        .await?;
                        if existente.is_some() {
                            atualizados += 1;
                        } else {
                            novos += 1;
                        }
                    }
                }
            }
            let membros: Vec<(String, String, Option<String>)> = ctx
                .cache
                .guild(*guild)
                .map(|g| {
                    g.members
                        .values()
                        .filter(|m| !m.user.bot)
                        .map(|m| (m.user.id.to_string(), m.user.name.clone(), m.nick.clone()))
                        .collect()
                })
                .unwrap_or_default();
            if membros.is_empty() {
                return Ok(());
            }
            let ids: Vec<&str> = membros.iter().map(|(u, _, _)| u.as_str()).collect();
            let registros: Vec<Document> = col
                .find(doc! { "guildId": &g, "userId": { "$in": ids } })
                .await?
                .try_collect()
                .await?;
            for r in registros {
                let Ok(user) = r.get_str("userId") else { continue };
                let Some((_, nome, nick)) = membros.iter().find(|(u, _, _)| u == user) else {
                    continue;
                };
                let atual = nick.clone().unwrap_or_else(|| nome.clone());
                let Some(conta) = extrair_conta_do_nickname(Some(&atual)) else {
                    continue;
                };
                if conta_de(&r).as_deref() == Some(conta.as_str())
                    && r.get_str("nickname").ok() == Some(atual.as_str())
                    && r.get_str("username").ok() == Some(nome.as_str())
                {
                    continue;
                }
                col.update_one(
                    doc! { "guildId": &g, "userId": user },
                    doc! { "$set": { "username": nome, "nickname": &atual, "conta": conta, "updatedAt": DateTime::now() } },
                )
                .await?;
                corrigidas += 1;
            }
            Ok(())
        }
        .await;
        if let Err(erro) = feito {
            tracing::error!(%erro, %guild, "POLLER: erro na guild");
        }
        if i + 1 < guilds.len() {
            tokio::time::sleep(PAUSA_GUILD).await;
        }
    }
    if novos + atualizados + corrigidas > 0 {
        tracing::info!(
            "POLLER: verificação concluída — {novos} novo(s) | {atualizados} atualizado(s) | {corrigidas} conta(s) corrigida(s)"
        );
    }
}

/// `limparContasDuplicadas`: mesma conta em mais de um registro fica só o mais recente.
pub async fn limpar_contas_duplicadas(
    col: &mongodb::Collection<Document>,
) -> mongodb::error::Result<u64> {
    let grupos: Vec<Document> = col
        .aggregate(vec![
            doc! { "$group": {
                "_id": { "guildId": "$guildId", "conta": "$conta" },
                "total": { "$sum": 1 },
                "docs": { "$push": { "_id": "$_id", "userId": "$userId", "username": "$username", "updatedAt": "$updatedAt" } },
            } },
            doc! { "$match": { "total": { "$gt": 1 }, "_id.conta": { "$ne": Bson::Null } } },
        ])
        .await?
        .try_collect()
        .await?;
    if grupos.is_empty() {
        tracing::info!("CONTAS DUPLICADAS: Nenhuma conta duplicada encontrada.");
        return Ok(0);
    }
    let mut total = 0;
    for g in grupos {
        let mut docs: Vec<Document> = g
            .get_array("docs")
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default();
        let quando = |d: &Document| match d.get("updatedAt") {
            Some(Bson::DateTime(t)) => t.timestamp_millis(),
            _ => 0,
        };
        docs.sort_by_key(|d| std::cmp::Reverse(quando(d)));
        let apagar: Vec<ObjectId> = docs
            .iter()
            .skip(1)
            .filter_map(|d| d.get_object_id("_id").ok())
            .collect();
        if let Some(manter) = docs.first() {
            tracing::info!(
                "CONTAS DUPLICADAS: conta {} — mantém userId={} e apaga {}",
                g.get_document("_id")
                    .ok()
                    .and_then(conta_de)
                    .unwrap_or_default(),
                manter.get_str("userId").unwrap_or_default(),
                apagar.len()
            );
        }
        total += apagar.len() as u64;
        if !apagar.is_empty() {
            col.delete_many(doc! { "_id": { "$in": apagar } }).await?;
        }
    }
    tracing::info!("CONTAS DUPLICADAS: Apagados: {total} registro(s).");
    Ok(total)
}

/// Começa o poller de apelidos (com o reparo antes) e a limpeza das 00:00.
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        let c = ctx.clone();
        tokio::spawn(async move {
            tracing::info!("POLLER: iniciado. Verificando a cada 5 minutos.");
            reparar_contas(&c, dados).await;
            loop {
                verificar_apelidos(&c, dados).await;
                tokio::time::sleep(INTERVALO_POLLER).await;
            }
        });
        tokio::spawn(async move {
            tracing::info!("CONTAS DUPLICADAS: Limpeza automática agendada para 00:00 (Brasília).");
            loop {
                let agora = DateTime::now().timestamp_millis();
                let alvo = crate::util::proximo_horario_ms(agora, 0, 0, false);
                tokio::time::sleep(Duration::from_millis((alvo - agora).max(0) as u64)).await;
                if let Some(col) = dados.banco.usuarios()
                    && let Err(erro) = limpar_contas_duplicadas(&col).await
                {
                    tracing::error!(%erro, "CONTAS DUPLICADAS: Erro na limpeza");
                }
            }
        });
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn conta_no_fim_do_apelido() {
        assert_eq!(conta_no_fim("Foxy 1039").as_deref(), Some("1039"));
        assert_eq!(conta_no_fim("Foxy 12"), None);
        assert_eq!(conta_no_fim("Foxy"), None);
        assert_eq!(conta_no_fim("123abc"), None);
    }

    #[tokio::test]
    async fn duplicadas_fica_a_mais_recente() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_dup_p?"),
            Some(&uri.replace("/?", "/althea_dup_s?")),
        )
        .await
        .expect("conecta");
        let col = banco.usuarios().expect("sec");
        col.drop().await.ok();
        let t = |ms| DateTime::from_millis(ms);
        col.insert_many(vec![
            doc! { "guildId": "1", "userId": "a", "conta": "10", "updatedAt": t(1000) },
            doc! { "guildId": "1", "userId": "b", "conta": "10", "updatedAt": t(3000) },
            doc! { "guildId": "1", "userId": "c", "conta": "10", "updatedAt": t(2000) },
            doc! { "guildId": "2", "userId": "a", "conta": "10", "updatedAt": t(1000) },
            doc! { "guildId": "1", "userId": "d", "conta": Bson::Null },
            doc! { "guildId": "1", "userId": "e", "conta": Bson::Null },
        ])
        .await
        .expect("insere");
        assert_eq!(limpar_contas_duplicadas(&col).await.expect("limpa"), 2);
        let sobrou = col
            .find_one(doc! { "guildId": "1", "conta": "10" })
            .await
            .expect("busca")
            .expect("doc");
        assert_eq!(sobrou.get_str("userId").expect("user"), "b");
        assert_eq!(col.count_documents(doc! {}).await.expect("conta"), 4);
    }
}
