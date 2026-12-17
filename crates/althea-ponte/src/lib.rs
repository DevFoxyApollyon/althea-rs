//! Regras da ponte com a gamemode (protocolo gm/v1), sem banco e sem HTTP.
//! Espelho de services/ponteSamp/pedidosGm.js e site/ponte/apiGamemode.js.

pub mod busca;
pub mod js;
pub mod memoria;
pub mod resultado;
pub mod status;

pub use resultado::{ErroResultado, Resultado, SituacaoConta, ler_resultado};
pub use status::StatusPedido;

/// Corpo cru aceito em qualquer requisição da gamemode (`express.raw({ limit: '4kb' })`).
pub const MAX_CORPO: usize = 4 * 1024;
/// Corpo máximo de um resultado.
pub const MAX_CORPO_RESULTADO: usize = 2048;
/// Primeira resposta TIMEOUT de ban ou cadeia: espera isto por uma resposta atrasada antes
/// de reenviar.
pub const ESPERA_REENVIO_MS: i64 = 2 * 60 * 1000;
/// TIMEOUTs seguidos na mesma gamemode que seguram o reenvio automático.
pub const TIMEOUTS_SEGUIDOS_PARA_SEGURAR: i64 = 3;

/// Tipos que o bot reenvia sozinho depois do primeiro TIMEOUT.
pub fn tipo_com_reenvio(tipo: &str) -> bool {
    matches!(tipo, "ban" | "cadeia")
}
