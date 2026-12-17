//! Porta da leitura de `utils/usuariosIsentos.js`: quem fala sem bloqueio e recusa
//! por mensagem. Vem do GlobalConfig (`usuariosIsentos`) ou, sem ele, de
//! `USUARIOS_ISENTOS`. Cache de 1 minuto. O /painel salva a lista.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, doc};

use crate::banco::Banco;

const VALIDADE: Duration = Duration::from_secs(60);
type Guardado = Option<(Instant, Vec<String>)>;
static CACHE: LazyLock<Mutex<Guardado>> = LazyLock::new(|| Mutex::new(None));

/// IDs da variável `USUARIOS_ISENTOS` (separados por espaço, vírgula ou ponto e vírgula).
pub fn do_ambiente(valor: &str) -> Vec<String> {
    sem_repetir(
        valor
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    )
}

fn sem_repetir(i: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for x in i {
        if !v.contains(&x) {
            v.push(x);
        }
    }
    v
}

/// `normalizarIds`: IDs de 10 a 25 dígitos, separados por espaço, vírgula, `+` ou `;`.
pub fn normalizar_ids(texto: &str) -> Vec<String> {
    sem_repetir(
        texto
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '+' | ';'))
            .map(str::trim)
            .filter(|s| (10..=25).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned),
    )
}

/// `getUsuariosIsentos`.
pub async fn listar(banco: &Banco) -> Vec<String> {
    lista(banco).await
}

/// `salvarUsuariosIsentos`.
pub async fn salvar(
    banco: &Banco,
    ids: Vec<String>,
    por: &str,
) -> mongodb::error::Result<Vec<String>> {
    banco
        .principal("globalconfigs")
        .update_one(
            doc! { "key": "global" },
            doc! { "$set": { "usuariosIsentos": &ids, "updatedBy": por }, "$setOnInsert": { "key": "global" } },
        )
        .upsert(true)
        .await?;
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), ids.clone()));
    Ok(ids)
}

async fn lista(banco: &Banco) -> Vec<String> {
    if let Some((em, l)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && em.elapsed() < VALIDADE
    {
        return l.clone();
    }
    let config = banco
        .principal("globalconfigs")
        .find_one(doc! { "key": "global" })
        .await
        .ok()
        .flatten();
    let l = match config {
        Some(c) => c
            .get_array("usuariosIsentos")
            .map(|a| {
                sem_repetir(a.iter().filter_map(|b| match b {
                    Bson::String(s) => Some(s.clone()),
                    _ => None,
                }))
            })
            .unwrap_or_default(),
        None => do_ambiente(&std::env::var("USUARIOS_ISENTOS").unwrap_or_default()),
    };
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), l.clone()));
    l
}

/// `usuarioIsento`.
pub async fn usuario_isento(banco: &Banco, user_id: u64) -> bool {
    lista(banco).await.contains(&user_id.to_string())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_a_variavel() {
        let l = do_ambiente(" 1, 2;3\n4 ");
        assert_eq!(l.len(), 4);
        assert!(l.contains(&"3".to_owned()));
        assert!(do_ambiente("").is_empty());
        assert_eq!(
            normalizar_ids("1234567890, 1234567890+12345678901;abc 123"),
            ["1234567890", "12345678901"]
        );
    }
}
