//! Painel web do dono do bot (`site/ponte/admin.js`, `/admin`): servidores,
//! gamemode, auditoria e códigos da ponte. Abre para o dono (`OWNER_DISCORD_ID`)
//! e para quem ele liberou (aba Acessos); para qualquer outro responde 404, para
//! não revelar que a rota existe. Só o dono: acessos, bloqueios, chave mestra,
//! códigos, desativar servidores e mexer na fila.
//!
//! As telas são as mesmas do Node (`web/admin`), embutidas no binário.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use axum::body::Body;
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};

use super::comum::{campo, texto};
use super::protecao::Limitador;
use super::{CorpoJson, Sid, SiteEstado, Usuario, acesso_admin};
use crate::ponte::punicao::{Quem, alvos_ativos, em_json};

const DURACAO_CSRF_MS: i64 = 2 * 60 * 60 * 1000;
/// A gamemode busca a cada 10 s com a fila vazia.
const ONLINE_GM_MS: i64 = 30 * 1000;
/// Ações que acontecem sozinhas o tempo todo: não contam como "último uso".
const ACOES_ROTINA: [&str; 1] = ["gm_busca"];
const ACOES_USO: [&str; 15] = [
    "editar",
    "codigo_negado",
    "regras",
    "ativar",
    "apagar",
    "gm_busca",
    "gm_resultado",
    "gm_auth_falhou",
    "gm_selo_invalido",
    "gm_enviar",
    "gm_cancelar",
    "gm_incerto_ok",
    "gm_incerto_reenviar",
    "gm_credencial",
    "gm_config",
];
const STATUS_PEDIDO_GM: [&str; 9] = [
    "aguardando",
    "aprovado",
    "entregue",
    "aplicada",
    "simulada",
    "recusada",
    "erro",
    "incerto",
    "cancelado",
];
const PRAZO_DISCORD: Duration = Duration::from_millis(1500);
const MEMORIA_NOMES_MS: i64 = 10 * 60 * 1000;

const PAGINA: &str = include_str!("../../../../web/admin/index.html");
const SCRIPT: &str = include_str!("../../../../web/admin/admin.js");
const ESTILO: &str = include_str!("../../../../web/admin/admin.css");

type Res = Result<Response, Response>;

static LIMITE: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(120, 60 * 1000));
static NOMES: LazyLock<Mutex<HashMap<String, (String, i64)>>> = LazyLock::new(Mutex::default);

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

fn erro(status: u16, msg: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({ "erro": msg })),
    )
        .into_response()
}

fn interno(e: impl std::fmt::Display) -> Response {
    tracing::error!("Erro no /admin: {e}");
    erro(500, "Erro interno.")
}

fn ok(v: Value) -> Res {
    Ok(Json(v).into_response())
}

fn col(site: &SiteEstado, nome: &str) -> Result<mongodb::Collection<Document>, Response> {
    site.dados
        .banco
        .secundaria(nome)
        .ok_or_else(|| interno("banco secundário indisponível"))
}

async fn todos(
    c: mongodb::error::Result<mongodb::Cursor<Document>>,
) -> Result<Vec<Document>, Response> {
    c.map_err(interno)?.try_collect().await.map_err(interno)
}

fn oid(id: &str) -> Result<ObjectId, Response> {
    ObjectId::parse_str(id).map_err(|_| erro(400, "ID inválido."))
}

fn guild_valida(id: &str) -> bool {
    (5..=25).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn id_discord(id: &str) -> bool {
    (15..=21).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn nome_guild(site: &SiteEstado, id: &str) -> String {
    id.parse::<u64>()
        .ok()
        .and_then(|n| {
            site.cache
                .guild(serenity::GuildId::new(n))
                .map(|g| g.name.clone())
        })
        .unwrap_or_default()
}

fn dono(u: &Usuario) -> bool {
    crate::bloqueio::eh_dono(u.id.parse().unwrap_or(0))
}

fn so_dono(u: &Usuario) -> Result<(), Response> {
    if dono(u) {
        Ok(())
    } else {
        Err(erro(403, "Só o dono do bot pode fazer isso."))
    }
}

fn staff(u: &Usuario) -> Quem {
    let nome = if u.nome.is_empty() {
        u.id.clone()
    } else {
        u.nome.clone()
    };
    Quem {
        id: u.id.clone(),
        nome: format!("{nome} (painel)"),
    }
}

fn str_de(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Registro na auditoria da ponte (`PonteUso.create`), com os padrões do esquema.
async fn registrar_uso(site: &SiteEstado, guild: &str, acao: &str, detalhes: Document) {
    if let Some(c) = site.dados.banco.secundaria("ponteusos") {
        let _ = c
            .insert_one(crate::retencao::marcado(
                doc! {
                    "guildId": guild, "em": DateTime::now(), "acao": acao, "punicaoId": Bson::Null,
                    "contaId": "", "nick": "", "comando": "", "ip": "", "detalhes": detalhes, "__v": 0,
                },
                "ponteusos",
            ))
            .await;
    }
}

// ---------- nomes do Discord (com prazo) ----------

/// Quem é a conta, sem segurar a tela: passou de 1,5 s, segue sem o nome (a busca
/// continua e o nome fica guardado para a próxima vez).
async fn usuario_do_discord(site: &SiteEstado, id: &str) -> Option<serenity::User> {
    let n: u64 = id.parse().ok()?;
    if let Some(u) = site.cache.user(serenity::UserId::new(n)) {
        return Some(u.clone());
    }
    let http = site.http.clone();
    let chave = id.to_owned();
    let busca = tokio::spawn(async move {
        let u = serenity::UserId::new(n).to_user(&http).await.ok();
        let nome = u
            .as_ref()
            .map(|u| u.global_name.clone().unwrap_or_else(|| u.name.clone()))
            .unwrap_or_default();
        NOMES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(chave, (nome, agora_ms()));
        u
    });
    tokio::time::timeout(PRAZO_DISCORD, busca)
        .await
        .ok()?
        .ok()?
}

fn nome_de(u: &serenity::User) -> String {
    u.global_name.clone().unwrap_or_else(|| u.name.clone())
}

async fn nomes_de(site: &SiteEstado, ids: &[String]) -> HashMap<String, String> {
    let unicos: HashSet<&String> = ids.iter().filter(|i| id_discord(i)).collect();
    let tarefas = unicos.into_iter().map(|id| async move {
        let lembrado = NOMES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned();
        if let Some((nome, em)) = &lembrado
            && agora_ms() - em < MEMORIA_NOMES_MS
        {
            return (id.clone(), nome.clone());
        }
        let nome = usuario_do_discord(site, id)
            .await
            .map(|u| nome_de(&u))
            .or_else(|| lembrado.map(|l| l.0))
            .unwrap_or_default();
        (id.clone(), nome)
    });
    futures_util::future::join_all(tarefas)
        .await
        .into_iter()
        .collect()
}

/// Quem fez cada registro da auditoria: a gamemode ou a pessoa do Discord.
async fn autores_de(
    site: &SiteEstado,
    registros: &[Document],
) -> impl Fn(&Document) -> Value + use<> {
    let det = |u: &Document| u.get_document("detalhes").ok().cloned().unwrap_or_default();
    let conexoes: Vec<ObjectId> = registros
        .iter()
        .filter_map(|u| ObjectId::parse_str(texto(&det(u), "conexaoId")).ok())
        .collect();
    let gms = if conexoes.is_empty() {
        Vec::new()
    } else {
        match site.dados.banco.secundaria("ponteconexoesgm") {
            Some(c) => todos(
                c.find(doc! { "_id": { "$in": &conexoes } })
                    .projection(doc! { "nome": 1 })
                    .await,
            )
            .await
            .unwrap_or_default(),
            None => Vec::new(),
        }
    };
    let ids: Vec<String> = registros
        .iter()
        .map(|u| {
            let d = det(u);
            let por = texto(&d, "por");
            if por.is_empty() {
                texto(&d, "userId")
            } else {
                por
            }
        })
        .collect();
    let nomes = nomes_de(site, &ids).await;
    let nome_gm: HashMap<String, String> = gms
        .iter()
        .map(|c| (texto(c, "_id"), texto(c, "nome")))
        .collect();
    move |u: &Document| {
        let d = u.get_document("detalhes").ok().cloned().unwrap_or_default();
        let por = texto(&d, "por");
        let nome = texto(&d, "nome");
        if !nome.is_empty() || !por.is_empty() {
            let n = if nome.is_empty() {
                nomes
                    .get(&por)
                    .filter(|n| !n.is_empty())
                    .cloned()
                    .unwrap_or_else(|| por.clone())
            } else {
                nome
            };
            return json!({ "tipo": "pessoa", "nome": n, "id": por });
        }
        if let Some(n) = nome_gm.get(&texto(&d, "conexaoId")) {
            return json!({ "tipo": "gamemode", "nome": n });
        }
        json!({ "tipo": "", "nome": "" })
    }
}

/// `descreverPunicao`.
pub fn descrever_punicao(tipo: &str, tempo: i64, avisos: i64) -> String {
    let base = if tipo == "cadeia" {
        format!("cadeia {tempo} min")
    } else if tempo == 0 {
        "ban permanente".to_owned()
    } else {
        format!("ban {tempo} dia{}", if tempo == 1 { "" } else { "s" })
    };
    if avisos > 0 {
        format!(
            "{base} + {avisos} aviso{}",
            if avisos == 1 { "" } else { "s" }
        )
    } else {
        base
    }
}

fn num(d: &Document, k: &str) -> i64 {
    crate::ponte::troca::numero(d, k)
}

/// Tira o "quem: " do começo do erro do alvo.
fn sem_prefixo(e: &str) -> String {
    match e.split_once(": ") {
        Some((a, b)) if !a.is_empty() => b.to_owned(),
        _ => e.to_owned(),
    }
}

// ---------- porta do /admin ----------

async fn porta(State(site): State<SiteEstado>, req: Request, next: Next) -> Response {
    let usuario = req.extensions().get::<Usuario>().cloned();
    let pode = match &usuario {
        Some(u) => acesso_admin::pode_abrir_painel(site.dados, u.id.parse().unwrap_or(0)).await,
        None => false,
    };
    let Some(u) = usuario.filter(|_| pode) else {
        return erro(404, "Rota não encontrada.");
    };
    if !LIMITE.pode(&u.id, agora_ms()) {
        return erro(429, "Muitas requisições. Aguarde um minuto.");
    }
    let caminho = req.uri().path().to_owned();
    let metodo = req.method().clone();
    // O token CSRF é uma segunda barreira, além da checagem de origem do app.
    if caminho.starts_with("/admin/api") && metodo != axum::http::Method::GET {
        let sid = req.extensions().get::<Sid>().and_then(|s| s.0.clone());
        let segredo = site
            .config
            .as_ref()
            .map(|c| c.segredo.clone())
            .unwrap_or_default();
        let token = req.headers().get("x-csrf").and_then(|v| v.to_str().ok());
        let valido = super::sessao::ler_token(token, &segredo, agora_ms()).is_some_and(|d| {
            d.get("csrf") == Some(&Value::Bool(true))
                && d.get("sid").and_then(Value::as_str) == sid.as_deref()
                && sid.is_some()
        });
        if !valido {
            return erro(403, "Token CSRF inválido. Recarregue a página.");
        }
    }
    let inicio = std::time::Instant::now();
    let mut r = next.run(req).await;
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let ms = inicio.elapsed().as_millis();
    if ms >= 2000 && caminho.starts_with("/admin/api") {
        tracing::warn!(
            "[Painel] {metodo} {caminho} levou {:.1} s (status {}).",
            inicio.elapsed().as_secs_f64(),
            r.status().as_u16()
        );
    }
    r
}

fn arquivo(conteudo: &'static str, tipo: &'static str) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, tipo)
        .body(Body::from(conteudo))
        .unwrap_or_default()
}

async fn pagina() -> Response {
    arquivo(PAGINA, "text/html; charset=utf-8")
}
async fn script() -> Response {
    arquivo(SCRIPT, "application/javascript; charset=utf-8")
}
async fn estilo() -> Response {
    arquivo(ESTILO, "text/css; charset=utf-8")
}

async fn csrf(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Extension(sid): Extension<Sid>,
) -> Res {
    let segredo = site
        .config
        .as_ref()
        .map(|c| c.segredo.clone())
        .unwrap_or_default();
    let mut dados = serde_json::Map::new();
    dados.insert("sid".into(), sid.0.map_or(Value::Null, Value::String));
    dados.insert("csrf".into(), Value::Bool(true));
    let token = super::sessao::criar_token(dados, &segredo, DURACAO_CSRF_MS, agora_ms());
    ok(json!({ "csrf": token, "dono": dono(&u) }))
}

// ---------- servidores e status ----------

async fn servidores(State(site): State<SiteEstado>) -> Res {
    let lista = todos(
        col(&site, "ponteservidores")?
            .find(doc! {})
            .sort(doc! { "ativadoEm": -1 })
            .limit(500)
            .await,
    )
    .await?;
    let ultimos = todos(
        col(&site, "ponteusos")?
            .aggregate(vec![
                doc! { "$match": { "em": { "$gte": DateTime::from_millis(agora_ms() - 30 * 86_400_000) }, "guildId": { "$ne": "" }, "acao": { "$nin": ACOES_ROTINA.to_vec() } } },
                doc! { "$sort": { "em": -1 } },
                doc! { "$group": { "_id": "$guildId", "registro": { "$first": "$$ROOT" } } },
            ])
            .allow_disk_use(true)
            .await,
    )
    .await?;
    let por_guild: HashMap<String, Document> = ultimos
        .iter()
        .filter_map(|u| Some((texto(u, "_id"), u.get_document("registro").ok()?.clone())))
        .collect();
    let registros: Vec<Document> = por_guild.values().cloned().collect();
    let autor = autores_de(&site, &registros).await;
    let ativadores = nomes_de(
        &site,
        &lista
            .iter()
            .map(|s| texto(s, "ativadoPor"))
            .collect::<Vec<_>>(),
    )
    .await;
    ok(Value::Array(
        lista
            .iter()
            .map(|s| {
                let g = texto(s, "guildId");
                let por = texto(s, "ativadoPor");
                let ultimo = por_guild.get(&g);
                json!({
                    "guildId": g, "nome": nome_guild(&site, &g), "ativo": campo(s, "ativo"), "ativadoEm": campo(s, "ativadoEm"),
                    "ativadoPor": if por.is_empty() { Value::Null } else { json!({ "id": por, "nome": ativadores.get(&por).cloned().unwrap_or_default() }) },
                    "ultimoUso": ultimo.map_or(Value::Null, |u| json!({ "em": campo(u, "em"), "acao": campo(u, "acao"), "quem": autor(u) })),
                })
            })
            .collect(),
    ))
}

fn conta_por(lista: &[Document], guild: &str, status: &str) -> i64 {
    lista
        .iter()
        .find(|p| {
            p.get_document("_id")
                .is_ok_and(|i| texto(i, "guildId") == guild && texto(i, "status") == status)
        })
        .map_or(0, |p| num(p, "total"))
}

fn contato_mais_recente(conexoes: &[&Document]) -> Option<i64> {
    conexoes
        .iter()
        .filter_map(|c| {
            c.get_datetime("ultimoContatoEm")
                .ok()
                .map(|d| d.timestamp_millis())
        })
        .max()
}

async fn status(State(site): State<SiteEstado>) -> Res {
    let servs = todos(
        col(&site, "ponteservidores")?
            .find(doc! { "ativo": true })
            .projection(doc! { "guildId": 1, "gm": 1 })
            .await,
    )
    .await?;
    let guilds: Vec<String> = servs.iter().map(|s| texto(s, "guildId")).collect();
    let desde = DateTime::from_millis(agora_ms() - 86_400_000);
    let conexoes = todos(
        col(&site, "ponteconexoesgm")?
            .find(doc! { "guildId": { "$in": &guilds }, "status": "ativa" })
            .projection(doc! { "guildId": 1, "ultimoContatoEm": 1, "pausada": 1 })
            .await,
    )
    .await?;
    let punicoes = todos(col(&site, "pontepunicoes")?.aggregate(vec![
        doc! { "$match": { "guildId": { "$in": &guilds }, "status": { "$in": ["aceita", "executando"] } } },
        doc! { "$group": { "_id": { "guildId": "$guildId", "status": "$status" }, "total": { "$sum": 1 } } },
    ]).await).await?;
    let pedidos_c = col(&site, "pontepedidosgm")?;
    let pedidos = todos(pedidos_c.aggregate(vec![
        doc! { "$match": { "guildId": { "$in": &guilds }, "status": { "$in": ["aprovado", "entregue", "incerto"] } } },
        doc! { "$group": { "_id": { "guildId": "$guildId", "status": "$status" }, "total": { "$sum": 1 } } },
    ]).await).await?;
    let aplicadas = todos(col(&site, "ponteusos")?.aggregate(vec![
        doc! { "$match": { "acao": "gm_resultado", "guildId": { "$in": &guilds } } },
        doc! { "$sort": { "em": -1 } },
        doc! { "$group": { "_id": "$guildId", "em": { "$first": "$em" }, "nick": { "$first": "$nick" }, "contaId": { "$first": "$contaId" } } },
    ]).await).await?;
    let respostas = todos(pedidos_c.aggregate(vec![
        doc! { "$match": { "guildId": { "$in": &guilds }, "respondidoEm": { "$gte": desde } } },
        doc! { "$group": {
            "_id": "$guildId",
            "media": { "$avg": { "$cond": [{ "$and": [{ "$ne": ["$codigo", "TIMEOUT_GAMEMODE"] }, { "$ne": ["$segundosResposta", Bson::Null] }] }, "$segundosResposta", Bson::Null] } },
            "maximo": { "$max": { "$cond": [{ "$ne": ["$codigo", "TIMEOUT_GAMEMODE"] }, "$segundosResposta", Bson::Null] } },
            "respondidos": { "$sum": { "$cond": [{ "$ne": ["$codigo", "TIMEOUT_GAMEMODE"] }, 1, 0] } },
            "timeouts": { "$sum": { "$cond": [{ "$eq": ["$codigo", "TIMEOUT_GAMEMODE"] }, 1, 0] } },
        } },
    ]).await).await?;
    let agora = agora_ms();
    let lista: Vec<Value> = servs
        .iter()
        .map(|s| {
            let g = texto(s, "guildId");
            let gm = s.get_document("gm").ok().cloned().unwrap_or_default();
            let daqui: Vec<&Document> = conexoes.iter().filter(|c| texto(c, "guildId") == g).collect();
            let contato = contato_mais_recente(&daqui);
            let ultima = aplicadas.iter().find(|a| texto(a, "_id") == g);
            let resposta = respostas.iter().find(|r| texto(r, "_id") == g);
            json!({
                "guildId": g, "nome": nome_guild(&site, &g),
                "pausado": gm.get_bool("pausado").unwrap_or(false),
                "modoTeste": gm.get_bool("modoTeste") != Ok(false),
                "gamemode": {
                    "credenciais": daqui.len(),
                    "pausadas": daqui.iter().filter(|c| c.get_bool("pausada").unwrap_or(false)).count(),
                    "online": contato.is_some_and(|c| agora - c < ONLINE_GM_MS),
                    "ultimoContatoEm": contato.map(super::data_iso),
                },
                "fila": {
                    "esperando": conta_por(&punicoes, &g, "aceita"),
                    "executando": conta_por(&punicoes, &g, "executando"),
                    "paraGamemode": conta_por(&pedidos, &g, "aprovado"),
                    "comGamemode": conta_por(&pedidos, &g, "entregue"),
                    "incertos": conta_por(&pedidos, &g, "incerto"),
                },
                "ultimaAplicada": ultima.map_or(Value::Null, |u| {
                    let nick = texto(u, "nick");
                    json!({ "em": campo(u, "em"), "por": "gamemode", "alvo": if nick.is_empty() { texto(u, "contaId") } else { nick } })
                }),
                "resposta": resposta.map_or(Value::Null, |r| json!({
                    "media": r.get("media").and_then(Bson::as_f64).map(f64::round).map_or(Value::Null, |m| json!(m as i64)),
                    "maximo": campo(r, "maximo"),
                    "respondidos": campo(r, "respondidos"),
                    "timeouts": campo(r, "timeouts"),
                })),
            })
        })
        .collect();
    ok(json!({ "em": super::data_iso(agora), "servidores": lista }))
}

// ---------- fila esperando envio ----------

async fn esperando(
    State(site): State<SiteEstado>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let guild = q.get("guildId").cloned().unwrap_or_default();
    if !guild_valida(&guild) {
        return Err(erro(400, "ID inválido."));
    }
    let lista = todos(
        col(&site, "pontepunicoes")?
            .find(doc! { "guildId": &guild, "status": "aceita" })
            .sort(doc! { "criadoEm": 1, "_id": 1 })
            .limit(50)
            .await,
    )
    .await?;
    let ids: Vec<Bson> = lista.iter().filter_map(|p| p.get("_id").cloned()).collect();
    let pedidos = todos(
        col(&site, "pontepedidosgm")?
            .find(doc! { "punicaoId": { "$in": ids } })
            .projection(doc! { "punicaoId": 1, "alvoId": 1, "rodada": 1, "status": 1, "codigo": 1 })
            .sort(doc! { "rodada": -1 })
            .await,
    )
    .await?;
    let servidor = col(&site, "ponteservidores")?
        .find_one(doc! { "guildId": &guild })
        .await
        .map_err(interno)?;
    let servidor_json = servidor.as_ref().map_or(Value::Null, em_json);
    ok(Value::Array(
        lista
            .iter()
            .map(|p| {
                let ativos = alvos_ativos(p);
                let pid = texto(p, "_id");
                let ultimo = pedidos.iter().find(|x| texto(x, "punicaoId") == pid);
                let erro_alvo = ativos
                    .iter()
                    .find_map(|a| crate::ponte::gm::pedido_do_alvo(&em_json(a), &servidor_json, "").err());
                let motivo = if ativos.is_empty() {
                    "sem jogador: adicione no Corrigir (ou no Editar do embed)".to_owned()
                } else if let Some(e) = erro_alvo {
                    sem_prefixo(&e)
                } else if let Some(u) = ultimo {
                    let cod = texto(u, "codigo");
                    format!("última tentativa: {}{}", texto(u, "status"), if cod.is_empty() { String::new() } else { format!(" ({cod})") })
                } else {
                    "nunca foi enviada".to_owned()
                };
                let msg = p.get_document("msgDiscord").ok().cloned().unwrap_or_default();
                let acusado = texto(&msg, "acusado");
                let acusado = if acusado.is_empty() {
                    ativos
                        .iter()
                        .map(|a| {
                            let c = texto(a, "contaId");
                            if c.is_empty() { texto(a, "nick") } else { c }
                        })
                        .collect::<Vec<_>>()
                        .join("+")
                } else {
                    acusado
                };
                let desde = p.get("aceitoEm").filter(|b| !matches!(b, Bson::Null)).map_or_else(|| campo(p, "criadoEm"), super::comum::json_de_bson);
                json!({
                    "id": pid, "acusado": acusado, "link": texto(&msg, "link"),
                    "aceitoPor": p.get_document("aceitoPor").map(|a| texto(a, "nome")).unwrap_or_default(),
                    "desde": desde, "motivo": motivo,
                    "punicao": ativos.iter().map(|a| descrever_punicao(&texto(a, "cmd"), num(a, "tempo"), num(a, "avisos"))).collect::<Vec<_>>().join(" · "),
                    "semEmbed": p.get_document("mensagemGm").map(|m| texto(m, "msgId")).unwrap_or_default().is_empty(),
                })
            })
            .collect(),
    ))
}

async fn punicao_guild(site: &SiteEstado, id: &str) -> Result<(ObjectId, String), Response> {
    let id = oid(id)?;
    let p = col(site, "pontepunicoes")?
        .find_one(doc! { "_id": id })
        .projection(doc! { "guildId": 1 })
        .await
        .map_err(interno)?
        .ok_or_else(|| erro(404, "Punição não encontrada."))?;
    Ok((id, texto(&p, "guildId")))
}

fn contexto() -> Result<&'static serenity::Context, Response> {
    super::denuncias::discord().map_err(|e| erro(503, &e.mensagem))
}

async fn cancelar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let (pid, guild) = punicao_guild(&site, &id).await?;
    let r = crate::ponte::punicao::cancelar_gm(contexto()?, site.dados, pid, &guild, &staff(&u))
        .await
        .map_err(|e| erro(409, &e))?;
    ok(json!({ "ok": true, "voltouParaCadeia": r.voltou_para_cadeia }))
}

async fn limpar_fila(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let guild = str_de(&c, "guildId");
    if !guild_valida(&guild) {
        return Err(erro(400, "ID inválido."));
    }
    let ctx = contexto()?;
    let lista = todos(
        col(&site, "pontepunicoes")?
            .find(doc! { "guildId": &guild, "status": "aceita" })
            .projection(doc! { "_id": 1 })
            .limit(200)
            .await,
    )
    .await?;
    let quem = staff(&u);
    let mut tiradas = 0;
    for p in &lista {
        if let Ok(id) = p.get_object_id("_id")
            && crate::ponte::punicao::aceitar_sem_jogo(ctx, site.dados, id, &guild, &quem)
                .await
                .is_ok()
        {
            tiradas += 1;
        }
    }
    tracing::info!("Fila da ponte limpa em {guild} pelo dono: {tiradas} punição(ões).");
    ok(json!({ "ok": true, "tiradas": tiradas }))
}

async fn ver_edicao(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let id = oid(&id)?;
    let p = col(&site, "pontepunicoes")?
        .find_one(doc! { "_id": id })
        .await
        .map_err(interno)?
        .ok_or_else(|| erro(404, "Punição não encontrada."))?;
    if texto(&p, "status") != "aceita" {
        return Err(erro(409, "Esta punição não está mais esperando envio."));
    }
    let tabela = crate::motivos::obter_tabela(&site.dados.banco)
        .await
        .unwrap_or_default();
    let servidor = col(&site, "ponteservidores")?
        .find_one(doc! { "guildId": texto(&p, "guildId") })
        .await
        .map_err(interno)?;
    let servidor_json = servidor.as_ref().map_or(Value::Null, em_json);
    let ativos = alvos_ativos(&p);
    let mut alvos = Vec::new();
    if ativos.is_empty() {
        alvos.push(crate::ponte::editar::alvo_novo(&p));
    } else {
        for a in ativos {
            alvos.push(crate::ponte::editar::com_tabela_atual(site.dados, a).await);
        }
    }
    let msg = p
        .get_document("msgDiscord")
        .ok()
        .cloned()
        .unwrap_or_default();
    ok(json!({
        "id": texto(&p, "_id"), "versao": campo(&p, "versao"), "acusado": texto(&msg, "acusado"),
        "motivoDenuncia": texto(&msg, "motivo"), "link": texto(&msg, "link"),
        "alvos": alvos.iter().map(|a| {
            let aid = texto(a, "_id");
            let problema = if aid == "novo" {
                "sem jogador: informe o ID da conta".to_owned()
            } else {
                crate::ponte::gm::pedido_do_alvo(&em_json(a), &servidor_json, "").err().map(|e| sem_prefixo(&e)).unwrap_or_default()
            };
            json!({
                "id": aid, "conta": texto(a, "contaId"), "nick": texto(a, "nick"), "tipo": campo(a, "cmd"),
                "tempo": num(a, "tempo"), "avisos": num(a, "avisos"), "motivo": texto(a, "motivo"),
                "sugestao": texto(a, "sugestao"), "problema": problema,
            })
        }).collect::<Vec<_>>(),
        "tabela": tabela.iter().filter(|t| t.cmd != "registro").map(|t| json!({ "nome": t.nome, "tipo": t.cmd, "tempo": t.tempo, "avisos": t.avisos })).collect::<Vec<_>>(),
    }))
}

async fn salvar_alvo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path((id, alvo)): Path<(String, String)>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    oid(&id)?;
    if alvo != "novo" && ObjectId::parse_str(&alvo).is_err() {
        return Err(erro(400, "Jogador inválido."));
    }
    let (pid, guild) = punicao_guild(&site, &id).await?;
    let corta = |k: &str, max: usize| str_de(&c, k).chars().take(max).collect::<String>();
    let campos = crate::ponte::editar::Campos {
        conta: corta("conta", 100),
        tipo: corta("tipo", 6),
        tempo: corta("tempo", 5),
        avisos: corta("avisos", 2),
        motivo: corta("motivo", 60),
    };
    let versao = c.get("versao").and_then(Value::as_f64).unwrap_or(f64::NAN);
    let aviso = crate::ponte::editar::editar_alvo_gm(
        contexto()?,
        site.dados,
        pid,
        &guild,
        &alvo,
        versao,
        &campos,
        &staff(&u),
    )
    .await
    .map_err(|e| erro(409, &e))?;
    let versao = col(&site, "pontepunicoes")?
        .find_one(doc! { "_id": pid })
        .projection(doc! { "versao": 1 })
        .await
        .ok()
        .flatten()
        .map_or(Value::Null, |p| campo(&p, "versao"));
    ok(json!({ "ok": true, "versao": versao, "aviso": aviso }))
}

async fn enviar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let (pid, guild) = punicao_guild(&site, &id).await?;
    let r = crate::ponte::punicao::enviar_ao_jogo(contexto()?, site.dados, pid, &guild, &staff(&u))
        .await
        .map_err(|e| erro(409, &e))?;
    tracing::info!(
        "Punição {pid} enviada ao jogo pelo painel ({} pedido(s)).",
        r.pedidos
    );
    ok(json!({ "ok": true, "pedidos": r.pedidos, "teste": r.teste }))
}

async fn sem_jogo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let (pid, guild) = punicao_guild(&site, &id).await?;
    crate::ponte::punicao::aceitar_sem_jogo(contexto()?, site.dados, pid, &guild, &staff(&u))
        .await
        .map_err(|e| erro(409, &e))?;
    ok(json!({ "ok": true }))
}

// ---------- incertos e atividade ----------

async fn incertos(State(site): State<SiteEstado>) -> Res {
    let lista = todos(
        col(&site, "pontepedidosgm")?
            .find(doc! { "status": "incerto" })
            .sort(doc! { "entregueEm": 1 })
            .limit(200)
            .await,
    )
    .await?;
    let ids: Vec<Bson> = lista
        .iter()
        .filter_map(|p| p.get("punicaoId").cloned())
        .collect();
    let punicoes = todos(
        col(&site, "pontepunicoes")?
            .find(doc! { "_id": { "$in": ids } })
            .projection(doc! { "msgDiscord": 1, "aceitoPor": 1, "guildId": 1 })
            .await,
    )
    .await?;
    let por_id: HashMap<String, &Document> =
        punicoes.iter().map(|p| (texto(p, "_id"), p)).collect();
    let mut ordem: Vec<String> = Vec::new();
    let mut grupos: HashMap<String, Value> = HashMap::new();
    for p in &lista {
        let chave = texto(p, "punicaoId");
        let g = grupos.entry(chave.clone()).or_insert_with(|| {
            ordem.push(chave.clone());
            let pun = por_id.get(&chave);
            let msg = pun.and_then(|x| x.get_document("msgDiscord").ok()).cloned().unwrap_or_default();
            json!({
                "punicaoId": chave, "guildId": texto(p, "guildId"), "guild": nome_guild(&site, &texto(p, "guildId")),
                "link": texto(&msg, "link"), "acusado": texto(&msg, "acusado"),
                "aceitoPor": pun.and_then(|x| x.get_document("aceitoPor").ok()).map(|a| texto(a, "nome")).unwrap_or_default(),
                "alvos": [],
            })
        });
        if let Some(a) = g["alvos"].as_array_mut() {
            a.push(json!({
                "pedidoId": texto(p, "_id"), "conta": num(p, "conta"), "nick": texto(p, "nick"), "tipo": campo(p, "tipo"),
                "tempo": campo(p, "tempo"), "avisos": campo(p, "avisos"), "motivo": campo(p, "motivo"), "codigo": texto(p, "codigo"),
                "entregueEm": campo(p, "entregueEm"), "rodada": campo(p, "rodada"),
            }));
        }
    }
    ok(Value::Array(
        ordem.iter().filter_map(|k| grupos.remove(k)).collect(),
    ))
}

async fn resolver_incerto(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res {
    let (pid, guild) = punicao_guild(&site, &id).await?;
    let aplicada = c.get("aplicada") == Some(&Value::Bool(true));
    let (resolvidos, consultando) = crate::ponte::incertos::resolver_incertos_da_punicao(
        contexto()?,
        site.dados,
        pid,
        &guild,
        &staff(&u),
        aplicada,
    )
    .await
    .map_err(|e| erro(409, &e))?;
    ok(json!({
        "ok": true, "resolvidos": resolvidos, "consultando": consultando,
        "destino": if aplicada { Value::Null } else { json!("gamemode") },
        "mensagem": if aplicada { "Registrado como aplicado." } else { "Enviada de novo para a gamemode." },
    }))
}

async fn atividade(State(site): State<SiteEstado>) -> Res {
    let lista = todos(
        col(&site, "ponteusos")?
            .find(doc! { "acao": { "$nin": ACOES_ROTINA.to_vec() } })
            .sort(doc! { "em": -1 })
            .limit(25)
            .await,
    )
    .await?;
    let autor = autores_de(&site, &lista).await;
    ok(Value::Array(
        lista
            .iter()
            .map(|u| {
                let g = texto(u, "guildId");
                json!({
                    "em": campo(u, "em"), "guildId": g, "guild": nome_guild(&site, &g), "acao": campo(u, "acao"), "quem": autor(u),
                    "contaId": campo(u, "contaId"), "nick": campo(u, "nick"), "comando": campo(u, "comando"),
                    "sub": u.get_document("detalhes").map(|d| texto(d, "sub")).unwrap_or_default(),
                })
            })
            .collect(),
    ))
}

// ---------- controles do servidor ----------

async fn desativar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(guild): Path<String>,
) -> Res {
    so_dono(&u)?;
    if !guild_valida(&guild) {
        return Err(erro(400, "ID inválido."));
    }
    let s = col(&site, "ponteservidores")?
        .find_one_and_update(
            doc! { "guildId": &guild },
            doc! { "$set": { "ativo": false, "desativadoEm": DateTime::now(), "desativadoPor": &u.id } },
        )
        .await
        .map_err(interno)?;
    tracing::info!("Ponte desativada pelo dono em {guild}");
    ok(json!({ "ok": s.is_some() }))
}

fn inteiro(v: Option<&Value>, rotulo: &str, min: i64, max: i64) -> Result<i64, Response> {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match n {
        #[allow(clippy::cast_possible_truncation, reason = "inteiro conferido")]
        Some(f) if f.fract() == 0.0 && f >= min as f64 && f <= max as f64 => Ok(f as i64),
        _ => Err(erro(
            400,
            &format!("{rotulo}: use um número de {min} a {max}."),
        )),
    }
}

async fn controles_gm(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(guild): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    if !guild_valida(&guild) {
        return Err(erro(400, "ID inválido."));
    }
    let servidores = col(&site, "ponteservidores")?;
    if servidores
        .find_one(doc! { "guildId": &guild, "ativo": true })
        .await
        .map_err(interno)?
        .is_none()
    {
        return Err(erro(404, "A ponte não está ativa neste servidor."));
    }
    let mut set = Document::new();
    let limites = c
        .get("limites")
        .filter(|v| !v.is_null() || c.as_object().is_some_and(|o| o.contains_key("limites")));
    if let Some(l) = limites {
        set.insert(
            "gm.maxBanDias",
            inteiro(l.get("maxBanDias"), "Ban máximo", 1, 99_999)?,
        );
        set.insert(
            "gm.maxCadeiaMin",
            inteiro(l.get("maxCadeiaMin"), "Cadeia máxima", 1, 99_999)?,
        );
        set.insert(
            "gm.maxAvisos",
            inteiro(l.get("maxAvisos"), "Avisos", 0, 10)?,
        );
        set.insert(
            "gm.permitirPermanente",
            l.get("permitirPermanente") == Some(&Value::Bool(true)),
        );
    }
    let pausado = c.get("pausado").map(|v| v == &Value::Bool(true));
    let modo_teste = c.get("modoTeste").map(|v| v == &Value::Bool(true));
    if let Some(p) = pausado {
        set.insert("gm.pausado", p);
    }
    if let Some(m) = modo_teste {
        set.insert("gm.modoTeste", m);
    }
    if set.is_empty() {
        return Err(erro(400, "Nada para mudar."));
    }
    servidores
        .update_one(doc! { "guildId": &guild }, doc! { "$set": set.clone() })
        .await
        .map_err(interno)?;
    // Retomar também solta as credenciais pausadas por selo inválido, como no comando.
    let mut retomadas = 0;
    if pausado == Some(false) {
        retomadas = col(&site, "ponteconexoesgm")?
            .update_many(
                doc! { "guildId": &guild, "status": "ativa", "pausada": true },
                doc! { "$set": { "pausada": false } },
            )
            .await
            .map_err(interno)?
            .modified_count;
    }
    let sub = match (pausado, limites.is_some()) {
        (Some(true), _) => "pausar",
        (Some(false), _) => "retomar",
        (None, true) => "limites",
        (None, false) => "modo_teste",
    };
    let mut det = doc! { "sub": sub, "via": "admin", "por": &u.id };
    if let Some(m) = modo_teste {
        det.insert("modoTeste", m);
    }
    if limites.is_some() {
        for (k, campo_gm) in [
            ("maxBanDias", "gm.maxBanDias"),
            ("maxCadeiaMin", "gm.maxCadeiaMin"),
            ("maxAvisos", "gm.maxAvisos"),
            ("permitirPermanente", "gm.permitirPermanente"),
        ] {
            if let Some(v) = set.get(campo_gm) {
                det.insert(k, v.clone());
            }
        }
    }
    if retomadas > 0 {
        det.insert("conexoesRetomadas", i64::try_from(retomadas).unwrap_or(0));
    }
    registrar_uso(&site, &guild, "gm_config", det).await;
    ok(json!({ "ok": true, "conexoesRetomadas": retomadas }))
}

// ---------- auditoria e códigos ----------

async fn uso(State(site): State<SiteEstado>, Query(q): Query<HashMap<String, String>>) -> Res {
    let mut filtro = Document::new();
    if let Some(g) = q.get("guildId").filter(|g| guild_valida(g)) {
        filtro.insert("guildId", g);
    }
    let acao = q.get("acao").cloned().unwrap_or_default();
    if ACOES_USO.contains(&acao.as_str()) {
        filtro.insert("acao", acao);
    } else if acao == "gm" {
        filtro.insert("acao", doc! { "$in": ACOES_USO.iter().filter(|a| a.starts_with("gm_")).copied().collect::<Vec<_>>() });
    }
    if let Some(antes) = q.get("antes").and_then(|a| super::ler_data_iso(a)) {
        filtro.insert("em", doc! { "$lt": DateTime::from_millis(antes) });
    }
    let lista = todos(
        col(&site, "ponteusos")?
            .find(filtro)
            .sort(doc! { "em": -1 })
            .limit(50)
            .await,
    )
    .await?;
    ok(Value::Array(
        lista
            .iter()
            .map(|u| {
                let g = texto(u, "guildId");
                json!({
                    "em": campo(u, "em"), "guildId": g, "guild": nome_guild(&site, &g), "acao": campo(u, "acao"),
                    "contaId": campo(u, "contaId"), "nick": campo(u, "nick"), "comando": campo(u, "comando"),
                    "ip": campo(u, "ip"), "detalhes": campo(u, "detalhes"),
                })
            })
            .collect(),
    ))
}

async fn codigos(State(site): State<SiteEstado>) -> Res {
    let lista = todos(
        col(&site, "pontecodigos")?
            .find(doc! {})
            .sort(doc! { "criadoEm": -1 })
            .limit(200)
            .await,
    )
    .await?;
    ok(Value::Array(
        lista
            .iter()
            .map(|c| {
                let g = texto(c, "usadoPorGuild");
                json!({
                    "id": texto(c, "_id"), "ultimos4": campo(c, "ultimos4"), "criadoEm": campo(c, "criadoEm"), "expiraEm": campo(c, "expiraEm"),
                    "usadoEm": campo(c, "usadoEm"), "usadoPorGuild": campo(c, "usadoPorGuild"), "guild": nome_guild(&site, &g), "expirado": campo(c, "expirado"),
                })
            })
            .collect(),
    ))
}

async fn criar_codigo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let dias = c
        .get("validadeDias")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .filter(|d| *d != 0.0 && !d.is_nan());
    if dias.is_some_and(|d| !(1.0..=365.0).contains(&d)) {
        return Err(erro(400, "Validade (1–365) inválida."));
    }
    #[allow(clippy::cast_possible_truncation, reason = "1 a 365")]
    let dias = dias.map(|d| d as i64);
    let codigo = crate::ponte::gestao::criar_codigo(site.dados, u.id.parse().unwrap_or(0), dias)
        .await
        .map_err(|e| erro(500, &e))?;
    ok(json!({ "ok": true, "codigo": codigo }))
}

async fn apagar_codigo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let id_o = oid(&id)?;
    let d = col(&site, "pontecodigos")?
        .find_one_and_delete(doc! { "_id": id_o })
        .projection(doc! { "ultimos4": 1, "usadoPorGuild": 1 })
        .await
        .map_err(interno)?;
    if let Some(d) = &d {
        let u4 = texto(d, "ultimos4");
        registrar_uso(
            &site,
            &texto(d, "usadoPorGuild"),
            "apagar",
            doc! { "sub": "apagar_codigo", "id": &id, "item": if u4.is_empty() { String::new() } else { format!("…{u4}") }, "por": &u.id },
        )
        .await;
    }
    ok(json!({ "ok": d.is_some() }))
}

async fn expirar_codigo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    so_dono(&u)?;
    let r = col(&site, "pontecodigos")?
        .update_one(
            doc! { "_id": oid(&id)?, "usadoEm": Bson::Null },
            doc! { "$set": { "expirado": true } },
        )
        .await
        .map_err(interno)?;
    ok(json!({ "ok": r.matched_count == 1 }))
}

// ---------- credenciais da gamemode ----------

async fn conexoes(State(site): State<SiteEstado>) -> Res {
    let lista = todos(
        col(&site, "ponteconexoesgm")?
            .find(doc! {})
            .projection(doc! { "segredoCifrado": 0 })
            .sort(doc! { "criadoEm": -1 })
            .limit(200)
            .await,
    )
    .await?;
    let servs = todos(
        col(&site, "ponteservidores")?
            .find(doc! {})
            .projection(doc! { "guildId": 1, "gm": 1 })
            .await,
    )
    .await?;
    let por_guild: HashMap<String, Document> = servs
        .iter()
        .map(|s| {
            (
                texto(s, "guildId"),
                s.get_document("gm").ok().cloned().unwrap_or_default(),
            )
        })
        .collect();
    let agora = agora_ms();
    ok(Value::Array(
        lista
            .iter()
            .map(|c| {
                let g = texto(c, "guildId");
                let gm = por_guild.get(&g);
                let contato = c.get_datetime("ultimoContatoEm").ok().map(|d| d.timestamp_millis());
                json!({
                    "id": texto(c, "_id"), "guildId": g, "guild": nome_guild(&site, &g), "nome": campo(c, "nome"), "status": campo(c, "status"),
                    "pausada": campo(c, "pausada"),
                    "online": texto(c, "status") == "ativa" && contato.is_some_and(|t| agora - t < ONLINE_GM_MS),
                    "ultimoContatoEm": campo(c, "ultimoContatoEm"), "ultimoIp": campo(c, "ultimoIp"), "versaoInclude": campo(c, "versaoInclude"),
                    "modoTesteInformado": campo(c, "modoTesteInformado"),
                    "ipsPermitidos": c.get_array("ipsPermitidos").map_or_else(|_| json!([]), |_| campo(c, "ipsPermitidos")),
                    "ultimos4": campo(c, "ultimos4"), "criadoEm": campo(c, "criadoEm"),
                    "guildPausada": gm.is_some_and(|g| g.get_bool("pausado").unwrap_or(false)),
                    "modoTesteGuild": gm.is_none_or(|g| g.get_bool("modoTeste") != Ok(false)),
                })
            })
            .collect(),
    ))
}

async fn revogar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res {
    let c = col(&site, "ponteconexoesgm")?
        .find_one_and_update(
            doc! { "_id": oid(&id)?, "status": "ativa" },
            doc! { "$set": { "status": "revogada", "revogadoEm": DateTime::now(), "revogadoPor": &u.id } },
        )
        .projection(doc! { "guildId": 1 })
        .await
        .map_err(interno)?;
    if let Some(c) = &c {
        registrar_uso(
            &site,
            &texto(c, "guildId"),
            "gm_credencial",
            doc! { "sub": "revogar", "via": "admin", "conexaoId": &id, "por": &u.id },
        )
        .await;
    }
    ok(json!({ "ok": c.is_some() }))
}

/// Nome da credencial: letras, números, espaço, `_ . -`, até 40.
pub fn limpar_nome(nome: &str) -> String {
    let s: String = nome
        .chars()
        .filter(|c| c.is_alphanumeric() || " _.-".contains(*c))
        .collect();
    s.trim().chars().take(40).collect()
}

async fn renomear(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let id_o = oid(&id)?;
    let nome = limpar_nome(&str_de(&corpo, "nome"));
    if nome.is_empty() {
        return Err(erro(
            400,
            "Nome inválido: use letras, números, espaço, _ . ou -.",
        ));
    }
    let c = col(&site, "ponteconexoesgm")?
        .find_one_and_update(
            doc! { "_id": id_o, "status": "ativa" },
            doc! { "$set": { "nome": &nome } },
        )
        .projection(doc! { "guildId": 1, "nome": 1 })
        .await
        .map_err(interno)?
        .ok_or_else(|| erro(404, "Credencial não encontrada ou revogada."))?;
    registrar_uso(
        &site,
        &texto(&c, "guildId"),
        "gm_credencial",
        doc! { "sub": "renomear", "via": "admin", "conexaoId": &id, "por": &u.id, "de": texto(&c, "nome"), "para": &nome },
    )
    .await;
    ok(json!({ "ok": true, "nome": nome }))
}

async fn ips(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let id_o = oid(&id)?;
    let texto_ips = match corpo.get("ips") {
        Some(Value::Array(l)) => l
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let lidos =
        crate::ponte::gestao::ler_ips(&texto_ips).map_err(|e| erro(400, &e.replace('`', "")))?;
    let c = col(&site, "ponteconexoesgm")?
        .find_one_and_update(
            doc! { "_id": id_o, "status": "ativa" },
            doc! { "$set": { "ipsPermitidos": &lidos } },
        )
        .projection(doc! { "guildId": 1, "ipsPermitidos": 1 })
        .await
        .map_err(interno)?
        .ok_or_else(|| erro(404, "Credencial não encontrada ou revogada."))?;
    registrar_uso(
        &site,
        &texto(&c, "guildId"),
        "gm_credencial",
        doc! { "sub": "ips", "via": "admin", "conexaoId": &id, "por": &u.id, "de": c.get("ipsPermitidos").cloned().unwrap_or(Bson::Array(vec![])), "para": &lidos },
    )
    .await;
    ok(json!({ "ok": true, "ips": lidos }))
}

async fn pausar_conexao(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res {
    let pausada = corpo.get("pausada") != Some(&Value::Bool(false));
    let c = col(&site, "ponteconexoesgm")?
        .find_one_and_update(
            doc! { "_id": oid(&id)?, "status": "ativa" },
            doc! { "$set": { "pausada": pausada } },
        )
        .projection(doc! { "guildId": 1 })
        .await
        .map_err(interno)?;
    if let Some(c) = &c {
        registrar_uso(
            &site,
            &texto(c, "guildId"),
            "gm_config",
            doc! { "sub": if pausada { "pausar" } else { "retomar" }, "via": "admin", "conexaoId": &id, "por": &u.id },
        )
        .await;
    }
    ok(json!({ "ok": c.is_some() }))
}

// ---------- pedidos e bans ----------

async fn pedidos(State(site): State<SiteEstado>, Query(q): Query<HashMap<String, String>>) -> Res {
    let mut filtro = Document::new();
    if let Some(s) = q
        .get("status")
        .filter(|s| STATUS_PEDIDO_GM.contains(&s.as_str()))
    {
        filtro.insert("status", s);
    }
    if let Some(g) = q.get("guildId").filter(|g| guild_valida(g)) {
        filtro.insert("guildId", g);
    }
    let lista = todos(
        col(&site, "pontepedidosgm")?
            .find(filtro)
            .sort(doc! { "criadoEm": -1 })
            .limit(100)
            .await,
    )
    .await?;
    ok(Value::Array(
        lista
            .iter()
            .map(|p| {
                let g = texto(p, "guildId");
                let c = |k: &str| campo(p, k);
                json!({
                    "id": texto(p, "_id"), "punicaoId": texto(p, "punicaoId"), "guildId": g, "guild": nome_guild(&site, &g), "rodada": c("rodada"),
                    "tipo": c("tipo"), "conta": c("conta"), "nick": c("nick"), "tempo": c("tempo"), "avisos": c("avisos"), "motivo": c("motivo"),
                    "aprovadoPor": c("aprovadoPor"), "teste": c("teste"), "status": c("status"), "codigo": c("codigo"), "entregas": c("entregas"),
                    "devolucoes": c("devolucoes"), "criadoEm": c("criadoEm"), "entregueEm": c("entregueEm"), "resultado": c("resultado"),
                    "resolvidoPor": p.get_document("resolvidoPor").map(|r| texto(r, "nome")).unwrap_or_default(),
                })
            })
            .collect(),
    ))
}

fn sem_dc(m: &str) -> String {
    let t = m.trim_end();
    let t = if t.len() >= 4 && t[t.len() - 4..].eq_ignore_ascii_case("[DC]") {
        &t[..t.len() - 4]
    } else {
        t
    };
    t.trim().to_owned()
}

/// `toLocaleString('pt-BR', { timeZone: 'America/Sao_Paulo' })`.
fn hora_br(ms: i64) -> String {
    let t = std::time::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0));
    format!(
        "{}, {}",
        crate::util::data_brasilia(t),
        crate::util::hora_brasilia(t)
    )
}

async fn bans(State(site): State<SiteEstado>, Query(q): Query<HashMap<String, String>>) -> Res {
    let horas = q
        .get("horas")
        .and_then(|h| h.parse::<f64>().ok())
        .filter(|h| *h != 0.0 && h.is_finite())
        .unwrap_or(24.0)
        .clamp(1.0, 168.0);
    #[allow(clippy::cast_possible_truncation, reason = "1 a 168 horas")]
    let desde = agora_ms() - (horas * 3_600_000.0) as i64;
    let mut filtro = doc! {
        "tipo": "ban", "status": "aplicada", "teste": { "$ne": true }, "respondidoEm": { "$gte": DateTime::from_millis(desde) },
        "correcao": { "$ne": true },
    };
    if let Some(g) = q.get("guildId").filter(|g| guild_valida(g)) {
        filtro.insert("guildId", g);
    }
    let pc = col(&site, "pontepedidosgm")?;
    let lista_bans = todos(pc.find(filtro).projection(doc! { "guildId": 1, "conta": 1, "nick": 1, "tempo": 1, "avisos": 1, "motivo": 1, "motivoAnterior": 1, "respondidoEm": 1, "resultado": 1, "aprovadoPor": 1, "corrigidoEm": 1, "troca": 1 }).sort(doc! { "respondidoEm": -1 }).limit(2000).await).await?;
    let contas: Vec<Bson> = {
        let mut v: Vec<Bson> = lista_bans
            .iter()
            .filter_map(|b| b.get("conta").cloned())
            .filter(|c| num(&doc! { "c": c.clone() }, "c") != 0)
            .collect();
        v.dedup();
        v
    };
    let anteriores = if contas.is_empty() {
        Vec::new()
    } else {
        todos(pc.find(doc! { "conta": { "$in": contas }, "tipo": "ban", "status": "aplicada", "teste": { "$ne": true }, "respondidoEm": { "$gte": DateTime::from_millis(desde - 60 * 86_400_000) } }).projection(doc! { "conta": 1, "motivo": 1, "respondidoEm": 1 }).sort(doc! { "respondidoEm": -1 }).await).await?
    };
    let em = |d: &Document| {
        d.get_datetime("respondidoEm")
            .map(|t| t.timestamp_millis())
            .ok()
    };
    let so_somados = q.get("soSomados").is_some_and(|v| v == "1");
    let lista: Vec<(Value, Option<i64>, Option<i64>)> = lista_bans
        .iter()
        .filter_map(|b| {
            let antes = anteriores.iter().find(|a| num(a, "conta") == num(b, "conta") && em(a) < em(b));
            let troca = b.get_bool("troca").unwrap_or(false);
            let anterior_motivo = if troca && !texto(b, "motivoAnterior").is_empty() {
                sem_dc(&texto(b, "motivoAnterior"))
            } else {
                antes.map(|a| sem_dc(&texto(a, "motivo"))).unwrap_or_default()
            };
            if so_somados && (anterior_motivo.is_empty() || troca) {
                return None;
            }
            let g = texto(b, "guildId");
            let nome_res = b.get_document("resultado").map(|r| texto(r, "nome")).unwrap_or_default();
            let conta = if num(b, "conta") == 0 { json!("") } else { campo(b, "conta") };
            Some((
                json!({
                    "id": texto(b, "_id"), "corrigidoEm": campo(b, "corrigidoEm"), "troca": troca,
                    "em": campo(b, "respondidoEm"), "guildId": g, "guild": nome_guild(&site, &g), "conta": conta,
                    "nick": if nome_res.is_empty() { texto(b, "nick") } else { nome_res },
                    "dias": campo(b, "tempo"), "avisos": campo(b, "avisos"), "motivo": sem_dc(&texto(b, "motivo")),
                    "aprovadoPor": texto(b, "aprovadoPor"), "motivoAnterior": anterior_motivo,
                    "anteriorEm": antes.map_or(Value::Null, |a| campo(a, "respondidoEm")),
                }),
                em(b),
                antes.and_then(em),
            ))
        })
        .collect();
    if q.get("formato").is_some_and(|f| f == "csv") {
        let c = |v: &Value| {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                o => o.to_string(),
            };
            format!("\"{}\"", s.replace('"', "\"\""))
        };
        let mut linhas = vec!["\"aplicado_em\";\"servidor\";\"conta\";\"nick\";\"dias\";\"avisos\";\"motivo_certo\";\"ban_anterior_do_bot\";\"ban_anterior_em\";\"enviado_por\"".to_owned()];
        for (b, em_b, em_a) in &lista {
            let servidor = if b["guild"].as_str().unwrap_or("").is_empty() {
                b["guildId"].clone()
            } else {
                b["guild"].clone()
            };
            linhas.push(
                [
                    json!(em_b.map(hora_br).unwrap_or_default()),
                    servidor,
                    b["conta"].clone(),
                    b["nick"].clone(),
                    b["dias"].clone(),
                    b["avisos"].clone(),
                    b["motivo"].clone(),
                    b["motivoAnterior"].clone(),
                    json!(em_a.map(hora_br).unwrap_or_default()),
                    b["aprovadoPor"].clone(),
                ]
                .iter()
                .map(c)
                .collect::<Vec<_>>()
                .join(";"),
            );
        }
        #[allow(clippy::cast_possible_truncation, reason = "1 a 168")]
        let h = horas as i64;
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"bans-ultimas-{h}h.csv\""),
            )
            // BOM: o Excel abre com os acentos certos.
            .body(Body::from(format!("\u{feff}{}", linhas.join("\r\n"))))
            .unwrap_or_default());
    }
    let total = lista.len();
    ok(
        json!({ "horas": horas, "total": total, "bans": lista.into_iter().take(500).map(|l| l.0).collect::<Vec<_>>() }),
    )
}

async fn corrigir_bans(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let mut ids: Vec<String> = Vec::new();
    for v in c
        .get("ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        if ObjectId::parse_str(&s).is_ok() && !ids.contains(&s) {
            ids.push(s);
        }
    }
    ids.truncate(300);
    if ids.is_empty() {
        return Err(erro(400, "Nenhum ban escolhido."));
    }
    let nome =
        crate::ponte::gm::nome_para_gamemode(if u.nome.is_empty() { "Dono" } else { &u.nome });
    let mut resultados = Vec::new();
    for id in &ids {
        let r = match ObjectId::parse_str(id) {
            Ok(o) => {
                crate::ponte::troca::corrigir_ban_somado(&site.dados.banco, o, &nome, agora_ms())
                    .await
            }
            Err(_) => Err("ID inválido.".to_owned()),
        };
        resultados.push(match r {
            Ok(dias) => json!({ "id": id, "ok": true, "dias": dias }),
            Err(e) => json!({ "id": id, "erro": e }),
        });
    }
    let corrigidos = resultados.iter().filter(|r| r["ok"] == true).count();
    tracing::info!(
        "Correção de motivo de ban pelo painel: {corrigidos} de {} enviado(s) ao jogo.",
        ids.len()
    );
    ok(json!({ "ok": true, "corrigidos": corrigidos, "resultados": resultados }))
}

// ---------- acessos e bloqueios ----------

async fn ver_acessos(State(site): State<SiteEstado>, Extension(u): Extension<Usuario>) -> Res {
    so_dono(&u)?;
    let lista = acesso_admin::listar(site.dados).await;
    ok(Value::Array(lista.iter().map(|a| json!({ "userId": campo(a, "userId"), "nome": campo(a, "nome"), "adicionadoEm": campo(a, "adicionadoEm") })).collect()))
}

async fn adicionar_acesso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let user = str_de(&c, "userId").trim().to_owned();
    let usuario = if id_discord(&user) {
        usuario_do_discord(&site, &user).await
    } else {
        None
    };
    let nome = usuario.as_ref().map(nome_de).unwrap_or_default();
    let a = acesso_admin::adicionar(site.dados, &user, &nome, &u.id)
        .await
        .map_err(|e| erro(400, &e))?;
    registrar_uso(
        &site,
        "",
        "gm_config",
        doc! { "sub": "acesso_admin_adicionar", "userId": &user, "por": &u.id },
    )
    .await;
    ok(json!({ "ok": true, "nome": campo(&a, "nome"), "encontrado": usuario.is_some() }))
}

async fn remover_acesso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(user): Path<String>,
) -> Res {
    so_dono(&u)?;
    let feito = acesso_admin::remover(site.dados, &user).await;
    if feito {
        registrar_uso(
            &site,
            "",
            "gm_config",
            doc! { "sub": "acesso_admin_remover", "userId": &user, "por": &u.id },
        )
        .await;
    }
    ok(json!({ "ok": feito }))
}

async fn ver_bloqueios(State(site): State<SiteEstado>, Extension(u): Extension<Usuario>) -> Res {
    so_dono(&u)?;
    let lista = crate::bloqueio::listar(&site.dados.banco).await;
    let nomes = nomes_de(
        &site,
        &lista
            .iter()
            .map(|b| texto(b, "bloqueadoPor"))
            .collect::<Vec<_>>(),
    )
    .await;
    ok(Value::Array(
        lista
            .iter()
            .map(|b| {
                let por = texto(b, "bloqueadoPor");
                json!({
                    "userId": campo(b, "userId"), "nome": campo(b, "nome"), "motivo": campo(b, "motivo"), "bloqueadoEm": campo(b, "bloqueadoEm"),
                    "bloqueadoPor": nomes.get(&por).filter(|n| !n.is_empty()).cloned().unwrap_or(por),
                })
            })
            .collect(),
    ))
}

async fn bloquear(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    let user = str_de(&c, "userId").trim().to_owned();
    let usuario = if id_discord(&user) {
        usuario_do_discord(&site, &user).await
    } else {
        None
    };
    let nome = usuario.as_ref().map(nome_de).unwrap_or_default();
    let motivo: String = str_de(&c, "motivo").trim().chars().take(200).collect();
    let id_num: u64 = if id_discord(&user) {
        user.parse().unwrap_or(0)
    } else {
        0
    };
    let nome_salvo = crate::bloqueio::bloquear(&site.dados.banco, id_num, &nome, &motivo, &u.id)
        .await
        .map_err(|e| erro(400, &e))?;
    registrar_uso(
        &site,
        "",
        "gm_config",
        doc! { "sub": "bloqueio_adicionar", "userId": &user, "motivo": &motivo, "por": &u.id },
    )
    .await;
    tracing::info!("Usuário {user} bloqueado no bot pelo dono.");
    ok(json!({ "ok": true, "nome": nome_salvo, "encontrado": usuario.is_some() }))
}

async fn desbloquear(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(user): Path<String>,
) -> Res {
    so_dono(&u)?;
    let feito = crate::bloqueio::desbloquear(&site.dados.banco, &user).await;
    if feito {
        registrar_uso(
            &site,
            "",
            "gm_config",
            doc! { "sub": "bloqueio_remover", "userId": &user, "por": &u.id },
        )
        .await;
    }
    ok(json!({ "ok": feito }))
}

// ---------- chave mestra e guia ----------

fn chave_env() -> String {
    althea_cifra::texto_da_chave_atual()
}

/// `impressaoDaChave`: 8 letras do SHA-256 da chave (vazio se a chave é inválida).
pub fn impressao_da_chave(chave: &str) -> String {
    use sha2::Digest as _;
    if althea_cifra::ChaveMestra::de_base64(chave).is_err() {
        return String::new();
    }
    hex::encode(sha2::Sha256::digest(chave.as_bytes()))[..8].to_owned()
}

async fn chave(State(site): State<SiteEstado>) -> Res {
    let c = chave_env();
    let credenciais = col(&site, "ponteconexoesgm")?
        .count_documents(doc! {})
        .await
        .map_err(interno)?;
    ok(json!({
        "configurada": althea_cifra::ChaveMestra::de_base64(&c).is_ok(),
        "impressao": impressao_da_chave(&c),
        "credenciais": credenciais,
    }))
}

/// Troca a chave mestra: recifra os segredos das credenciais, vale na hora para o bot e a
/// API e grava no `.env` desta máquina. A resposta traz a chave nova uma vez, para o dono
/// colar no `.env` do PC antes do próximo zip.
async fn trocar_chave(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res {
    so_dono(&u)?;
    if c.get("confirmar").and_then(Value::as_str) != Some("TROCAR") {
        return Err(erro(400, "Confirme digitando TROCAR."));
    }
    let arquivo = crate::ponte::chave_mestra::arquivo_env();
    let t = crate::ponte::chave_mestra::trocar(site.dados, &arquivo)
        .await
        .map_err(|e| erro(409, &e))?;
    let impressao = impressao_da_chave(&t.chave);
    registrar_uso(
        &site,
        "",
        "gm_credencial",
        doc! {
            "sub": "chave_mestra", "via": "admin", "por": &u.id, "impressao": &impressao,
            "recifradas": i64::try_from(t.recifradas).unwrap_or(0),
            "ilegiveis": i64::try_from(t.ilegiveis).unwrap_or(0), "envGravado": t.env_gravado,
        },
    )
    .await;
    tracing::info!(
        "Chave mestra da ponte trocada pelo dono (impressão {impressao}, {} credencial(is) recifrada(s)).",
        t.recifradas
    );
    ok(json!({
        "ok": true, "chave": t.chave, "impressao": impressao, "recifradas": t.recifradas,
        "ilegiveis": t.ilegiveis, "envGravado": t.env_gravado,
    }))
}

async fn guia(State(site): State<SiteEstado>) -> Res {
    let servs = todos(
        col(&site, "ponteservidores")?
            .find(doc! { "ativo": true })
            .projection(doc! { "guildId": 1, "gm": 1 })
            .await,
    )
    .await?;
    let guilds: Vec<String> = servs.iter().map(|s| texto(s, "guildId")).collect();
    let acoes_gm: Vec<&str> = ACOES_USO
        .iter()
        .filter(|a| a.starts_with("gm_"))
        .copied()
        .collect();
    let conexoes = todos(col(&site, "ponteconexoesgm")?.find(doc! { "status": "ativa" }).projection(doc! { "guildId": 1, "nome": 1, "ultimoContatoEm": 1, "ultimoIp": 1, "versaoInclude": 1, "modoTesteInformado": 1, "ipsPermitidos": 1, "pausada": 1 }).await).await?;
    let pedidos = todos(col(&site, "pontepedidosgm")?.aggregate(vec![
        doc! { "$match": { "guildId": { "$in": &guilds } } },
        doc! { "$group": { "_id": { "guildId": "$guildId", "status": "$status" }, "total": { "$sum": 1 } } },
    ]).await).await?;
    let usos = col(&site, "ponteusos")?;
    let mut eventos: HashMap<String, Vec<Document>> = HashMap::new();
    for g in &guilds {
        let l = todos(usos.find(doc! { "guildId": g, "acao": { "$in": &acoes_gm } }).projection(doc! { "em": 1, "guildId": 1, "acao": 1, "contaId": 1, "nick": 1, "detalhes": 1 }).sort(doc! { "em": -1 }).limit(10).await).await?;
        eventos.insert(g.clone(), l);
    }
    let agora = agora_ms();
    let lista: Vec<Value> = servs
        .iter()
        .map(|s| {
            let g = texto(s, "guildId");
            let gm = s.get_document("gm").ok().cloned().unwrap_or_default();
            let daqui: Vec<&Document> = conexoes.iter().filter(|c| texto(c, "guildId") == g).collect();
            let contato = contato_mais_recente(&daqui);
            let lim = |k: &str, padrao: i64| gm.get(k).filter(|b| !matches!(b, Bson::Null)).map_or(json!(padrao), super::comum::json_de_bson);
            let ips_de = |c: &Document| c.get_array("ipsPermitidos").map(|l| l.len()).unwrap_or(0);
            let informado: Vec<Option<bool>> = daqui.iter().map(|c| c.get_bool("modoTesteInformado").ok()).collect();
            json!({
                "guildId": g, "nome": nome_guild(&site, &g),
                "pausado": gm.get_bool("pausado").unwrap_or(false),
                "modoTesteBot": gm.get_bool("modoTeste") != Ok(false),
                "permitirPermanente": gm.get_bool("permitirPermanente") != Ok(false),
                "limites": {
                    "maxBanDias": lim("maxBanDias", 90), "maxCadeiaMin": lim("maxCadeiaMin", 300), "maxAvisos": lim("maxAvisos", 3),
                    "permitirPermanente": gm.get("permitirPermanente").filter(|b| !matches!(b, Bson::Null)).map_or(json!(true), super::comum::json_de_bson),
                },
                "credenciais": daqui.len(),
                "semIp": daqui.iter().any(|c| ips_de(c) == 0),
                "pausadas": daqui.iter().filter(|c| c.get_bool("pausada").unwrap_or(false)).count(),
                "ultimoContatoEm": contato.map(super::data_iso),
                "online": contato.is_some_and(|c| agora - c < ONLINE_GM_MS),
                "versaoInclude": daqui.iter().map(|c| texto(c, "versaoInclude")).find(|v| !v.is_empty()).unwrap_or_default(),
                "modoTesteJogo": if informado.contains(&Some(true)) { json!(true) } else if informado.contains(&Some(false)) { json!(false) } else { Value::Null },
                "aplicadas": conta_por(&pedidos, &g, "aplicada"),
                "simuladas": conta_por(&pedidos, &g, "simulada"),
                "incertos": conta_por(&pedidos, &g, "incerto"),
                "conexoes": daqui.iter().map(|c| json!({
                    "id": texto(c, "_id"), "nome": campo(c, "nome"),
                    "ipsPermitidos": c.get_array("ipsPermitidos").map_or_else(|_| json!([]), |_| campo(c, "ipsPermitidos")),
                    "ultimoIp": texto(c, "ultimoIp"), "pausada": c.get_bool("pausada").unwrap_or(false),
                })).collect::<Vec<_>>(),
                "eventos": eventos.get(&g).map(|l| l.iter().map(|e| json!({
                    "em": campo(e, "em"), "acao": campo(e, "acao"), "contaId": texto(e, "contaId"), "nick": texto(e, "nick"),
                    "detalhes": e.get_document("detalhes").map_or_else(|_| json!({}), super::comum::json_de_doc),
                })).collect::<Vec<_>>()).unwrap_or_default(),
            })
        })
        .collect();
    ok(json!({
        "chaveMestra": althea_cifra::ChaveMestra::de_base64(&chave_env()).is_ok(),
        "versaoInclude": crate::ponte::eventos::VERSAO_INCLUDE_GM,
        "servidores": lista,
    }))
}

async fn nao_existe() -> Response {
    erro(404, "Rota não encontrada.")
}

/// As rotas do `/admin` (já com a porta: dono ou liberado, limite e CSRF).
pub fn rotas(site: SiteEstado) -> Router<SiteEstado> {
    let api = Router::new()
        .route("/csrf", get(csrf))
        .route("/servidores", get(servidores))
        .route("/status", get(status))
        .route("/esperando", get(esperando))
        .route("/esperando/limpar", post(limpar_fila))
        .route("/esperando/{id}/cancelar", post(cancelar))
        .route("/esperando/{id}/editar", get(ver_edicao))
        .route("/esperando/{id}/alvo/{alvo}", post(salvar_alvo))
        .route("/esperando/{id}/enviar", post(enviar))
        .route("/esperando/{id}/semjogo", post(sem_jogo))
        .route("/gamemode/incertos", get(incertos))
        .route("/gamemode/incertos/{id}", post(resolver_incerto))
        .route("/atividade", get(atividade))
        .route("/servidores/{guild}/desativar", post(desativar))
        .route("/servidores/{guild}/gamemode", post(controles_gm))
        .route("/uso", get(uso))
        .route("/codigos", get(codigos).post(criar_codigo))
        .route("/codigos/{id}/apagar", post(apagar_codigo))
        .route("/codigos/{id}/expirar", post(expirar_codigo))
        .route("/gamemode/conexoes", get(conexoes))
        .route("/gamemode/conexoes/{id}/revogar", post(revogar))
        .route("/gamemode/conexoes/{id}/nome", post(renomear))
        .route("/gamemode/conexoes/{id}/ips", post(ips))
        .route("/gamemode/conexoes/{id}/pausar", post(pausar_conexao))
        .route("/gamemode/pedidos", get(pedidos))
        .route("/gamemode/bans", get(bans))
        .route("/gamemode/bans/corrigir", post(corrigir_bans))
        .route("/acessos", get(ver_acessos).post(adicionar_acesso))
        .route("/acessos/{user}/remover", post(remover_acesso))
        .route("/bloqueios", get(ver_bloqueios).post(bloquear))
        .route("/bloqueios/{user}/remover", post(desbloquear))
        .route("/chave", get(chave))
        .route("/chave/trocar", post(trocar_chave))
        .route("/gamemode/guia", get(guia))
        .layer(axum::extract::DefaultBodyLimit::max(8 * 1024));
    // Rotas absolutas (o app junta com `merge`): `/admin` e `/admin/` abrem a página,
    // como no Express; o resto debaixo de `/admin` responde 404 depois da porta.
    Router::new()
        .route("/admin", get(pagina))
        .route("/admin/", get(pagina))
        .route("/admin/admin.js", get(script))
        .route("/admin/admin.css", get(estilo))
        .nest("/admin/api", api)
        .route("/admin/{*resto}", axum::routing::any(nao_existe))
        .layer(middleware::from_fn_with_state(site, porta))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn textos() {
        assert_eq!(descrever_punicao("cadeia", 30, 0), "cadeia 30 min");
        assert_eq!(descrever_punicao("ban", 0, 2), "ban permanente + 2 avisos");
        assert_eq!(descrever_punicao("ban", 1, 1), "ban 1 dia + 1 aviso");
        assert_eq!(descrever_punicao("ban", 7, 0), "ban 7 dias");
        assert_eq!(
            sem_prefixo("123: motivo fora da tabela"),
            "motivo fora da tabela"
        );
        assert_eq!(sem_dc("Cheat [DC]"), "Cheat");
        assert_eq!(sem_dc("Cheat [dc]  "), "Cheat");
        assert_eq!(limpar_nome("  Servidor #1 <b>ok</b>!  "), "Servidor 1 bokb");
        assert!(guild_valida("12345") && !guild_valida("12a45"));
        // base64 de 32 bytes: impressão de 8 letras.
        let chave = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert_eq!(impressao_da_chave(chave).len(), 8);
        assert_eq!(impressao_da_chave("curta"), "");
    }
}
