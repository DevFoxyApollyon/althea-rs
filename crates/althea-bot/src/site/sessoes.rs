//! Porta de `site/sessoes.js`. O cookie continua assinado e sem consulta ao banco a cada
//! pedido, mas carrega um identificador de sessão: a pessoa vê onde está logada e encerra
//! as outras sessões, e o responsável é avisado quando alguém da staff entra de um IP novo.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use axum::extract::{Extension, State};
use axum::{
    Json, Router,
    routing::{get, post},
};
use base64::Engine as _;
use futures_util::TryStreamExt as _;
use serde_json::{Value, json};

use super::sessao::DURACAO_SESSAO_MS;
use super::{CorpoJson, ErroHttp, Sid, SiteEstado, Usuario, data_iso};
use crate::estado::Dados;
use poise::serenity_prelude as serenity;

const ATUALIZAR_USO_A_CADA_MS: i64 = 10 * 60 * 1000;

/// Sessões encerradas ficam na memória (são poucas e vencem em 7 dias), para conferir cada
/// pedido sem ir ao banco.
#[derive(Debug, Default)]
pub struct Sessoes {
    encerradas: Mutex<HashSet<String>>,
    ultimo_uso: Mutex<HashMap<String, i64>>,
}

fn colecao(dados: &Dados) -> Option<mongodb::Collection<Document>> {
    dados.banco.secundaria("loginsites")
}

pub fn novo_sid() -> String {
    let mut bytes = [0u8; 12];
    rand::fill(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

impl Sessoes {
    fn encerradas(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.encerradas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn encerrada(&self, sid: &str) -> bool {
        !sid.is_empty() && self.encerradas().contains(sid)
    }

    /// Ao ligar: recupera do banco as sessões já encerradas que ainda não venceram.
    pub async fn carregar(&self, dados: &Dados) {
        let Some(col) = colecao(dados) else { return };
        let desde = DateTime::from_millis(DateTime::now().timestamp_millis() - DURACAO_SESSAO_MS);
        let lidas: Result<Vec<Document>, _> = match col
            .find(doc! { "encerradaEm": { "$ne": Bson::Null }, "em": { "$gte": desde } })
            .projection(doc! { "sid": 1 })
            .await
        {
            Ok(c) => c.try_collect().await,
            Err(e) => Err(e),
        };
        match lidas {
            Ok(docs) => {
                let mut e = self.encerradas();
                e.extend(
                    docs.iter()
                        .filter_map(|d| d.get_str("sid").ok().map(str::to_owned)),
                );
            }
            Err(erro) => {
                tracing::warn!("[Sessões] Não foi possível carregar as sessões encerradas: {erro}")
            }
        }
    }

    /// Anota de tempos em tempos que a sessão foi usada, sem gravar a cada pedido.
    pub fn marcar_uso(&self, dados: &Dados, sid: &str, agora: i64) {
        if sid.is_empty() {
            return;
        }
        {
            let mut uso = self
                .ultimo_uso
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if agora - uso.get(sid).copied().unwrap_or(0) < ATUALIZAR_USO_A_CADA_MS {
                return;
            }
            if uso.len() > 20000 {
                uso.clear();
            }
            uso.insert(sid.to_owned(), agora);
        }
        if let Some(col) = colecao(dados) {
            let sid = sid.to_owned();
            tokio::spawn(async move {
                let _ = col
                    .update_one(
                        doc! { "sid": sid },
                        doc! { "$set": { "vistaEm": DateTime::from_millis(agora) } },
                    )
                    .await;
            });
        }
    }

    async fn encerrar(&self, dados: &Dados, filtro: Document) -> mongodb::error::Result<usize> {
        let Some(col) = colecao(dados) else {
            return Ok(0);
        };
        let mut f = filtro;
        if !f.contains_key("sid") {
            f.insert("sid", doc! { "$ne": Bson::Null });
        }
        f.insert("encerradaEm", Bson::Null);
        let lista: Vec<Document> = col
            .find(f)
            .projection(doc! { "sid": 1 })
            .await?
            .try_collect()
            .await?;
        let sids: Vec<String> = lista
            .iter()
            .filter_map(|d| d.get_str("sid").ok().map(str::to_owned))
            .collect();
        self.encerradas().extend(sids.iter().cloned());
        if !sids.is_empty() {
            col.update_many(
                doc! { "sid": { "$in": &sids } },
                doc! { "$set": { "encerradaEm": DateTime::now() } },
            )
            .await?;
        }
        Ok(lista.len())
    }

    /// Ao sair da conta: a sessão deste aparelho deixa de valer mesmo com o cookie copiado.
    pub fn encerrar_sessao(&self, dados: &Dados, sid: Option<&str>) {
        let Some(sid) = sid.filter(|s| !s.is_empty()) else {
            return;
        };
        self.encerradas().insert(sid.to_owned());
        if let Some(col) = colecao(dados) {
            let sid = sid.to_owned();
            tokio::spawn(async move {
                let _ = col
                    .update_one(
                        doc! { "sid": sid },
                        doc! { "$set": { "encerradaEm": DateTime::now() } },
                    )
                    .await;
            });
        }
    }
}

/// Dados do login para o registro.
pub struct Login {
    pub usuario_id: String,
    pub nome: String,
    pub ip: String,
    pub agente: String,
    pub sid: String,
}

fn cortar(texto: &str, max: usize) -> String {
    texto.chars().take(max).collect()
}

/// `registrarLogin`: guarda o registro e diz se a conta entrou de um IP que nunca tinha
/// usado (só para quem já tinha outros logins). O registro nunca atrapalha o login.
pub async fn registrar_login(dados: &Dados, l: &Login) -> bool {
    let Some(col) = colecao(dados) else {
        return false;
    };
    let r: mongodb::error::Result<bool> = async {
        let anteriores: Vec<Document> = col
            .find(doc! { "usuarioId": &l.usuario_id })
            .projection(doc! { "ip": 1 })
            .limit(200)
            .await?
            .try_collect()
            .await?;
        let ip_novo = !anteriores.is_empty()
            && !l.ip.is_empty()
            && !anteriores
                .iter()
                .any(|d| d.get_str("ip").ok() == Some(l.ip.as_str()));
        let agora = DateTime::now();
        let novo = crate::retencao::marcado(
            doc! {
                "usuarioId": &l.usuario_id, "nome": cortar(&l.nome, 80), "ip": cortar(&l.ip, 45),
                "agente": cortar(&l.agente, 300), "em": agora,
                "sid": if l.sid.is_empty() { Bson::Null } else { Bson::String(l.sid.clone()) },
                "vistaEm": agora, "encerradaEm": Bson::Null, "ipNovo": ip_novo, "__v": 0,
            },
            "loginsites",
        );
        col.insert_one(novo).await?;
        Ok(ip_novo)
    }
    .await;
    r.unwrap_or_else(|erro| {
        tracing::warn!("[Sessões] Não foi possível registrar o login: {erro}");
        false
    })
}

/// Alguém da staff entrou de um IP novo: avisa os responsáveis de cada servidor.
pub async fn avisar_ip_novo(site: &super::Site, l: &Login) {
    let Ok(uid) = l.usuario_id.parse::<u64>() else {
        return;
    };
    for a in super::acesso::servidores_do_usuario(site, uid).await.iter() {
        if !a.papeis.staff {
            continue;
        }
        let gid = serenity::GuildId::new(a.guild_id);
        let Some(cargo) = a.config.cargos.responsavel_admin.filter(|c| *c != 0) else {
            continue;
        };
        let (nome_guild, responsaveis): (String, Vec<String>) = match site.cache.guild(gid) {
            Some(g) => (
                g.name.clone(),
                g.members
                    .values()
                    .filter(|m| m.roles.iter().any(|r| r.get() == cargo) && m.user.id.get() != uid)
                    .map(|m| m.user.id.to_string())
                    .collect(),
            ),
            None => continue,
        };
        let quem = if l.nome.is_empty() {
            "Alguém da staff"
        } else {
            l.nome.as_str()
        };
        super::push::enviar_push(
            site.dados,
            &responsaveis,
            "Login de um IP novo",
            &format!("{quem} entrou no site de um IP que nunca tinha usado ({nome_guild})."),
            "/#/logins",
            &format!("login-{}", l.usuario_id),
        )
        .await;
    }
}

async fn listar(
    State(site): State<SiteEstado>,
    Extension(usuario): Extension<Usuario>,
    Extension(Sid(sid)): Extension<Sid>,
) -> Result<Json<Value>, ErroHttp> {
    let col = colecao(site.dados).ok_or_else(ErroHttp::interno)?;
    let desde = DateTime::from_millis(DateTime::now().timestamp_millis() - DURACAO_SESSAO_MS);
    let lista: Vec<Document> = col
        .find(doc! {
            "usuarioId": &usuario.id, "sid": { "$ne": Bson::Null }, "encerradaEm": Bson::Null,
            "em": { "$gte": desde },
        })
        .sort(doc! { "em": -1 })
        .limit(30)
        .await
        .map_err(ErroHttp::de)?
        .try_collect()
        .await
        .map_err(ErroHttp::de)?;
    let data = |d: &Document, k: &str| {
        d.get_datetime(k)
            .ok()
            .map(|t| data_iso(t.timestamp_millis()))
    };
    let sessoes: Vec<Value> = lista
        .iter()
        .filter(|d| !site.sessoes.encerrada(d.get_str("sid").unwrap_or_default()))
        .map(|d| {
            let em = data(d, "em");
            json!({
                "id": d.get_object_id("_id").map(|o| o.to_hex()).unwrap_or_default(),
                "atual": sid.is_some() && d.get_str("sid").ok() == sid.as_deref(),
                "ip": d.get_str("ip").unwrap_or_default(),
                "agente": d.get_str("agente").unwrap_or_default(),
                "em": em,
                "vistaEm": data(d, "vistaEm").or_else(|| em.clone()),
                "ipNovo": d.get_bool("ipNovo").unwrap_or(false),
            })
        })
        .collect();
    // Login feito antes do identificador não aparece na lista.
    Ok(Json(
        json!({ "sessoes": sessoes, "semIdentificador": sid.is_none() }),
    ))
}

async fn encerrar(
    State(site): State<SiteEstado>,
    Extension(usuario): Extension<Usuario>,
    Extension(Sid(sid)): Extension<Sid>,
    CorpoJson(corpo): CorpoJson,
) -> Result<Json<Value>, ErroHttp> {
    if corpo.get("outras") == Some(&Value::Bool(true)) {
        let mut filtro = doc! { "usuarioId": &usuario.id };
        if let Some(sid) = &sid {
            filtro.insert("sid", doc! { "$nin": [sid, Bson::Null] });
        }
        let total = site
            .sessoes
            .encerrar(site.dados, filtro)
            .await
            .map_err(ErroHttp::de)?;
        let mensagem = if total > 0 {
            format!("{total} sessão(ões) encerrada(s). Só este aparelho continua logado.")
        } else {
            "Não havia outra sessão aberta.".to_owned()
        };
        return Ok(Json(json!({ "ok": true, "mensagem": mensagem })));
    }
    let id = match corpo.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => String::new(),
    };
    let valido = id.len() == 24
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let Some(oid) = valido.then(|| ObjectId::parse_str(&id).ok()).flatten() else {
        return Err(ErroHttp::novo(400, "Sessão inválida."));
    };
    let total = site
        .sessoes
        .encerrar(site.dados, doc! { "_id": oid, "usuarioId": &usuario.id })
        .await
        .map_err(ErroHttp::de)?;
    if total == 0 {
        return Err(ErroHttp::novo(404, "Esta sessão já foi encerrada."));
    }
    Ok(Json(
        json!({ "ok": true, "mensagem": "Sessão encerrada. Aquele aparelho precisa entrar de novo." }),
    ))
}

/// `registrarRotasDeSessoes`.
pub fn rotas() -> Router<SiteEstado> {
    Router::new().route("/sessoes", get(listar)).route(
        "/sessoes/encerrar",
        post(encerrar).layer(axum::extract::DefaultBodyLimit::max(4 * 1024)),
    )
}
