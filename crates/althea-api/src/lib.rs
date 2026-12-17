//! ALTHEA 2.0: API HTTP. Saúde e API da gamemode (`/ponte/gm/v1`, etapa 1 do plano).

pub mod config;
pub mod erro;
pub mod gm;
pub mod logs;

use std::sync::Arc;
use std::time::Duration;

use axum::{Json, Router, http::StatusCode, routing::get};
use serde::Serialize;
use tower_http::{limit::RequestBodyLimitLayer, timeout::TimeoutLayer, trace::TraceLayer};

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
    let mut rotas = Router::new().route("/saude", get(saude));
    if let Some(estado) = gm {
        rotas = rotas.nest("/ponte/gm/v1", gm::rotas(estado));
    }
    rotas
        .fallback(nao_encontrada)
        .layer(RequestBodyLimitLayer::new(LIMITE_CORPO))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            PRAZO_PEDIDO,
        ))
        .layer(TraceLayer::new_for_http())
}
