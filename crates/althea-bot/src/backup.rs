//! Cópia de segurança do banco principal, uma vez por dia (`jobs/backupBanco.js`).
//!
//! As denúncias e as configurações do bot só existem no banco principal. Todo
//! dia o bot copia as coleções dele para um arquivo compactado (uma linha EJSON
//! canônica por registro: `{"c":"coleção","d":{...}}`) e guarda no banco
//! secundário, no GridFS `backups` — o mesmo formato do Node, então as cópias
//! de um servem para o outro. Ficam as últimas 7; as mais antigas são apagadas
//! só depois que a nova terminou de subir.
//!
//! Restaurar (`althea restaurar-backup`) só acrescenta: o que já existe no banco
//! (mesmo `_id`) não é tocado. Nada é apagado.

use std::io::{BufRead, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use althea_mongo::bson::spec::BinarySubtype;
use althea_mongo::bson::{Binary, Bson, DateTime, Document, doc, oid::ObjectId};
use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::TryStreamExt;
use mongodb::{Collection, Database};
use serde_json::{Value, json};

use crate::estado::Dados;

pub const BUCKET: &str = "backups";
pub const COPIAS_GUARDADAS: usize = 7;
const INTERVALO: Duration = Duration::from_secs(24 * 60 * 60);
const REPETICOES_MIN: [u64; 3] = [10, 20, 40];
const TAMANHO_DO_PEDACO: usize = 255 * 1024;

static RODANDO: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
#[allow(
    dead_code,
    reason = "mesmos campos do `ultimo` do Node; só o erro aparece na Saúde"
)]
pub struct Ultimo {
    pub nome: Option<String>,
    pub em: i64,
    pub tamanho: Option<i64>,
    pub erro: Option<String>,
}

static ULTIMO: Mutex<Option<Ultimo>> = Mutex::new(None);

fn colecoes(db: &Database) -> (Collection<Document>, Collection<Document>) {
    (
        db.collection(&format!("{BUCKET}.files")),
        db.collection(&format!("{BUCKET}.chunks")),
    )
}

/// `principal-2026-01-02-03-04-05.ndjson.gz` (o mesmo nome do Node).
pub fn nome_da_copia(ms: i64) -> String {
    let iso = crate::site::data_iso(ms);
    format!("principal-{}.ndjson.gz", iso[..19].replace([':', 'T'], "-"))
}

/// Uma linha do arquivo: `{"c":"coleção","d":{...}}` em EJSON canônico.
pub fn linha(colecao: &str, d: Document) -> String {
    let mut s =
        json!({ "c": colecao, "d": Bson::Document(d).into_canonical_extjson() }).to_string();
    s.push('\n');
    s
}

/// Lê uma linha de volta: `(coleção, documento)`.
pub fn ler_linha(texto: &str) -> Option<(String, Document)> {
    let v: Value = serde_json::from_str(texto.trim()).ok()?;
    let c = v.get("c")?.as_str()?.to_owned();
    match Bson::try_from(v.get("d")?.clone()).ok()? {
        Bson::Document(d) => Some((c, d)),
        _ => None,
    }
}

struct Envio {
    chunks: Collection<Document>,
    id: ObjectId,
    n: i32,
    total: i64,
}

impl Envio {
    async fn mandar(&mut self, pedaco: Vec<u8>) -> mongodb::error::Result<()> {
        self.total += i64::try_from(pedaco.len()).unwrap_or(0);
        self.chunks
            .insert_one(doc! {
                "files_id": self.id, "n": self.n,
                "data": Binary { subtype: BinarySubtype::Generic, bytes: pedaco },
            })
            .await?;
        self.n += 1;
        Ok(())
    }

    async fn esvaziar(
        &mut self,
        gz: &mut GzEncoder<Vec<u8>>,
        tudo: bool,
    ) -> mongodb::error::Result<()> {
        loop {
            let buf = gz.get_mut();
            if buf.is_empty() || (!tudo && buf.len() < TAMANHO_DO_PEDACO) {
                return Ok(());
            }
            let fim = buf.len().min(TAMANHO_DO_PEDACO);
            let pedaco: Vec<u8> = buf.drain(..fim).collect();
            self.mandar(pedaco).await?;
        }
    }
}

async fn copiar(principal: &Database, secundario: &Database, nome: &str) -> Result<i64, String> {
    let (files, chunks) = colecoes(secundario);
    let mut envio = Envio {
        chunks: chunks.clone(),
        id: ObjectId::new(),
        n: 0,
        total: 0,
    };
    let resultado: Result<(), String> = async {
        let mut nomes: Vec<String> = principal
            .list_collection_names()
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|n| !n.starts_with("system."))
            .collect();
        nomes.sort();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        for c in &nomes {
            let mut cursor = principal
                .collection::<Document>(c)
                .find(doc! {})
                .await
                .map_err(|e| e.to_string())?;
            while let Some(d) = cursor.try_next().await.map_err(|e| e.to_string())? {
                gz.write_all(linha(c, d).as_bytes())
                    .map_err(|e| e.to_string())?;
                envio
                    .esvaziar(&mut gz, false)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        let resto = gz.finish().map_err(|e| e.to_string())?;
        for pedaco in resto.chunks(TAMANHO_DO_PEDACO) {
            envio
                .mandar(pedaco.to_vec())
                .await
                .map_err(|e| e.to_string())?;
        }
        files
            .insert_one(doc! {
                "_id": envio.id, "length": envio.total,
                "chunkSize": i32::try_from(TAMANHO_DO_PEDACO).unwrap_or(0),
                "uploadDate": DateTime::now(), "filename": nome,
                "metadata": { "banco": principal.name() },
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    .await;
    if let Err(erro) = resultado {
        // Pedaços de um envio que não terminou não ficam para trás.
        let _ = chunks.delete_many(doc! { "files_id": envio.id }).await;
        return Err(erro);
    }
    Ok(envio.total)
}

async fn apagar_antigas(secundario: &Database) {
    let (files, chunks) = colecoes(secundario);
    let Ok(cursor) = files
        .find(doc! {})
        .sort(doc! { "uploadDate": -1 })
        .projection(doc! { "_id": 1 })
        .await
    else {
        return;
    };
    let copias: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    for antiga in copias.into_iter().skip(COPIAS_GUARDADAS) {
        if let Some(id) = antiga.get("_id").cloned() {
            let _ = chunks.delete_many(doc! { "files_id": id.clone() }).await;
            let _ = files.delete_one(doc! { "_id": id }).await;
        }
    }
}

/// Faz uma cópia agora. `None` se outra já está rodando ou não há banco secundário.
pub async fn fazer_backup(dados: &Dados) -> Option<Ultimo> {
    let secundario = dados.banco.db_secundario()?;
    if RODANDO.swap(true, Ordering::SeqCst) {
        return None;
    }
    let agora = DateTime::now().timestamp_millis();
    let nome = nome_da_copia(agora);
    let ultimo = match copiar(dados.banco.db_principal(), secundario, &nome).await {
        Ok(tamanho) => {
            apagar_antigas(secundario).await;
            tracing::info!("Backup do banco principal salvo: {nome}");
            Ultimo {
                nome: Some(nome),
                em: agora,
                tamanho: Some(tamanho),
                erro: None,
            }
        }
        Err(erro) => {
            tracing::warn!("Backup do banco principal falhou: {erro}");
            Ultimo {
                nome: None,
                em: agora,
                tamanho: None,
                erro: Some(erro),
            }
        }
    };
    *ULTIMO.lock().unwrap_or_else(|e| e.into_inner()) = Some(ultimo.clone());
    RODANDO.store(false, Ordering::SeqCst);
    Some(ultimo)
}

async fn copias(dados: &Dados) -> Vec<Document> {
    let Some(db) = dados.banco.db_secundario() else {
        return Vec::new();
    };
    match colecoes(db)
        .0
        .find(doc! {})
        .sort(doc! { "uploadDate": -1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Para a tela Saúde: a última cópia e quantas existem.
pub async fn resumo_dos_backups(dados: &Dados) -> Value {
    let lista = copias(dados).await;
    let falha = ULTIMO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .and_then(|u| {
            u.erro
                .map(|e| json!({ "em": crate::site::data_iso(u.em), "erro": e }))
        });
    let ultima = lista.first().map(|c| {
        let tamanho = c.get("length").and_then(|b| b.as_i64().or_else(|| b.as_i32().map(i64::from))).unwrap_or(0);
        json!({
            "nome": c.get_str("filename").unwrap_or(""),
            "em": c.get_datetime("uploadDate").map(|d| crate::site::data_iso(d.timestamp_millis())).ok(),
            "tamanhoKb": (tamanho + 512) / 1024,
        })
    });
    json!({ "ultimaFalha": falha, "copias": lista.len(), "ultima": ultima })
}

/// Faz a cópia e, se falhar, tenta de novo em 10, 20 e 40 minutos; na última,
/// avisa no Log Admin.
async fn fazer_com_repeticao(ctx: serenity::all::Context, dados: &'static Dados) {
    for tentativa in 0..=REPETICOES_MIN.len() {
        let Some(r) = fazer_backup(dados).await else {
            return;
        };
        let Some(erro) = r.erro else {
            return;
        };
        if let Some(min) = REPETICOES_MIN.get(tentativa) {
            tracing::warn!("Backup: nova tentativa em {min} min.");
            tokio::time::sleep(Duration::from_secs(min * 60)).await;
        } else {
            let erro: String = erro.chars().take(200).collect();
            crate::saude_banco::avisar_no_log(
                &ctx,
                &format!(
                    "⚠️ O backup diário do banco principal falhou {} vezes seguidas (último erro: {erro}). Ele tenta de novo amanhã; confira o banco.",
                    REPETICOES_MIN.len() + 1
                ),
                0x00E6_7E22,
            )
            .await;
        }
    }
}

use poise::serenity_prelude as serenity;

/// Ao ligar, faz uma cópia se a última tiver mais de um dia; depois, uma por dia.
pub fn iniciar(ctx: serenity::Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let recente = copias(dados).await.first().and_then(|c| {
                c.get_datetime("uploadDate")
                    .ok()
                    .map(|d| d.timestamp_millis())
            });
            let agora = DateTime::now().timestamp_millis();
            if recente.is_none_or(|em| agora - em >= 24 * 60 * 60 * 1000) {
                fazer_com_repeticao(ctx.clone(), dados).await;
            }
            crate::agendador::agendar("backupBanco", INTERVALO, None, move || {
                let ctx = ctx.clone();
                async move {
                    fazer_com_repeticao(ctx, dados).await;
                    Ok(())
                }
            });
        });
    });
}

// ---------- restaurar (scripts/restaurar-backup.js) ----------

async fn baixar(secundario: &Database, nome: &str) -> Result<Vec<u8>, String> {
    let (files, chunks) = colecoes(secundario);
    let f = files
        .find_one(doc! { "filename": nome })
        .sort(doc! { "uploadDate": -1 })
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("cópia {nome} não encontrada"))?;
    let id = f.get("_id").cloned().unwrap_or(Bson::Null);
    let mut cursor = chunks
        .find(doc! { "files_id": id })
        .sort(doc! { "n": 1 })
        .await
        .map_err(|e| e.to_string())?;
    let mut tudo = Vec::new();
    while let Some(c) = cursor.try_next().await.map_err(|e| e.to_string())? {
        if let Ok(b) = c.get_binary_generic("data") {
            tudo.extend_from_slice(b);
        }
    }
    Ok(tudo)
}

/// `althea restaurar-backup [nome] [--confirmar]`. Sem nome, lista as cópias.
/// Sem `--confirmar`, só mostra o que a cópia tem.
pub async fn restaurar(
    principal: Option<&Database>,
    secundario: &Database,
    nome: Option<&str>,
) -> Result<String, String> {
    let Some(nome) = nome else {
        let (files, _) = colecoes(secundario);
        let lista: Vec<Document> = files
            .find(doc! {})
            .sort(doc! { "uploadDate": -1 })
            .await
            .map_err(|e| e.to_string())?
            .try_collect()
            .await
            .map_err(|e| e.to_string())?;
        if lista.is_empty() {
            return Ok("Nenhuma cópia guardada ainda.".into());
        }
        return Ok(lista
            .iter()
            .map(|c| {
                let kb = c
                    .get("length")
                    .and_then(|b| b.as_i64().or_else(|| b.as_i32().map(i64::from)))
                    .unwrap_or(0)
                    / 1024;
                let em = c
                    .get_datetime("uploadDate")
                    .map(|d| crate::site::data_iso(d.timestamp_millis()))
                    .unwrap_or_default();
                format!("{}   {kb} KB   {em}", c.get_str("filename").unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("\n"));
    };
    let bruto = baixar(secundario, nome).await?;
    let leitor = std::io::BufReader::new(flate2::read::GzDecoder::new(&bruto[..]));
    let mut contagem: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
    for l in leitor.lines() {
        let l = l.map_err(|e| e.to_string())?;
        if l.trim().is_empty() {
            continue;
        }
        let (c, d) = ler_linha(&l).ok_or("linha inválida na cópia")?;
        let item = contagem.entry(c.clone()).or_default();
        item.0 += 1;
        if let Some(db) = principal {
            let id = d.get("_id").cloned().unwrap_or(Bson::Null);
            let r = db
                .collection::<Document>(&c)
                .update_one(doc! { "_id": id }, doc! { "$setOnInsert": d })
                .upsert(true)
                .await
                .map_err(|e| e.to_string())?;
            if r.upserted_id.is_some() {
                item.1 += 1;
            }
        }
    }
    let mut saida: Vec<String> = contagem
        .iter()
        .map(|(c, (na, rest))| {
            if principal.is_some() {
                format!("{c:<28} {na:>8} na cópia   {rest} restaurados")
            } else {
                format!("{c:<28} {na:>8} na cópia")
            }
        })
        .collect();
    if principal.is_none() {
        saida.push("\nNada foi gravado. Para restaurar, rode de novo com --confirmar.".into());
    }
    Ok(saida.join("\n"))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nome_e_linha() {
        assert_eq!(
            nome_da_copia(1_767_236_400_000),
            "principal-2026-01-01-03-00-00.ndjson.gz"
        );
        let id = ObjectId::from_bytes([0x65, 0xa0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let d = doc! { "_id": id, "n": 1, "x": 1.5, "em": DateTime::from_millis(5), "s": "a" };
        let l = linha("denuncias", d.clone());
        assert!(l.starts_with(r#"{"c":"denuncias","d":{"_id":{"$oid":"65a000000000000000000001"},"n":{"$numberInt":"1"}"#));
        assert_eq!(ler_linha(&l), Some(("denuncias".to_owned(), d)));
    }

    /// Faz uma cópia de um banco de teste e restaura num banco vazio.
    #[tokio::test]
    async fn copia_e_restaura() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let Ok(cliente) = mongodb::Client::with_uri_str(&uri).await else {
            return;
        };
        let sufixo = ObjectId::new().to_hex();
        let principal = cliente.database(&format!("bk_p_{sufixo}"));
        let secundario = cliente.database(&format!("bk_s_{sufixo}"));
        let destino = cliente.database(&format!("bk_d_{sufixo}"));
        let grande = "x".repeat(300 * 1024);
        let col = principal.collection::<Document>("denuncias");
        let _ = col.insert_one(doc! { "_id": 1, "a": "um" }).await;
        let _ = col.insert_one(doc! { "_id": 2, "b": grande.clone() }).await;
        let _ = principal
            .collection::<Document>("configs")
            .insert_one(doc! { "_id": "g", "c": true })
            .await;
        let tamanho = copiar(&principal, &secundario, "teste.ndjson.gz").await;
        assert!(tamanho.is_ok());
        let lista = restaurar(None, &secundario, None).await.unwrap_or_default();
        assert!(lista.contains("teste.ndjson.gz"));
        let previa = restaurar(None, &secundario, Some("teste.ndjson.gz"))
            .await
            .unwrap_or_default();
        assert!(previa.contains("Nada foi gravado"));
        assert_eq!(
            destino
                .collection::<Document>("denuncias")
                .count_documents(doc! {})
                .await
                .unwrap_or(9),
            0
        );
        let _ = destino
            .collection::<Document>("denuncias")
            .insert_one(doc! { "_id": 1, "a": "mudado" })
            .await;
        let feito = restaurar(Some(&destino), &secundario, Some("teste.ndjson.gz"))
            .await
            .unwrap_or_default();
        assert!(feito.contains("1 restaurados"), "{feito}");
        let d2 = destino
            .collection::<Document>("denuncias")
            .find_one(doc! { "_id": 2 })
            .await
            .ok()
            .flatten();
        assert_eq!(
            d2.and_then(|d| d.get_str("b").ok().map(str::len)),
            Some(grande.len())
        );
        // O que já existia não é tocado.
        let d1 = destino
            .collection::<Document>("denuncias")
            .find_one(doc! { "_id": 1 })
            .await
            .ok()
            .flatten();
        assert_eq!(
            d1.and_then(|d| d.get_str("a").ok().map(str::to_owned))
                .as_deref(),
            Some("mudado")
        );
        for db in [principal, secundario, destino] {
            let _ = db.drop().await;
        }
    }
}
