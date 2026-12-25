//! Protocolo gm/v1 da ponte com a gamemode (althea/doc/PONTE_GAMEMODE.md, seções 3 e 5).
//!
//! Precisa produzir exatamente os valores de `fixtures/vetores_protocolo_gm.json`,
//! conferidos dentro do Pawn (`althea_sha256.inc` da include) e pela referência
//! em Node (`althea/services/ponteSamp/protocoloGm.js`). Todo hexadecimal é minúsculo.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// SHA-256 em hex minúsculo.
pub fn sha256_hex(dados: &[u8]) -> String {
    hex::encode(Sha256::digest(dados))
}

/// HMAC-SHA256 em hex minúsculo. A chave é o segredo como texto (as 64 letras), não os bytes
/// que o hex representa.
pub fn hmac_hex(segredo: &str, mensagem: &str) -> String {
    hex::encode(hmac_bytes(segredo, mensagem))
}

fn hmac_bytes(segredo: &str, mensagem: &str) -> Vec<u8> {
    // HMAC aceita chave de qualquer tamanho: new_from_slice não falha.
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(segredo.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC aceita chave de qualquer tamanho"));
    mac.update(mensagem.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Dados assinados de uma requisição da gamemode.
pub struct Requisicao<'a> {
    pub metodo: &'a str,
    /// Só o caminho, sem a query (ex.: `/ponte/gm/v1/pedidos`).
    pub caminho: &'a str,
    pub ts: i64,
    pub nonce: &'a str,
    /// Corpo exato recebido, byte a byte. Em GET, vazio.
    pub corpo: &'a [u8],
}

pub fn canonico_requisicao(r: &Requisicao<'_>) -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}",
        r.metodo,
        r.caminho,
        r.ts,
        r.nonce,
        sha256_hex(r.corpo)
    )
}

pub fn assinar_requisicao(segredo: &str, r: &Requisicao<'_>) -> String {
    hmac_hex(segredo, &canonico_requisicao(r))
}

/// Compara em tempo constante. Assinatura fora do formato (64 hex minúsculos) dá false.
pub fn assinatura_confere(segredo: &str, r: &Requisicao<'_>, recebida: &str) -> bool {
    if !e_hex_minusculo(recebida, 64) {
        return false;
    }
    let esperada = assinar_requisicao(segredo, r);
    esperada.as_bytes().ct_eq(recebida.as_bytes()).into()
}

/// `true` se `texto` tem exatamente `tamanho` caracteres de `[0-9a-f]`.
pub fn e_hex_minusculo(texto: &str, tamanho: usize) -> bool {
    texto.len() == tamanho
        && texto
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Campos do pedido que entram no selo, na ordem do protocolo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedidoSelado {
    pub id: String,
    pub tipo: String,
    pub conta: u64,
    pub nick: String,
    pub tempo: u64,
    pub avisos: u64,
    pub somar: bool,
    pub motivo: String,
    pub aprovado_por: String,
    pub emitido_em: i64,
    pub teste: bool,
}

pub fn canonico_pedido(p: &PedidoSelado) -> String {
    format!(
        "pedido\n{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        p.id,
        p.tipo,
        p.conta,
        p.nick,
        p.tempo,
        p.avisos,
        u8::from(p.somar),
        p.motivo,
        p.aprovado_por,
        p.emitido_em,
        u8::from(p.teste)
    )
}

pub fn selo_pedido(segredo: &str, p: &PedidoSelado) -> String {
    hmac_hex(segredo, &canonico_pedido(p))
}

pub fn canonico_link(id: &str, link: &str) -> String {
    format!("link\n{id}|{link}")
}

/// `https://discord.com/channels/<1-20 dígitos>/<1-20 dígitos>[/<1-20 dígitos>]`.
pub fn link_de_denuncia_valido(link: &str) -> bool {
    let Some(resto) = link.strip_prefix("https://discord.com/channels/") else {
        return false;
    };
    let partes: Vec<&str> = resto.split('/').collect();
    (2..=3).contains(&partes.len())
        && partes
            .iter()
            .all(|p| (1..=20).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Selo do link da denúncia (include 1.0.3), ou `None` se o link não é de uma denúncia
/// do Discord: nesse caso o pedido vai sem `link` e sem `seloLink`.
pub fn selo_link(segredo: &str, id: &str, link: &str) -> Option<String> {
    link_de_denuncia_valido(link).then(|| hmac_hex(segredo, &canonico_link(id, link)))
}

pub fn canonico_acumulo(id: &str, anterior: i64, novo: i64) -> String {
    format!("acumulo\n{id}|{anterior}|{novo}")
}

/// Selo do acúmulo de ban (include 1.0.4): o ban do pedido é a soma do que restava
/// (`anterior`) com a punição nova (`novo`). `None` quando não houve acúmulo ou os números
/// não fecham com o `tempo` do pedido: nesse caso o pedido vai sem os campos.
pub fn selo_acumulo(
    segredo: &str,
    id: &str,
    tipo: &str,
    tempo: i64,
    anterior: i64,
    novo: i64,
) -> Option<String> {
    (tipo == "ban" && anterior > 0 && novo > 0 && anterior.checked_add(novo) == Some(tempo))
        .then(|| hmac_hex(segredo, &canonico_acumulo(id, anterior, novo)))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn sha256_do_vazio() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn assinatura_fora_do_formato_nao_confere() {
        let r = Requisicao {
            metodo: "GET",
            caminho: "/x",
            ts: 1,
            nonce: "n",
            corpo: b"",
        };
        let certa = assinar_requisicao("s", &r);
        assert!(assinatura_confere("s", &r, &certa));
        assert!(!assinatura_confere("s", &r, &certa.to_uppercase()));
        assert!(!assinatura_confere("s", &r, &certa[..63]));
        assert!(!assinatura_confere("s", &r, ""));
    }

    #[test]
    fn links() {
        assert!(link_de_denuncia_valido("https://discord.com/channels/1/2"));
        assert!(link_de_denuncia_valido(
            "https://discord.com/channels/1/2/3"
        ));
        assert!(!link_de_denuncia_valido("https://discord.com/channels/1"));
        assert!(!link_de_denuncia_valido(
            "https://discord.com/channels/1/2/3/4"
        ));
        assert!(!link_de_denuncia_valido("https://discord.com/channels/1/a"));
        assert!(!link_de_denuncia_valido(
            "https://discord.com/channels/1/2/"
        ));
        assert!(!link_de_denuncia_valido("http://discord.com/channels/1/2"));
        assert!(!link_de_denuncia_valido(
            "https://discord.com/channels/123456789012345678901/2"
        ));
        assert_eq!(selo_link("s", "id", "https://x.com/1/2"), None);
    }
}
