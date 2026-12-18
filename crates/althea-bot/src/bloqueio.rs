//! Porta de `services/bloqueioBot.js`: pessoas bloqueadas pelo dono no bot inteiro
//! (coleção `bloqueiosbot`, banco secundário). Lista em memória por 1 minuto.
//! Bloquear e desbloquear pela tela vêm com o painel da ponte (etapa 7).

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, doc};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{Context, GuildId, UserId};

use crate::banco::Banco;

pub const AVISO_BLOQUEADO: &str = "🚫 Você está bloqueado no bot e não pode usar nada dele.";
const VALIDADE: Duration = Duration::from_secs(60);

type Guardado = Option<(Instant, HashSet<String>)>;
static CACHE: LazyLock<Mutex<Guardado>> = LazyLock::new(|| Mutex::new(None));

/// `ehDono` (`OWNER_DISCORD_ID`).
pub fn eh_dono(user: u64) -> bool {
    std::env::var("OWNER_DISCORD_ID")
        .ok()
        .is_some_and(|d| !d.trim().is_empty() && d.trim() == user.to_string())
}

fn limpar_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

async fn bloqueados(banco: &Banco) -> HashSet<String> {
    let atual = CACHE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((em, ids)) = &atual
        && em.elapsed() < VALIDADE
    {
        return ids.clone();
    }
    let lista = match banco.secundaria("bloqueiosbot") {
        Some(col) => match col.find(doc! {}).projection(doc! { "userId": 1 }).await {
            Ok(c) => c.try_collect::<Vec<_>>().await.ok(),
            Err(_) => None,
        },
        None => Some(vec![]),
    };
    // Banco fora do ar: segue com a última lista conhecida.
    let Some(lista) = lista else {
        return atual.map(|(_, ids)| ids).unwrap_or_default();
    };
    let ids: HashSet<String> = lista
        .iter()
        .filter_map(|d| d.get_str("userId").ok().map(str::to_owned))
        .collect();
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), ids.clone()));
    ids
}

/// `estaBloqueado`: o dono nunca fica bloqueado.
pub async fn esta_bloqueado(banco: &Banco, user: u64) -> bool {
    if eh_dono(user) {
        return false;
    }
    bloqueados(banco).await.contains(&user.to_string())
}

/// `bloquear`. `Err` com o motivo da recusa.
pub async fn bloquear(
    banco: &Banco,
    user: u64,
    nome: &str,
    motivo: &str,
    por: &str,
) -> Result<String, String> {
    let id = user.to_string();
    if !(15..=21).contains(&id.len()) {
        return Err("ID do Discord inválido (só números, 15 a 21 dígitos).".into());
    }
    if eh_dono(user) {
        return Err("Este é o dono do bot: não dá para bloquear.".into());
    }
    let Some(col) = banco.secundaria("bloqueiosbot") else {
        return Err("Banco secundário indisponível.".into());
    };
    if col
        .find_one(doc! { "userId": &id })
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("Esta pessoa já está bloqueada.".into());
    }
    let motivo = crate::motivos::cortar(motivo.trim(), 200);
    col.insert_one(doc! {
        "userId": &id,
        "nome": crate::motivos::cortar(nome, 64),
        "motivo": &motivo,
        "bloqueadoPor": por,
        "bloqueadoEm": DateTime::now(),
        "__v": 0,
    })
    .await
    .map_err(|e| e.to_string())?;
    limpar_cache();
    Ok(motivo)
}

/// `bloquearQuemTirouODono`: quem baniu ou expulsou o dono fica bloqueado no bot.
/// O registro de auditoria pode chegar depois do evento: tenta 3 vezes.
/// `listarBloqueios`: os mais novos primeiro (até 500).
pub async fn listar(banco: &Banco) -> Vec<althea_mongo::bson::Document> {
    let Some(col) = banco.secundaria("bloqueiosbot") else {
        return Vec::new();
    };
    match col
        .find(doc! {})
        .sort(doc! { "bloqueadoEm": -1 })
        .limit(500)
        .await
    {
        Ok(c) => futures_util::TryStreamExt::try_collect(c)
            .await
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// `desbloquear`.
pub async fn desbloquear(banco: &Banco, user: &str) -> bool {
    let Some(col) = banco.secundaria("bloqueiosbot") else {
        return false;
    };
    let r = col.delete_one(doc! { "userId": user }).await;
    limpar_cache();
    r.is_ok_and(|r| r.deleted_count == 1)
}

pub async fn bloquear_quem_tirou_o_dono(
    ctx: &Context,
    banco: &Banco,
    guild: GuildId,
    user: UserId,
    ban: bool,
) -> Option<u64> {
    if !eh_dono(user.get()) {
        return None;
    }
    let acao = if ban {
        serenity::audit_log::Action::Member(serenity::audit_log::MemberAction::BanAdd)
    } else {
        serenity::audit_log::Action::Member(serenity::audit_log::MemberAction::Kick)
    };
    let mut executor = None;
    for tentativa in 1..=3u64 {
        tokio::time::sleep(Duration::from_secs(tentativa)).await;
        let Ok(r) = guild
            .audit_logs(&ctx.http, Some(acao), None, None, Some(5))
            .await
        else {
            continue;
        };
        let agora = DateTime::now().timestamp_millis();
        if let Some(e) = r.entries.iter().find(|e| {
            e.target_id.map(|t| t.get()) == Some(user.get())
                && agora - e.id.created_at().unix_timestamp() * 1000 < 30_000
        }) {
            executor = match r.users.get(&e.user_id) {
                Some(u) => Some(u.clone()),
                None => e.user_id.to_user(ctx).await.ok(),
            };
            break;
        }
    }
    let executor = executor?;
    if executor.id == ctx.cache.current_user().id || eh_dono(executor.id.get()) {
        return None;
    }
    let servidor = guild
        .to_guild_cached(&ctx.cache)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| guild.to_string());
    let motivo = format!(
        "{} o dono do bot do servidor {servidor}",
        if ban { "Baniu" } else { "Expulsou" }
    );
    let nome = executor
        .global_name
        .clone()
        .unwrap_or_else(|| executor.name.clone());
    let bot = ctx.cache.current_user().id.to_string();
    let motivo = bloquear(banco, executor.id.get(), &nome, &motivo, &bot)
        .await
        .ok()?;
    if let Some(usos) = banco.secundaria("ponteusos") {
        let agora = DateTime::now();
        let _ = usos
            .insert_one(doc! {
                "guildId": guild.to_string(), "em": agora, "acao": "gm_config",
                "punicaoId": Bson::Null, "contaId": "", "nick": "", "comando": "", "ip": "",
                "detalhes": { "sub": "bloqueio_adicionar", "userId": executor.id.to_string(), "motivo": motivo, "automatico": true },
                "dataRetencaoAte": DateTime::from_millis(agora.timestamp_millis() + 90 * 86_400_000),
                "__v": 0,
            })
            .await;
    }
    Some(executor.id.get())
}

/// Responde o aviso de bloqueado (só quem usou vê) a uma interação pelo id e token.
pub async fn avisar_bloqueado(ctx: &Context, interacao: u64, token: &str) {
    let corpo =
        serde_json::json!({ "type": 4, "data": { "content": AVISO_BLOQUEADO, "flags": 64 } });
    let _ = ctx
        .http
        .create_interaction_response(
            serenity::InteractionId::new(interacao),
            token,
            &corpo,
            vec![],
        )
        .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[tokio::test]
    async fn bloqueia_e_le() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = Banco::conectar(
            &uri.replace("/?", "/althea_bloqueio_p?"),
            Some(&uri.replace("/?", "/althea_bloqueio_s?")),
        )
        .await
        .expect("conecta");
        banco
            .secundaria("bloqueiosbot")
            .expect("sec")
            .drop()
            .await
            .ok();
        limpar_cache();
        let id = 123_456_789_012_345_678;
        assert!(!esta_bloqueado(&banco, id).await);
        assert_eq!(
            bloquear(&banco, id, "x", " abuso ", "1").await.as_deref(),
            Ok("abuso")
        );
        assert!(esta_bloqueado(&banco, id).await);
        assert_eq!(
            bloquear(&banco, id, "x", "", "1").await,
            Err("Esta pessoa já está bloqueada.".into())
        );
        assert_eq!(
            bloquear(&banco, 12, "x", "", "1").await,
            Err("ID do Discord inválido (só números, 15 a 21 dígitos).".into())
        );
    }
}
