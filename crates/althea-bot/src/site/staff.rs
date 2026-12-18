//! Porta de `site/rotas/staff.js`: ações do caso, finalização, notas internas, números,
//! configurações do site, auditoria e ranking.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};

use super::comum::{self, campo, id_de, texto};
use super::denuncias::{
    LIMITES, buscar_topico, carregar_denuncia, discord, pode_escrever, user_id,
};
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso, categorias, eventos};

type Res<T> = Result<T, ErroHttp>;

const BRASILIA_MS: i64 = 3 * 60 * 60 * 1000;
const DIA_MS: i64 = 24 * 60 * 60 * 1000;

/// `horaDeBrasilia`: hora (0 a 23) e dia da semana (0 = domingo).
pub fn hora_de_brasilia(ms: i64) -> (usize, usize) {
    let local = ms - BRASILIA_MS;
    let dias = local.div_euclid(DIA_MS);
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "0 a 23 e 0 a 6"
    )]
    let hora = (local.rem_euclid(DIA_MS) / 3_600_000) as usize;
    // 1970-01-01 foi quinta-feira (4).
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "0 a 6"
    )]
    let dia = (dias + 4).rem_euclid(7) as usize;
    (hora, dia)
}

/// `chaveDoDia`: "2024-01-31" no horário de Brasília.
pub fn chave_do_dia(ms: i64) -> String {
    let (a, m, d) = crate::retencao::civil((ms - BRASILIA_MS).div_euclid(DIA_MS));
    format!("{a:04}-{m:02}-{d:02}")
}

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

async fn mensagem_clicada(d: &Document) -> (Option<serenity::Message>, String) {
    let url = format!(
        "https://discord.com/channels/{}/{}/{}",
        texto(d, "guildId"),
        texto(d, "channelId"),
        texto(d, "messageId")
    );
    let (Ok(ctx), Ok(c), Ok(m)) = (
        discord(),
        texto(d, "channelId").parse::<u64>(),
        texto(d, "messageId").parse::<u64>(),
    ) else {
        return (None, url);
    };
    let msg = serenity::ChannelId::new(c)
        .message(ctx, serenity::MessageId::new(m))
        .await
        .ok();
    (msg, url)
}

async fn acoes(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let (d, a, _) = carregar_denuncia(&site, &u, &id).await?;
    comum::exigir_denuncia_aberta(&d)?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "Apenas a staff pode executar esta ação.",
        ));
    }
    if !pode_escrever(&u.id) {
        return Err(ErroHttp::novo(
            429,
            "Muitas ações em pouco tempo. Aguarde um minuto.",
        ));
    }
    let acao = comum::texto_js(corpo.get("acao").unwrap_or(&Value::Null));
    if !["reivindicar", "analisar", "aceitar", "recusar"].contains(&acao.as_str()) {
        return Err(ErroHttp::novo(400, "Ação desconhecida."));
    }
    let get = |c: &str| {
        comum::texto_js(corpo.get(c).unwrap_or(&Value::Null))
            .trim()
            .to_owned()
    };
    let (acusado, motivo, data) = (get("acusadoId"), get("motivo"), get("data"));
    if acao == "aceitar" {
        if acusado.is_empty() || motivo.is_empty() || data.is_empty() {
            return Err(ErroHttp::novo(
                400,
                "Informe o ID do acusado, o motivo e a data da punição.",
            ));
        }
        if motivo.encode_utf16().count() > 1000 {
            return Err(ErroHttp::novo(
                400,
                "O motivo da punição aceita até 1000 caracteres.",
            ));
        }
    }
    let topico = buscar_topico(&d).await?;
    let ctx = discord()?;
    let (clicada, url) = mensagem_clicada(&d).await;
    let respostas = crate::comandos::status_denuncia::acao_pelo_site(
        ctx,
        site.dados,
        a.guild_id,
        topico.id,
        &a.membro.user,
        &a.membro,
        clicada,
        url,
        &acao,
        (&acusado, &motivo, &data),
    )
    .await;
    let (ok, mensagem) = super::interacao::resultado(&respostas, "Ação concluída.");
    let atual = site
        .dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": d.get("_id").cloned().unwrap_or(Bson::Null) })
        .projection(doc! { "status": 1, "claimedBy": 1 })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let dono = texto(&atual, "claimedBy");
    Ok((
        if ok {
            StatusCode::OK
        } else {
            StatusCode::CONFLICT
        },
        Json(json!({
            "ok": ok, "mensagem": mensagem, "status": campo(&atual, "status"),
            "claimedBy": if dono.is_empty() { Value::Null } else { json!(dono) }
        })),
    ))
}

static FINALIZANDO: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

struct Finalizando(String);

impl Drop for Finalizando {
    fn drop(&mut self) {
        FINALIZANDO
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

async fn finalizar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res<Json<Value>> {
    let (d, a, _) = carregar_denuncia(&site, &u, &id).await?;
    if !a.papeis.responsavel {
        return Err(ErroHttp::novo(
            403,
            "Apenas o responsável administrativo pode finalizar denúncias.",
        ));
    }
    if !comum::aberta(&d) {
        return Err(ErroHttp::novo(409, "Esta denúncia já foi finalizada."));
    }
    if !LIMITES.finalizar.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas tentativas de finalização. Aguarde um minuto.",
        ));
    }
    let chave = id_de(&d);
    if !FINALIZANDO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(chave.clone())
    {
        return Err(ErroHttp::novo(
            409,
            "Esta denúncia já está sendo finalizada.",
        ));
    }
    let _trava = Finalizando(chave);
    let topico = buscar_topico(&d).await?;
    let Some(meta) = topico.thread_metadata else {
        return Err(ErroHttp::novo(
            409,
            "O canal desta denúncia não é um tópico válido.",
        ));
    };
    if meta.locked {
        return Err(ErroHttp::novo(409, "O tópico já está trancado no Discord."));
    }
    let ctx = discord()?;
    let quem = crate::comandos::finalizar::Quem {
        canal: topico.id,
        guild: Some(serenity::GuildId::new(a.guild_id)),
        user: a.membro.user.clone(),
        member: Some(a.membro.clone()),
    };
    let respostas = crate::comandos::finalizar::finalizar_pelo_site(ctx, site.dados, quem).await;
    let atual = site
        .dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": d.get("_id").cloned().unwrap_or(Bson::Null) })
        .projection(doc! { "status": 1 })
        .await
        .ok()
        .flatten();
    if atual.as_ref().and_then(|x| x.get_str("status").ok()) != Some("finalizada") {
        let (_, m) =
            super::interacao::resultado(&respostas, "Não foi possível finalizar a denúncia.");
        return Err(ErroHttp::novo(
            409,
            if m.is_empty() {
                "A exportação não foi concluída; a denúncia continua aberta.".to_owned()
            } else {
                m
            },
        ));
    }
    Ok(Json(
        json!({ "ok": true, "mensagem": "Denúncia exportada e finalizada." }),
    ))
}

async fn notas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let (d, a, _) = carregar_denuncia(&site, &u, &id).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "As notas internas são restritas à staff.",
        ));
    }
    if !pode_escrever(&u.id) {
        return Err(ErroHttp::novo(
            429,
            "Muitas ações em pouco tempo. Aguarde um minuto.",
        ));
    }
    let t = comum::texto_js(corpo.get("texto").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if t.is_empty() {
        return Err(ErroHttp::novo(400, "Escreva a nota antes de salvar."));
    }
    if t.encode_utf16().count() > 1000 {
        return Err(ErroHttp::novo(400, "A nota aceita até 1000 caracteres."));
    }
    let col = site
        .dados
        .banco
        .secundaria("notainternas")
        .ok_or_else(ErroHttp::interno)?;
    let nota = crate::retencao::marcado(
        doc! {
            "denunciaId": d.get("_id").cloned().unwrap_or(Bson::Null), "guildId": texto(&d, "guildId"),
            "autorId": &u.id, "texto": t, "criadaEm": DateTime::now(),
            "expiraEm": d.get("dataExpiracao").cloned().unwrap_or(Bson::Null), "__v": 0
        },
        "notainternas",
    );
    col.insert_one(nota).await.map_err(ErroHttp::de)?;
    eventos::avisar_mudanca(&texto(&d, "threadId"));
    Ok((StatusCode::CREATED, Json(json!({ "ok": true }))))
}

async fn numeros(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?;
    let Some(a) = a.filter(|a| a.papeis.responsavel) else {
        return Err(ErroHttp::novo(
            403,
            "Os números são restritos ao responsável.",
        ));
    };
    let dias: i64 = q
        .get("dias")
        .and_then(|d| d.parse().ok())
        .filter(|d| [7, 30, 45].contains(d))
        .unwrap_or(30);
    let agora = comum::agora_ms();
    let hoje = (agora - BRASILIA_MS).div_euclid(DIA_MS) * DIA_MS + BRASILIA_MS;
    let inicio = hoje - (dias - 1) * DIA_MS;
    let g = a.guild_id.to_string();
    let casos = coletar(
        site.dados
            .banco
            .denuncias()
            .find(doc! { "guildId": &g, "dataCriacao": { "$gte": DateTime::from_millis(inicio) } })
            .projection(doc! { "motivo": 1, "status": 1, "platform": 1, "dataCriacao": 1, "claimedAt": 1, "feedbackNota": 1 })
            .limit(10_000)
            .await,
    )
    .await;
    let mut por_dia: Vec<(String, u64)> = (0..dias)
        .map(|i| (chave_do_dia(inicio + i * DIA_MS), 0))
        .collect();
    let mut por_categoria: Vec<(String, u64)> = Vec::new();
    let mut por_status = serde_json::Map::new();
    let mut por_hora = [0_u64; 24];
    let mut por_semana = [0_u64; 7];
    let (mut soma_espera, mut reivindicadas) = (0_i64, 0_i64);
    let mut notas_lista: Vec<f64> = Vec::new();
    let data = |d: &Document, c: &str| d.get_datetime(c).ok().map(|x| x.timestamp_millis());
    for c in &casos {
        let criada = data(c, "dataCriacao").unwrap_or(0);
        let dia = chave_do_dia(criada);
        if let Some(x) = por_dia.iter_mut().find(|(k, _)| *k == dia) {
            x.1 += 1;
        }
        let cat = categorias::categoria_do_motivo(&texto(c, "motivo"), &g);
        match por_categoria.iter_mut().find(|(n, _)| *n == cat) {
            Some(x) => x.1 += 1,
            None => por_categoria.push((cat, 1)),
        }
        let st = texto(c, "status");
        let n = por_status.get(&st).and_then(Value::as_u64).unwrap_or(0) + 1;
        por_status.insert(st, json!(n));
        let (h, s) = hora_de_brasilia(criada);
        por_hora[h] += 1;
        por_semana[s] += 1;
        if let Some(r) = data(c, "claimedAt") {
            soma_espera += (r - criada).max(0);
            reivindicadas += 1;
        }
        let nota = match c.get("feedbackNota") {
            Some(Bson::Int32(n)) => f64::from(*n),
            #[allow(clippy::cast_precision_loss, reason = "nota pequena")]
            Some(Bson::Int64(n)) => *n as f64,
            Some(Bson::Double(n)) => *n,
            _ => 0.0,
        };
        if nota != 0.0 {
            notas_lista.push(nota);
        }
    }
    por_categoria.sort_by_key(|a| std::cmp::Reverse(a.1));
    por_categoria.truncate(10);
    let aceitas = por_status
        .get("aceita")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let recusadas = por_status
        .get("recusada")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    #[allow(clippy::cast_precision_loss, reason = "contagens pequenas")]
    let taxa = if aceitas + recusadas > 0 {
        json!(aceitas as f64 / (aceitas + recusadas) as f64)
    } else {
        Value::Null
    };
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "minutos"
    )]
    let minutos = if reivindicadas > 0 {
        json!((soma_espera as f64 / reivindicadas as f64 / 60_000.0).round() as i64)
    } else {
        Value::Null
    };
    #[allow(clippy::cast_precision_loss, reason = "contagem pequena")]
    let media = if notas_lista.is_empty() {
        Value::Null
    } else {
        json!(notas_lista.iter().sum::<f64>() / notas_lista.len() as f64)
    };
    Ok(Json(json!({
        "dias": dias,
        "total": casos.len(),
        "porDia": por_dia.iter().map(|(dia, total)| json!({ "dia": dia, "total": total })).collect::<Vec<_>>(),
        "porCategoria": por_categoria.iter().map(|(nome, total)| json!({ "nome": nome, "total": total })).collect::<Vec<_>>(),
        "porStatus": por_status,
        "porHora": por_hora,
        "porDiaDaSemana": por_semana,
        "taxaDeAceite": taxa,
        "minutosAteReivindicar": minutos,
        "notaMedia": media,
        "avaliacoes": notas_lista.len(),
    })))
}

fn sem_config(a: Option<&acesso::Acesso>) -> ErroHttp {
    ErroHttp::novo(
        403,
        if a.is_some_and(|a| a.config.cargos.fundador.is_some()) {
            "As configurações do site são restritas ao fundador."
        } else {
            "As configurações são restritas ao responsável."
        },
    )
}

async fn ver_config(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?;
    if !a.as_ref().is_some_and(|a| a.papeis.pode_configurar) {
        return Err(sem_config(a.as_ref()));
    }
    let g = a.map(|a| a.guild_id.to_string()).unwrap_or_default();
    Ok(Json(
        json!({ "config": categorias::config_visivel(&g), "padrao": categorias::padrao_visivel() }),
    ))
}

async fn salvar_config(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(corpo): CorpoJson,
) -> Res<Json<Value>> {
    let guild = comum::texto_js(corpo.get("guildId").unwrap_or(&Value::Null));
    let a = acesso::acesso_ao_servidor(&site, user_id(&u), &guild).await?;
    if !a.as_ref().is_some_and(|a| a.papeis.pode_configurar) {
        return Err(sem_config(a.as_ref()));
    }
    let g = a.map(|a| a.guild_id.to_string()).unwrap_or_default();
    if corpo.get("restaurar") == Some(&Value::Bool(true)) {
        categorias::restaurar(site.dados, &g).await?;
        return Ok(Json(json!({
            "ok": true, "mensagem": "Configurações restauradas para o padrão.", "config": categorias::config_visivel(&g)
        })));
    }
    categorias::salvar(
        site.dados,
        &g,
        corpo.get("config").unwrap_or(&Value::Null),
        &u.id,
    )
    .await?;
    Ok(Json(
        json!({ "ok": true, "mensagem": "Configurações salvas.", "config": categorias::config_visivel(&g) }),
    ))
}

fn resumo_do_caso(c: &Document) -> Value {
    json!({ "id": id_de(c), "acusado": campo(c, "acusado"), "motivo": campo(c, "motivo"), "status": campo(c, "status") })
}

async fn auditoria(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?;
    let Some(a) = a.filter(|a| a.papeis.responsavel) else {
        return Err(ErroHttp::novo(
            403,
            "A auditoria é restrita ao responsável.",
        ));
    };
    let g = a.guild_id.to_string();
    let lista_acoes = coletar(
        site.dados
            .banco
            .principal("moderationactions")
            .find(doc! { "guildId": &g })
            .sort(doc! { "timestamp": -1 })
            .limit(80)
            .projection(doc! { "moderatorId": 1, "action": 1, "denunciaId": 1, "timestamp": 1 })
            .await,
    )
    .await;
    let col = site.dados.banco.denuncias();
    let mut casos: HashMap<String, Document> = HashMap::new();
    let ids: Vec<Bson> = lista_acoes
        .iter()
        .filter_map(|x| comum::objeto_id(&texto(x, "denunciaId")))
        .map(Bson::ObjectId)
        .collect();
    for c in coletar(
        col.find(doc! { "_id": { "$in": ids } })
            .projection(doc! { "acusado": 1, "motivo": 1, "status": 1 })
            .await,
    )
    .await
    {
        casos.insert(id_de(&c), c);
    }
    let acessos = match site.dados.banco.secundaria("acessocasos") {
        Some(c) => {
            coletar(
                c.find(doc! { "guildId": &g, "relacao": "participante" })
                    .sort(doc! { "em": -1 })
                    .limit(80)
                    .projection(doc! { "denunciaId": 1, "usuarioId": 1, "em": 1 })
                    .await,
            )
            .await
        }
        None => Vec::new(),
    };
    let faltam: Vec<Bson> = acessos
        .iter()
        .map(|x| texto(x, "denunciaId"))
        .filter(|i| !casos.contains_key(i))
        .filter_map(|i| comum::objeto_id(&i).map(Bson::ObjectId))
        .collect();
    for c in coletar(
        col.find(doc! { "_id": { "$in": faltam } })
            .projection(doc! { "acusado": 1, "motivo": 1, "status": 1 })
            .await,
    )
    .await
    {
        casos.insert(id_de(&c), c);
    }
    let chat = match site.dados.banco.secundaria("chatmoderacaos") {
        Some(c) => {
            coletar(
                c.find(doc! { "guildId": &g })
                    .sort(doc! { "em": -1 })
                    .limit(80)
                    .await,
            )
            .await
        }
        None => Vec::new(),
    };
    let mut ids_pessoas: Vec<String> = lista_acoes
        .iter()
        .map(|x| texto(x, "moderatorId"))
        .collect();
    for c in &chat {
        ids_pessoas.push(texto(c, "staffId"));
        ids_pessoas.push(texto(c, "alvoId"));
    }
    ids_pessoas.extend(acessos.iter().map(|x| texto(x, "usuarioId")));
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids_pessoas).await;
    let caso = |id: &str| casos.get(id).map_or(Value::Null, resumo_do_caso);
    Ok(Json(json!({
        "pessoas": pessoas,
        "acessosAbertos": acessos.iter().map(|x| json!({
            "usuarioId": campo(x, "usuarioId"), "em": campo(x, "em"), "caso": caso(&texto(x, "denunciaId"))
        })).collect::<Vec<_>>(),
        "chat": chat.iter().map(|x| json!({
            "staffId": campo(x, "staffId"), "alvoId": campo(x, "alvoId"), "acao": campo(x, "acao"),
            "motivo": campo(x, "motivo"), "minutos": campo(x, "minutos"), "trecho": campo(x, "trecho"), "em": campo(x, "em")
        })).collect::<Vec<_>>(),
        "acoes": lista_acoes.iter().map(|x| json!({
            "autorId": campo(x, "moderatorId"), "acao": campo(x, "action"), "data": campo(x, "timestamp"),
            "caso": caso(&texto(x, "denunciaId"))
        })).collect::<Vec<_>>(),
    })))
}

async fn ranking(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    use crate::comandos::rank::Periodo;
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?;
    let Some(a) = a.filter(|a| a.papeis.staff) else {
        return Err(ErroHttp::novo(403, "O ranking é restrito à staff."));
    };
    let periodo = match q.get("periodo").map(String::as_str) {
        Some("hoje") => Periodo::Day,
        Some("semana") => Periodo::Week,
        _ => Periodo::Month,
    };
    let ctx = discord()?;
    let r = crate::comandos::rank::carregar(
        ctx,
        site.dados,
        serenity::GuildId::new(a.guild_id),
        periodo,
    )
    .await
    .map_err(ErroHttp::de)?;
    let g = a.guild_id.to_string();
    let etapas = vec![
        doc! { "$match": { "guildId": &g, "claimedBy": { "$nin": [Bson::Null, ""] }, "claimedAt": { "$gte": DateTime::from_millis(r.inicio_ms) } } },
        doc! { "$group": { "_id": "$claimedBy", "mediaMs": { "$avg": { "$subtract": ["$claimedAt", "$dataCriacao"] } } } },
    ];
    let mut tempos: HashMap<String, f64> = HashMap::new();
    if let Ok(mut c) = site.dados.banco.denuncias().aggregate(etapas).await {
        while let Some(Ok(x)) = c.next().await {
            if let Some(m) = x.get("mediaMs").and_then(|v| match v {
                Bson::Double(n) => Some(*n),
                #[allow(clippy::cast_precision_loss, reason = "milissegundos")]
                Bson::Int64(n) => Some(*n as f64),
                _ => None,
            }) {
                tempos.insert(texto(&x, "_id"), m);
            }
        }
    }
    let ids: Vec<String> = r.linhas.iter().map(|l| l.user_id.clone()).collect();
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    let qualidade = |q: Option<crate::comandos::rank::Qualidade>| {
        q.map_or(
            Value::Null,
            |q| json!({ "media": q.media, "avaliacoes": q.avaliacoes }),
        )
    };
    let tot = r.linhas.iter().fold((0, 0, 0, 0), |t, l| {
        (
            t.0 + l.aceitas,
            t.1 + l.recusadas,
            t.2 + l.analises,
            t.3 + l.reivindicacoes,
        )
    });
    Ok(Json(json!({
        "periodo": q.get("periodo").cloned().unwrap_or_else(|| "mes".into()),
        "hoje": { "total": r.hoje.0, "reivindicadas": r.hoje.1, "pendentes": r.hoje.2 },
        "totais": { "aceitas": tot.0, "recusadas": tot.1, "analises": tot.2, "reivindicacoes": tot.3 },
        "qualidade": qualidade(r.qualidade),
        "staff": r.linhas.iter().map(|l| {
            let p = pessoas.get(&l.user_id);
            #[allow(clippy::cast_possible_truncation, reason = "minutos")]
            let min = tempos.get(&l.user_id).map_or(Value::Null, |m| json!(((m / 60_000.0).round() as i64).max(0)));
            json!({
                "id": l.user_id,
                "nome": p.map_or_else(|| json!(l.nome), |p| p["nome"].clone()),
                "avatar": p.map_or(Value::Null, |p| p["avatar"].clone()),
                "cor": p.and_then(|p| p.get("cor")).cloned().unwrap_or(Value::Null),
                "total": l.aceitas + l.recusadas + l.analises + l.reivindicacoes,
                "aceitas": l.aceitas, "recusadas": l.recusadas, "analises": l.analises,
                "reivindicacoes": l.reivindicacoes,
                "qualidade": qualidade(l.qualidade),
                "minutosAteReivindicar": min,
            })
        }).collect::<Vec<_>>(),
    })))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route(
            "/denuncias/{id}/acoes",
            post(acoes).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/denuncias/{id}/finalizar", post(finalizar))
        .route(
            "/denuncias/{id}/notas",
            post(notas).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/numeros", get(numeros))
        .route(
            "/config-site",
            get(ver_config)
                .post(salvar_config)
                .layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/auditoria", get(auditoria))
        .route("/ranking", get(ranking))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn horario_de_brasilia() {
        // 2023-11-14T22:13:20Z = 19:13 de terça em Brasília.
        assert_eq!(hora_de_brasilia(1_700_000_000_000), (19, 2));
        assert_eq!(chave_do_dia(1_700_000_000_000), "2023-11-14");
        // 02:00Z ainda é o dia anterior em Brasília.
        assert_eq!(chave_do_dia(1_700_013_600_000), "2023-11-14");
    }
}
