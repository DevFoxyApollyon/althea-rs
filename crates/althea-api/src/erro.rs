//! Erros da API, no mesmo formato JSON da API em Node (site/ponte/apiGamemode.js):
//! `{ "ok": false, "codigo"?: "...", "erro": "..." }`. Erro interno nunca mostra o detalhe:
//! o detalhe vai só para o log.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum ErroApi {
    #[error("Rota não encontrada.")]
    NaoEncontrada,
    /// Recusa com código do protocolo (ex.: 401 `ASSINATURA`, 403 `IP`). Sem código (429, 413,
    /// 400...), o JSON sai sem o campo `codigo`.
    #[error("{mensagem}")]
    Recusa {
        status: StatusCode,
        codigo: Option<&'static str>,
        mensagem: &'static str,
    },
    #[error("erro interno: {0}")]
    Interno(String),
}

#[derive(Serialize)]
struct Corpo<'a> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    codigo: Option<&'a str>,
    erro: &'a str,
}

impl ErroApi {
    pub fn recusa(status: StatusCode, codigo: &'static str, mensagem: &'static str) -> Self {
        Self::Recusa {
            status,
            codigo: (!codigo.is_empty()).then_some(codigo),
            mensagem,
        }
    }
}

impl IntoResponse for ErroApi {
    fn into_response(self) -> Response {
        let (status, codigo, erro) = match &self {
            ErroApi::NaoEncontrada => (
                StatusCode::NOT_FOUND,
                None,
                "Rota não encontrada.".to_owned(),
            ),
            ErroApi::Recusa {
                status,
                codigo,
                mensagem,
            } => (*status, *codigo, (*mensagem).to_owned()),
            ErroApi::Interno(detalhe) => {
                tracing::error!(detalhe = %detalhe, "erro interno na API");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    None,
                    "Erro interno.".to_owned(),
                )
            }
        };
        (
            status,
            Json(Corpo {
                ok: false,
                codigo,
                erro: &erro,
            }),
        )
            .into_response()
    }
}
