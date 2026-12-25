//! Porta de `site/servidor.js` (etapa 8): cabeçalhos de segurança, sessão, proteção contra
//! enxurrada, checagem de origem, limites, login pelo Discord, `/api/site`, a guarda das
//! rotas `/api` e as telas (com o endereço dos arquivos mudando a cada versão).
//!
//! O site só liga com `SITE_URL`, `CLIENT_ID`, `CLIENT_SECRET` e `SESSION_SECRET`. Sem
//! eles, só as telas e a API da gamemode respondem.

pub mod acesso;
pub mod acesso_admin;
pub mod categorias;
pub mod chat;
pub mod comum;
pub mod denuncias;
pub mod eventos;
pub mod extras;
pub mod gestao;
pub mod interacao;
pub mod painel_bot;
pub mod ponte_admin;
pub mod protecao;
pub mod push;
pub mod sessao;
pub mod sessoes;
pub mod staff;
pub mod teste;
#[cfg(test)]
mod testes_http;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequest, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Map, Value, json};
use tower::ServiceExt as _;
use tower_http::services::ServeDir;

use crate::estado::Dados;
use protecao::{Limitador, Protecao, Recusa};
use sessao::{COOKIE_ESTADO, COOKIE_SESSAO, DURACAO_ESTADO_MS, DURACAO_SESSAO_MS};

const DISCORD_API: &str = "https://discord.com/api/v10";
const VARIAVEIS: [&str; 4] = ["SITE_URL", "CLIENT_ID", "CLIENT_SECRET", "SESSION_SECRET"];
/// O servidor oculto nunca é exposto (`SERVIDOR_OCULTO_VISAO_ADMIN`).
pub const SERVIDOR_OCULTO: u64 = 1_248_334_449_507_041_330;

// ---------- configuração ----------

#[derive(Debug, Clone)]
pub struct ConfigSite {
    pub origem: String,
    pub seguro: bool,
    pub client_id: String,
    pub client_secret: String,
    pub segredo: String,
}

/// `lerConfigDoSite`: `Ok(None)` sem nenhuma das variáveis (desligado de propósito);
/// `Err(faltando)` com só algumas ou inválidas.
pub fn ler_config(env: impl Fn(&str) -> Option<String>) -> Result<Option<ConfigSite>, Vec<String>> {
    let valor = |n: &str| {
        env(n)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let faltando: Vec<String> = VARIAVEIS
        .iter()
        .filter(|n| valor(n).is_none())
        .map(|n| (*n).to_owned())
        .collect();
    if faltando.len() == VARIAVEIS.len() {
        return Ok(None);
    }
    if !faltando.is_empty() {
        return Err(faltando);
    }
    let get = |n: &str| valor(n).unwrap_or_default();
    let Ok(url) = url::Url::parse(&get("SITE_URL")) else {
        return Err(vec!["SITE_URL (endereço inválido)".into()]);
    };
    let segredo = get("SESSION_SECRET");
    if segredo.encode_utf16().count() < 32 {
        return Err(vec!["SESSION_SECRET (use pelo menos 32 caracteres)".into()]);
    }
    Ok(Some(ConfigSite {
        origem: url.origin().ascii_serialization(),
        seguro: url.scheme() == "https",
        client_id: get("CLIENT_ID"),
        client_secret: get("CLIENT_SECRET"),
        segredo,
    }))
}

// ---------- estado ----------

pub struct Site {
    pub config: Option<ConfigSite>,
    pub dados: &'static Dados,
    pub cache: Arc<serenity::Cache>,
    pub http: Arc<serenity::Http>,
    pub protecao: Arc<Protecao>,
    pub sessoes: sessoes::Sessoes,
    limite_api: Limitador,
    limite_login: Limitador,
    /// Muda a cada vez que o bot liga; entra no endereço dos arquivos do site.
    #[allow(dead_code, reason = "usado pelas rotas das próximas partes da etapa 8")]
    pub versao: String,
    pasta: Option<PathBuf>,
    pagina_inicial: Option<String>,
    proxies_extras: String,
}

pub type SiteEstado = Arc<Site>;

fn agora() -> i64 {
    althea_mongo::bson::DateTime::now().timestamp_millis()
}

/// `Date.now().toString(36)`.
fn base36(mut n: u64) -> String {
    const DIGITOS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut s = Vec::new();
    loop {
        s.push(DIGITOS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// A página inicial com os arquivos no endereço da versão e o aviso de módulos
/// (`modulepreload`: o navegador baixa todos de uma vez, em paralelo).
pub fn montar_pagina_inicial(html: &str, modulos: &[String], versao: &str) -> String {
    static CSS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"/estilo\.css(\?v=\d+)?").expect("regex"));
    static APP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"/app\.js(\?v=\d+)?").expect("regex"));
    let html = CSS.replace_all(html, format!("/v/{versao}/estilo.css").as_str());
    let html = APP.replace_all(&html, format!("/v/{versao}/app.js").as_str());
    let links: Vec<String> = modulos
        .iter()
        .map(|nome| format!("  <link rel=\"modulepreload\" href=\"/v/{versao}/js/{nome}\">"))
        .collect();
    html.replacen(
        "</head>",
        &format!(
            "  <link rel=\"preconnect\" href=\"https://cdn.discordapp.com\" crossorigin>\n{}\n</head>",
            links.join("\n")
        ),
        1,
    )
}

fn ler_pagina_inicial(pasta: &Path, versao: &str) -> Option<String> {
    let html = std::fs::read_to_string(pasta.join("index.html")).ok()?;
    let mut modulos: Vec<String> = std::fs::read_dir(pasta.join("js"))
        .map(|l| {
            l.filter_map(Result::ok)
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.ends_with(".js") && n != "tema-estatico.js")
                .collect()
        })
        .unwrap_or_default();
    modulos.sort();
    Some(montar_pagina_inicial(&html, &modulos, versao))
}

impl Site {
    pub fn new(
        config: Option<ConfigSite>,
        dados: &'static Dados,
        cache: Arc<serenity::Cache>,
        http: Arc<serenity::Http>,
        pasta: Option<PathBuf>,
    ) -> Self {
        let versao = base36(u64::try_from(agora()).unwrap_or(0));
        let pagina_inicial = pasta
            .as_deref()
            .and_then(|p| ler_pagina_inicial(p, &versao));
        Self {
            config,
            dados,
            cache,
            http,
            protecao: Arc::new(Protecao::new(protecao::PADRAO)),
            sessoes: sessoes::Sessoes::default(),
            limite_api: Limitador::new(300, 60 * 1000),
            limite_login: Limitador::new(20, 60 * 1000),
            versao,
            pasta,
            pagina_inicial,
            proxies_extras: std::env::var("SITE_PROXIES_CONFIAVEIS").unwrap_or_default(),
        }
    }
}

/// Liga o que o site precisa em segundo plano: sessões encerradas e a limpeza da proteção.
pub fn iniciar(site: &SiteEstado) {
    let s = Arc::clone(site);
    tokio::spawn(async move { s.sessoes.carregar(s.dados).await });
    eventos::iniciar(site.dados);
    push::iniciar(site.dados);
    chat::iniciar(site.dados);
    let p = Arc::clone(&site.protecao);
    tokio::spawn(async move {
        let mut intervalo = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
        intervalo.tick().await;
        loop {
            intervalo.tick().await;
            p.limpar(agora());
        }
    });
}

// ---------- erros e extratores ----------

/// `ErroHttp`: responde `{ erro }` com o status. 500 não mostra o detalhe.
#[derive(Debug)]
pub struct ErroHttp {
    pub status: StatusCode,
    pub mensagem: String,
}

impl ErroHttp {
    pub fn novo(status: u16, mensagem: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            mensagem: mensagem.into(),
        }
    }

    pub fn interno() -> Self {
        Self::novo(500, "")
    }

    pub fn de(erro: impl std::fmt::Display) -> Self {
        tracing::error!("Erro no site: {erro}");
        Self::interno()
    }
}

impl IntoResponse for ErroHttp {
    fn into_response(self) -> Response {
        let mensagem = if self.status == StatusCode::INTERNAL_SERVER_ERROR {
            "Erro interno. Tente novamente em instantes.".to_owned()
        } else {
            self.mensagem
        };
        (self.status, Json(json!({ "erro": mensagem }))).into_response()
    }
}

/// Corpo JSON (`express.json`): grande demais é 413, malformado é 400. Sem corpo, `{}`.
pub struct CorpoJson(pub Value);

impl<S: Send + Sync> FromRequest<S> for CorpoJson {
    type Rejection = ErroHttp;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let json = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.to_ascii_lowercase().starts_with("application/json"));
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| {
                if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ErroHttp::novo(413, "O arquivo enviado é grande demais.")
                } else {
                    ErroHttp::novo(400, "Corpo da requisição inválido.")
                }
            })?;
        if !json || bytes.is_empty() {
            return Ok(Self(Value::Object(Map::new())));
        }
        serde_json::from_slice(&bytes)
            .map(Self)
            .map_err(|e| ErroHttp::novo(400, format!("JSON inválido: {e}")))
    }
}

/// Quem está logado (`req.usuario`).
#[derive(Debug, Clone)]
pub struct Usuario {
    pub id: String,
    #[allow(dead_code, reason = "usado pelas rotas das próximas partes da etapa 8")]
    pub nome: String,
    #[allow(dead_code, reason = "usado pelas rotas das próximas partes da etapa 8")]
    pub avatar: Option<String>,
}

/// O identificador da sessão (`req.sid`).
#[derive(Debug, Clone)]
pub struct Sid(pub Option<String>);

/// O IP de quem pediu (`ipDoCliente`).
#[derive(Debug, Clone)]
pub struct Ip(pub String);

/// `Date` no JSON do Express: `2024-01-01T00:00:00.000Z`.
/// `new Date(texto)` para datas ISO (com ou sem hora). Inválida: `None`.
pub fn ler_data_iso(t: &str) -> Option<i64> {
    let t = t.trim();
    if let Ok(d) = althea_mongo::bson::DateTime::parse_rfc3339_str(t) {
        return Some(d.timestamp_millis());
    }
    if t.len() == 10 {
        return althea_mongo::bson::DateTime::parse_rfc3339_str(format!("{t}T00:00:00Z"))
            .ok()
            .map(|d| d.timestamp_millis());
    }
    None
}

pub fn data_iso(ms: i64) -> String {
    let dias = ms.div_euclid(86_400_000);
    let resto = ms.rem_euclid(86_400_000);
    let (ano, mes, dia) = crate::retencao::civil(dias);
    let s = resto / 1000;
    format!(
        "{ano:04}-{mes:02}-{dia:02}T{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60,
        resto % 1000
    )
}

// ---------- porta de entrada (cabeçalhos, sessão, proteção, origem, limites) ----------

fn cabecalhos_de_seguranca(h: &mut HeaderMap, seguro: bool) {
    let mut por = |nome: &'static str, valor: &str| {
        if let Ok(v) = HeaderValue::from_str(valor) {
            h.insert(nome, v);
        }
    };
    por("x-content-type-options", "nosniff");
    por("x-frame-options", "DENY");
    por("referrer-policy", "same-origin");
    por("cross-origin-opener-policy", "same-origin");
    por("cross-origin-resource-policy", "same-origin");
    // O site não usa câmera, microfone, localização nem pagamentos.
    por(
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    );
    // Em HTTPS, o navegador passa a recusar qualquer acesso sem criptografia.
    if seguro {
        por(
            "strict-transport-security",
            "max-age=15552000; includeSubDomains",
        );
    }
    por(
        "content-security-policy",
        &[
            "default-src 'self'",
            "img-src 'self' https://cdn.discordapp.com https://media.discordapp.net https://i.ytimg.com data: blob:",
            // Vídeos do YouTube tocam dentro da conversa, pelo domínio sem cookies.
            "frame-src https://www.youtube-nocookie.com",
            // blob: é a prévia local do arquivo escolhido, antes do envio.
            "media-src 'self' https://cdn.discordapp.com https://media.discordapp.net blob:",
            "style-src 'self'",
            "script-src 'self'",
            "connect-src 'self'",
            // O service worker recebe as notificações com o site fechado.
            "worker-src 'self'",
            "manifest-src 'self'",
            "object-src 'none'",
            "frame-ancestors 'none'",
            "base-uri 'none'",
            "form-action 'self'",
        ]
        .join("; "),
    );
}

fn cookie_do_pedido(h: &HeaderMap, nome: &str) -> Option<String> {
    let todos: Vec<&str> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    sessao::ler_cookies(&todos.join("; ")).remove(nome)
}

fn caminho_comeca(caminho: &str, prefixo: &str) -> bool {
    caminho == prefixo || caminho.starts_with(&format!("{prefixo}/"))
}

async fn porta(State(site): State<SiteEstado>, mut req: Request, next: Next) -> Response {
    let seguro = site.config.as_ref().is_some_and(|c| c.seguro);
    let mut resposta = entrada(&site, &mut req, next).await;
    cabecalhos_de_seguranca(resposta.headers_mut(), seguro);
    resposta
}

async fn entrada(site: &SiteEstado, req: &mut Request, next: Next) -> Response {
    let instante = agora();
    let caminho = req.uri().path().to_owned();
    let h = req.headers().clone();
    let texto = |n: &str| h.get(n).and_then(|v| v.to_str().ok()).map(str::to_owned);

    // Sessão (cookie assinado). Encerrada em outro aparelho deixa de valer na hora.
    let mut usuario = None;
    let mut sid = None;
    if let Some(config) = &site.config
        && let Some(s) = sessao::ler_token(
            cookie_do_pedido(&h, COOKIE_SESSAO).as_deref(),
            &config.segredo,
            instante,
        )
    {
        let sid_lido = s.get("sid").and_then(Value::as_str).map(str::to_owned);
        if !sid_lido
            .as_deref()
            .is_some_and(|x| site.sessoes.encerrada(x))
        {
            let campo = |k: &str| s.get(k).and_then(Value::as_str).map(str::to_owned);
            usuario = campo("id").map(|id| Usuario {
                id,
                nome: campo("nome").unwrap_or_default(),
                avatar: campo("avatar"),
            });
            if usuario.is_some() {
                sid = sid_lido;
            }
        }
    }
    if let Some(s) = &sid {
        site.sessoes.marcar_uso(site.dados, s, instante);
    }

    // Proteção contra enxurrada de acessos: antes de qualquer rota.
    let socket = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    let conexao = protecao::ip_da_conexao(socket, texto("x-forwarded-for").as_deref());
    let ip = protecao::ip_do_cliente(
        &conexao,
        texto("cf-connecting-ip").as_deref(),
        &site.proxies_extras,
    );
    let endereco = req.uri().path_and_query().map_or(0, |p| p.as_str().len());
    if !protecao::METODOS.contains(&req.method().as_str())
        || endereco > site.protecao.config().tamanho_maximo_do_endereco
    {
        site.protecao.contar_recusa();
        return StatusCode::BAD_REQUEST.into_response();
    }
    let tempo_real = texto("accept").is_some_and(|a| a.contains("text/event-stream"));
    let aberto = match site
        .protecao
        .avaliar(&ip, usuario.is_some(), tempo_real, instante)
    {
        Ok(a) => a,
        Err(Recusa::Sim { status, esperar_ms }) => {
            site.protecao.contar_recusa();
            let mut r = ErroHttp::novo(
                status,
                if status == 503 {
                    "O site está sobrecarregado. Tente de novo em instantes."
                } else {
                    "Muitos acessos em pouco tempo. Aguarde um pouco e tente de novo."
                },
            )
            .into_response();
            let espera = ((esperar_ms + 999) / 1000).max(1).to_string();
            for (n, v) in [
                ("retry-after", espera.as_str()),
                ("cache-control", "no-store"),
                ("connection", "close"),
            ] {
                if let Ok(v) = HeaderValue::from_str(v) {
                    r.headers_mut().insert(n, v);
                }
            }
            return r;
        }
    };

    // A API da gamemode não manda Origin nem usa a sessão do site (autentica por HMAC).
    let da_gamemode = caminho_comeca(&caminho, "/ponte/gm/v1") || caminho == "/saude";
    if let Some(config) = site.config.as_ref().filter(|_| !da_gamemode) {
        // Requisições que alteram dados só são aceitas quando partem do próprio site.
        if ![Method::GET, Method::HEAD, Method::OPTIONS].contains(req.method())
            && texto("origin").as_deref() != Some(config.origem.as_str())
        {
            return ErroHttp::novo(403, "Origem da requisição não permitida.").into_response();
        }
        // Freio geral contra abuso: por pessoa logada ou, sem login, por IP.
        if caminho_comeca(&caminho, "/api") {
            let chave = usuario
                .as_ref()
                .map_or_else(|| format!("ip:{ip}"), |u| u.id.clone());
            if !site.limite_api.pode(&chave, instante) {
                return ErroHttp::novo(
                    429,
                    "Muitas requisições em pouco tempo. Aguarde um minuto.",
                )
                .into_response();
            }
        }
        if caminho_comeca(&caminho, "/auth")
            && !site.limite_login.pode(&format!("ip:{ip}"), instante)
        {
            return ErroHttp::novo(429, "Muitas tentativas de login. Aguarde um minuto.")
                .into_response();
        }
        // Bloqueado pelo dono do bot depois de entrar: a sessão é encerrada e nada responde.
        if (caminho_comeca(&caminho, "/api") && caminho != "/api/site")
            || caminho_comeca(&caminho, "/admin")
        {
            let bloqueado = match &usuario {
                Some(u) => {
                    crate::bloqueio::esta_bloqueado(&site.dados.banco, u.id.parse().unwrap_or(0))
                        .await
                }
                None => false,
            };
            if bloqueado {
                site.sessoes.encerrar_sessao(site.dados, sid.as_deref());
                let mut r =
                    ErroHttp::novo(403, "Você está bloqueado no bot e não pode usar o site.")
                        .into_response();
                if let Ok(v) = HeaderValue::from_str(&sessao::apagar_cookie(COOKIE_SESSAO)) {
                    r.headers_mut().append(header::SET_COOKIE, v);
                }
                return r;
            }
        }
    }

    req.extensions_mut()
        .insert(althea_api::IpCliente(ip.clone()));
    req.extensions_mut().insert(Ip(ip));
    req.extensions_mut().insert(Sid(sid));
    if let Some(u) = usuario {
        req.extensions_mut().insert(u);
    }
    let resposta = next
        .run(std::mem::replace(req, Request::new(Body::empty())))
        .await;
    if !tempo_real {
        drop(aberto);
        return resposta;
    }
    // Tempo real: conta como aberto até a conexão fechar.
    let (partes, corpo) = resposta.into_parts();
    let corpo = corpo.into_data_stream().map(move |pedaco| {
        let _ = &aberto;
        pedaco
    });
    Response::from_parts(partes, Body::from_stream(corpo))
}

// ---------- login pelo Discord ----------

fn redirecionar(destino: &str, cookies: &[String]) -> Response {
    let mut r = (StatusCode::FOUND, [(header::LOCATION, destino.to_owned())]).into_response();
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

#[derive(serde::Deserialize)]
struct Destino {
    destino: Option<String>,
}

async fn entrar(State(site): State<SiteEstado>, Query(q): Query<Destino>) -> Response {
    let Some(config) = &site.config else {
        return ErroHttp::novo(404, "Rota não encontrada.").into_response();
    };
    let mut bytes = [0u8; 24];
    rand::fill(&mut bytes);
    let estado = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
    // Volta ao painel do dono depois do login. Só /admin é aceito (nada de redirecionamento aberto).
    let mut dados = Map::new();
    dados.insert("estado".into(), Value::from(estado.clone()));
    if q.destino.as_deref() == Some("/admin") {
        dados.insert("destino".into(), Value::from("/admin"));
    }
    let instante = agora();
    let token = sessao::criar_token(dados, &config.segredo, DURACAO_ESTADO_MS, instante);
    let mut destino =
        url::Url::parse("https://discord.com/oauth2/authorize").unwrap_or_else(|_| unreachable!());
    destino
        .query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("response_type", "code")
        .append_pair("scope", "identify")
        .append_pair("redirect_uri", &format!("{}/auth/retorno", config.origem))
        .append_pair("state", &estado)
        .append_pair("prompt", "none");
    redirecionar(
        destino.as_str(),
        &[sessao::cookie(
            COOKIE_ESTADO,
            &token,
            config.seguro,
            DURACAO_ESTADO_MS,
            instante,
        )],
    )
}

/// `trocarCodigoPorUsuario`: o token do Discord não é guardado; só serve para descobrir
/// quem entrou.
async fn trocar_codigo(site: &Site, config: &ConfigSite, codigo: &str) -> Result<Value, String> {
    let resposta = site
        .dados
        .http
        .post(format!("{DISCORD_API}/oauth2/token"))
        .form(&[
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.as_str()),
            ("grant_type", "authorization_code"),
            ("code", codigo),
            ("redirect_uri", &format!("{}/auth/retorno", config.origem)),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resposta.status().is_success() {
        return Err(format!(
            "Discord recusou o código de login ({}).",
            resposta.status().as_u16()
        ));
    }
    let token: Value = resposta.json().await.map_err(|e| e.to_string())?;
    let acesso = token
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let perfil = site
        .dados
        .http
        .get(format!("{DISCORD_API}/users/@me"))
        .bearer_auth(acesso)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !perfil.status().is_success() {
        return Err(format!(
            "Não foi possível ler o perfil do Discord ({}).",
            perfil.status().as_u16()
        ));
    }
    perfil.json().await.map_err(|e| e.to_string())
}

#[derive(serde::Deserialize)]
struct Retorno {
    code: Option<String>,
    state: Option<String>,
}

async fn retorno(
    State(site): State<SiteEstado>,
    axum::extract::Extension(Ip(ip)): axum::extract::Extension<Ip>,
    headers: HeaderMap,
    Query(q): Query<Retorno>,
) -> Response {
    let Some(config) = site.config.clone() else {
        return ErroHttp::novo(404, "Rota não encontrada.").into_response();
    };
    let instante = agora();
    let guardado = sessao::ler_token(
        cookie_do_pedido(&headers, COOKIE_ESTADO).as_deref(),
        &config.segredo,
        instante,
    );
    let limpar = sessao::apagar_cookie(COOKIE_ESTADO);
    let estado_guardado = guardado
        .as_ref()
        .and_then(|g| g.get("estado"))
        .and_then(Value::as_str);
    let (Some(codigo), Some(estado)) = (q.code.filter(|c| !c.is_empty()), q.state) else {
        return redirecionar("/?erro=login", &[limpar]);
    };
    if estado_guardado != Some(estado.as_str()) {
        return redirecionar("/?erro=login", &[limpar]);
    }
    let perfil = match trocar_codigo(&site, &config, &codigo).await {
        Ok(p) => p,
        Err(erro) => {
            tracing::warn!("Login pelo site falhou: {erro}");
            return redirecionar("/?erro=login", &[limpar]);
        }
    };
    let campo = |k: &str| {
        perfil
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let Some(id) = campo("id") else {
        tracing::warn!("Login pelo site falhou: perfil sem id");
        return redirecionar("/?erro=login", &[limpar]);
    };
    // Bloqueado pelo dono do bot: não entra no site.
    if crate::bloqueio::esta_bloqueado(&site.dados.banco, id.parse().unwrap_or(0)).await {
        return redirecionar("/?erro=bloqueado", &[limpar]);
    }
    let avatar = campo("avatar")
        .map(|a| format!("https://cdn.discordapp.com/avatars/{id}/{a}.webp?size=64"));
    let nome = campo("global_name")
        .or_else(|| campo("username"))
        .unwrap_or_default();
    let sid = sessoes::novo_sid();
    let mut dados = Map::new();
    dados.insert("id".into(), Value::from(id.clone()));
    dados.insert("nome".into(), Value::from(nome.clone()));
    dados.insert("avatar".into(), avatar.map_or(Value::Null, Value::from));
    dados.insert("sid".into(), Value::from(sid.clone()));
    let token = sessao::criar_token(dados, &config.segredo, DURACAO_SESSAO_MS, instante);
    // Registro de logins, visível ao responsável.
    let login = sessoes::Login {
        usuario_id: id,
        nome,
        ip,
        agente: headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned(),
        sid,
    };
    let site_login = site.clone();
    tokio::spawn(async move {
        // O aviso de IP novo aos responsáveis vai pelas notificações do navegador (push).
        if sessoes::registrar_login(site_login.dados, &login).await {
            sessoes::avisar_ip_novo(&site_login, &login).await;
        }
    });
    let destino = if guardado
        .as_ref()
        .and_then(|g| g.get("destino"))
        .and_then(Value::as_str)
        == Some("/admin")
    {
        "/admin"
    } else {
        "/"
    };
    redirecionar(
        destino,
        &[
            limpar,
            sessao::cookie(
                COOKIE_SESSAO,
                &token,
                config.seguro,
                DURACAO_SESSAO_MS,
                instante,
            ),
        ],
    )
}

async fn sair(
    State(site): State<SiteEstado>,
    axum::extract::Extension(Sid(sid)): axum::extract::Extension<Sid>,
) -> Response {
    site.sessoes.encerrar_sessao(site.dados, sid.as_deref());
    let mut r = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&sessao::apagar_cookie(COOKIE_SESSAO)) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    r
}

/// `infoPublicaDoSite`: nome e ícone mostrados antes do login.
pub fn info_publica(cache: &serenity::Cache, guild_principal: Option<u64>) -> Value {
    let mut ids: Vec<serenity::GuildId> = guild_principal
        .map(serenity::GuildId::new)
        .into_iter()
        .collect();
    let mut outros = cache.guilds();
    outros.sort();
    ids.extend(outros);
    for id in ids.into_iter().filter(|g| g.get() != SERVIDOR_OCULTO) {
        if let Some(g) = cache.guild(id) {
            let icone = g.icon_url().map(|u| format!("{u}?size=128"));
            return json!({ "nome": g.name, "icone": icone });
        }
    }
    json!({ "nome": "Denúncias", "icone": Value::Null })
}

async fn api_site(State(site): State<SiteEstado>) -> Json<Value> {
    let principal = std::env::var("GUILD_ID")
        .ok()
        .and_then(|g| g.trim().parse().ok());
    Json(info_publica(&site.cache, principal))
}

/// A guarda das rotas `/api`: precisa estar logado, e nada fica em cache.
async fn guarda_da_api(State(site): State<SiteEstado>, req: Request, next: Next) -> Response {
    if req.extensions().get::<Usuario>().is_none() {
        return ErroHttp::novo(401, "Entre com sua conta do Discord para continuar.")
            .into_response();
    }
    // Categorias salvas pelo responsável precisam estar em memória.
    categorias::garantir(site.dados).await;
    let pedido = acesso::Pedido {
        metodo: req.method().as_str().to_owned(),
        caminho: req.uri().path().to_owned(),
    };
    // Toda alteração feita pelo dono do bot vai para a auditoria (sem o corpo do pedido,
    // que pode ter texto livre: fica o método, a rota, o servidor e o resultado).
    let auditar = req
        .extensions()
        .get::<Usuario>()
        .and_then(|u| u.id.parse::<u64>().ok())
        .filter(|id| crate::bloqueio::eh_dono(*id))
        .filter(|_| ["POST", "PUT", "PATCH", "DELETE"].contains(&pedido.metodo.as_str()))
        .map(|id| (id, guild_da_query(req.uri().query())));
    let (metodo, caminho) = (pedido.metodo.clone(), pedido.caminho.clone());
    let mut r = acesso::PEDIDO.scope(pedido, next.run(req)).await;
    if let Some((dono, guild_id)) = auditar {
        let resultado = r.status().as_u16().to_string();
        let dados = site.dados;
        tokio::spawn(async move {
            crate::dono::auditar(
                dados,
                crate::dono::Registro {
                    usuario: dono,
                    origem: "site",
                    operacao: metodo,
                    recurso: caminho,
                    guild_id,
                    resultado,
                    detalhes: althea_mongo::bson::doc! {},
                },
            )
            .await;
        });
    }
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// O `guildId` da query, se veio (só dígitos).
fn guild_da_query(query: Option<&str>) -> Option<String> {
    query?
        .split('&')
        .filter_map(|par| par.split_once('='))
        .find(|(k, _)| *k == "guildId")
        .map(|(_, v)| v.to_owned())
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

async fn api_nao_encontrada() -> ErroHttp {
    ErroHttp::novo(404, "Rota não encontrada.")
}

// ---------- telas ----------

async fn pagina_inicial(State(site): State<SiteEstado>) -> Response {
    match &site.pagina_inicial {
        Some(html) => (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            ],
            html.clone(),
        )
            .into_response(),
        None => ErroHttp::novo(404, "Rota não encontrada.").into_response(),
    }
}

/// Site novo em Svelte (web/app, build em web/public/novo), aberto em /novo/ enquanto as telas
/// passam do site antigo para os componentes. O endereço sem barra vai para o com barra.
async fn pagina_nova(State(site): State<SiteEstado>, req: Request) -> Response {
    if req.uri().path() == "/novo" {
        return axum::response::Redirect::permanent("/novo/").into_response();
    }
    let Some(pasta) = &site.pasta else {
        return ErroHttp::novo(404, "Rota não encontrada.").into_response();
    };
    match tokio::fs::read(pasta.join("novo").join("index.html")).await {
        Ok(html) => (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            ],
            html,
        )
            .into_response(),
        Err(_) => ErroHttp::novo(404, "Rota não encontrada.").into_response(),
    }
}

async fn servir(pasta: &Path, uri: Uri, req: Request) -> Response {
    let mut req = req;
    *req.uri_mut() = uri;
    match ServeDir::new(pasta)
        .append_index_html_on_directories(false)
        .oneshot(req)
        .await
    {
        Ok(r) => r.map(Body::new),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Os arquivos de uma versão nunca mudam: podem ficar guardados por um ano.
async fn arquivo_da_versao(State(site): State<SiteEstado>, req: Request) -> Response {
    let Some(pasta) = &site.pasta else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let caminho = req.uri().path();
    // /v/<versão>/resto → /resto
    let resto = caminho.splitn(4, '/').nth(3).unwrap_or_default();
    let Ok(uri) = format!("/{resto}").parse::<Uri>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut r = servir(pasta, uri, req).await;
    if r.status().is_success() {
        r.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    r
}

/// O restante (logo, políticas, service worker) continua no endereço de sempre.
async fn arquivo_comum(State(site): State<SiteEstado>, req: Request) -> Response {
    let Some(pasta) = &site.pasta else {
        return ErroHttp::novo(404, "Rota não encontrada.").into_response();
    };
    let caminho = req.uri().path().to_ascii_lowercase();
    let uri = req.uri().clone();
    let mut r = servir(pasta, uri, req).await;
    if r.status().is_success() {
        let cache = if caminho.ends_with(".html") || caminho.ends_with("sw.js") {
            "no-store"
        } else if caminho.starts_with("/novo/assets/") {
            // O build do site novo põe o hash do conteúdo no nome: nunca muda.
            "public, max-age=31536000, immutable"
        } else if [".png", ".jpg", ".jpeg", ".webp", ".svg", ".ico"]
            .iter()
            .any(|e| caminho.ends_with(e))
        {
            // A logo quase nunca muda: fica guardada por um dia.
            "public, max-age=86400"
        } else {
            "public, max-age=300"
        };
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    r
}

/// Junta o site às rotas da API (`althea_api::rotas_api`: saúde e gamemode).
pub fn app(site: SiteEstado, api: Router) -> Router {
    let mut rotas: Router<SiteEstado> = Router::new()
        .route("/", get(pagina_inicial))
        .route("/index.html", get(pagina_inicial))
        .route("/v/{versao}/{*resto}", get(arquivo_da_versao))
        .route("/novo", get(pagina_nova))
        .route("/novo/", get(pagina_nova));
    if site.config.is_some() {
        let api_site_rotas: Router<SiteEstado> = Router::new()
            .merge(sessoes::rotas())
            .merge(denuncias::rotas())
            .merge(staff::rotas())
            .merge(extras::rotas())
            .merge(teste::rotas())
            .merge(chat::rotas())
            .merge(painel_bot::rotas())
            .merge(gestao::rotas())
            .fallback(api_nao_encontrada)
            .layer(middleware::from_fn_with_state(
                Arc::clone(&site),
                guarda_da_api,
            ));
        rotas = rotas
            .route("/auth/entrar", get(entrar))
            .route("/auth/retorno", get(retorno))
            .route("/auth/sair", post(sair))
            .route("/api/site", get(api_site))
            .nest("/api", api_site_rotas)
            .merge(ponte_admin::rotas(Arc::clone(&site)));
    } else {
        rotas = rotas.route("/api/{*resto}", axum::routing::any(api_nao_encontrada));
    }
    rotas
        .fallback(arquivo_comum)
        .with_state(Arc::clone(&site))
        .merge(api)
        .layer(middleware::from_fn_with_state(site, porta))
        // gzip/brotli conforme o navegador pede (o CSS de 200 KB vira uns 30 KB). Não comprime
        // o Ao vivo (SSE), imagens nem respostas pequenas.
        .layer(tower_http::compression::CompressionLayer::new())
}

#[cfg(test)]
mod testes {

    /// Auditoria do dono: o servidor sai da query só se for um ID de verdade.
    #[test]
    fn guild_da_query_para_auditoria() {
        assert_eq!(guild_da_query(Some("a=1&guildId=123")), Some("123".into()));
        assert_eq!(guild_da_query(Some("guildId=12x")), None);
        assert_eq!(guild_da_query(Some("guildId=")), None);
        assert_eq!(guild_da_query(None), None);
    }

    use super::*;

    #[test]
    fn config_e_pagina() {
        let env = |pares: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pares
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert!(matches!(ler_config(env(&[])), Ok(None)));
        assert_eq!(
            ler_config(env(&[("SITE_URL", "https://a.com"), ("CLIENT_ID", "1")])).err(),
            Some(vec![
                "CLIENT_SECRET".to_owned(),
                "SESSION_SECRET".to_owned()
            ])
        );
        let completo: &'static [(&str, &str)] = &[
            ("SITE_URL", "https://site.com/x/"),
            ("CLIENT_ID", " 1 "),
            ("CLIENT_SECRET", "s"),
            ("SESSION_SECRET", "12345678901234567890123456789012"),
        ];
        let c = ler_config(env(completo)).expect("ok").expect("ligado");
        assert_eq!(
            (c.origem.as_str(), c.seguro, c.client_id.as_str()),
            ("https://site.com", true, "1")
        );
        let curto: &'static [(&str, &str)] = &[
            ("SITE_URL", "http://localhost:8080"),
            ("CLIENT_ID", "1"),
            ("CLIENT_SECRET", "s"),
            ("SESSION_SECRET", "curto"),
        ];
        assert_eq!(
            ler_config(env(curto)).err(),
            Some(vec![
                "SESSION_SECRET (use pelo menos 32 caracteres)".to_owned()
            ])
        );
        let ruim: &'static [(&str, &str)] = &[
            ("SITE_URL", "nada"),
            ("CLIENT_ID", "1"),
            ("CLIENT_SECRET", "s"),
            ("SESSION_SECRET", "x"),
        ];
        assert_eq!(
            ler_config(env(ruim)).err(),
            Some(vec!["SITE_URL (endereço inválido)".to_owned()])
        );

        let html = "<head><link href=\"/estilo.css?v=3\"><script src=\"/app.js\"></script></head>";
        let p = montar_pagina_inicial(html, &["a.js".into(), "b.js".into()], "abc");
        assert_eq!(
            p,
            "<head><link href=\"/v/abc/estilo.css\"><script src=\"/v/abc/app.js\"></script>  <link rel=\"preconnect\" href=\"https://cdn.discordapp.com\" crossorigin>\n  <link rel=\"modulepreload\" href=\"/v/abc/js/a.js\">\n  <link rel=\"modulepreload\" href=\"/v/abc/js/b.js\">\n</head>"
        );
        assert_eq!(base36(1_700_000_000_000), "loyw3v28");
        assert_eq!(data_iso(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(data_iso(0), "1970-01-01T00:00:00.000Z");
    }
}
