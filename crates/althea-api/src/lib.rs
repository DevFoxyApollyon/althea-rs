//! ALTHEA 2.0: API HTTP. Saúde e API da gamemode (`/ponte/gm/v1`, etapa 1 do plano).

pub mod config;
pub mod erro;
pub mod gm;
pub mod logs;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Json, Router,
    http::StatusCode,
    routing::{MethodRouter, get},
};
use serde::Serialize;
use tower_http::{
    limit::RequestBodyLimitLayer, services::ServeDir, timeout::TimeoutLayer, trace::TraceLayer,
};

use crate::erro::ErroApi;

/// Versão do pacote, igual à do Cargo.toml do workspace.
pub const VERSAO: &str = env!("CARGO_PKG_VERSION");

/// Maior corpo aceito em qualquer rota. Rotas com limite menor (resultado da gamemode: 2 KB)
/// põem o próprio.
const LIMITE_CORPO: usize = 64 * 1024;
/// Pedido que demora mais que isto é cortado com 408.
const PRAZO_PEDIDO: Duration = Duration::from_secs(15);

#[derive(Serialize)]
struct Saude {
    ok: bool,
    servico: &'static str,
    versao: &'static str,
}

async fn saude() -> Json<Saude> {
    Json(Saude {
        ok: true,
        servico: "althea-api",
        versao: VERSAO,
    })
}

async fn nao_encontrada() -> ErroApi {
    ErroApi::NaoEncontrada
}

/// Monta as rotas. Separado do `main` para os testes chamarem sem abrir porta.
/// Sem `gm`, a API da gamemode não existe (404).
pub fn app(gm: Option<Arc<gm::EstadoGm>>) -> Router {
    app_com_site(gm, None)
}

/// Igual a [`app`], e com `site` serve as telas do site (HTML, JS, CSS) dessa pasta para o
/// que não for rota da API. É assim que o app único (`althea-bot`) serve o site de hoje.
pub fn app_com_site(gm: Option<Arc<gm::EstadoGm>>, site: Option<&Path>) -> Router {
    let rotas = rotas_api(gm);
    let rotas = match site {
        Some(pasta) => rotas.fallback_service(
            ServeDir::new(pasta)
                .append_index_html_on_directories(true)
                .not_found_service(get(nao_encontrada)),
        ),
        None => rotas.fallback(nao_encontrada),
    };
    rotas.layer(TraceLayer::new_for_http())
}

/// Só a saúde e a API da gamemode, com os limites delas (corpo e prazo), sem rota para o
/// resto: o app único (`althea-bot`) junta estas rotas às do site.
pub fn rotas_api(gm: Option<Arc<gm::EstadoGm>>) -> Router {
    rotas_api_com_saude(gm, get(saude))
}

/// Igual a [`rotas_api`], com a rota `/saude` de quem chama: o app único responde também
/// pelo Discord, pelos bancos e pela fila.
pub fn rotas_api_com_saude(gm: Option<Arc<gm::EstadoGm>>, saude: MethodRouter) -> Router {
    let mut rotas = Router::new().route("/saude", saude);
    if let Some(estado) = gm {
        rotas = rotas.nest("/ponte/gm/v1", gm::rotas(estado));
    }
    rotas
        .layer(RequestBodyLimitLayer::new(LIMITE_CORPO))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            PRAZO_PEDIDO,
        ))
}

/// Registro de cada pedido no log (o mesmo do [`app`]).
pub fn com_rastreio(rotas: Router) -> Router {
    rotas.layer(TraceLayer::new_for_http())
}

/// IP de quem fez o pedido, posto pelo site (mesma regra de proxies do site). A API da
/// gamemode usa no acesso direto (app único), no lugar do `x-althea-ip` do repasse.
#[derive(Debug, Clone)]
pub struct IpCliente(pub String);

/// Estado da API da gamemode para o app único (`althea`): a gamemode fala direto com o
/// Rust (sem o Node), então basta o `SECONDARY_DB_URI`. O repasse continua aceito se
/// `PONTE_GM_RUST_SEGREDO` estiver definido.
pub async fn montar_gm_direto(
    p: &config::ConfigPonte,
) -> Result<Option<Arc<gm::EstadoGm>>, althea_mongo::ErroBanco> {
    let Some(uri) = &p.uri_banco else {
        tracing::info!("API da gamemode desligada (falta SECONDARY_DB_URI)");
        return Ok(None);
    };
    let ponte = althea_mongo::Ponte::conectar(uri).await?;
    ponte.ping().await?;
    if p.chave_mestra.is_none() {
        tracing::warn!("PONTE_CHAVE_MESTRA ausente: a API da gamemode vai responder 503");
    }
    tracing::info!(
        ligada = p.ligada,
        "API da gamemode em /ponte/gm/v1 (acesso direto)"
    );
    Ok(Some(Arc::new(
        gm::EstadoGm::new(
            ponte,
            p.ligada,
            p.chave_mestra.as_deref(),
            p.segredo_repasse.clone().unwrap_or_default(),
            gm::Limites::default(),
            gm::relogio_do_sistema(),
        )
        .com_acesso_direto(),
    )))
}

/// Estado da API da gamemode a partir da configuração: só com `SECONDARY_DB_URI` e
/// `PONTE_GM_RUST_SEGREDO`. Usado pelo binário `althea-api` e pelo app único (`althea`).
pub async fn montar_gm(
    p: &config::ConfigPonte,
) -> Result<Option<Arc<gm::EstadoGm>>, althea_mongo::ErroBanco> {
    let (Some(uri), Some(segredo)) = (&p.uri_banco, &p.segredo_repasse) else {
        tracing::info!(
            "API da gamemode desligada (faltam SECONDARY_DB_URI ou PONTE_GM_RUST_SEGREDO)"
        );
        return Ok(None);
    };
    let ponte = althea_mongo::Ponte::conectar(uri).await?;
    ponte.ping().await?;
    if p.chave_mestra.is_none() {
        tracing::warn!("PONTE_CHAVE_MESTRA ausente: a API da gamemode vai responder 503");
    }
    tracing::info!(ligada = p.ligada, "API da gamemode em /ponte/gm/v1");
    Ok(Some(Arc::new(gm::EstadoGm::new(
        ponte,
        p.ligada,
        p.chave_mestra.as_deref(),
        segredo.clone(),
        gm::Limites::default(),
        gm::relogio_do_sistema(),
    ))))
}
