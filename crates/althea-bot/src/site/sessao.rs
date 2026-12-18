//! Porta de `site/sessao.js`: a sessão é um cookie assinado (HMAC-SHA256 com o
//! `SESSION_SECRET`). O formato é o mesmo do Node (`base64url(JSON).assinatura`), então um
//! cookie criado por um continua valendo no outro.

use base64::Engine as _;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq as _;

pub const COOKIE_SESSAO: &str = "althea_sessao";
pub const COOKIE_ESTADO: &str = "althea_estado";
pub const DURACAO_SESSAO_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const DURACAO_ESTADO_MS: i64 = 10 * 60 * 1000;

/// `Buffer.from(x, 'base64url')` aceita com ou sem `=` no fim.
const LEITOR: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn assinar(payload: &str, segredo: &str) -> String {
    let mut mac = <Hmac<Sha256>>::new_from_slice(segredo.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC aceita chave de qualquer tamanho"));
    mac.update(payload.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// `criarToken`: os dados com `exp` (agora + duração), assinados.
pub fn criar_token(
    dados: Map<String, Value>,
    segredo: &str,
    duracao_ms: i64,
    agora_ms: i64,
) -> String {
    let mut dados = dados;
    dados.insert("exp".into(), Value::from(agora_ms + duracao_ms));
    let payload = URL_SAFE_NO_PAD.encode(Value::Object(dados).to_string());
    let assinatura = assinar(&payload, segredo);
    format!("{payload}.{assinatura}")
}

/// `lerToken`: `None` se a assinatura não confere, o formato é outro ou já venceu.
pub fn ler_token(token: Option<&str>, segredo: &str, agora_ms: i64) -> Option<Map<String, Value>> {
    let mut partes = token?.split('.');
    let (payload, assinatura) = (partes.next()?, partes.next()?);
    if payload.is_empty() || assinatura.is_empty() || partes.next().is_some() {
        return None;
    }
    let esperada = assinar(payload, segredo);
    if esperada.len() != assinatura.len()
        || !bool::from(esperada.as_bytes().ct_eq(assinatura.as_bytes()))
    {
        return None;
    }
    let bytes = LEITOR.decode(payload).ok()?;
    let Value::Object(dados) = serde_json::from_slice(&bytes).ok()? else {
        return None;
    };
    let exp = dados.get("exp")?.as_f64()?;
    (exp >= agora_ms as f64).then_some(dados)
}

/// `decodeURIComponent`: `None` com `%` malformado ou bytes que não são UTF-8.
fn decodificar(texto: &str) -> Option<String> {
    let b = texto.as_bytes();
    let mut saida = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            saida.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            saida.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(saida).ok()
}

/// `lerCookies`: o cabeçalho `Cookie` em nome → valor. Cookie malformado é ignorado.
pub fn ler_cookies(cabecalho: &str) -> std::collections::HashMap<String, String> {
    let mut cookies = std::collections::HashMap::new();
    for parte in cabecalho.split(';') {
        let Some(indice) = parte.find('=') else {
            continue;
        };
        let nome = parte[..indice].trim();
        if nome.is_empty() {
            continue;
        }
        if let Some(valor) = decodificar(parte[indice + 1..].trim()) {
            cookies.insert(nome.to_owned(), valor);
        }
    }
    cookies
}

/// Data no formato do cabeçalho HTTP (`Expires`).
fn data_http(ms: i64) -> String {
    const DIAS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MESES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let dias = ms.div_euclid(86_400_000);
    let s = ms.rem_euclid(86_400_000) / 1000;
    let (ano, mes, dia) = crate::retencao::civil(dias);
    format!(
        "{}, {dia:02} {} {ano} {:02}:{:02}:{:02} GMT",
        DIAS[dias.rem_euclid(7) as usize],
        MESES[(mes - 1) as usize],
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// `res.cookie(nome, valor, opcoesCookie(seguro, maxAge))` do Express.
pub fn cookie(nome: &str, valor: &str, seguro: bool, max_age_ms: i64, agora_ms: i64) -> String {
    format!(
        "{nome}={valor}; Max-Age={}; Path=/; Expires={}; HttpOnly;{} SameSite=Lax",
        max_age_ms / 1000,
        data_http(agora_ms + max_age_ms),
        if seguro { " Secure;" } else { "" }
    )
}

/// `res.clearCookie(nome, { path: '/' })`.
pub fn apagar_cookie(nome: &str) -> String {
    format!("{nome}=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_igual_ao_node() {
        // Gerado no Node: criarToken({ id: '1', nome: 'Ana', sid: 'abc' }, 'x'.repeat(32)) com
        // Date.now() = 1700000000000 e a duração padrão.
        let segredo = "x".repeat(32);
        let token = "eyJpZCI6IjEiLCJub21lIjoiQW5hIiwic2lkIjoiYWJjIiwiZXhwIjoxNzAwNjA0ODAwMDAwfQ.LGzhkKQfM75t_-dFEQHF8wp5dAlr8GmRSDcvVd2t4q0";
        let payload = token.split('.').next().unwrap_or_default();
        let lido = ler_token(Some(token), &segredo, 1_700_000_000_000).expect("lê");
        assert_eq!(lido.get("nome"), Some(&json!("Ana")));
        // Vencido, assinatura trocada ou com partes a mais: nada.
        assert!(ler_token(Some(token), &segredo, 1_700_604_800_001).is_none());
        assert!(ler_token(Some(&format!("{payload}.AAAA")), &segredo, 0).is_none());
        assert!(ler_token(Some(&format!("{token}.x")), &segredo, 0).is_none());
        assert!(ler_token(None, &segredo, 0).is_none());

        let Value::Object(dados) = json!({ "id": "9", "sid": "s" }) else {
            unreachable!()
        };
        let novo = criar_token(dados, &segredo, 1000, 5);
        let lido = ler_token(Some(&novo), &segredo, 1005).expect("lê");
        assert_eq!(lido.get("exp"), Some(&json!(1005)));
        assert!(ler_token(Some(&novo), "outro segredo de trinta e dois caracteres", 0).is_none());
    }

    #[test]
    fn cookies() {
        let c = ler_cookies("a=1; althea_sessao=x%2Ey ; ruim=%E0%A4%A; =sem; b");
        assert_eq!(c.get("althea_sessao").map(String::as_str), Some("x.y"));
        assert_eq!(c.get("a").map(String::as_str), Some("1"));
        assert!(!c.contains_key("ruim") && !c.contains_key("b"));
        assert_eq!(data_http(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(
            data_http(1_700_000_000_000),
            "Tue, 14 Nov 2023 22:13:20 GMT"
        );
        assert_eq!(
            cookie("n", "v", true, 600_000, 0),
            "n=v; Max-Age=600; Path=/; Expires=Thu, 01 Jan 1970 00:10:00 GMT; HttpOnly; Secure; SameSite=Lax"
        );
    }
}
