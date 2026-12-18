//! Porta de `site/rotas/chat.js` e `chatSala.js`: o chat do site, uma sala por servidor.
//! Os anexos ficam no GridFS `chatArquivos` (o mesmo formato que o Node grava).

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use althea_mongo::bson::{
    Binary, Bson, DateTime, Document, doc, oid::ObjectId, spec::BinarySubtype,
};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};

use super::comum::{self, campo, id_de, texto, texto_js};
use super::denuncias::{Conexao, com_cabecalhos, nome_do_arquivo, percent_decode, user_id};
use super::eventos::{self, Evento};
use super::protecao::Limitador;
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso, push};

type Res<T> = Result<T, ErroHttp>;

const LIMITE_TEXTO: usize = 500;
const MENSAGENS_NA_TELA: i64 = 100;
const CASTIGO_MAXIMO_MIN: i64 = 30 * 24 * 60;
const LIMITE_ARQUIVO_BYTES: usize = 20 * 1024 * 1024;
const TAMANHO_DO_PEDACO: usize = 255 * 1024;
const TIPOS_DE_ARQUIVO: [(&str, &str); 11] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("mp4", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("wav", "audio/wav"),
];
const FLOOD_MENSAGENS: usize = 5;
const FLOOD_EM_MS: i64 = 8 * 1000;
const FLOOD_REPETIDAS: usize = 3;
const FLOOD_REPETIDAS_EM_MS: i64 = 60 * 1000;
const CASTIGOS_POR_FLOOD_MIN: [i64; 3] = [5, 30, 120];
const MAX_MENCOES: usize = 5;
const PRAZO_APAGAR_PROPRIA_MS: i64 = 5 * 60 * 1000;
pub const EMOJIS: [&str; 6] = ["👍", "❤️", "😂", "😮", "✅", "❌"];
pub const MODOS_LENTOS_SEG: [i64; 6] = [0, 5, 10, 30, 60, 300];

static ULTIMA_FALA: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Mutex::default);
type Recentes = HashMap<String, Vec<(i64, String)>>;
static RECENTES: LazyLock<Mutex<Recentes>> = LazyLock::new(Mutex::default);
static PODE_FALAR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(8, 30 * 1000));
static PODE_ENVIAR_ARQUIVO: LazyLock<Limitador> =
    LazyLock::new(|| Limitador::new(5, 5 * 60 * 1000));
static PODE_REAGIR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(30, 60 * 1000));
static PODE_SINALIZAR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(5, 10 * 60 * 1000));

fn canal_do_chat(guild: u64) -> String {
    format!("chat:{guild}")
}

fn mudou(guild: u64) {
    eventos::avisar_mudanca(&canal_do_chat(guild));
}

/// `ehFlood`: muitas mensagens em poucos segundos ou a mesma repetida.
pub fn eh_flood(chave: &str, t: &str, agora: i64) -> bool {
    let mut tabela = RECENTES.lock().unwrap_or_else(|e| e.into_inner());
    let mut recentes: Vec<(i64, String)> = tabela
        .get(chave)
        .map(|v| {
            v.iter()
                .filter(|(em, _)| agora - em < FLOOD_REPETIDAS_EM_MS)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    recentes.push((agora, t.to_lowercase()));
    if tabela.len() > 5000 {
        tabela.clear();
    }
    let rapidas = recentes
        .iter()
        .filter(|(em, _)| agora - em < FLOOD_EM_MS)
        .count();
    let ultimas = &recentes[recentes.len().saturating_sub(FLOOD_REPETIDAS)..];
    let repetiu = !t.is_empty()
        && ultimas.len() == FLOOD_REPETIDAS
        && ultimas.iter().all(|(_, x)| *x == ultimas[0].1);
    tabela.insert(chave.to_owned(), recentes);
    rapidas >= FLOOD_MENSAGENS || repetiu
}

// ---------- presença ----------

#[derive(Clone)]
struct Pessoa {
    id: String,
    nome: String,
    staff: bool,
}

static PRESENCA: LazyLock<Mutex<HashMap<u64, HashMap<u64, Pessoa>>>> =
    LazyLock::new(Mutex::default);
static PROXIMA: AtomicU64 = AtomicU64::new(1);

struct NaSala {
    guild: u64,
    n: u64,
}

impl Drop for NaSala {
    fn drop(&mut self) {
        let mut p = PRESENCA.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = p.get_mut(&self.guild) {
            s.remove(&self.n);
            if s.is_empty() {
                p.remove(&self.guild);
            }
        }
        drop(p);
        mudou(self.guild);
    }
}

fn entrar_na_presenca(guild: u64, pessoa: Pessoa) -> NaSala {
    let n = PROXIMA.fetch_add(1, Ordering::Relaxed);
    PRESENCA
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(guild)
        .or_default()
        .insert(n, pessoa);
    NaSala { guild, n }
}

/// `quemEstaOnline`: staff primeiro, depois por nome.
fn quem_esta_online(guild: u64) -> Vec<Pessoa> {
    let p = PRESENCA.lock().unwrap_or_else(|e| e.into_inner());
    let mut unicos: Vec<Pessoa> = Vec::new();
    for x in p
        .get(&guild)
        .map(|m| m.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
    {
        match unicos.iter_mut().find(|u| u.id == x.id) {
            Some(u) => *u = x,
            None => unicos.push(x),
        }
    }
    unicos.sort_by(|a, b| {
        b.staff
            .cmp(&a.staff)
            .then_with(|| a.nome.to_lowercase().cmp(&b.nome.to_lowercase()))
    });
    unicos
}

// ---------- banco ----------

fn col(site: &SiteEstado, nome: &str) -> Res<mongodb::Collection<Document>> {
    site.dados
        .banco
        .secundaria(nome)
        .ok_or_else(ErroHttp::interno)
}

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

fn data_ms(d: &Document, c: &str) -> Option<i64> {
    d.get_datetime(c).ok().map(|x| x.timestamp_millis())
}

fn em_vigor(d: &Document) -> bool {
    data_ms(d, "expiraEm").is_none_or(|e| e > comum::agora_ms())
}

async fn ler_sala(site: &SiteEstado, guild: u64) -> (i64, bool) {
    let s = match site.dados.banco.secundaria("chatsalas") {
        Some(c) => c
            .find_one(doc! { "guildId": guild.to_string() })
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let s = s.unwrap_or_default();
    let lento = match s.get("modoLentoSeg") {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(clippy::cast_possible_truncation, reason = "segundos")]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    };
    (lento, s.get_bool("fechado").unwrap_or(false))
}

async fn registrar_moderacao(site: &SiteEstado, d: Document) {
    if let Some(c) = site.dados.banco.secundaria("chatmoderacaos") {
        let mut base = doc! { "motivo": "", "minutos": Bson::Null, "trecho": "", "em": DateTime::now(), "__v": 0 };
        base.extend(d);
        let _ = c
            .insert_one(crate::retencao::marcado(base, "chatmoderacaos"))
            .await;
    }
}

fn cortar(s: &str, n: usize) -> String {
    let u: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&u)
}

fn tam(s: &str) -> usize {
    s.encode_utf16().count()
}

fn trecho_de(d: &Document, n: usize) -> String {
    let t = texto(d, "texto");
    let base = if t.is_empty() {
        format!(
            "[arquivo] {}",
            d.get_document("anexo")
                .map(|a| texto(a, "nome"))
                .unwrap_or_default()
        )
    } else {
        t
    };
    cortar(&base, n)
}

/// `horario.format(...).replace(',', ' às')`: "18/12/2026 às 14:30" em Brasília.
fn horario(ms: i64) -> String {
    let local = ms - 3 * 3_600_000;
    let (a, m, d) = crate::retencao::civil(local.div_euclid(86_400_000));
    let min = local.rem_euclid(86_400_000) / 60_000;
    format!("{d:02}/{m:02}/{a:04} às {:02}:{:02}", min / 60, min % 60)
}

fn serializar_reacoes(d: &Document, usuario: &str) -> Vec<Value> {
    d.get_array("reacoes")
        .map(|l| {
            l.iter()
                .filter_map(Bson::as_document)
                .filter_map(|r| {
                    let us: Vec<&str> = r.get_array("usuarios").ok()?.iter().filter_map(Bson::as_str).collect();
                    (!us.is_empty()).then(|| json!({ "emoji": texto(r, "emoji"), "total": us.len(), "minha": us.contains(&usuario) }))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn serializar(d: &Document, guild: u64, usuario: &str) -> Value {
    let resp = d
        .get_document("resposta")
        .ok()
        .filter(|r| !texto(r, "id").is_empty());
    let anexo = d
        .get_document("anexo")
        .ok()
        .filter(|a| a.get_object_id("arquivoId").is_ok());
    json!({
        "id": id_de(d), "autorId": campo(d, "autorId"), "autorNome": campo(d, "autorNome"), "texto": texto(d, "texto"),
        "mencoes": d.get_array("mencoes").map_or_else(|_| json!([]), |_| campo(d, "mencoes")),
        "todos": d.get_bool("todos").unwrap_or(false),
        "canal": if texto(d, "canal") == "avisos" { "avisos" } else { "geral" },
        "resposta": resp.map_or(Value::Null, |r| json!({ "id": campo(r, "id"), "autorId": campo(r, "autorId"), "autorNome": campo(r, "autorNome"), "trecho": campo(r, "trecho") })),
        "reacoes": serializar_reacoes(d, usuario),
        "criadaEm": campo(d, "criadaEm"),
        "anexo": anexo.map_or(Value::Null, |a| json!({
            "nome": campo(a, "nome"), "tipo": campo(a, "tipo"), "tamanho": campo(a, "tamanho"),
            "url": format!("/api/chat/arquivos/{}?guildId={guild}", a.get_object_id("arquivoId").map(|o| o.to_hex()).unwrap_or_default())
        })),
    })
}

// ---------- GridFS ----------

fn arquivos(
    site: &SiteEstado,
) -> Res<(mongodb::Collection<Document>, mongodb::Collection<Document>)> {
    Ok((
        col(site, "chatArquivos.files")?,
        col(site, "chatArquivos.chunks")?,
    ))
}

async fn guardar_arquivo(site: &SiteEstado, dados: &[u8], nome: &str, guild: u64) -> Res<ObjectId> {
    let (files, chunks) = arquivos(site)?;
    let id = ObjectId::new();
    let pedacos: Vec<Document> = dados
        .chunks(TAMANHO_DO_PEDACO)
        .enumerate()
        .map(|(n, p)| {
            doc! { "files_id": id, "n": i32::try_from(n).unwrap_or(i32::MAX), "data": Binary { subtype: BinarySubtype::Generic, bytes: p.to_vec() } }
        })
        .collect();
    if !pedacos.is_empty() {
        chunks.insert_many(pedacos).await.map_err(ErroHttp::de)?;
    }
    let mut meta = doc! { "guildId": guild.to_string() };
    if let Some(v) = crate::retencao::marcado(doc! {}, "chatarquivos").get(crate::retencao::CAMPO) {
        meta.insert(crate::retencao::CAMPO, v.clone());
    }
    files
        .insert_one(doc! {
            "_id": id, "length": i64::try_from(dados.len()).unwrap_or(0), "chunkSize": i32::try_from(TAMANHO_DO_PEDACO).unwrap_or(0),
            "uploadDate": DateTime::now(), "filename": nome, "metadata": meta,
        })
        .await
        .map_err(ErroHttp::de)?;
    Ok(id)
}

async fn apagar_arquivo(site: &SiteEstado, id: ObjectId) {
    if let Ok((files, chunks)) = arquivos(site) {
        let _ = files.delete_one(doc! { "_id": id }).await;
        let _ = chunks.delete_many(doc! { "files_id": id }).await;
    }
}

/// `limparArquivosAntigos`.
pub async fn limpar_arquivos_antigos(dados: &crate::estado::Dados) {
    let (Some(files), Some(chunks)) = (
        dados.banco.secundaria("chatArquivos.files"),
        dados.banco.secundaria("chatArquivos.chunks"),
    ) else {
        return;
    };
    let agora = DateTime::now();
    let vencidos = coletar(
        files
            .find(doc! { "$or": [ { crate::retencao::CAMPO: { "$lte": agora } }, { format!("metadata.{}", crate::retencao::CAMPO): { "$lte": agora } } ] })
            .limit(100)
            .projection(doc! { "_id": 1 })
            .await,
    )
    .await;
    for f in vencidos {
        if let Some(id) = f.get("_id").cloned() {
            let _ = chunks.delete_many(doc! { "files_id": id.clone() }).await;
            let _ = files.delete_one(doc! { "_id": id }).await;
        }
    }
}

/// Lê os bytes `inicio..=fim` do arquivo, pedaço por pedaço.
async fn ler_trecho(site: &SiteEstado, id: ObjectId, inicio: usize, fim: usize) -> Res<Vec<u8>> {
    let (files, chunks) = arquivos(site)?;
    let f = files
        .find_one(doc! { "_id": id })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(|| ErroHttp::novo(404, "Arquivo não encontrado."))?;
    let pedaco = match f.get("chunkSize") {
        Some(Bson::Int32(n)) => usize::try_from(*n).unwrap_or(TAMANHO_DO_PEDACO),
        Some(Bson::Int64(n)) => usize::try_from(*n).unwrap_or(TAMANHO_DO_PEDACO),
        _ => TAMANHO_DO_PEDACO,
    }
    .max(1);
    let (primeiro, ultimo) = (inicio / pedaco, fim / pedaco);
    let lista = coletar(
        chunks
            .find(doc! { "files_id": id, "n": { "$gte": i64::try_from(primeiro).unwrap_or(0), "$lte": i64::try_from(ultimo).unwrap_or(0) } })
            .sort(doc! { "n": 1 })
            .await,
    )
    .await;
    let mut saida = Vec::with_capacity(fim - inicio + 1);
    for c in &lista {
        let n = match c.get("n") {
            Some(Bson::Int32(n)) => usize::try_from(*n).unwrap_or(0),
            Some(Bson::Int64(n)) => usize::try_from(*n).unwrap_or(0),
            _ => continue,
        };
        let Ok(dados) = c.get_binary_generic("data") else {
            continue;
        };
        let base = n * pedaco;
        let de = inicio.saturating_sub(base).min(dados.len());
        let ate = (fim + 1).saturating_sub(base).min(dados.len());
        if de < ate {
            saida.extend_from_slice(&dados[de..ate]);
        }
    }
    Ok(saida)
}

// ---------- acesso ----------

fn guild_q(q: &HashMap<String, String>) -> &str {
    q.get("guildId").map_or("", String::as_str)
}

fn guild_c(c: &Value) -> String {
    texto_js(c.get("guildId").unwrap_or(&Value::Null))
}

async fn exigir_membro(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    acesso::acesso_ao_servidor(site, user_id(u), guild)
        .await?
        .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))
}

async fn exigir_staff(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    let a = exigir_membro(site, u, guild).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "Apenas a staff pode fazer isso no chat.",
        ));
    }
    Ok(a)
}

async fn banimento_de(site: &SiteEstado, guild: u64, usuario: &str) -> Option<Document> {
    site.dados
        .banco
        .secundaria("chatbanimentos")?
        .find_one(doc! { "guildId": guild.to_string(), "usuarioId": usuario })
        .await
        .ok()
        .flatten()
        .filter(em_vigor)
}

async fn exigir_nao_banido(site: &SiteEstado, u: &Usuario, a: &acesso::Acesso) -> Res<()> {
    let Some(b) = banimento_de(site, a.guild_id, &u.id).await else {
        return Ok(());
    };
    let motivo = texto(&b, "motivo");
    let motivo = if motivo.is_empty() {
        String::new()
    } else {
        format!(" Motivo: {motivo}")
    };
    Err(ErroHttp::novo(
        403,
        match data_ms(&b, "expiraEm") {
            Some(e) => format!("Você está de castigo no chat até {}.{motivo}", horario(e)),
            None => format!("Você foi banido do chat deste servidor pela staff.{motivo}"),
        },
    ))
}

fn validar_texto(t: &str, a: &acesso::Acesso) -> Res<()> {
    if tam(t) > LIMITE_TEXTO {
        return Err(ErroHttp::novo(
            400,
            format!("A mensagem pode ter no máximo {LIMITE_TEXTO} caracteres."),
        ));
    }
    if !a.papeis.staff {
        if crate::strikes::contem_link_proibido(t) {
            return Err(ErroHttp::novo(
                400,
                "A mensagem contém um link que não é permitido.",
            ));
        }
        if crate::strikes::contem_palavra_proibida(t) {
            return Err(ErroHttp::novo(
                400,
                "A mensagem contém palavras que não são permitidas.",
            ));
        }
    }
    Ok(())
}

fn id_do_bot(site: &SiteEstado) -> String {
    site.cache.current_user().id.to_string()
}

/// `barrarFlood`: castigo automático. A staff fica de fora.
async fn barrar_flood(site: &SiteEstado, u: &Usuario, a: &acesso::Acesso, t: &str) -> Res<()> {
    let chave = format!("{}:{}", a.guild_id, u.id);
    if a.papeis.staff || !eh_flood(&chave, t, comum::agora_ms()) {
        return Ok(());
    }
    let bot = id_do_bot(site);
    let g = a.guild_id.to_string();
    let desde = DateTime::from_millis(comum::agora_ms() - 86_400_000);
    let anteriores = match site.dados.banco.secundaria("chatmoderacaos") {
        Some(c) => c
            .count_documents(doc! { "guildId": &g, "alvoId": &u.id, "staffId": &bot, "acao": "castigo", "em": { "$gte": desde } })
            .await
            .unwrap_or(0),
        None => 0,
    };
    let minutos = CASTIGOS_POR_FLOOD_MIN[usize::try_from(anteriores)
        .unwrap_or(usize::MAX)
        .min(CASTIGOS_POR_FLOOD_MIN.len() - 1)];
    let motivo = "Flood no chat (castigo automático)";
    col(site, "chatbanimentos")?
        .update_one(
            doc! { "guildId": &g, "usuarioId": &u.id },
            doc! {
                "$set": { "banidoPor": &bot, "motivo": motivo, "criadoEm": DateTime::now(), "expiraEm": DateTime::from_millis(comum::agora_ms() + minutos * 60_000) },
                "$setOnInsert": { "__v": 0 }
            },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    registrar_moderacao(site, doc! { "guildId": &g, "staffId": &bot, "alvoId": &u.id, "acao": "castigo", "motivo": motivo, "minutos": minutos }).await;
    RECENTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&chave);
    mudou(a.guild_id);
    Err(ErroHttp::novo(
        429,
        format!(
            "Muitas mensagens seguidas. Você recebeu um castigo automático de {minutos} minutos no chat."
        ),
    ))
}

async fn e_membro(site: &SiteEstado, guild: u64, id: &str) -> bool {
    let Ok(n) = id.parse::<u64>() else {
        return false;
    };
    let gid = serenity::GuildId::new(guild);
    if site
        .cache
        .guild(gid)
        .is_some_and(|g| g.members.contains_key(&serenity::UserId::new(n)))
    {
        return true;
    }
    site.http
        .get_member(gid, serenity::UserId::new(n))
        .await
        .is_ok()
}

async fn mencoes_validas(site: &SiteEstado, guild: u64, t: &str, autor: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for i in comum::extrair_mencoes(t).usuarios {
        if i != autor && !ids.contains(&i) {
            ids.push(i);
        }
    }
    ids.truncate(MAX_MENCOES);
    let mut v = Vec::new();
    for i in ids {
        if e_membro(site, guild, &i).await {
            v.push(i);
        }
    }
    v
}

fn marca_todos(a: &acesso::Acesso, t: &str) -> bool {
    static R: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)(^|\s)@(all|todos)($|[^\w])").expect("regex"));
    a.papeis.staff && R.is_match(t)
}

async fn inscritos_do_servidor(site: &SiteEstado, guild: u64, exceto: &str) -> Vec<String> {
    let Some(c) = site.dados.banco.secundaria("inscricaopushes") else {
        return Vec::new();
    };
    let ids: Vec<String> = c
        .distinct("usuarioId", doc! {})
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| b.as_str().map(str::to_owned))
        .filter(|i| i != exceto)
        .take(2000)
        .collect();
    let mut v = Vec::new();
    for i in ids {
        if e_membro(site, guild, &i).await {
            v.push(i);
        }
    }
    v
}

async fn exigir_sala_aberta(
    site: &SiteEstado,
    u: &Usuario,
    a: &acesso::Acesso,
    pedido: Option<&str>,
) -> Res<&'static str> {
    let canal = if pedido == Some("avisos") {
        "avisos"
    } else {
        "geral"
    };
    if a.papeis.staff {
        return Ok(canal);
    }
    if canal == "avisos" {
        return Err(ErroHttp::novo(403, "Na aba de avisos só a staff escreve."));
    }
    let (lento, fechado) = ler_sala(site, a.guild_id).await;
    if fechado {
        return Err(ErroHttp::novo(
            403,
            "O chat está fechado pela staff no momento.",
        ));
    }
    if lento > 0 {
        let chave = format!("{}:{}", a.guild_id, u.id);
        let agora = comum::agora_ms();
        let mut t = ULTIMA_FALA.lock().unwrap_or_else(|e| e.into_inner());
        let falta = lento * 1000 - (agora - t.get(&chave).copied().unwrap_or(0));
        if falta > 0 {
            return Err(ErroHttp::novo(
                429,
                format!(
                    "Modo lento ligado: aguarde {} s para escrever de novo.",
                    (falta + 999) / 1000
                ),
            ));
        }
        if t.len() > 5000 {
            t.clear();
        }
        t.insert(chave, agora);
    }
    Ok(canal)
}

async fn resposta_para(site: &SiteEstado, guild: u64, id: Option<&Value>) -> Option<Document> {
    let oid = comum::objeto_id(&texto_js(id?))?;
    let o = site
        .dados
        .banco
        .secundaria("chatmensagems")?
        .find_one(doc! { "_id": oid, "guildId": guild.to_string(), "apagadaEm": Bson::Null })
        .projection(doc! { "autorId": 1, "autorNome": 1, "texto": 1, "anexo": 1 })
        .await
        .ok()
        .flatten()?;
    Some(
        doc! { "id": oid.to_hex(), "autorId": texto(&o, "autorId"), "autorNome": texto(&o, "autorNome"), "trecho": trecho_de(&o, 120) },
    )
}

fn sem_mencoes(t: &str) -> String {
    static R: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<@!?\d{15,21}>").expect("regex"));
    cortar(&R.replace_all(t, "@"), 120)
}

async fn publicar(
    site: &SiteEstado,
    u: &Usuario,
    a: &acesso::Acesso,
    t: &str,
    anexo: Option<Document>,
    canal: &str,
    resposta: Option<Document>,
) -> Res<Value> {
    let nome = {
        let n = comum::nome_no_servidor(&a.membro);
        if n.is_empty() { u.nome.clone() } else { n }
    };
    let mut mencoes = mencoes_validas(site, a.guild_id, t, &u.id).await;
    if let Some(r) = &resposta {
        let autor = texto(r, "autorId");
        if autor != u.id && !mencoes.contains(&autor) {
            mencoes.push(autor);
        }
    }
    let todos = marca_todos(a, t);
    let id = ObjectId::new();
    let mut d = doc! {
        "_id": id, "guildId": a.guild_id.to_string(), "autorId": &u.id, "autorNome": &nome, "texto": t,
        "mencoes": &mencoes, "todos": todos, "canal": canal,
        "resposta": resposta.unwrap_or_else(|| doc! { "id": "", "autorId": "", "autorNome": "", "trecho": "" }),
        "reacoes": [], "criadaEm": DateTime::now(), "apagadaPor": Bson::Null, "apagadaEm": Bson::Null, "__v": 0,
    };
    d.insert(
        "anexo",
        anexo.unwrap_or_else(
            || doc! { "arquivoId": Bson::Null, "nome": "", "tipo": "", "tamanho": 0 },
        ),
    );
    col(site, "chatmensagems")?
        .insert_one(crate::retencao::marcado(d, "chatmensagems"))
        .await
        .map_err(ErroHttp::de)?;
    mudou(a.guild_id);
    let (site2, autor, guild, corpo) = (site.clone(), u.id.clone(), a.guild_id, sem_mencoes(t));
    tokio::spawn(async move {
        if todos {
            let ids = inscritos_do_servidor(&site2, guild, &autor).await;
            push::enviar_push(
                site2.dados,
                &ids,
                &format!("{nome} marcou todos no chat"),
                &corpo,
                "/#/chat",
                &format!("chat-{guild}"),
            )
            .await;
        } else if !mencoes.is_empty() {
            let corpo = if corpo.is_empty() {
                "Enviou um arquivo.".to_owned()
            } else {
                corpo
            };
            push::enviar_push(
                site2.dados,
                &mencoes,
                &format!("{nome} marcou você no chat"),
                &corpo,
                "/#/chat",
                &format!("chat-{guild}"),
            )
            .await;
        }
    });
    Ok(json!({ "ok": true, "id": id.to_hex() }))
}

// ---------- rotas ----------

async fn ver(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    let g = a.guild_id.to_string();
    let canal = if q.get("canal").is_some_and(|c| c == "avisos") {
        "avisos"
    } else {
        "geral"
    };
    let filtro_canal = if canal == "avisos" {
        Bson::String("avisos".into())
    } else {
        Bson::Document(doc! { "$ne": "avisos" })
    };
    let mut mensagens = coletar(
        col(&site, "chatmensagems")?
            .find(doc! { "guildId": &g, "apagadaEm": Bson::Null, "canal": filtro_canal })
            .sort(doc! { "criadaEm": -1 })
            .limit(MENSAGENS_NA_TELA)
            .await,
    )
    .await;
    mensagens.reverse();
    let (lento, fechado) = ler_sala(&site, a.guild_id).await;
    let sinalizadas = if a.papeis.staff {
        match site.dados.banco.secundaria("chatsinalizacaos") {
            Some(c) => c
                .count_documents(doc! { "guildId": &g, "resolvidaEm": Bson::Null })
                .await
                .unwrap_or(0),
            None => 0,
        }
    } else {
        0
    };
    let filtro_ban = if a.papeis.staff {
        doc! { "guildId": &g }
    } else {
        doc! { "guildId": &g, "usuarioId": &u.id }
    };
    let banimentos: Vec<Document> = coletar(
        col(&site, "chatbanimentos")?
            .find(filtro_ban)
            .sort(doc! { "criadoEm": -1 })
            .limit(50)
            .await,
    )
    .await
    .into_iter()
    .filter(em_vigor)
    .collect();
    let meu = banimentos.iter().find(|b| texto(b, "usuarioId") == u.id);
    let fixada = match site.dados.banco.secundaria("chatfixadas") {
        Some(c) => c.find_one(doc! { "guildId": &g }).await.ok().flatten(),
        None => None,
    };
    let online = quem_esta_online(a.guild_id);
    let mut ids: Vec<String> = Vec::new();
    if let Some(f) = &fixada {
        ids.push(texto(f, "autorId"));
        ids.push(texto(f, "fixadaPor"));
        ids.extend(comum::extrair_mencoes(&texto(f, "texto")).usuarios);
    }
    ids.extend(online.iter().map(|p| p.id.clone()));
    for b in &banimentos {
        ids.push(texto(b, "usuarioId"));
        ids.push(texto(b, "banidoPor"));
    }
    for m in mensagens.iter().rev() {
        ids.push(texto(m, "autorId"));
        if let Ok(l) = m.get_array("mencoes") {
            ids.extend(l.iter().filter_map(|b| b.as_str().map(str::to_owned)));
        }
    }
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    let ban = |b: &Document| {
        if b.get("expiraEm").is_some_and(|v| !matches!(v, Bson::Null)) {
            campo(b, "expiraEm")
        } else {
            Value::Null
        }
    };
    let mut r = json!({
        "mensagens": mensagens.iter().map(|m| serializar(m, a.guild_id, &u.id)).collect::<Vec<_>>(),
        "canal": canal,
        "sala": { "modoLentoSeg": lento, "fechado": fechado },
        "online": online.iter().map(|p| json!({ "id": p.id, "nome": p.nome, "staff": p.staff })).collect::<Vec<_>>(),
        "emojis": EMOJIS,
        "modosLentos": MODOS_LENTOS_SEG,
        "sinalizadas": sinalizadas,
        "prazoApagarMin": PRAZO_APAGAR_PROPRIA_MS / 60000,
        "fixada": fixada.as_ref().map_or(Value::Null, |f| json!({ "texto": campo(f, "texto"), "autorId": campo(f, "autorId"), "fixadaPor": campo(f, "fixadaPor"), "em": campo(f, "em") })),
        "pessoas": pessoas,
        "banido": meu.map_or(Value::Null, |b| json!({ "expiraEm": ban(b), "motivo": texto(b, "motivo") })),
        "podeApagar": a.papeis.staff,
        "limiteArquivoMb": LIMITE_ARQUIVO_BYTES / 1024 / 1024,
    });
    if a.papeis.staff {
        r["banidos"] = json!(banimentos.iter().map(|b| json!({
            "usuarioId": campo(b, "usuarioId"), "banidoPor": campo(b, "banidoPor"), "criadoEm": campo(b, "criadoEm"),
            "expiraEm": ban(b), "motivo": texto(b, "motivo")
        })).collect::<Vec<_>>());
    }
    Ok(Json(r))
}

async fn falar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = exigir_membro(&site, &u, &guild_c(&c)).await?;
    exigir_nao_banido(&site, &u, &a).await?;
    let t = texto_js(c.get("texto").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if t.is_empty() {
        return Err(ErroHttp::novo(400, "Escreva uma mensagem."));
    }
    validar_texto(&t, &a)?;
    barrar_flood(&site, &u, &a, &t).await?;
    if !PODE_FALAR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas mensagens em pouco tempo. Aguarde alguns segundos.",
        ));
    }
    let canal = exigir_sala_aberta(&site, &u, &a, c.get("canal").and_then(Value::as_str)).await?;
    let resposta = resposta_para(&site, a.guild_id, c.get("respostaA")).await;
    Ok((
        StatusCode::CREATED,
        Json(publicar(&site, &u, &a, &t, None, canal, resposta).await?),
    ))
}

async fn enviar_arquivo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
    cabecalhos: HeaderMap,
    corpo: Bytes,
) -> Res<(StatusCode, Json<Value>)> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    exigir_nao_banido(&site, &u, &a).await?;
    if corpo.is_empty() {
        return Err(ErroHttp::novo(400, "Nenhum arquivo recebido."));
    }
    if corpo.len() > LIMITE_ARQUIVO_BYTES {
        return Err(ErroHttp::novo(
            413,
            format!(
                "No chat, cada arquivo pode ter até {} MB.",
                LIMITE_ARQUIVO_BYTES / 1024 / 1024
            ),
        ));
    }
    let cab = |n: &str| {
        percent_decode(
            cabecalhos
                .get(n)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default(),
        )
        .unwrap_or_default()
    };
    let nome = cortar(&nome_do_arquivo(&cab("x-arquivo-nome")), 100);
    let ext = nome
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default();
    let tipo = TIPOS_DE_ARQUIVO
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, t)| *t);
    let Some(tipo) = tipo.filter(|_| !nome.is_empty()) else {
        return Err(ErroHttp::novo(
            415,
            format!(
                "Tipo de arquivo não aceito no chat. Use: {}.",
                TIPOS_DE_ARQUIVO
                    .iter()
                    .map(|(e, _)| *e)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    };
    if !comum::conteudo_combina_com_extensao(&corpo, &ext) {
        return Err(ErroHttp::novo(
            415,
            format!("O conteúdo do arquivo não corresponde a um .{ext} válido."),
        ));
    }
    let t = cab("x-mensagem").trim().to_owned();
    validar_texto(&t, &a)?;
    barrar_flood(&site, &u, &a, "").await?;
    if !PODE_ENVIAR_ARQUIVO.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitos arquivos em pouco tempo. Aguarde alguns minutos.",
        ));
    }
    let canal = exigir_sala_aberta(&site, &u, &a, q.get("canal").map(String::as_str)).await?;
    let arquivo = guardar_arquivo(&site, &corpo, &nome, a.guild_id).await?;
    let dados = site.dados;
    tokio::spawn(async move { limpar_arquivos_antigos(dados).await });
    let anexo = doc! { "arquivoId": arquivo, "nome": &nome, "tipo": tipo, "tamanho": i64::try_from(corpo.len()).unwrap_or(0) };
    Ok((
        StatusCode::CREATED,
        Json(publicar(&site, &u, &a, &t, Some(anexo), canal, None).await?),
    ))
}

/// `bytes=a-b`: (início, fim) ou `Err(())` quando fora do tamanho.
pub fn trecho_pedido(range: &str, total: usize) -> Result<Option<(usize, usize)>, ()> {
    let Some(r) = range.strip_prefix("bytes=") else {
        return Ok(None);
    };
    let Some((a, b)) = r.split_once('-') else {
        return Ok(None);
    };
    let digitos = |s: &str| s.bytes().all(|c| c.is_ascii_digit());
    if !digitos(a) || !digitos(b) || (a.is_empty() && b.is_empty()) {
        return Ok(None);
    }
    let fim_total = total.saturating_sub(1);
    let (inicio, fim) = if a.is_empty() {
        (total.saturating_sub(b.parse().unwrap_or(0)), fim_total)
    } else {
        let i: usize = a.parse().unwrap_or(usize::MAX);
        (
            i,
            if b.is_empty() {
                fim_total
            } else {
                b.parse::<usize>().unwrap_or(usize::MAX).min(fim_total)
            },
        )
    };
    if inicio > fim || inicio >= total {
        return Err(());
    }
    Ok(Some((inicio, fim)))
}

async fn baixar_arquivo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    cabecalhos: HeaderMap,
) -> Res<Response> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    let nao = || ErroHttp::novo(404, "Arquivo não encontrado.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let m = col(&site, "chatmensagems")?
        .find_one(doc! { "guildId": a.guild_id.to_string(), "anexo.arquivoId": oid, "apagadaEm": Bson::Null })
        .projection(doc! { "anexo": 1 })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let anexo = m.get_document("anexo").cloned().unwrap_or_default();
    let total = match anexo.get("tamanho") {
        Some(Bson::Int32(n)) => usize::try_from(*n).unwrap_or(0),
        Some(Bson::Int64(n)) => usize::try_from(*n).unwrap_or(0),
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "tamanho do arquivo"
        )]
        Some(Bson::Double(n)) => *n as usize,
        _ => 0,
    };
    let range = cabecalhos
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let (status, inicio, fim) = match trecho_pedido(range, total) {
        Ok(Some((i, f))) => (StatusCode::PARTIAL_CONTENT, i, f),
        Ok(None) => (StatusCode::OK, 0, total.saturating_sub(1)),
        Err(()) => {
            let mut r = ErroHttp::novo(416, "Trecho do arquivo fora do tamanho.").into_response();
            if let Ok(v) = format!("bytes */{total}").parse() {
                r.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return Ok(r);
        }
    };
    let bytes = if total == 0 {
        Vec::new()
    } else {
        ler_trecho(&site, oid, inicio, fim).await?
    };
    let mut r = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, texto(&anexo, "tipo"))
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, "inline")
        .header(header::CACHE_CONTROL, "private, max-age=3600");
    if status == StatusCode::PARTIAL_CONTENT {
        r = r.header(
            header::CONTENT_RANGE,
            format!("bytes {inicio}-{fim}/{total}"),
        );
    }
    r.body(Body::from(bytes)).map_err(|_| ErroHttp::interno())
}

async fn novas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    let agora = comum::agora_ms();
    let informada = q.get("desde").and_then(|d| super::ler_data_iso(d));
    let desde = informada
        .unwrap_or(agora - 86_400_000)
        .max(agora - 7 * 86_400_000);
    let base = doc! { "guildId": a.guild_id.to_string(), "apagadaEm": Bson::Null, "criadaEm": { "$gt": DateTime::from_millis(desde) }, "autorId": { "$ne": &u.id } };
    let c = col(&site, "chatmensagems")?;
    let total = c
        .count_documents(base.clone())
        .limit(100)
        .await
        .unwrap_or(0);
    let mut m = base;
    m.insert(
        "$or",
        vec![doc! { "mencoes": &u.id }, doc! { "todos": true }],
    );
    let mencoes = c.count_documents(m).limit(100).await.unwrap_or(0);
    Ok(Json(json!({ "total": total, "mencoes": mencoes })))
}

async fn fixar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = exigir_membro(&site, &u, &guild_c(&c)).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "Apenas a staff pode fixar mensagens no chat.",
        ));
    }
    let nao = || ErroHttp::novo(404, "Mensagem não encontrada.");
    let oid =
        comum::objeto_id(&texto_js(c.get("mensagemId").unwrap_or(&Value::Null))).ok_or_else(nao)?;
    let g = a.guild_id.to_string();
    let m = col(&site, "chatmensagems")?
        .find_one(doc! { "_id": oid, "guildId": &g, "apagadaEm": Bson::Null })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let t = texto(&m, "texto");
    if t.is_empty() {
        return Err(ErroHttp::novo(
            400,
            "Só mensagens com texto podem ser fixadas.",
        ));
    }
    col(&site, "chatfixadas")?
        .update_one(
            doc! { "guildId": &g },
            doc! { "$set": { "texto": &t, "autorId": texto(&m, "autorId"), "fixadaPor": &u.id, "em": DateTime::now() }, "$setOnInsert": { "__v": 0 } },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    registrar_moderacao(&site, doc! { "guildId": &g, "staffId": &u.id, "alvoId": texto(&m, "autorId"), "acao": "fixar", "trecho": cortar(&t, 160) }).await;
    mudou(a.guild_id);
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "mensagem": "Mensagem fixada no topo do chat." })),
    ))
}

async fn desafixar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "Apenas a staff pode desafixar mensagens do chat.",
        ));
    }
    let g = a.guild_id.to_string();
    if let Some(r) = col(&site, "chatfixadas")?
        .find_one_and_delete(doc! { "guildId": &g })
        .await
        .map_err(ErroHttp::de)?
    {
        registrar_moderacao(&site, doc! { "guildId": &g, "staffId": &u.id, "alvoId": texto(&r, "autorId"), "acao": "desafixar", "trecho": cortar(&texto(&r, "texto"), 160) }).await;
    }
    mudou(a.guild_id);
    Ok(Json(json!({ "ok": true, "mensagem": "Aviso desafixado." })))
}

async fn apagar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    let nao = || ErroHttp::novo(404, "Mensagem não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let g = a.guild_id.to_string();
    let c = col(&site, "chatmensagems")?;
    let m = c
        .find_one(doc! { "_id": oid, "guildId": &g, "apagadaEm": Bson::Null })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let propria = texto(&m, "autorId") == u.id;
    let no_prazo =
        comum::agora_ms() - data_ms(&m, "criadaEm").unwrap_or(0) < PRAZO_APAGAR_PROPRIA_MS;
    if !a.papeis.staff && !(propria && no_prazo) {
        return Err(ErroHttp::novo(
            403,
            if propria {
                format!(
                    "Você só pode apagar a própria mensagem nos primeiros {} minutos.",
                    PRAZO_APAGAR_PROPRIA_MS / 60000
                )
            } else {
                "Apenas a staff pode apagar mensagens de outras pessoas.".into()
            },
        ));
    }
    c.update_one(
        doc! { "_id": oid },
        doc! { "$set": { "apagadaPor": &u.id, "apagadaEm": DateTime::now() } },
    )
    .await
    .map_err(ErroHttp::de)?;
    if let Ok(arq) = m
        .get_document("anexo")
        .and_then(|x| x.get_object_id("arquivoId"))
    {
        apagar_arquivo(&site, arq).await;
    }
    if let Some(s) = site.dados.banco.secundaria("chatsinalizacaos") {
        let _ = s
            .update_many(
                doc! { "mensagemId": oid, "resolvidaEm": Bson::Null },
                doc! { "$set": { "resolvidaPor": &u.id, "resolvidaEm": DateTime::now() } },
            )
            .await;
    }
    if !propria {
        registrar_moderacao(&site, doc! { "guildId": &g, "staffId": &u.id, "alvoId": texto(&m, "autorId"), "acao": "apagar", "trecho": trecho_de(&m, 160) }).await;
    }
    mudou(a.guild_id);
    Ok(Json(json!({ "ok": true, "mensagem": "Mensagem apagada." })))
}

async fn banir(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = exigir_membro(&site, &u, &guild_c(&c)).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(403, "Apenas a staff pode banir do chat."));
    }
    let alvo = texto_js(c.get("usuarioId").unwrap_or(&Value::Null));
    if !((15..=21).contains(&alvo.len()) && alvo.bytes().all(|b| b.is_ascii_digit())) {
        return Err(ErroHttp::novo(400, "Pessoa inválida."));
    }
    if alvo == u.id {
        return Err(ErroHttp::novo(400, "Você não pode banir a si mesmo."));
    }
    let alvo_num = alvo.parse::<u64>().unwrap_or(0);
    if acesso::acesso_ao_servidor(&site, alvo_num, &a.guild_id.to_string())
        .await
        .ok()
        .flatten()
        .is_some_and(|x| x.papeis.staff)
    {
        return Err(ErroHttp::novo(
            403,
            "Não é possível banir alguém da staff do chat.",
        ));
    }
    let motivo = texto_js(c.get("motivo").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if tam(&motivo) < 3 {
        return Err(ErroHttp::novo(400, "Escreva o motivo da punição."));
    }
    if tam(&motivo) > 200 {
        return Err(ErroHttp::novo(400, "O motivo aceita até 200 caracteres."));
    }
    let minutos = match c.get("minutos") {
        None | Some(Value::Null) => None,
        v => Some(super::interacao::numero_js(v).unwrap_or(f64::NAN)),
    };
    #[allow(clippy::cast_possible_truncation, reason = "conferido abaixo")]
    let minutos = match minutos {
        None => None,
        Some(m) if m.fract() == 0.0 && (1.0..=CASTIGO_MAXIMO_MIN as f64).contains(&m) => {
            Some(m as i64)
        }
        Some(_) => {
            return Err(ErroHttp::novo(
                400,
                "O castigo deve ter de 1 minuto a 30 dias.",
            ));
        }
    };
    let g = a.guild_id.to_string();
    let expira = minutos.map_or(Bson::Null, |m| {
        Bson::DateTime(DateTime::from_millis(comum::agora_ms() + m * 60_000))
    });
    col(&site, "chatbanimentos")?
        .update_one(
            doc! { "guildId": &g, "usuarioId": &alvo },
            doc! { "$set": { "banidoPor": &u.id, "motivo": &motivo, "criadoEm": DateTime::now(), "expiraEm": expira }, "$setOnInsert": { "__v": 0 } },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    registrar_moderacao(
        &site,
        doc! { "guildId": &g, "staffId": &u.id, "alvoId": &alvo, "acao": if minutos.is_some() { "castigo" } else { "banimento" }, "motivo": &motivo, "minutos": minutos.map_or(Bson::Null, Bson::Int64) },
    )
    .await;
    mudou(a.guild_id);
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "ok": true, "mensagem": if minutos.is_some() { "Castigo aplicado." } else { "Pessoa banida do chat." } }),
        ),
    ))
}

async fn desbanir(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(alvo): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "Apenas a staff pode remover um banimento do chat.",
        ));
    }
    let g = a.guild_id.to_string();
    if let Some(r) = col(&site, "chatbanimentos")?
        .find_one_and_delete(doc! { "guildId": &g, "usuarioId": &alvo })
        .await
        .map_err(ErroHttp::de)?
    {
        registrar_moderacao(&site, doc! { "guildId": &g, "staffId": &u.id, "alvoId": texto(&r, "usuarioId"), "acao": "remocao" }).await;
    }
    mudou(a.guild_id);
    Ok(Json(
        json!({ "ok": true, "mensagem": "Banimento removido." }),
    ))
}

async fn eventos_do_chat(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Response> {
    let a = exigir_membro(&site, &u, guild_q(&q)).await?;
    let conexao = Conexao::abrir(&u.id)?;
    let nome = {
        let n = comum::nome_no_servidor(&a.membro);
        if n.is_empty() { u.nome.clone() } else { n }
    };
    let na_sala = entrar_na_presenca(
        a.guild_id,
        Pessoa {
            id: u.id.clone(),
            nome,
            staff: a.papeis.staff,
        },
    );
    let canal = canal_do_chat(a.guild_id);
    let rx = eventos::ouvir();
    mudou(a.guild_id);
    let fluxo = futures_util::stream::unfold(
        (rx, canal, conexao, na_sala),
        |(mut rx, canal, c, s)| async move {
            loop {
                match rx.recv().await {
                    Ok(Evento::Topico(t)) if t == canal => {
                        return Some((
                            Ok::<_, Infallible>(Event::default().event("mudou").data("{}")),
                            (rx, canal, c, s),
                        ));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return None,
                }
            }
        },
    );
    Ok(com_cabecalhos(Sse::new(fluxo)))
}

// ---------- sala: reações, sinalizações e ajustes ----------

async fn reagir(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = exigir_membro(&site, &u, &guild_c(&c)).await?;
    let emoji = texto_js(c.get("emoji").unwrap_or(&Value::Null));
    if !EMOJIS.contains(&emoji.as_str()) {
        return Err(ErroHttp::novo(400, "Reação não disponível."));
    }
    if !PODE_REAGIR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas reações em pouco tempo. Aguarde um minuto.",
        ));
    }
    if banimento_de(&site, a.guild_id, &u.id).await.is_some() {
        return Err(ErroHttp::novo(
            403,
            "Você não pode reagir enquanto estiver punido no chat.",
        ));
    }
    let nao = || ErroHttp::novo(404, "Mensagem não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let col_m = col(&site, "chatmensagems")?;
    let m = col_m
        .find_one(doc! { "_id": oid, "guildId": a.guild_id.to_string(), "apagadaEm": Bson::Null })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let mut reacoes: Vec<Document> = m
        .get_array("reacoes")
        .map(|l| l.iter().filter_map(|b| b.as_document().cloned()).collect())
        .unwrap_or_default();
    match reacoes.iter_mut().find(|r| texto(r, "emoji") == emoji) {
        None => reacoes.push(doc! { "emoji": &emoji, "usuarios": [&u.id] }),
        Some(r) => {
            let mut us: Vec<String> = r
                .get_array("usuarios")
                .map(|l| {
                    l.iter()
                        .filter_map(|b| b.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if us.contains(&u.id) {
                us.retain(|x| *x != u.id);
            } else {
                us.push(u.id.clone());
            }
            r.insert("usuarios", us);
        }
    }
    col_m
        .update_one(doc! { "_id": oid }, doc! { "$set": { "reacoes": reacoes } })
        .await
        .map_err(ErroHttp::de)?;
    mudou(a.guild_id);
    Ok(Json(json!({ "ok": true })))
}

async fn sinalizar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = exigir_membro(&site, &u, &guild_c(&c)).await?;
    let nao = || ErroHttp::novo(404, "Mensagem não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let m = col(&site, "chatmensagems")?
        .find_one(doc! { "_id": oid, "guildId": a.guild_id.to_string(), "apagadaEm": Bson::Null })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    if texto(&m, "autorId") == u.id {
        return Err(ErroHttp::novo(400, "Esta mensagem é sua."));
    }
    if !PODE_SINALIZAR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas sinalizações em pouco tempo. Aguarde alguns minutos.",
        ));
    }
    let motivo = cortar(
        texto_js(c.get("motivo").unwrap_or(&Value::Null)).trim(),
        200,
    );
    let mut na_insercao = doc! {
        "guildId": a.guild_id.to_string(), "autorId": texto(&m, "autorId"), "trecho": trecho_de(&m, 160), "motivo": motivo,
        "em": DateTime::now(), "resolvidaPor": Bson::Null, "resolvidaEm": Bson::Null, "__v": 0,
    };
    if let Some(v) =
        crate::retencao::marcado(doc! {}, "chatsinalizacaos").get(crate::retencao::CAMPO)
    {
        na_insercao.insert(crate::retencao::CAMPO, v.clone());
    }
    col(&site, "chatsinalizacaos")?
        .update_one(
            doc! { "mensagemId": oid, "por": &u.id },
            doc! { "$setOnInsert": na_insercao },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    mudou(a.guild_id);
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "mensagem": "Mensagem enviada para a staff analisar." })),
    ))
}

async fn sinalizacoes(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = exigir_staff(&site, &u, guild_q(&q)).await?;
    let lista = coletar(
        col(&site, "chatsinalizacaos")?
            .find(doc! { "guildId": a.guild_id.to_string(), "resolvidaEm": Bson::Null })
            .sort(doc! { "em": -1 })
            .limit(30)
            .await,
    )
    .await;
    let ids: Vec<String> = lista
        .iter()
        .flat_map(|s| [texto(s, "autorId"), texto(s, "por")])
        .collect();
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    Ok(Json(json!({
        "sinalizacoes": lista.iter().map(|s| json!({
            "id": id_de(s), "mensagemId": texto(s, "mensagemId"), "autorId": campo(s, "autorId"), "trecho": campo(s, "trecho"),
            "por": campo(s, "por"), "motivo": campo(s, "motivo"), "em": campo(s, "em")
        })).collect::<Vec<_>>(),
        "pessoas": pessoas
    })))
}

async fn resolver_sinalizacao(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = exigir_staff(&site, &u, &guild_c(&c)).await?;
    let nao = || ErroHttp::novo(404, "Sinalização não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let g = a.guild_id.to_string();
    let col_s = col(&site, "chatsinalizacaos")?;
    let s = col_s
        .find_one(doc! { "_id": oid, "guildId": &g, "resolvidaEm": Bson::Null })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let mensagem = s.get("mensagemId").cloned().unwrap_or(Bson::Null);
    let apagar = c.get("apagar").is_some_and(|v| match v {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    });
    if apagar
        && let Some(m) = col(&site, "chatmensagems")?
            .find_one_and_update(
                doc! { "_id": mensagem.clone(), "guildId": &g, "apagadaEm": Bson::Null },
                doc! { "$set": { "apagadaPor": &u.id, "apagadaEm": DateTime::now() } },
            )
            .await
            .map_err(ErroHttp::de)?
    {
        registrar_moderacao(
            &site,
            doc! { "guildId": &g, "staffId": &u.id, "alvoId": texto(&m, "autorId"), "acao": "apagar", "motivo": "Mensagem sinalizada por um membro", "trecho": texto(&s, "trecho") },
        )
        .await;
    }
    col_s
        .update_many(
            doc! { "guildId": &g, "mensagemId": mensagem, "resolvidaEm": Bson::Null },
            doc! { "$set": { "resolvidaPor": &u.id, "resolvidaEm": DateTime::now() } },
        )
        .await
        .map_err(ErroHttp::de)?;
    mudou(a.guild_id);
    Ok(Json(
        json!({ "ok": true, "mensagem": if apagar { "Mensagem apagada." } else { "Sinalização dispensada." } }),
    ))
}

async fn configurar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = exigir_staff(&site, &u, &guild_c(&c)).await?;
    let mut mudanca = Document::new();
    let mut partes: Vec<String> = Vec::new();
    if let Some(v) = c.get("modoLentoSeg") {
        let s = super::interacao::numero_js(Some(v)).unwrap_or(f64::NAN);
        #[allow(clippy::cast_possible_truncation, reason = "conferido na lista")]
        let si = s as i64;
        if s.fract() != 0.0 || !MODOS_LENTOS_SEG.contains(&si) {
            return Err(ErroHttp::novo(400, "Intervalo de modo lento inválido."));
        }
        mudanca.insert("modoLentoSeg", si);
        partes.push(if si > 0 {
            format!("Modo lento: {si} s")
        } else {
            "Modo lento desligado".into()
        });
    }
    if let Some(v) = c.get("fechado") {
        let f = match v {
            Value::Bool(b) => *b,
            Value::Null => false,
            Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
            Value::String(s) => !s.is_empty(),
            _ => true,
        };
        mudanca.insert("fechado", f);
        partes.push(if f {
            "Chat fechado".into()
        } else {
            "Chat reaberto".into()
        });
    }
    if mudanca.is_empty() {
        return Err(ErroHttp::novo(400, "Nada para alterar."));
    }
    let g = a.guild_id.to_string();
    col(&site, "chatsalas")?
        .update_one(
            doc! { "guildId": &g },
            doc! { "$set": mudanca, "$setOnInsert": { "__v": 0 } },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    let descricao = partes.join(". ");
    registrar_moderacao(&site, doc! { "guildId": &g, "staffId": &u.id, "alvoId": &u.id, "acao": "config", "motivo": &descricao }).await;
    mudou(a.guild_id);
    Ok(Json(
        json!({ "ok": true, "mensagem": format!("{descricao}.") }),
    ))
}

/// Limpa os anexos vencidos ao subir e uma vez por dia.
pub fn iniciar(dados: &'static crate::estado::Dados) {
    tokio::spawn(async move {
        loop {
            limpar_arquivos_antigos(dados).await;
            tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route(
            "/chat",
            get(ver).post(falar).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/chat/arquivos",
            post(enviar_arquivo).layer(DefaultBodyLimit::max(21 * 1024 * 1024)),
        )
        .route("/chat/arquivos/{id}", get(baixar_arquivo))
        .route("/chat/novas", get(novas))
        .route(
            "/chat/fixada",
            post(fixar)
                .delete(desafixar)
                .layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/chat/eventos", get(eventos_do_chat))
        .route("/chat/sinalizacoes", get(sinalizacoes))
        .route(
            "/chat/sinalizacoes/{id}/resolver",
            post(resolver_sinalizacao).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route(
            "/chat/config",
            post(configurar).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route(
            "/chat/banimentos",
            post(banir).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/chat/banimentos/{usuario}", delete(desbanir))
        .route("/chat/{id}", delete(apagar))
        .route(
            "/chat/{id}/reacoes",
            post(reagir).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route(
            "/chat/{id}/sinalizar",
            post(sinalizar).layer(DefaultBodyLimit::max(4 * 1024)),
        )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn flood_trecho_e_horario() {
        assert!(!eh_flood("t:1", "oi", 0));
        assert!(!eh_flood("t:1", "oi", 1000));
        assert!(eh_flood("t:1", "OI", 2000));
        for i in 0..4 {
            assert!(!eh_flood("t:2", &format!("m{i}"), i * 100));
        }
        assert!(eh_flood("t:2", "m5", 500));
        assert_eq!(trecho_pedido("bytes=0-9", 100), Ok(Some((0, 9))));
        assert_eq!(trecho_pedido("bytes=-10", 100), Ok(Some((90, 99))));
        assert_eq!(trecho_pedido("bytes=50-", 100), Ok(Some((50, 99))));
        assert_eq!(trecho_pedido("bytes=100-", 100), Err(()));
        assert_eq!(trecho_pedido("", 100), Ok(None));
        assert_eq!(horario(1_700_000_000_000), "14/11/2023 às 19:13");
        assert_eq!(sem_mencoes("oi <@123456789012345678>"), "oi @");
    }

    #[tokio::test]
    async fn arquivo_no_gridfs() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_chat_p?"),
            Some(&uri.replace("/?", "/althea_chat_s?")),
        )
        .await
        .expect("conecta");
        let dados: &'static crate::estado::Dados =
            Box::leak(Box::new(crate::estado::Dados::new(banco, None, None)));
        let site = std::sync::Arc::new(super::super::Site::new(
            None,
            dados,
            std::sync::Arc::new(serenity::Cache::new()),
            std::sync::Arc::new(serenity::Http::new("")),
            None,
        ));
        let conteudo: Vec<u8> = (0..(TAMANHO_DO_PEDACO * 2 + 100))
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let id = guardar_arquivo(&site, &conteudo, "a.png", 1)
            .await
            .expect("guarda");
        let fim = conteudo.len() - 1;
        assert_eq!(ler_trecho(&site, id, 0, fim).await.expect("lê"), conteudo);
        let (i, f) = (TAMANHO_DO_PEDACO - 5, TAMANHO_DO_PEDACO * 2 + 10);
        assert_eq!(
            ler_trecho(&site, id, i, f).await.expect("lê"),
            conteudo[i..=f].to_vec()
        );
        apagar_arquivo(&site, id).await;
        assert!(ler_trecho(&site, id, 0, 1).await.is_err());
    }
}
