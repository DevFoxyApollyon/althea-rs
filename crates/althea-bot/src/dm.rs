//! Porta de `utils/dmSegura.js`: depois do erro 340002 (limite de DMs) o bot fica 1 hora sem
//! mandar DM; depois do 20026 (quarentena), 6 horas.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LIMITE_DE_DMS: isize = 340_002;
pub const QUARENTENA: isize = 20_026;
/// Erros esperados ao mandar DM, que não são falha do bot.
pub const CODIGOS_ESPERADOS: [isize; 4] = [50_007, 50_278, LIMITE_DE_DMS, QUARENTENA];

fn agora_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Default)]
pub struct PausaDeDms {
    ate_ms: AtomicI64,
}

impl PausaDeDms {
    /// Até quando as DMs estão pausadas (ms), se estão.
    pub fn pausada_ate(&self) -> Option<i64> {
        let ate = self.ate_ms.load(Ordering::Relaxed);
        (ate > agora_ms()).then_some(ate)
    }

    pub fn pausada(&self) -> bool {
        self.pausada_em(agora_ms())
    }

    fn pausada_em(&self, agora: i64) -> bool {
        agora < self.ate_ms.load(Ordering::Relaxed)
    }

    /// Chamar em todo erro de DM. `true` quando foi um bloqueio do Discord.
    pub fn registrar_erro(&self, codigo: Option<isize>) -> bool {
        self.registrar_erro_em(codigo, agora_ms())
    }

    fn registrar_erro_em(&self, codigo: Option<isize>, agora: i64) -> bool {
        let pausa = match codigo {
            Some(LIMITE_DE_DMS) => 60 * 60 * 1000,
            Some(QUARENTENA) => 6 * 60 * 60 * 1000,
            _ => return false,
        };
        if !self.pausada_em(agora) {
            tracing::warn!(codigo = ?codigo, "DMs pausadas pelo Discord");
        }
        self.ate_ms.fetch_max(agora + pausa, Ordering::Relaxed);
        true
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn pausa_so_com_bloqueio() {
        let p = PausaDeDms::default();
        assert!(!p.registrar_erro_em(Some(50_007), 0));
        assert!(!p.pausada_em(1));
        assert!(p.registrar_erro_em(Some(LIMITE_DE_DMS), 0));
        assert!(p.pausada_em(3_599_999));
        assert!(!p.pausada_em(3_600_000));
        assert!(p.registrar_erro_em(Some(QUARENTENA), 0));
        assert!(p.pausada_em(21_599_999));
    }
}
