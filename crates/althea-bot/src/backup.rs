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

/// Baixa a cópia que acabou de subir e lê do começo ao fim: tamanho, compactação e todos os
/// registros. Cópia que não abre conta como backup que falhou.
async fn conferir(
    secundario: &Database,
    nome: &str,
    tamanho: i64,
    linhas: u64,
) -> Result<(), String> {
    let bruto = baixar(secundario, nome).await?;
    if i64::try_from(bruto.len()).ok() != Some(tamanho) {
        return Err(format!(
            "a cópia tem {} bytes e deviam ser {tamanho}",
            bruto.len()
        ));
    }
    let mut lidas = 0;
    for l in std::io::BufReader::new(flate2::read::GzDecoder::new(&bruto[..])).lines() {
        let l = l.map_err(|e| format!("a cópia não abre: {e}"))?;
        ler_linha(&l).ok_or("a cópia tem um registro ilegível")?;
        lidas += 1;
    }
    if lidas != linhas {
        return Err(format!(
            "a cópia tem {lidas} registros e deviam ser {linhas}"
        ));
    }
    Ok(())
}

async fn copiar(principal: &Database, secundario: &Database, nome: &str) -> Result<i64, String> {
    let (files, chunks) = colecoes(secundario);
    let mut envio = Envio {
        chunks: chunks.clone(),
        id: ObjectId::new(),
        n: 0,
        total: 0,
    };
    let mut linhas = 0u64;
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
                linhas += 1;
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
        conferir(secundario, nome, envio.total, linhas).await
    }
    .await;
    if let Err(erro) = resultado {
        // Um envio que não terminou, ou que não abre, não fica para trás.
        let _ = files.delete_one(doc! { "_id": envio.id }).await;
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

/// Chave repetida: o registro (ou outro com a mesma chave única) já está no banco.
fn ja_existe(erro: &mongodb::error::Error) -> bool {
    matches!(
        &*erro.kind,
        mongodb::error::ErrorKind::Write(mongodb::error::WriteFailure::WriteError(e))
            if e.code == 11_000
    )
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
            // Inserção direta: o registro volta igual (com `$setOnInsert` a ordem dos campos
            // mudava e um nome com ponto virava subdocumento). O que já existe não é tocado.
            match db.collection::<Document>(&c).insert_one(d).await {
                Ok(_) => item.1 += 1,
                Err(e) if ja_existe(&e) => {}
                Err(e) => return Err(e.to_string()),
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

    /// Banco com tudo o que o BSON guarda e vários pedaços no GridFS: a cópia restaurada num
    /// banco vazio volta igual, registro por registro e na mesma ordem de campos. Cópia
    /// estragada é percebida.
    #[tokio::test]
    async fn restaura_o_banco_inteiro() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let cliente = mongodb::Client::with_uri_str(&uri).await.expect("conecta");
        let sufixo = ObjectId::new().to_hex();
        let principal = cliente.database(&format!("bki_p_{sufixo}"));
        let secundario = cliente.database(&format!("bki_s_{sufixo}"));
        let destino = cliente.database(&format!("bki_d_{sufixo}"));
        let tipos = doc! {
            "_id": ObjectId::new(), "z": 1, "a": 2_i64, "duplo": 1.0, "texto": "ação 🚔 \n\"x\"",
            "vazio": "", "nulo": Bson::Null, "sim": true, "data": DateTime::from_millis(-5),
            "bytes": Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 255, 7] },
            "decimal": Bson::Decimal128("12.50".parse().expect("decimal")),
            "regex": Bson::RegularExpression(althea_mongo::bson::Regex { pattern: "^a".into(), options: "i".into() }),
            "hora": Bson::Timestamp(althea_mongo::bson::Timestamp { time: 9, increment: 2 }),
            "lista": [1, "b", { "c": [Bson::Null, 3.5] }], "sub": { "z": 1, "a": {} },
            "com.ponto": 1,
        };
        principal
            .collection::<Document>("configs")
            .insert_many([tipos, doc! { "_id": "texto como id" }, doc! { "_id": 7 }])
            .await
            .expect("insere");
        // Texto que não compacta, para a cópia passar de um pedaço de 255 KB.
        let muitas: Vec<Document> = (0..3000)
            .map(|i| {
                let ruido: String = (0..5).map(|_| uuid::Uuid::new_v4().to_string()).collect();
                doc! { "_id": ObjectId::new(), "n": i, "ruido": ruido }
            })
            .collect();
        principal
            .collection::<Document>("denuncias")
            .insert_many(muitas)
            .await
            .expect("insere");
        let tudo = |db: Database| async move {
            let mut saida: Vec<String> = Vec::new();
            for c in ["configs", "denuncias"] {
                let docs: Vec<Document> = db
                    .collection::<Document>(c)
                    .find(doc! {})
                    .sort(doc! { "_id": 1 })
                    .await
                    .expect("lê")
                    .try_collect()
                    .await
                    .expect("lê");
                saida.extend(docs.into_iter().map(|d| linha(c, d)));
            }
            saida
        };
        let tamanho = copiar(&principal, &secundario, "inteiro")
            .await
            .expect("copia");
        let (_, chunks) = colecoes(&secundario);
        assert!(chunks.count_documents(doc! {}).await.expect("conta") > 1);
        restaurar(Some(&destino), &secundario, Some("inteiro"))
            .await
            .expect("restaura");
        let original = tudo(principal.clone()).await;
        assert_eq!(original.len(), 3003);
        assert!(
            original == tudo(destino.clone()).await,
            "a restauração mudou algum registro"
        );

        // Falta um pedaço, ou o conteúdo mudou: a conferência acusa.
        assert!(
            conferir(&secundario, "inteiro", tamanho, 3003)
                .await
                .is_ok()
        );
        assert!(
            conferir(&secundario, "inteiro", tamanho, 3004)
                .await
                .is_err()
        );
        let pedaco = chunks
            .find_one_and_delete(doc! { "n": 1 })
            .await
            .expect("tira")
            .expect("tinha");
        assert!(
            conferir(&secundario, "inteiro", tamanho, 3003)
                .await
                .is_err()
        );
        let mut ruim = pedaco.clone();
        let mut bytes = pedaco.get_binary_generic("data").expect("dados").clone();
        for b in bytes.iter_mut().take(64) {
            *b ^= 0x5A;
        }
        ruim.insert(
            "data",
            Binary {
                subtype: BinarySubtype::Generic,
                bytes,
            },
        );
        chunks.insert_one(ruim).await.expect("põe");
        assert!(
            conferir(&secundario, "inteiro", tamanho, 3003)
                .await
                .is_err()
        );
        for db in [principal, secundario, destino] {
            let _ = db.drop().await;
        }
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
