//! Logs com `tracing`. O nível vem de `RUST_LOG` (padrão: `info`).
//! Nunca registrar segredo, token, assinatura ou corpo de pedido assinado.

use tracing_subscriber::{EnvFilter, fmt};

use crate::config::FormatoLog;

pub fn iniciar(formato: FormatoLog) {
    let filtro = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let base = fmt().with_env_filter(filtro).with_target(false);
    match formato {
        FormatoLog::Texto => base.init(),
        FormatoLog::Json => base.json().flatten_event(true).init(),
    }
}
