//! Porta de `services/ponteSamp/acessoAdmin.js`: quem abre o painel da ponte (`/admin`):
//! o dono do bot e as pessoas que ele liberou.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{DateTime, Document, doc};
use futures_util::StreamExt as _;

use crate::bloqueio::eh_dono;
use crate::estado::Dados;

const CACHE: Duration = Duration::from_secs(60);
const COLECAO: &str = "ponteacessosadmin";

static LIBERADOS: LazyLock<Mutex<(Option<Instant>, HashSet<String>)>> =
    LazyLock::new(Mutex::default);

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
fn id_valido(id: &str) -> bool {
    (15..=21).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
pub fn limpar_cache() {
    *LIBERADOS.lock().unwrap_or_else(|e| e.into_inner()) = (None, HashSet::new());
}

async fn liberados(dados: &Dados) -> HashSet<String> {
    {
        let c = LIBERADOS.lock().unwrap_or_else(|e| e.into_inner());
        if c.0.is_some_and(|em| em.elapsed() < CACHE) {
            return c.1.clone();
        }
    }
    let Some(col) = dados.banco.secundaria(COLECAO) else {
        return HashSet::new();
    };
    // Banco fora do ar: segue com a última lista conhecida.
    let Ok(mut cursor) = col.find(doc! {}).projection(doc! { "userId": 1 }).await else {
        return LIBERADOS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .clone();
    };
    let mut ids = HashSet::new();
    while let Some(Ok(d)) = cursor.next().await {
        if let Ok(u) = d.get_str("userId") {
            ids.insert(u.to_owned());
        }
    }
    *LIBERADOS.lock().unwrap_or_else(|e| e.into_inner()) = (Some(Instant::now()), ids.clone());
    ids
}

/// `podeAbrirPainel`.
pub async fn pode_abrir_painel(dados: &Dados, user: u64) -> bool {
    eh_dono(user) || liberados(dados).await.contains(&user.to_string())
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
/// `listarAcessos`.
pub async fn listar(dados: &Dados) -> Vec<Document> {
    let Some(col) = dados.banco.secundaria(COLECAO) else {
        return Vec::new();
    };
    let mut lista = Vec::new();
    if let Ok(mut c) = col
        .find(doc! {})
        .sort(doc! { "adicionadoEm": -1 })
        .limit(100)
        .await
    {
        while let Some(Ok(d)) = c.next().await {
            lista.push(d);
        }
    }
    lista
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
/// `adicionarAcesso`: `Err` com a mensagem para a pessoa.
pub async fn adicionar(
    dados: &Dados,
    user: &str,
    nome: &str,
    por: &str,
) -> Result<Document, String> {
    let id = user.trim();
    if !id_valido(id) {
        return Err("ID do Discord inválido (só números, 15 a 21 dígitos).".into());
    }
    if id.parse::<u64>().is_ok_and(eh_dono) {
        return Err("Este é o dono do bot: ele já tem acesso.".into());
    }
    let col = dados
        .banco
        .secundaria(COLECAO)
        .ok_or("Banco indisponível.")?;
    if col
        .find_one(doc! { "userId": id })
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return Err("Esta pessoa já tem acesso.".into());
    }
    let novo = doc! {
        "_id": althea_mongo::bson::oid::ObjectId::new(),
        "userId": id, "nome": nome.chars().take(64).collect::<String>(),
        "adicionadoPor": por, "adicionadoEm": DateTime::now(), "__v": 0
    };
    col.insert_one(novo.clone())
        .await
        .map_err(|e| e.to_string())?;
    limpar_cache();
    Ok(novo)
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
/// `removerAcesso`.
pub async fn remover(dados: &Dados, user: &str) -> bool {
    let Some(col) = dados.banco.secundaria(COLECAO) else {
        return false;
    };
    let r = col.delete_one(doc! { "userId": user }).await;
    limpar_cache();
    r.is_ok_and(|r| r.deleted_count == 1)
}
