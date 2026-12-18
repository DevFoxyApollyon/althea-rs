//! Porta de `site/push.js`: notificações do navegador (Web Push), com as mesmas chaves
//! VAPID que o Node gravou (`chavepushes`). A criptografia é a `aes128gcm` (RFC 8291) e
//! a assinatura é a VAPID (RFC 8292), como a biblioteca `web-push` do Node.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use aes_gcm::aead::{Aead as _, KeyInit as _};
use althea_mongo::bson::{Bson, DateTime, Document, doc};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use futures_util::StreamExt as _;
use hmac::{Hmac, KeyInit as _, Mac as _};
use p256::ecdsa::signature::Signer as _;
use p256::elliptic_curve::sec1::ToEncodedPoint as _;
use serde_json::{Value, json};
use sha2::Sha256;

use super::comum::{id_de, texto};
use super::eventos::{self, Evento};
use crate::estado::Dados;

const MAX_INSCRICOES_POR_PESSOA: u64 = 10;
const INTERVALO_MENSAGENS_MS: i64 = 2 * 60 * 1000;
const TTL: u32 = 24 * 60 * 60;

static CHAVES: tokio::sync::OnceCell<(String, String)> = tokio::sync::OnceCell::const_new();
static ULTIMO_AVISO: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Mutex::default);

fn hmac(chave: &[u8], dados: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256>>::new_from_slice(chave).expect("HMAC aceita qualquer chave");
    for d in dados {
        m.update(d);
    }
    m.finalize().into_bytes().into()
}

fn aleatorio<const N: usize>() -> [u8; N] {
    let mut b = [0_u8; N];
    rand::fill(&mut b);
    b
}

fn chave_secreta() -> p256::SecretKey {
    loop {
        if let Ok(k) = p256::SecretKey::from_slice(&aleatorio::<32>()) {
            return k;
        }
    }
}

fn publica_de(k: &p256::SecretKey) -> Vec<u8> {
    k.public_key().to_encoded_point(false).as_bytes().to_vec()
}

/// `webpush.generateVAPIDKeys`: (pública, privada) em base64url.
pub fn gerar_chaves() -> (String, String) {
    let k = chave_secreta();
    (B64.encode(publica_de(&k)), B64.encode(k.to_bytes()))
}

/// `chavesDoSite`: lê o par de chaves do banco ou cria um na primeira vez.
pub async fn chaves_do_site(dados: &Dados) -> Option<(String, String)> {
    CHAVES
        .get_or_try_init(|| async {
            let col = dados.banco.secundaria("chavepushes").ok_or(())?;
            let (publica, privada) = gerar_chaves();
            let d = col
                .find_one_and_update(
                    doc! { "_id": "vapid" },
                    doc! { "$setOnInsert": { "publica": publica, "privada": privada, "__v": 0 } },
                )
                .upsert(true)
                .return_document(mongodb::options::ReturnDocument::After)
                .await
                .map_err(|_| ())?
                .ok_or(())?;
            Ok::<_, ()>((texto(&d, "publica"), texto(&d, "privada")))
        })
        .await
        .ok()
        .cloned()
}

fn servico_aceito(host: &str) -> bool {
    host == "fcm.googleapis.com"
        || host.ends_with(".push.services.mozilla.com")
        || host.ends_with(".notify.windows.com")
        || host.ends_with(".push.apple.com")
}

fn chave_valida(v: &str) -> bool {
    let sem = v.trim_end_matches('=');
    (10..=200).contains(&sem.len())
        && sem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `validarInscricao`: só os serviços de notificação dos navegadores.
pub fn validar_inscricao(entrada: &Value) -> Option<(String, String, String)> {
    let s = |v: Option<&Value>| super::comum::texto_js(v.unwrap_or(&Value::Null));
    let endpoint = s(entrada.get("endpoint"));
    let p256dh = s(entrada.pointer("/keys/p256dh"));
    let auth = s(entrada.pointer("/keys/auth"));
    let url = url::Url::parse(&endpoint).ok()?;
    let aceito = url.scheme() == "https" && url.host_str().is_some_and(servico_aceito);
    (aceito
        && endpoint.encode_utf16().count() <= 1000
        && chave_valida(&p256dh)
        && chave_valida(&auth))
    .then_some((endpoint, p256dh, auth))
}

/// `salvarInscricao`: mantém só os 10 aparelhos mais recentes de cada pessoa.
pub async fn salvar_inscricao(dados: &Dados, usuario: &str, entrada: &Value) -> bool {
    let Some((endpoint, p256dh, auth)) = validar_inscricao(entrada) else {
        return false;
    };
    let Some(col) = dados.banco.secundaria("inscricaopushes") else {
        return false;
    };
    let _ = col
        .update_one(
            doc! { "endpoint": &endpoint },
            doc! {
                "$set": { "usuarioId": usuario, "chaves": { "p256dh": p256dh, "auth": auth } },
                "$setOnInsert": { "criadaEm": DateTime::now(), "__v": 0 }
            },
        )
        .upsert(true)
        .await;
    if let Ok(mut c) = col
        .find(doc! { "usuarioId": usuario })
        .sort(doc! { "criadaEm": -1 })
        .skip(MAX_INSCRICOES_POR_PESSOA)
        .projection(doc! { "_id": 1 })
        .await
    {
        let mut antigas = Vec::new();
        while let Some(Ok(d)) = c.next().await {
            if let Some(id) = d.get("_id") {
                antigas.push(id.clone());
            }
        }
        if !antigas.is_empty() {
            let _ = col.delete_many(doc! { "_id": { "$in": antigas } }).await;
        }
    }
    true
}

pub async fn remover_inscricao(dados: &Dados, usuario: &str, endpoint: &str) {
    if let Some(col) = dados.banco.secundaria("inscricaopushes") {
        let _ = col
            .delete_one(doc! { "usuarioId": usuario, "endpoint": endpoint })
            .await;
    }
}

/// Cifra a mensagem para um aparelho (`aes128gcm`, RFC 8291).
pub fn cifrar(conteudo: &[u8], p256dh: &[u8], auth: &[u8]) -> Option<Vec<u8>> {
    cifrar_com(conteudo, p256dh, auth, &chave_secreta(), &aleatorio::<16>())
}

fn cifrar_com(
    conteudo: &[u8],
    p256dh: &[u8],
    auth: &[u8],
    efemera: &p256::SecretKey,
    sal: &[u8; 16],
) -> Option<Vec<u8>> {
    let ua = p256::PublicKey::from_sec1_bytes(p256dh).ok()?;
    let as_publica = publica_de(efemera);
    let segredo = p256::ecdh::diffie_hellman(efemera.to_nonzero_scalar(), ua.as_affine());
    let prk_chave = hmac(auth, &[segredo.raw_secret_bytes().as_slice()]);
    let ikm = hmac(&prk_chave, &[b"WebPush: info\0", p256dh, &as_publica, &[1]]);
    let prk = hmac(sal, &[&ikm]);
    let cek = hmac(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = hmac(&prk, &[b"Content-Encoding: nonce\0", &[1]]);
    let cifra = aes_gcm::Aes128Gcm::new_from_slice(&cek[..16]).ok()?;
    let mut claro = conteudo.to_vec();
    claro.push(2);
    let cifrado = cifra
        .encrypt(aes_gcm::Nonce::from_slice(&nonce[..12]), claro.as_slice())
        .ok()?;
    let mut corpo = Vec::with_capacity(86 + cifrado.len());
    corpo.extend_from_slice(sal);
    corpo.extend_from_slice(&4096_u32.to_be_bytes());
    corpo.push(65);
    corpo.extend_from_slice(&as_publica);
    corpo.extend_from_slice(&cifrado);
    Some(corpo)
}

/// O token VAPID (JWT ES256) para o serviço do endpoint.
pub fn token_vapid(endpoint: &str, privada: &str, assunto: &str, agora_s: i64) -> Option<String> {
    let url = url::Url::parse(endpoint).ok()?;
    let aud = url.origin().ascii_serialization();
    let cabecalho = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let corpo =
        B64.encode(json!({ "aud": aud, "exp": agora_s + 12 * 3600, "sub": assunto }).to_string());
    let chave =
        p256::ecdsa::SigningKey::from_slice(&B64.decode(privada.trim_end_matches('=')).ok()?)
            .ok()?;
    let assinado = format!("{cabecalho}.{corpo}");
    let assinatura: p256::ecdsa::Signature = chave.sign(assinado.as_bytes());
    Some(format!("{assinado}.{}", B64.encode(assinatura.to_bytes())))
}

fn contato_do_site() -> String {
    let url = std::env::var("SITE_URL")
        .unwrap_or_default()
        .trim()
        .to_owned();
    if url.starts_with("https://") {
        url
    } else {
        "mailto:contato@localhost.invalid".into()
    }
}

/// `enviarPush`: a mesma notificação para todos os aparelhos das pessoas. Inscrições
/// canceladas (404/410) são apagadas.
pub async fn enviar_push(
    dados: &Dados,
    ids: &[String],
    titulo: &str,
    corpo: &str,
    url: &str,
    tag: &str,
) -> usize {
    let mut unicos: Vec<String> = Vec::new();
    for i in ids.iter().filter(|i| !i.is_empty()) {
        if !unicos.contains(i) {
            unicos.push(i.clone());
        }
    }
    if unicos.is_empty() {
        return 0;
    }
    let Some(col) = dados.banco.secundaria("inscricaopushes") else {
        return 0;
    };
    let mut inscricoes = Vec::new();
    if let Ok(mut c) = col.find(doc! { "usuarioId": { "$in": &unicos } }).await {
        while let Some(Ok(d)) = c.next().await {
            inscricoes.push(d);
        }
    }
    if inscricoes.is_empty() {
        return 0;
    }
    let Some((publica, privada)) = chaves_do_site(dados).await else {
        return 0;
    };
    let conteudo = json!({ "titulo": titulo, "corpo": corpo, "url": url, "tag": tag }).to_string();
    let assunto = contato_do_site();
    let agora_s = DateTime::now().timestamp_millis() / 1000;
    let tarefas = inscricoes.iter().map(|i| {
        let conteudo = conteudo.clone();
        let (publica, privada, assunto) = (publica.clone(), privada.clone(), assunto.clone());
        let col = col.clone();
        async move {
            let endpoint = texto(i, "endpoint");
            let chaves = i.get_document("chaves").ok()?;
            let p256dh = B64
                .decode(texto(chaves, "p256dh").trim_end_matches('='))
                .ok()?;
            let auth = B64
                .decode(texto(chaves, "auth").trim_end_matches('='))
                .ok()?;
            let corpo = cifrar(conteudo.as_bytes(), &p256dh, &auth)?;
            let jwt = token_vapid(&endpoint, &privada, &assunto, agora_s)?;
            let r = dados
                .http
                .post(&endpoint)
                .header("TTL", TTL.to_string())
                .header("Content-Encoding", "aes128gcm")
                .header("Content-Type", "application/octet-stream")
                .header("Authorization", format!("vapid t={jwt}, k={publica}"))
                .body(corpo)
                .send()
                .await
                .ok()?;
            let st = r.status().as_u16();
            if st == 404 || st == 410 {
                let _ = col
                    .delete_one(doc! { "_id": i.get("_id").cloned().unwrap_or(Bson::Null) })
                    .await;
            }
            r.status().is_success().then_some(())
        }
    });
    futures_util::future::join_all(tarefas)
        .await
        .into_iter()
        .flatten()
        .count()
}

fn numero_do_caso(id: &str) -> String {
    let fim: String = id
        .chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("#{}", fim.to_uppercase())
}

fn lista(d: &Document, campo: &str) -> Vec<String> {
    d.get_array(campo)
        .map(|l| {
            l.iter()
                .filter_map(|b| b.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `podeAvisar`: no máximo um aviso a cada 2 minutos por pessoa e caso.
pub fn pode_avisar(usuario: &str, topico: &str, agora: i64) -> bool {
    let chave = format!("{usuario}:{topico}");
    let mut t = ULTIMO_AVISO.lock().unwrap_or_else(|e| e.into_inner());
    if t.get(&chave)
        .is_some_and(|u| agora - u < INTERVALO_MENSAGENS_MS)
    {
        return false;
    }
    if t.len() > 5000 {
        t.clear();
    }
    t.insert(chave, agora);
    true
}

/// `notificarMensagem`: mensagem nova no tópico, para quem acompanha o caso.
pub async fn notificar_mensagem(dados: &Dados, d: &Document, autor: &str) -> usize {
    if std::env::var("SITE_URL").is_err() {
        return 0;
    }
    let topico = texto(d, "threadId");
    let agora = DateTime::now().timestamp_millis();
    let mut envolvidos = vec![texto(d, "criadoPor")];
    envolvidos.extend(lista(d, "acusadoUserIds"));
    envolvidos.push(texto(d, "claimedBy"));
    let destino: Vec<String> = envolvidos
        .into_iter()
        .filter(|i| !i.is_empty() && i != autor)
        .filter(|i| pode_avisar(i, &topico, agora))
        .collect();
    let id = id_de(d);
    enviar_push(
        dados,
        &destino,
        &format!("Nova mensagem na denúncia {}", numero_do_caso(&id)),
        &format!(
            "Acusado {}. Toque para abrir a conversa.",
            texto(d, "acusado")
        ),
        &format!("/#/d/{id}"),
        &format!("mensagem-{id}"),
    )
    .await
}

/// `notificarStatus`: o aviso vai para o denunciante e os acusados.
pub async fn notificar_status(dados: &Dados, d: &Document) -> usize {
    let rotulo = match d.get_str("status").unwrap_or_default() {
        "reivindicacao" => "foi reivindicada pela staff",
        "analise" => "entrou em análise",
        "aceita" => "foi aceita",
        "recusada" => "foi recusada",
        "finalizada" => "foi finalizada",
        _ => return 0,
    };
    if std::env::var("SITE_URL").is_err() {
        return 0;
    }
    let (staff, dono) = (texto(d, "staffId"), texto(d, "claimedBy"));
    let mut destino = vec![texto(d, "criadoPor")];
    destino.extend(lista(d, "acusadoUserIds"));
    destino.retain(|i| !i.is_empty() && *i != staff && *i != dono);
    let id = id_de(d);
    enviar_push(
        dados,
        &destino,
        &format!("Denúncia {} {rotulo}", numero_do_caso(&id)),
        &format!(
            "Acusado {}. Toque para ver os detalhes.",
            texto(d, "acusado")
        ),
        &format!("/#/d/{id}"),
        &format!("status-{id}"),
    )
    .await
}

/// `iniciarPush`: liga os avisos de mudança de status.
pub fn iniciar(dados: &'static Dados) {
    let mut rx = eventos::ouvir();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(Evento::Status(d)) => {
                    tokio::spawn(async move {
                        notificar_status(dados, &d).await;
                    });
                }
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    });
}

#[cfg(test)]
mod testes {
    use super::*;
    use p256::ecdsa::signature::Verifier as _;

    /// Decifra como o navegador faria, para conferir a cifra.
    fn decifrar(corpo: &[u8], ua: &p256::SecretKey, auth: &[u8]) -> Vec<u8> {
        let sal = &corpo[..16];
        let as_publica = &corpo[21..86];
        let ua_publica = publica_de(ua);
        let asp = p256::PublicKey::from_sec1_bytes(as_publica).expect("chave");
        let segredo = p256::ecdh::diffie_hellman(ua.to_nonzero_scalar(), asp.as_affine());
        let prk_chave = hmac(auth, &[segredo.raw_secret_bytes().as_slice()]);
        let ikm = hmac(
            &prk_chave,
            &[b"WebPush: info\0", &ua_publica, as_publica, &[1]],
        );
        let prk = hmac(sal, &[&ikm]);
        let cek = hmac(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]]);
        let nonce = hmac(&prk, &[b"Content-Encoding: nonce\0", &[1]]);
        let c = aes_gcm::Aes128Gcm::new_from_slice(&cek[..16]).expect("cek");
        let mut claro = c
            .decrypt(aes_gcm::Nonce::from_slice(&nonce[..12]), &corpo[86..])
            .expect("decifra");
        assert_eq!(claro.pop(), Some(2));
        claro
    }

    #[test]
    fn cifra_e_vapid() {
        let ua = chave_secreta();
        let auth = aleatorio::<16>();
        let corpo = cifrar(b"{\"titulo\":\"oi\"}", &publica_de(&ua), &auth).expect("cifra");
        assert_eq!(&corpo[16..21], &[0, 0, 16, 0, 65]);
        assert_eq!(decifrar(&corpo, &ua, &auth), b"{\"titulo\":\"oi\"}");

        let (publica, privada) = gerar_chaves();
        assert_eq!(B64.decode(&publica).expect("b64").len(), 65);
        let jwt = token_vapid(
            "https://fcm.googleapis.com/fcm/send/x",
            &privada,
            "mailto:a@b.c",
            1000,
        )
        .expect("jwt");
        let partes: Vec<&str> = jwt.split('.').collect();
        let carga: Value =
            serde_json::from_slice(&B64.decode(partes[1]).expect("b64")).expect("json");
        assert_eq!(carga["aud"], "https://fcm.googleapis.com");
        assert_eq!(carga["exp"], 1000 + 12 * 3600);
        let vk = p256::ecdsa::VerifyingKey::from_sec1_bytes(&B64.decode(&publica).expect("b64"))
            .expect("vk");
        let sig =
            p256::ecdsa::Signature::from_slice(&B64.decode(partes[2]).expect("b64")).expect("sig");
        assert!(
            vk.verify(format!("{}.{}", partes[0], partes[1]).as_bytes(), &sig)
                .is_ok()
        );
    }

    /// Exemplo da RFC 8291 (seção 5).
    #[test]
    fn exemplo_da_rfc() {
        let d = |s: &str| B64.decode(s).expect("b64");
        let ua_publica = d(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        );
        let efemera =
            p256::SecretKey::from_slice(&d("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw"))
                .expect("chave");
        let sal: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().expect("sal");
        let auth = d("BTBZMqHH6r4Tts7J_aSIgg");
        let corpo = cifrar_com(
            b"When I grow up, I want to be a watermelon",
            &ua_publica,
            &auth,
            &efemera,
            &sal,
        )
        .expect("cifra");
        assert_eq!(
            B64.encode(corpo),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn inscricoes_e_intervalo() {
        let boa = json!({ "endpoint": "https://fcm.googleapis.com/fcm/send/abc", "keys": { "p256dh": "BOrK1234567890abc", "auth": "abcdefghijk" } });
        assert!(validar_inscricao(&boa).is_some());
        let ruim = json!({ "endpoint": "https://evil.com/x", "keys": { "p256dh": "BOrK1234567890abc", "auth": "abcdefghijk" } });
        assert!(validar_inscricao(&ruim).is_none());
        assert!(pode_avisar("u", "t", 0));
        assert!(!pode_avisar("u", "t", 1000));
        assert!(pode_avisar("u", "t", INTERVALO_MENSAGENS_MS));
        assert_eq!(numero_do_caso("64b7f0c2a1b2c3d4e5757fa7"), "#757FA7");
    }
}
