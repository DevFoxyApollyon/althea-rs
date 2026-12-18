//! Porta de `Handlers/exportDenuncia.js` (botão "Finalizar"), `utils/exportUtils.js`,
//! `utils/arquivosTemp.js`, `utils/zip.js` e `fecharEspelhos` (`utils/espelhos.js`).
//!
//! Exporta o tópico em HTML (pré-visualização com os links originais e outro dentro do ZIP
//! com os anexos), manda tudo aos canais Cloud e Backup, avisa o denunciante, tranca e
//! arquiva o tópico e os espelhos.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ComponentInteraction, Context, CreateAttachment, CreateEmbed, CreateEmbedFooter,
    CreateMessage, EditMessage, EditThread, GetMessages, GuildId, Message, MessageId, UserId,
};
use unicode_normalization::UnicodeNormalization as _;

use crate::comandos::status_denuncia::{Resposta, tag};
use crate::estado::{Dados, Erro};

pub const BOTAO: &str = "finalizar_denuncia";
const ESPERA_ENTRE_USOS: Duration = Duration::from_secs(30);
const ESPERA_APOS_ERRO: Duration = Duration::from_secs(10);
const MAX_UPLOAD: u64 = 100 * 1024 * 1024;
const MAX_DOWNLOAD_TOTAL: u64 = 300 * 1024 * 1024;
const MAX_DOWNLOAD_UM: u64 = 100 * 1024 * 1024;
const TEMPO_DOWNLOAD: Duration = Duration::from_secs(60);
const ICONE_PADRAO: &str = "https://discord.com/assets/2c21aee128c70415a761e1b7c3d052a4.png";

static ESPERAS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static EM_ANDAMENTO: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

// ---------- utilidades (exportUtils, arquivosTemp, zip) ----------

/// `escapeHtml`.
pub fn escapar_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// `safeFileName`: sem acentos, só `[a-zA-Z0-9._-]`, até 80 letras.
pub fn nome_seguro(nome: &str) -> String {
    let sem_acento: String = nome
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    let mut s = String::new();
    for c in sem_acento.chars() {
        let ok = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        let c = if ok { c } else { '_' };
        if c == '_' && s.ends_with('_') {
            continue;
        }
        s.push(c);
    }
    let s = s.trim_matches('_');
    // `slice(0, 80)` conta unidades UTF-16; aqui tudo já é ASCII.
    s.chars().take(80).collect()
}

/// `makeStatusMeta`: (rótulo, cor, fundo).
pub fn status_meta(status: &str) -> (String, &'static str, &'static str) {
    match status.to_lowercase().as_str() {
        "aceita" => ("ACEITA".into(), "#43B581", "rgba(67, 181, 129, 0.12)"),
        "recusada" => ("RECUSADA".into(), "#F04747", "rgba(240, 71, 71, 0.12)"),
        _ => (
            if status.is_empty() {
                "PENDENTE".into()
            } else {
                status.to_uppercase()
            },
            "#99AAB5",
            "rgba(153, 170, 181, 0.12)",
        ),
    }
}

/// `getGuildUploadLimitBytes`: limite do impulso menos 1 MB, entre 1 MB e 100 MB.
pub fn limite_de_upload(tier: serenity::PremiumTier) -> u64 {
    let base: u64 = match tier {
        serenity::PremiumTier::Tier3 => 100,
        serenity::PremiumTier::Tier2 => 50,
        _ => 10,
    } * 1024
        * 1024;
    (base - 1024 * 1024).clamp(1024 * 1024, MAX_UPLOAD)
}

/// Vídeo, imagem, áudio e compactados entram no ZIP só guardados (`opcoesDaEntrada`).
pub fn ja_comprimido(nome: &str) -> bool {
    const EXT: [&str; 26] = [
        "mp4", "mkv", "mov", "avi", "webm", "m4v", "3gp", "flv", "wmv", "png", "jpg", "jpeg",
        "gif", "webp", "heic", "avif", "mp3", "ogg", "m4a", "aac", "opus", "wav", "flac", "zip",
        "rar", "7z",
    ];
    let n = nome.to_lowercase();
    n.ends_with(".gz") || n.rsplit_once('.').is_some_and(|(_, e)| EXT.contains(&e))
}

/// Uma entrada do ZIP: conteúdo na memória ou arquivo no disco.
#[derive(Clone)]
pub enum Conteudo {
    Bytes(Vec<u8>),
    Arquivo(PathBuf),
}

#[derive(Clone)]
pub struct Entrada {
    pub nome: String,
    pub conteudo: Conteudo,
}

/// `zipParaArquivo` (compressão 6). Devolve o tamanho do ZIP.
pub fn zip_para_arquivo(itens: &[Entrada], caminho: &Path) -> std::io::Result<u64> {
    use zip::write::SimpleFileOptions;
    let arquivo = std::fs::File::create(caminho)?;
    let mut zip = zip::ZipWriter::new(arquivo);
    for item in itens {
        let opcoes = if ja_comprimido(&item.nome) {
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)
        } else {
            SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(6))
        }
        .large_file(true);
        zip.start_file(item.nome.as_str(), opcoes)
            .map_err(std::io::Error::other)?;
        match &item.conteudo {
            Conteudo::Bytes(b) => zip.write_all(b)?,
            Conteudo::Arquivo(p) => {
                let mut f = std::fs::File::open(p)?;
                std::io::copy(&mut f, &mut zip)?;
            }
        }
    }
    zip.finish().map_err(std::io::Error::other)?;
    Ok(std::fs::metadata(caminho)?.len())
}

/// Uma parte pronta, ou um item grande demais mesmo sozinho.
pub enum Parte {
    Pronta(PathBuf),
    GrandeDemais,
}

/// `splitFilesIntoZipParts`: divide ao meio até cada ZIP caber no limite.
pub fn dividir_em_partes(
    itens: &[Entrada],
    max: u64,
    pasta: &Path,
    contador: &mut u32,
) -> std::io::Result<Vec<Parte>> {
    if itens.is_empty() {
        return Ok(vec![]);
    }
    *contador += 1;
    let caminho = pasta.join(format!("parte-{contador}.zip"));
    let tamanho = zip_para_arquivo(itens, &caminho)?;
    if tamanho <= max {
        return Ok(vec![Parte::Pronta(caminho)]);
    }
    let _ = std::fs::remove_file(&caminho);
    if itens.len() == 1 {
        return Ok(vec![Parte::GrandeDemais]);
    }
    let meio = itens.len() / 2;
    let mut partes = dividir_em_partes(&itens[..meio], max, pasta, contador)?;
    partes.extend(dividir_em_partes(&itens[meio..], max, pasta, contador)?);
    Ok(partes)
}

/// Pasta temporária apagada no `Drop` (`criarPastaTemp` / `apagarPasta`).
pub struct PastaTemp(pub PathBuf);

impl PastaTemp {
    pub fn nova() -> std::io::Result<Self> {
        let p = std::env::temp_dir().join(format!("althea-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p)?;
        Ok(Self(p))
    }
}

impl Drop for PastaTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Resultado de `baixarParaArquivo`.
pub enum Baixado {
    Ok(u64),
    GrandeDemais,
    Falhou,
}

/// `baixarParaArquivo`: baixa direto para o disco, parando no limite.
pub async fn baixar_para_arquivo(
    http: &reqwest::Client,
    url: &str,
    caminho: &Path,
    max: u64,
) -> Baixado {
    let resposta = match tokio::time::timeout(TEMPO_DOWNLOAD, http.get(url).send()).await {
        Ok(Ok(r)) if r.status().is_success() => r,
        _ => return Baixado::Falhou,
    };
    if resposta.content_length().is_some_and(|n| n > max) {
        return Baixado::GrandeDemais;
    }
    let Ok(mut arquivo) = tokio::fs::File::create(caminho).await else {
        return Baixado::Falhou;
    };
    let mut corpo = resposta.bytes_stream();
    let mut total: u64 = 0;
    let fim = Instant::now() + TEMPO_DOWNLOAD;
    loop {
        let pedaco = match tokio::time::timeout_at(fim.into(), corpo.next()).await {
            Ok(Some(Ok(p))) => p,
            Ok(None) => break,
            _ => return Baixado::Falhou,
        };
        total += pedaco.len() as u64;
        if total > max {
            return Baixado::GrandeDemais;
        }
        if tokio::io::AsyncWriteExt::write_all(&mut arquivo, &pedaco)
            .await
            .is_err()
        {
            return Baixado::Falhou;
        }
    }
    Baixado::Ok(total)
}

/// `fetchAllThreadMessages`: todas as mensagens, da mais antiga para a mais nova.
pub async fn todas_as_mensagens(
    ctx: &Context,
    canal: ChannelId,
) -> Result<Vec<Message>, serenity::Error> {
    let mut todas = Vec::new();
    let mut antes: Option<MessageId> = None;
    loop {
        let mut pedido = GetMessages::new().limit(100);
        if let Some(a) = antes {
            pedido = pedido.before(a);
        }
        let lote = canal.messages(&ctx.http, pedido).await?;
        let n = lote.len();
        antes = lote.last().map(|m| m.id);
        todas.extend(lote);
        if n < 100 {
            break;
        }
    }
    todas.sort_by_key(|m| m.id);
    Ok(todas)
}

/// Tranca e arquiva um tópico (`fecharTopico`). `true` se ele ficou fechado.
pub async fn fechar_topico(ctx: &Context, id: ChannelId, motivo: &str) -> bool {
    let Ok(serenity::Channel::Guild(g)) = id.to_channel(ctx).await else {
        return false;
    };
    let Some(meta) = g.thread_metadata else {
        return false;
    };
    if meta.archived {
        return true;
    }
    if !meta.locked {
        let _ = id
            .edit_thread(
                &ctx.http,
                EditThread::new().locked(true).audit_log_reason(motivo),
            )
            .await;
    }
    id.edit_thread(
        &ctx.http,
        EditThread::new().archived(true).audit_log_reason(motivo),
    )
    .await
    .is_ok()
}

/// `fecharEspelhos`: armazém, registro e o tópico público da decisão.
pub async fn fechar_espelhos(ctx: &Context, d: &Document, motivo: &str) -> usize {
    let mut ids: Vec<String> = Vec::new();
    for campo in ["armazemThreadId", "registroThreadId", "topicoPublicoId"] {
        if let Ok(v) = d.get_str(campo)
            && !v.is_empty()
            && !ids.iter().any(|x| x == v)
        {
            ids.push(v.to_owned());
        }
    }
    let mut fechados = 0;
    for id in ids {
        if let Ok(n) = id.parse::<u64>()
            && fechar_topico(ctx, ChannelId::new(n), motivo).await
        {
            fechados += 1;
        }
    }
    fechados
}

// ---------- HTML ----------

/// O que o HTML precisa saber de cada autor.
#[derive(Clone, Default)]
pub struct Autor {
    pub nome: String,
    pub cor: Option<u32>,
    pub cargo: String,
    pub cor_do_cargo: String,
    pub avatar: String,
}

/// Os links são achados no texto já escapado, como no Node (`urlRegex` depois do escape).
fn linkar(texto_escapado: &str) -> String {
    static URL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"https?://[^\s]+").expect("regex"));
    URL.replace_all(texto_escapado, |c: &regex::Captures| {
        let url = &c[0];
        format!(
            "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>",
            url.replace('"', "%22"),
            escapar_html(url)
        )
    })
    .into_owned()
}

fn hora_pt_br(m: &Message) -> String {
    let t =
        SystemTime::UNIX_EPOCH + Duration::from_secs(m.timestamp.unix_timestamp().max(0) as u64);
    format!(
        "{}, {}",
        crate::util::data_brasilia(t),
        crate::util::hora_brasilia(t)
    )
}

pub(crate) fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Null) | None => String::new(),
        Some(outro) => outro.to_string(),
    }
}

/// `String(x)` do JS para campos que podem faltar.
pub(crate) fn texto_js(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Null) => "null".into(),
        None => "undefined".into(),
        Some(outro) => outro.to_string(),
    }
}

pub struct DadosDoHtml<'a> {
    pub nome_do_topico: &'a str,
    pub id_do_inicio: Option<u64>,
    pub icone: Option<String>,
    pub denuncia: &'a Document,
    pub executor: &'a str,
    pub mensagens: &'a [Message],
    pub autores: &'a HashMap<u64, Autor>,
    pub nome_do_avatar: &'a HashMap<u64, String>,
    pub nome_do_anexo: &'a HashMap<String, String>,
}

/// `generateBaseHtml`. `relativo`: caminhos `./anexos/...` (dentro do ZIP).
pub fn gerar_html(x: &DadosDoHtml<'_>, relativo: bool) -> String {
    let d = x.denuncia;
    let icone = x.icone.clone().unwrap_or_else(|| ICONE_PADRAO.to_owned());
    let nome = escapar_html(x.nome_do_topico);
    let motivo = texto(d, "motivo");
    let motivo_html = if motivo.is_empty() {
        String::new()
    } else {
        format!(
            "<p>Motivo da Denúncia: <strong>{}</strong></p>",
            escapar_html(&motivo)
        )
    };
    let mut provas_html = String::new();
    let provas = texto(d, "provas");
    let lista: Vec<&str> = provas
        .split('\n')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !lista.is_empty() {
        static URL: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"https?://[^\s]+").expect("regex"));
        provas_html.push_str("<p>Provas (Links):</p><ul>");
        for p in lista {
            let e = escapar_html(p);
            let baixo = p.to_lowercase();
            if baixo == "tópico" || baixo == "topico" {
                provas_html.push_str(&format!("<li>{e}</li>"));
            } else {
                let link = URL.find(p).map_or(p, |m| m.as_str());
                provas_html.push_str(&format!(
                    "<li><a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{e}</a></li>",
                    link.replace('"', "%22")
                ));
            }
        }
        provas_html.push_str("</ul>");
    }
    let status = texto(d, "status");
    let motivo_aceite = texto(d, "motivoAceite");
    let motivo_aceite_html = if status.to_lowercase() == "aceita" && !motivo_aceite.is_empty() {
        format!(
            "<p style=\"margin-top: 10px;\">Motivo do Aceite (Staff): <strong>{}</strong></p>",
            escapar_html(&motivo_aceite)
        )
    } else {
        String::new()
    };
    let (rotulo, cor, fundo) = status_meta(&status);
    let message_id = escapar_html(&texto_js(d, "messageId"));
    let mut html = format!(
        r#"
<!DOCTYPE html>
<html lang="pt-BR">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>Registro de Denúncia #{message_id} | {nome}</title>
  <style>
    :root {{
      --bg-primary: #36393f;
      --bg-secondary: #2f3136;
      --text-normal: #dcddde;
      --text-muted: #72767d;
      --link-color: #00AFF4;
      --user-denunciante: #5865f2;
      --user-bot: #7289DA;
    }}
    body {{
      font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Oxygen, Ubuntu, Cantarell, "Open Sans", "Helvetica Neue", sans-serif, 'Noto Sans';
      background-color: var(--bg-primary);
      color: var(--text-normal);
      padding: 0; margin: 0;
    }}
    .container {{ max-width: 960px; margin: 0 auto; padding: 20px; }}
    .header {{
      background-color: var(--bg-secondary);
      padding: 20px;
      border-radius: 4px;
      margin-bottom: 25px;
      border-left: 4px solid {cor};
      box-shadow: 0 2px 10px 0 rgba(0,0,0,0.2);
    }}
    .header h1 {{
      font-size: 1.5em; font-weight: 700; color: #fff;
      margin: 0 0 5px 0; padding-bottom: 10px;
      border-bottom: 1px solid #4f545c;
    }}
    .server-info {{ display: flex; align-items: center; margin-bottom: 15px; padding-bottom: 10px; }}
    .server-logo {{ width: 32px; height: 32px; border-radius: 50%; margin-right: 10px; }}
    .server-name {{ font-size: 1.1em; font-weight: 500; color: var(--text-muted); }}
    .header p {{ margin: 5px 0; line-height: 1.6; }}
    .header ul {{ list-style-type: disc; margin-left: 20px; padding-left: 0; }}
    .header li {{ margin: 3px 0; }}
    .status-finalizacao {{ font-weight: 700; padding: 2px 6px; border-radius: 3px; }}
    .header code {{ background-color: rgba(32,34,37,0.7); padding: 2px 4px; border-radius: 3px; font-size: 0.85em; }}

    h2 {{
      font-size: 1.2em; color: #fff;
      margin-top: 20px; margin-bottom: 15px;
      padding-bottom: 5px; border-bottom: 1px solid var(--bg-secondary);
    }}

    .message {{ display: flex; padding: 10px 0; border-top: 1px solid #202225; }}
    .message:first-child {{ border-top: none; }}
    .avatar-col {{ width: 56px; flex-shrink: 0; padding-top: 3px; }}
    .avatar {{ width: 40px; height: 40px; border-radius: 50%; }}
    .content-col {{ flex-grow: 1; min-width: 0; }}
    .message-header {{ display: flex; align-items: center; margin-bottom: 5px; line-height: 1.2; flex-wrap: wrap; }}
    .username {{ font-weight: 600; font-size: 1em; margin-right: 8px; }}
    .timestamp {{ font-size: 0.7em; color: var(--text-muted); margin-left: 8px; white-space: nowrap; }}
    .user-role {{
      font-size: 0.7em; font-weight: 800;
      padding: 2px 4px; border-radius: 3px;
      margin-left: 5px; text-transform: uppercase; color: #fff !important;
    }}
    .content-block {{
      padding: 0; margin: 0;
      font-size: 0.9em; white-space: pre-wrap;
      word-wrap: break-word; line-height: 1.4;
    }}
    img, video {{ max-width: 100%; max-height: 350px; height: auto; display: block; margin-top: 8px; border-radius: 4px; }}
    .attachment, .embed {{
      margin-top: 8px; background-color: #202225;
      border-radius: 4px; padding: 10px;
      border-left: 4px solid #72767d; max-width: 500px;
    }}
    .attachment p {{ margin: 0; }}
    .embed h3, .embed h4 {{ margin: 0 0 5px 0; }}
    .embed p {{ margin-top: 0; font-size: 0.9em; }}
    a {{ color: var(--link-color); text-decoration: none; }}
    a:hover {{ text-decoration: underline; }}
  </style>
</head>
<body>
<div class="container">
  <div class="header">
    <div class="server-info">
      <img class="server-logo" src="{icone}" alt="Logo do Servidor">
      <span class="server-name">{nome}</span>
    </div>
    <h1>Registro de Denúncia Arquivada</h1>
    <p>ID da Denúncia: <code>{message_id}</code></p>
    <p>Criada Por: {denunciante} (ID: <code>{criador}</code>)</p>
    <p>Acusado: {acusado}</p>
    {motivo_html}
    {provas_html}
    <hr style="border-top: 1px solid #4f545c; margin: 10px 0;">

    <p>Status na Finalização:
      <span class="status-finalizacao" style="color: {cor}; background-color: {fundo};">
        {rotulo}
      </span>
    </p>
    {motivo_aceite_html}
    <p>Finalizada Por: {executor}</p>
  </div>
  <h2>Mensagens do Tópico ({nome})</h2>
"#,
        denunciante = escapar_html(&texto_js(d, "denunciante")),
        criador = escapar_html(&texto_js(d, "criadoPor")),
        acusado = escapar_html(&texto_js(d, "acusado")),
        rotulo = escapar_html(&rotulo),
        executor = escapar_html(x.executor),
    );
    let criador = texto(d, "criadoPor");
    for m in x.mensagens {
        if Some(m.id.get()) == x.id_do_inicio {
            continue;
        }
        let autor = x
            .autores
            .get(&m.author.id.get())
            .cloned()
            .unwrap_or_default();
        let avatar = if relativo {
            format!(
                "./anexos/{}",
                x.nome_do_avatar
                    .get(&m.author.id.get())
                    .cloned()
                    .unwrap_or_else(|| format!("avatar_{}.png", m.author.id))
            )
        } else {
            autor.avatar.clone()
        };
        let exibido = escapar_html(if autor.nome.is_empty() {
            &m.author.name
        } else {
            &autor.nome
        });
        let conteudo = linkar(&escapar_html(&m.content));
        let (mut estilo, mut classe) = (
            autor
                .cor
                .filter(|c| *c != 0)
                .map_or(String::new(), |c| format!("color: #{c:06x};")),
            "",
        );
        if m.author.id.to_string() == criador {
            estilo = "color: var(--user-denunciante);".into();
            classe = "denunciante-user";
        } else if m.author.bot {
            estilo = "color: var(--user-bot);".into();
            classe = "bot-user";
        }
        let mut anexos = String::new();
        for a in &m.attachments {
            let unico = x
                .nome_do_anexo
                .get(&a.url)
                .cloned()
                .unwrap_or_else(|| nome_seguro(&a.filename));
            let caminho = if relativo {
                format!("./anexos/{unico}")
            } else {
                a.url.clone()
            };
            let href = caminho.replace('"', "%22");
            let tipo = a.content_type.clone().unwrap_or_default();
            anexos.push_str(&format!(
                "<div class=\"attachment\">\n  <p>Arquivo: <a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a></p>\n  {}\n  {}\n</div>",
                escapar_html(&unico),
                if tipo.starts_with("image/") { format!("<img src=\"{href}\" alt=\"Imagem\">") } else { String::new() },
                if tipo.starts_with("video/") { format!("<video controls src=\"{href}\"></video>") } else { String::new() },
            ));
        }
        let mut embeds = String::new();
        for e in &m.embeds {
            let cor = e
                .colour
                .map_or("#72767d".to_owned(), |c| format!("#{:06x}", c.0));
            let campos: String = e
                .fields
                .iter()
                .map(|f| {
                    format!(
                        "<strong>{}:</strong> {}<br>",
                        escapar_html(&f.name),
                        escapar_html(&f.value)
                    )
                })
                .collect();
            let imagem = e.image.as_ref().map_or(String::new(), |i| {
                format!(
                    "<img src=\"{}\" alt=\"Embed Image\">",
                    i.url.replace('"', "%22")
                )
            });
            let autor_e = e.author.as_ref().map_or(String::new(), |a| {
                format!("<h4>{}</h4>", escapar_html(&a.name))
            });
            embeds.push_str(&format!(
                "\n<div class=\"embed\" style=\"border-left-color: {cor}\">\n  {autor_e}\n  <h3>{}</h3>\n  <p>{}</p>\n  {imagem}\n  {campos}\n</div>",
                escapar_html(e.title.as_deref().unwrap_or("Embed")),
                escapar_html(e.description.as_deref().unwrap_or("")),
            ));
        }
        let bloco = if conteudo.trim().is_empty() {
            String::new()
        } else {
            format!("<div class=\"content-block\">{conteudo}</div>")
        };
        let cargo = if autor.cargo.is_empty() {
            String::new()
        } else {
            format!(
                "<span class=\"user-role\" style=\"background-color: {};\">{}</span>",
                autor.cor_do_cargo,
                escapar_html(&autor.cargo)
            )
        };
        html.push_str(&format!(
            r#"
<div class="message">
  <div class="avatar-col">
    <img class="avatar" src="{avatar}" alt="Avatar de {exibido}">
  </div>
  <div class="content-col">
    <div class="message-header">
      <span class="username {classe}" style="{estilo}">{exibido}</span>
      {cargo}
      <span class="timestamp">{hora}</span>
    </div>
    {bloco}
    {anexos}
    {embeds}
  </div>
</div>"#,
            hora = escapar_html(&hora_pt_br(m)),
        ));
    }
    html.push_str("\n</div>\n</body>\n</html>");
    html
}

/// Nome, cor e cargo mais alto de quem escreveu (`getHighestRole`, `displayName`).
pub(crate) async fn autores(
    ctx: &Context,
    guild: GuildId,
    mensagens: &[Message],
) -> HashMap<u64, Autor> {
    let mut mapa = HashMap::new();
    for m in mensagens {
        let id = m.author.id.get();
        if mapa.contains_key(&id) {
            continue;
        }
        let avatar = m.author.face().replace(".webp", ".png");
        let mut a = Autor {
            nome: m.author.tag(),
            cor_do_cargo: "#99aab5".into(),
            avatar,
            ..Default::default()
        };
        if let Ok(membro) = guild.member(ctx, m.author.id).await {
            a.nome = membro.display_name().to_owned();
            if let Some(g) = ctx.cache.guild(guild) {
                let mut cargos: Vec<&serenity::Role> = membro
                    .roles
                    .iter()
                    .filter_map(|r| g.roles.get(r))
                    .filter(|r| r.name != "@everyone")
                    .collect();
                cargos.sort_by_key(|r| std::cmp::Reverse(r.position));
                a.cor = cargos.iter().find(|r| r.colour.0 != 0).map(|r| r.colour.0);
                if let Some(r) = cargos.first() {
                    a.cargo = r.name.clone();
                    if r.colour.0 != 0 {
                        a.cor_do_cargo = format!("#{:06x}", r.colour.0);
                    }
                }
            }
        }
        mapa.insert(id, a);
    }
    mapa
}

// ---------- botão ----------

fn segundos_restantes(ate: Instant) -> u64 {
    ate.saturating_duration_since(Instant::now())
        .as_millis()
        .div_ceil(1000) as u64
}

/// Quem pediu a exportação e onde (o clique no Discord ou o site).
pub struct Quem {
    pub canal: ChannelId,
    pub guild: Option<serenity::GuildId>,
    pub user: serenity::User,
    pub member: Option<serenity::Member>,
}

/// Finalizar pelo site (`site/rotas/staff.js`): a mesma exportação do botão. Devolve as respostas.
pub async fn finalizar_pelo_site(ctx: &Context, dados: &Dados, quem: Quem) -> Vec<String> {
    let r = Resposta::do_site(ctx.http.clone());
    match exportar(ctx, dados, &quem, &r).await {
        Ok(_) => {}
        Err(erro) => {
            tracing::error!(%erro, "erro fatal ao exportar denúncia pelo site");
            r.dizer("❌ Ocorreu um erro fatal ao exportar a denúncia. O arquivamento pode não ter sido concluído.").await;
        }
    }
    r.respostas()
}

pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) -> Result<(), Erro> {
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    r.adiar().await;
    let user = c.user.id.get();
    if EM_ANDAMENTO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&user)
    {
        r.dizer("⏳ Já estou exportando uma denúncia para você. Aguarde finalizar.")
            .await;
        return Ok(());
    }
    let espera_atual = ESPERAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&user)
        .copied();
    if let Some(ate) = espera_atual
        && ate > Instant::now()
    {
        r.dizer(&format!(
            "⏳ Por favor, espere **{}s** para usar o botão novamente.",
            segundos_restantes(ate)
        ))
        .await;
        return Ok(());
    }
    EM_ANDAMENTO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(user);
    let quem = Quem {
        canal: c.channel_id,
        guild: c.guild_id,
        user: c.user.clone(),
        member: c.member.clone(),
    };
    let resultado = exportar(ctx, dados, &quem, &r).await;
    let espera = match resultado {
        Ok(Some(())) => Some(ESPERA_ENTRE_USOS),
        Ok(None) => None,
        Err(erro) => {
            tracing::error!(%erro, "erro fatal ao exportar denúncia");
            let detalhe: String = erro.to_string().chars().take(1500).collect();
            r.dizer(&format!(
                "❌ Ocorreu um erro fatal ao exportar a denúncia. O arquivamento pode não ter sido concluído.\nDetalhes: ```{detalhe}```"
            ))
            .await;
            Some(ESPERA_APOS_ERRO)
        }
    };
    if let Some(e) = espera {
        ESPERAS
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .insert(user, Instant::now() + e);
    }
    EM_ANDAMENTO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&user);
    Ok(())
}

fn motivo_da_falha(codigo: Option<isize>, erro: &serenity::Error) -> String {
    match codigo {
        Some(50007) => "O usuário bloqueou o bot ou desativou as DMs.".into(),
        Some(50278) => "O usuário não está mais em um servidor em comum com o bot.".into(),
        Some(340_002) => "O Discord limitou temporariamente as DMs enviadas pelo bot.".into(),
        Some(20026) => {
            "O bot está em quarentena no Discord e não pode abrir DMs até a apelação ser aceita."
                .into()
        }
        Some(c) => format!("Erro do Discord ({c})."),
        None => format!("Erro do Discord ({erro})."),
    }
}

pub(crate) fn codigo(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

/// `Ok(None)`: parou antes de exportar (sem espera de 30 s). `Ok(Some)`: exportou.
#[allow(
    clippy::too_many_lines,
    reason = "o fluxo do Node em ordem, para comparar"
)]
async fn exportar(
    ctx: &Context,
    dados: &Dados,
    c: &Quem,
    r: &Resposta,
) -> Result<Option<()>, Erro> {
    let canal = c.canal;
    let topico = match canal.to_channel(ctx).await {
        Ok(serenity::Channel::Guild(g)) if g.thread_metadata.is_some() => g,
        _ => {
            r.dizer("❌ Este comando só pode ser usado dentro do tópico de uma denúncia.")
                .await;
            return Ok(None);
        }
    };
    let Some(guild) = c.guild else {
        return Ok(None);
    };
    let Some(config) = dados.banco.config_do_servidor(guild.get()).await? else {
        r.dizer("❌ Configurações do servidor não encontradas.")
            .await;
        return Ok(None);
    };
    let mut ids_logs: Vec<u64> = Vec::new();
    for id in [config.canais.cloud, config.canais.backup]
        .into_iter()
        .flatten()
    {
        if !ids_logs.contains(&id) {
            ids_logs.push(id);
        }
    }
    let mut canais_logs: Vec<(ChannelId, u64)> = Vec::new();
    for id in ids_logs {
        if let Ok(serenity::Channel::Guild(g)) = ChannelId::new(id).to_channel(ctx).await
            && g.is_text_based()
        {
            let tier = ctx
                .cache
                .guild(g.guild_id)
                .map(|x| x.premium_tier)
                .unwrap_or(serenity::PremiumTier::Tier0);
            canais_logs.push((g.id, limite_de_upload(tier)));
        }
    }
    let tier_daqui = ctx
        .cache
        .guild(guild)
        .map(|x| x.premium_tier)
        .unwrap_or(serenity::PremiumTier::Tier0);
    let max_upload = canais_logs
        .iter()
        .map(|(_, l)| *l)
        .min()
        .unwrap_or_else(|| limite_de_upload(tier_daqui));
    let responsavel = config.cargos.responsavel_admin;
    let tem = responsavel.is_some_and(|cargo| {
        c.member
            .as_ref()
            .is_some_and(|m| m.roles.contains(&serenity::RoleId::new(cargo)))
    });
    if !tem {
        let quem = responsavel.map_or("ID não configurado".to_owned(), |c| format!("<@&{c}>"));
        r.dizer(&format!(
            "❌ Você não tem permissão para usar este botão. Apenas membros com o cargo de responsável ({quem}) podem finalizar e exportar denúncias."
        ))
        .await;
        return Ok(None);
    }
    let Some(d) = dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": canal.to_string() })
        .await?
    else {
        r.dizer("❌ Denúncia não encontrada no banco de dados.")
            .await;
        return Ok(None);
    };
    let base = nome_seguro(&format!(
        "denuncia_{}_{}",
        texto_js(&d, "messageId"),
        texto_js(&d, "acusado")
    ));
    let mensagens = todas_as_mensagens(ctx, canal).await?;
    let mut nome_do_anexo: HashMap<String, String> = HashMap::new();
    let mut nome_do_avatar: HashMap<u64, String> = HashMap::new();
    for m in &mensagens {
        for a in &m.attachments {
            nome_do_anexo.entry(a.url.clone()).or_insert_with(|| {
                nome_seguro(&format!(
                    "{}_{}_{}",
                    m.id,
                    a.id,
                    if a.filename.is_empty() {
                        "arquivo"
                    } else {
                        &a.filename
                    }
                ))
            });
        }
        nome_do_avatar
            .entry(m.author.id.get())
            .or_insert_with(|| nome_seguro(&format!("avatar_{}.png", m.author.id)));
    }
    let autores = autores(ctx, guild, &mensagens).await;
    let icone = ctx
        .cache
        .guild(guild)
        .and_then(|g| g.icon_url())
        .map(|u| u.replace(".webp", ".png"));
    let executor = tag(&c.user);
    let x = DadosDoHtml {
        nome_do_topico: &topico.name,
        id_do_inicio: Some(canal.get()),
        icone: icone.clone(),
        denuncia: &d,
        executor: &executor,
        mensagens: &mensagens,
        autores: &autores,
        nome_do_avatar: &nome_do_avatar,
        nome_do_anexo: &nome_do_anexo,
    };
    let html_zip = gerar_html(&x, true);
    let html_previa = gerar_html(&x, false);

    let pasta = PastaTemp::nova()?;
    let mut entradas = vec![Entrada {
        nome: format!("{base}.html"),
        conteudo: Conteudo::Bytes(html_zip.into_bytes()),
    }];
    let mut baixar: Vec<(String, String)> = Vec::new();
    for m in &mensagens {
        for a in &m.attachments {
            baixar.push((a.url.clone(), format!("anexos/{}", nome_do_anexo[&a.url])));
        }
    }
    for (uid, nome) in &nome_do_avatar {
        if let Ok(u) = UserId::new(*uid).to_user(ctx).await {
            baixar.push((u.face().replace(".webp", ".png"), format!("anexos/{nome}")));
        }
    }
    let (mut baixados, mut grandes, mut sem_espaco, mut falhas, mut n) =
        (0u64, 0u32, 0u32, 0u32, 0u32);
    for (url, nome) in baixar {
        let restante = MAX_DOWNLOAD_TOTAL.saturating_sub(baixados);
        if restante == 0 {
            sem_espaco += 1;
            continue;
        }
        n += 1;
        let caminho = pasta.0.join(format!("arquivo-{n}"));
        match baixar_para_arquivo(&dados.http, &url, &caminho, MAX_DOWNLOAD_UM.min(restante)).await
        {
            Baixado::Ok(b) => {
                baixados += b;
                entradas.push(Entrada {
                    nome,
                    conteudo: Conteudo::Arquivo(caminho),
                });
            }
            Baixado::GrandeDemais if restante < MAX_DOWNLOAD_UM => sem_espaco += 1,
            Baixado::GrandeDemais => grandes += 1,
            Baixado::Falhou => {
                falhas += 1;
                tracing::warn!(arquivo = %nome, "falha ao baixar");
            }
        }
    }
    let pasta_zip = pasta.0.clone();
    let partes = tokio::task::spawn_blocking(move || {
        let mut contador = 0;
        dividir_em_partes(&entradas, max_upload, &pasta_zip, &mut contador)
    })
    .await??;
    let grandes_demais = partes
        .iter()
        .filter(|p| matches!(p, Parte::GrandeDemais))
        .count();
    let caminhos: Vec<PathBuf> = partes
        .into_iter()
        .filter_map(|p| match p {
            Parte::Pronta(c) => Some(c),
            Parte::GrandeDemais => None,
        })
        .collect();
    let mut zips = Vec::new();
    for (i, caminho) in caminhos.iter().enumerate() {
        let bytes = tokio::fs::read(caminho).await?;
        zips.push(CreateAttachment::bytes(
            bytes,
            format!("{base}_ARQUIVADO_PARTE_{}.zip", i + 1),
        ));
    }
    let previa = CreateAttachment::bytes(html_previa.into_bytes(), format!("{base}_PREVIEW.html"));
    let status = texto(&d, "status");
    let (rotulo, cor, _) = status_meta(&status);
    let cor_num = u32::from_str_radix(cor.trim_start_matches('#'), 16).unwrap_or(0x99_AA_B5);
    let total_lotes = zips.len();
    let mut avisos = Vec::new();
    if grandes > 0 {
        avisos.push(format!(
            "• {grandes} arquivo(s) foram ignorados por serem grandes demais."
        ));
    }
    if sem_espaco > 0 {
        avisos.push(format!(
            "• {sem_espaco} arquivo(s) foram ignorados por limite total de download."
        ));
    }
    if falhas > 0 {
        avisos.push(format!(
            "• {falhas} arquivo(s) falharam ao baixar (timeout/erro)."
        ));
    }
    if grandes_demais > 0 {
        avisos.push(format!("• {grandes_demais} item(ns) não puderam ser anexados por exceder o limite mesmo sozinhos."));
    }
    let texto_avisos = if avisos.is_empty() {
        String::new()
    } else {
        format!("\n\n⚠️ **Avisos:**\n{}", avisos.join("\n"))
    };
    let campo = |v: String| {
        if v.is_empty() {
            "N/A".to_owned()
        } else {
            v.chars().take(1024).collect()
        }
    };
    let embed = |previa_link: Option<&str>| {
        let mut e = CreateEmbed::new()
            .colour(cor_num)
            .title("📦 Arquivamento de Denúncia - Finalizada")
            .description(format!(
                "**STATUS:** {rotulo}\n\n**MENSAGEM 1 DE MÚLTIPLAS (PROVAS PERMANENTES):** {} arquivo(s) ZIP (máx. ~45MB cada).{texto_avisos}",
                total_lotes
            ))
            .footer(CreateEmbedFooter::new(format!("ID da Denúncia: {} | Arquivado por: {executor}", texto_js(&d, "messageId"))))
            .field("Denunciante", campo(texto(&d, "denunciante")), true)
            .field("Acusado", campo(texto(&d, "acusado")), true)
            .field("Tópico Original", format!("<#{canal}>"), true)
            .field("Motivo", campo(texto(&d, "motivo")), false);
        if let Some(i) = &icone {
            e = e.thumbnail(i);
        }
        e = match previa_link {
            Some(l) => e.field(
                "Link de Pré-visualização Rápida (HTML)",
                format!("[Clique Aqui - Mídia Original]({l})"),
                false,
            ),
            None => e.field(
                "Link de Pré-visualização Rápida",
                "Aguarde... (Próxima Mensagem)",
                false,
            ),
        };
        let motivo_aceite = texto(&d, "motivoAceite");
        if status.to_lowercase() == "aceita" && !motivo_aceite.is_empty() {
            e = e.field("Motivo da Aceitação (Staff)", campo(motivo_aceite), false);
        } else if status.to_lowercase() == "recusada" {
            let m = texto(&d, "motivoRecusa");
            e = e.field(
                "Motivo da Recusa (Staff)",
                if m.is_empty() {
                    "Não registrado".to_owned()
                } else {
                    campo(m)
                },
                false,
            );
        }
        e
    };
    let mut principal: Option<Message> = None;
    if !canais_logs.is_empty() {
        let mut previa_msg: Option<Message> = None;
        for (canal_log, _) in &canais_logs {
            let mut primeira = CreateMessage::new()
                .content(format!(
                    "**[ARQUIVAMENTO - PROVAS PERMANENTES: PARTE 1 DE {total_lotes}]**"
                ))
                .embed(embed(None));
            if let Some(z) = zips.first() {
                primeira = primeira.add_file(z.clone());
            }
            let enviada = canal_log.send_message(ctx, primeira).await?;
            if principal.is_none() {
                principal = Some(enviada);
            }
            for (i, z) in zips.iter().enumerate().skip(1) {
                canal_log
                    .send_message(
                        ctx,
                        CreateMessage::new()
                            .content(format!("**[ARQUIVAMENTO - PROVAS PERMANENTES: PARTE {} DE {total_lotes}]**", i + 1))
                            .add_file(z.clone()),
                    )
                    .await?;
            }
            let p = canal_log
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(format!(
                            "**[PRÉ-VISUALIZAÇÃO]** {} - Arquivo HTML solto.",
                            topico.name
                        ))
                        .add_file(previa.clone()),
                )
                .await?;
            if previa_msg.is_none() {
                previa_msg = Some(p);
            }
        }
        if let (Some(m), Some(p)) = (&mut principal, &previa_msg) {
            m.edit(ctx, EditMessage::new().embed(embed(Some(&p.link()))))
                .await?;
        }
        let link = principal.as_ref().map(|m| m.link()).unwrap_or_default();
        r.dizer(&format!(
            "✅ Denúncia exportada e arquivada em **{}** arquivo(s) ZIP. O tópico foi trancado e arquivado.\n\n📁 **Link do Log Principal:** [Clique Aqui]({link})",
            zips.len()
        ))
        .await;
    } else {
        let mut arquivos: Vec<CreateAttachment> = zips.clone();
        arquivos.push(previa.clone());
        arquivos.truncate(10);
        let enviado = async {
            let dm = c.user.id.create_dm_channel(ctx).await?;
            dm.id
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content("⚠️ **Aviso:** O canal de logs não foi encontrado. A exportação (ZIPs e HTML) foi enviada por DM.")
                        .embed(embed(None))
                        .add_files(arquivos),
                )
                .await
        }
        .await;
        match enviado {
            Ok(m) => {
                principal = Some(m);
                r.dizer("✅ Denúncia exportada e arquivada. O **canal de logs não foi encontrado**, os arquivos foram enviados para sua DM.").await;
            }
            Err(erro) => {
                tracing::error!(%erro, "erro ao enviar log por DM");
                r.dizer("❌ **O canal de logs e sua DM falharam.** Não foi possível salvar os arquivos.").await;
            }
        }
    }

    if let Ok(criador) = texto(&d, "criadoPor").parse::<u64>()
        && !dados.dms.pausada()
        && let Ok(u) = UserId::new(criador).to_user(ctx).await
    {
        let nome_servidor = ctx
            .cache
            .guild(guild)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let dm_embed = CreateEmbed::new()
            .colour(cor_num)
            .title(format!("📢 Denúncia Arquivada - Status: {rotulo}"))
            .description(format!(
                "Sua denúncia sobre **{}** no servidor **{nome_servidor}** foi finalizada pela equipe de moderação.",
                texto_js(&d, "acusado")
            ))
            .field("Motivo Registrado", campo(texto(&d, "motivo")), false)
            .field("Documentação", "O histórico de conversas está no arquivo HTML anexo (links de mídia originais incluídos).", false)
            .timestamp(serenity::Timestamp::now());
        let enviar = |com_anexo: bool| {
            let dm_embed = dm_embed.clone();
            let previa = previa.clone();
            let u = u.clone();
            async move {
                let dm = u.create_dm_channel(ctx).await?;
                let mut msg = CreateMessage::new().embed(dm_embed);
                if com_anexo {
                    msg = msg.add_file(previa);
                }
                dm.id.send_message(ctx, msg).await
            }
        };
        if let Err(erro) = enviar(true).await {
            let cod = codigo(&erro);
            let limitado = dados.dms.registrar_erro(cod);
            let mut avisado = false;
            if !limitado && !cod.is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c)) {
                tracing::error!(%erro, "erro ao enviar a DM de arquivamento");
                avisado = enviar(false).await.is_ok();
            }
            if !avisado {
                r.seguir(&format!(
                        "⚠️ Aviso: Não foi possível enviar a DM para o denunciante. Motivo: **{}** O staff tem acesso total aos arquivos no canal de logs.",
                        motivo_da_falha(cod, &erro)
                    ),
                )
                .await;
            }
        }
    }

    let did = d.get_object_id("_id").unwrap_or_else(|_| ObjectId::new());
    let col = dados.banco.denuncias();
    if let Some(m) = &principal {
        col.update_one(
            doc! { "_id": did },
            doc! {
                "$set": { "logMessageId": m.id.to_string(), "updatedAt": DateTime::now() },
                "$push": { "historico": {
                    "acao": "EXPORTADA_MULTIPLOS_ZIP_E_HTML", "staffId": c.user.id.to_string(), "data": DateTime::now(),
                    "detalhes": {
                        "messageLink": m.link(), "zipCount": zips.len() as i64, "downloadedBytes": baixados as i64,
                        "skippedLargeCount": i64::from(grandes), "skippedByBudgetCount": i64::from(sem_espaco),
                        "downloadErrors": i64::from(falhas), "oversizeCount": grandes_demais as i64,
                    },
                    "_id": ObjectId::new(),
                } },
            },
        )
        .await?;
    }
    if let Err(erro) = canal
        .send_message(
            ctx,
            CreateMessage::new().content(
                "**🚨 Denúncia Finalizada e Arquivada.**\n\nCaso precise de reanálise ou queira recorrer da decisão, por favor, abra um **NOVO TICKET** no canal de suporte. Este tópico será trancado.",
            ),
        )
        .await
    {
        tracing::error!(%erro, "erro ao enviar mensagem de finalização no tópico");
    }
    let motivo = "Denúncia finalizada e exportada.";
    let trancado = canal
        .edit_thread(
            &ctx.http,
            EditThread::new().locked(true).audit_log_reason(motivo),
        )
        .await
        .is_ok()
        && canal
            .edit_thread(
                &ctx.http,
                EditThread::new().archived(true).audit_log_reason(motivo),
            )
            .await
            .is_ok();
    if trancado {
        col.update_one(
            doc! { "_id": did },
            doc! {
                "$set": { "status": "finalizada", "updatedAt": DateTime::now() },
                "$push": { "historico": {
                    "acao": "FINALIZADA", "staffId": c.user.id.to_string(), "data": DateTime::now(),
                    "detalhes": { "messageLink": principal.as_ref().map_or(Bson::Null, |m| Bson::String(m.link())) },
                    "_id": ObjectId::new(),
                } },
            },
        )
        .await?;
        fechar_espelhos(ctx, &d, motivo).await;
    } else {
        r.seguir("⚠️ A denúncia foi exportada, mas o bot não conseguiu trancar o tópico. Ela continuará aberta no site.").await;
    }
    drop(pasta);
    Ok(Some(()))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn utilidades_iguais_ao_node() {
        assert_eq!(
            escapar_html("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
        assert_eq!(
            nome_seguro("denuncia_123_João Ção!!"),
            "denuncia_123_Joao_Cao"
        );
        assert_eq!(nome_seguro("__a  b__"), "a_b");
        assert_eq!(nome_seguro(&"x".repeat(100)).len(), 80);
        assert_eq!(status_meta("aceita").0, "ACEITA");
        assert_eq!(status_meta("").0, "PENDENTE");
        assert_eq!(status_meta("analise").0, "ANALISE");
        assert_eq!(
            limite_de_upload(serenity::PremiumTier::Tier0),
            9 * 1024 * 1024
        );
        assert_eq!(
            limite_de_upload(serenity::PremiumTier::Tier3),
            99 * 1024 * 1024
        );
        assert!(ja_comprimido("a.MP4") && ja_comprimido("b.tar.gz") && !ja_comprimido("c.html"));
    }

    #[test]
    fn zip_divide_em_partes() {
        let pasta = PastaTemp::nova().expect("pasta");
        // Bytes aleatórios não comprimem: 3 de 40 KB não cabem juntos em 64 KB.
        let aleatorio = |n: usize| -> Vec<u8> {
            let mut x: u32 = 12345;
            (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect()
        };
        let itens: Vec<Entrada> = (0..3)
            .map(|i| Entrada {
                nome: format!("anexos/{i}.bin"),
                conteudo: Conteudo::Bytes(aleatorio(40_000 + i)),
            })
            .collect();
        let mut contador = 0;
        let partes = dividir_em_partes(&itens, 64 * 1024, &pasta.0, &mut contador).expect("zip");
        assert_eq!(partes.len(), 3);
        assert!(
            partes
                .iter()
                .all(|p| matches!(p, Parte::Pronta(c) if c.exists()))
        );
        let grande = dividir_em_partes(&itens[..1], 1000, &pasta.0, &mut contador).expect("zip");
        assert!(matches!(grande[..], [Parte::GrandeDemais]));
        let caminho = pasta.0.clone();
        drop(pasta);
        assert!(!caminho.exists());
    }

    #[test]
    fn html_sem_mensagens() {
        let d = doc! { "messageId": "9", "denunciante": "A<b>", "criadoPor": "1", "acusado": "55", "motivo": "dm", "provas": "https://x.y/a\ntópico", "status": "aceita", "motivoAceite": "ok" };
        let vazio = HashMap::new();
        let x = DadosDoHtml {
            nome_do_topico: "Denúncia: A",
            id_do_inicio: None,
            icone: None,
            denuncia: &d,
            executor: "staff",
            mensagens: &[],
            autores: &vazio,
            nome_do_avatar: &HashMap::new(),
            nome_do_anexo: &HashMap::new(),
        };
        let h = gerar_html(&x, true);
        assert!(h.contains("<title>Registro de Denúncia #9 | Denúncia: A</title>"));
        assert!(h.contains("<p>Criada Por: A&lt;b&gt; (ID: <code>1</code>)</p>"));
        assert!(h.contains("<li><a href=\"https://x.y/a\" target=\"_blank\" rel=\"noopener noreferrer\">https://x.y/a</a></li><li>tópico</li>"));
        assert!(h.contains("Motivo do Aceite (Staff): <strong>ok</strong>"));
        assert!(h.contains(ICONE_PADRAO));
        assert!(h.ends_with("</html>"));
    }
}
