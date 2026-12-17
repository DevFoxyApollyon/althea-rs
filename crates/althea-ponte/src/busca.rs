//! Query das requisições da gamemode: autenticação (`id`, `ts`, `nonce`, `sig`) e os campos
//! da busca (`limite`, `prazo`, `versao`, `teste`). Mesmas regras de site/ponte/apiGamemode.js.

use althea_gm_protocolo::e_hex_minusculo;

use crate::js;

/// Diferença máxima entre o relógio da gamemode e o do Althea.
pub const JANELA_RELOGIO_S: i64 = 60;
/// Prazo da include (`ALTHEA_TIMEOUT_GAMEMODE_S`) aceito na busca.
pub const PRAZO_GM_MIN_S: i64 = 30;
pub const PRAZO_GM_MAX_S: i64 = 1800;
/// Lease sem prazo informado (include antiga) e folga sobre o prazo informado.
pub const LEASE_PADRAO_S: i64 = 240;
pub const FOLGA_LEASE_S: i64 = 60;

/// `/^\d{1,12}$/`
pub fn ts_valido(ts: &str) -> bool {
    (1..=12).contains(&ts.len()) && ts.bytes().all(|b| b.is_ascii_digit())
}

pub fn id_valido(id: &str) -> bool {
    e_hex_minusculo(id, 24)
}

pub fn nonce_valido(nonce: &str) -> bool {
    e_hex_minusculo(nonce, 32)
}

pub fn sig_valida(sig: &str) -> bool {
    e_hex_minusculo(sig, 64)
}

/// `Math.min(20, Math.max(1, Math.floor(Number(limite)) || 10))`
pub fn limite_da_busca(limite: Option<&str>) -> i64 {
    let n = js::numero_de_texto(limite.unwrap_or("")).floor();
    let n = if n.is_nan() || n == 0.0 { 10.0 } else { n };
    n.clamp(1.0, 20.0) as i64
}

/// Prazo informado pela include 1.0.3, ou 0 (fora da faixa ou ausente).
pub fn prazo_da_busca(prazo: Option<&str>) -> i64 {
    // Sem o parâmetro, Number(undefined) é NaN: prazo 0.
    let Some(prazo) = prazo else { return 0 };
    let n = js::numero_de_texto(prazo).floor();
    if n >= PRAZO_GM_MIN_S as f64 && n <= PRAZO_GM_MAX_S as f64 {
        n as i64
    } else {
        0
    }
}

/// Versão da include: só `[0-9A-Za-z._-]`, até 20.
pub fn versao_da_busca(versao: Option<&str>) -> String {
    versao
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(20)
        .collect()
}

/// Lease do pedido entregue: prazo da include + 60 s, ou 240 s sem prazo.
pub fn lease_s(prazo_gamemode_s: i64) -> i64 {
    if prazo_gamemode_s >= PRAZO_GM_MIN_S {
        prazo_gamemode_s.min(PRAZO_GM_MAX_S) + FOLGA_LEASE_S
    } else {
        LEASE_PADRAO_S
    }
}

/// `"::ffff:1.2.3.4"` e `"1.2.3.4"` são o mesmo IP.
pub fn normalizar_ip(ip: &str) -> String {
    let ip = js::trim(ip).to_lowercase();
    ip.strip_prefix("::ffff:").map(str::to_owned).unwrap_or(ip)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn limite() {
        assert_eq!(limite_da_busca(None), 10);
        assert_eq!(limite_da_busca(Some("abc")), 10);
        assert_eq!(limite_da_busca(Some("0.5")), 10);
        assert_eq!(limite_da_busca(Some("-3")), 1);
        assert_eq!(limite_da_busca(Some("5")), 5);
        assert_eq!(limite_da_busca(Some("99")), 20);
        assert_eq!(limite_da_busca(Some("Infinity")), 20);
    }

    #[test]
    fn prazo_e_lease() {
        assert_eq!(prazo_da_busca(None), 0);
        assert_eq!(prazo_da_busca(Some("29")), 0);
        assert_eq!(prazo_da_busca(Some("180")), 180);
        assert_eq!(prazo_da_busca(Some("1801")), 0);
        assert_eq!(lease_s(0), 240);
        assert_eq!(lease_s(180), 240);
        assert_eq!(lease_s(600), 660);
    }

    #[test]
    fn campos() {
        assert_eq!(versao_da_busca(Some("1.0.3 beta!")), "1.0.3beta");
        assert!(ts_valido("1800000006"));
        assert!(!ts_valido("1234567890123"));
        assert!(!ts_valido("-1"));
        assert_eq!(normalizar_ip(" ::FFFF:1.2.3.4 "), "1.2.3.4");
    }
}
