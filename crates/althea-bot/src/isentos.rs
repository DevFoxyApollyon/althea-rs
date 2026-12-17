//! Porta da leitura de `utils/usuariosIsentos.js`: quem fala sem bloqueio e recusa
//! por mensagem. Vem do GlobalConfig (`usuariosIsentos`) ou, sem ele, de
//! `USUARIOS_ISENTOS`. Cache de 1 minuto. Salvar a lista vem com o painel (etapa 6).

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, doc};

use crate::banco::Banco;

const VALIDADE: Duration = Duration::from_secs(60);
type Guardado = Option<(Instant, HashSet<String>)>;
static CACHE: LazyLock<Mutex<Guardado>> = LazyLock::new(|| Mutex::new(None));

/// IDs da variável `USUARIOS_ISENTOS` (separados por espaço, vírgula ou ponto e vírgula).
pub fn do_ambiente(valor: &str) -> HashSet<String> {
    valor
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

async fn lista(banco: &Banco) -> HashSet<String> {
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
                a.iter()
                    .filter_map(|b| match b {
                        Bson::String(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect()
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
        assert!(l.contains("3"));
        assert!(do_ambiente("").is_empty());
    }
}
