//! Porta de `Handlers/messageEvents.js`, `utils/denunciaMensagens.js` (editar e apagar),
//! `utils/avisoResposta.js`, `utils/restricaoTopicos.js` (quem fala no tópico) e
//! `utils/youtubeUtils.js` (vídeo removido no canal de denúncia), na ordem do Node.
//!
//! O log da mensagem apagada fica em `apagadas.rs`. Ficam para depois: os avisos
//! ao site (SSE e notificações do navegador, etapa 8) e o bloqueio do dono nos
//! comandos com "!" (painel, etapa 6).

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    ChannelId, Context, CreateAllowedMentions, CreateAttachment, CreateEmbed, CreateEmbedAuthor,
    CreateEmbedFooter, CreateMessage, EditMessage, EditThread, GuildChannel, GuildId, Message,
    MessageId, MessageUpdateEvent, RoleId, Timestamp, UserId,
};

use crate::comandos::denuncia_envio::{limite_mb, serializar_mensagem};
use crate::comandos::status_denuncia::{self, Acao, Resposta, Staff};
use crate::estado::Dados;
use crate::servidor::ConfigServidor;
use crate::strikes;
use crate::util::{data_brasilia_ms, data_hora_brasilia, hora_brasilia};

const LIMITE_COPIA_ESPELHO: u64 = 25 * 1024 * 1024;
const INTERVALO_AVISO_ACUSADO: Duration = Duration::from_secs(10 * 60);
const GIF_YOUTUBE: &str = "https://media4.giphy.com/media/v1.Y2lkPTc5MGI3NjExYzF2b3lld3FiM2h2dTBmYnk0NXlqYmZmcHZwNHhpY3BiNHE3YTAzZCZlcD12MV9pbnRlcm5hbF9naWZfYnlfaWQmY3Q9Zw/GpyS1lJXJYupG/giphy.gif";

fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn lista(d: &Document, campo: &str) -> Vec<String> {
    d.get_array(campo)
        .map(|a| {
            a.iter()
                .filter_map(Bson::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn id(d: &Document, campo: &str) -> Option<ChannelId> {
    texto(d, campo)
        .parse::<u64>()
        .ok()
        .filter(|&n| n != 0)
        .map(ChannelId::new)
}

async fn canal(ctx: &Context, c: ChannelId) -> Option<GuildChannel> {
    c.to_channel(ctx).await.ok()?.guild()
}

fn eh_topico(c: &GuildChannel) -> bool {
    c.thread_metadata.is_some()
}

fn ms(t: Timestamp) -> i64 {
    t.unix_timestamp() * 1000
}

/// `toLocaleString('pt-BR')` em Brasília: `17/12/2026, 23:50:00`.
pub fn data_hora_local(ms: i64) -> String {
    let t = std::time::UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64);
    format!("{}, {}", data_brasilia_ms(ms), hora_brasilia(t))
}

/// Texto de `criarPayloadEspelho`.
pub fn texto_do_espelho(autor: Option<u64>, criada_ms: i64, conteudo: &str) -> String {
    [
        format!(
            "Autor: {}",
            autor.map_or("Desconhecido".to_owned(), |a| format!("<@{a}>"))
        ),
        format!("Data/Hora: {}", data_hora_local(criada_ms)),
        String::new(),
        if conteudo.is_empty() {
            "*Apenas mídia*".to_owned()
        } else {
            conteudo.to_owned()
        },
    ]
    .join("\n")
}

fn embeds_do_espelho(m: &Message) -> Vec<CreateEmbed> {
    m.embeds
        .iter()
        .take(10)
        .cloned()
        .map(CreateEmbed::from)
        .collect()
}

fn payload_do_espelho(m: &Message) -> CreateMessage {
    CreateMessage::new()
        .content(texto_do_espelho(
            Some(m.author.id.get()),
            ms(m.timestamp),
            &m.content,
        ))
        .embeds(embeds_do_espelho(m))
        .allowed_mentions(CreateAllowedMentions::new())
}

fn mb(t: u64) -> String {
    format!("{:.1}", t as f64 / 1_048_576.0)
}

/// `enviarAnexosEspelho`.
pub async fn enviar_anexos_espelho(ctx: &Context, espelho: ChannelId, guild: GuildId, m: &Message) {
    let nivel = ctx
        .cache
        .guild(guild)
        .map(|g| u8::from(g.premium_tier))
        .unwrap_or(0);
    let base = limite_mb(nivel);
    let limite_upload = ((base - 1) * 1_048_576).max(1_048_576);
    let sem_marcar = || CreateAllowedMentions::new();
    let mandar = |texto: String| {
        espelho.send_message(
            &ctx.http,
            CreateMessage::new()
                .content(texto)
                .allowed_mentions(sem_marcar()),
        )
    };
    for a in &m.attachments {
        let nome = if a.filename.is_empty() {
            format!("anexo-{}", a.id)
        } else {
            a.filename.clone()
        };
        let tamanho = u64::from(a.size);
        if tamanho > LIMITE_COPIA_ESPELHO {
            if let Err(erro) =
                mandar(format!("📎 **{nome}** ({} MB): {}", mb(tamanho), m.link())).await
            {
                tracing::warn!(%erro, "Não foi possível enviar o link do anexo {nome}");
            }
            continue;
        }
        if tamanho > limite_upload {
            if let Err(erro) = mandar(format!(
                "📎 Arquivo de **{} MB** excede o limite de **{} MB** deste servidor.\n{}",
                mb(tamanho),
                base - 1,
                a.url
            ))
            .await
            {
                tracing::warn!(%erro, "Não foi possível enviar o link do anexo {nome}");
            }
            continue;
        }
        let enviado = async {
            let mut arquivo = CreateAttachment::url(&ctx.http, &a.url).await?;
            arquivo.filename = nome.clone();
            espelho
                .send_message(
                    &ctx.http,
                    CreateMessage::new()
                        .content(format!("📎 Arquivo: {}", a.url))
                        .add_file(arquivo)
                        .allowed_mentions(sem_marcar()),
                )
                .await
        }
        .await;
        let Err(erro) = enviado else { continue };
        let texto_erro = erro.to_string().to_lowercase();
        let grande =
            texto_erro.contains("entity too large") || texto_erro.contains("payload too large");
        let aviso = if grande {
            format!(
                "📎 Arquivo grande demais para anexar no espelho: **{nome}**\n{}",
                a.url
            )
        } else {
            tracing::warn!(%erro, "Não foi possível espelhar o anexo {nome}. Vai o link no lugar.");
            format!(
                "📎 Não deu para copiar o arquivo **{nome}** agora. Link: {}",
                a.url
            )
        };
        if let Err(erro) = mandar(aviso).await {
            tracing::warn!(%erro, "Não foi possível enviar o link do anexo {nome}");
        }
    }
}

/// `registrarEspelho`.
async fn registrar_espelho(dados: &Dados, d: &Document, mensagem: MessageId, espelho: Document) {
    let thread = texto(d, "threadId");
    if let Some(col) = dados.banco.mensagens_das_denuncias() {
        let r = col
            .update_one(
                doc! { "threadId": &thread, "mensagemId": mensagem.to_string() },
                doc! { "$push": { "espelhos": espelho.clone() } },
            )
            .await;
        if r.is_ok_and(|r| r.matched_count > 0) {
            return;
        }
    }
    if let Ok(did) = d.get_object_id("_id")
        && let Err(erro) = dados
            .banco
            .denuncias()
            .update_one(
                doc! { "_id": did, "mensagens.mensagemId": mensagem.to_string() },
                doc! { "$push": { "mensagens.$.espelhos": espelho } },
            )
            .await
    {
        tracing::warn!(%erro, "Não foi possível salvar vínculo do espelho");
    }
}

/// `atualizarMensagemEditada`: espelhos da mensagem, ou `None` se não é de denúncia.
async fn atualizar_mensagem_editada(
    dados: &Dados,
    guild: GuildId,
    thread: ChannelId,
    m: &Message,
) -> Option<Vec<Document>> {
    let s = serializar_mensagem(m);
    let agora = DateTime::now();
    let anexos = s.get("anexos").cloned().unwrap_or(Bson::Array(vec![]));
    let embeds = s.get("embeds").cloned().unwrap_or(Bson::Array(vec![]));
    if let Some(col) = dados.banco.mensagens_das_denuncias()
        && let Ok(Some(a)) = col
            .find_one_and_update(
                doc! { "threadId": thread.to_string(), "mensagemId": m.id.to_string() },
                doc! { "$set": { "conteudo": &m.content, "editadaEm": agora, "anexos": anexos.clone(), "embeds": embeds.clone() } },
            )
            .projection(doc! { "espelhos": 1 })
            .return_document(mongodb::options::ReturnDocument::After)
            .await
    {
        return Some(docs(&a, "espelhos"));
    }
    let legado = dados
        .banco
        .denuncias()
        .find_one_and_update(
            doc! { "guildId": guild.to_string(), "threadId": thread.to_string(), "mensagens.mensagemId": m.id.to_string() },
            doc! { "$set": {
                "mensagens.$.conteudo": &m.content, "mensagens.$.editadaEm": agora,
                "mensagens.$.anexos": anexos, "mensagens.$.embeds": embeds,
            } },
        )
        .projection(doc! { "mensagens.mensagemId": 1, "mensagens.espelhos": 1 })
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()?;
    let id = m.id.to_string();
    Some(
        docs(&legado, "mensagens")
            .into_iter()
            .find(|x| texto(x, "mensagemId") == id)
            .map(|x| docs(&x, "espelhos"))
            .unwrap_or_default(),
    )
}

fn docs(d: &Document, campo: &str) -> Vec<Document> {
    d.get_array(campo)
        .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
        .unwrap_or_default()
}

/// `marcarMensagemApagada`.
pub async fn marcar_mensagem_apagada(
    dados: &Dados,
    guild: GuildId,
    thread: ChannelId,
    m: MessageId,
) {
    let agora = DateTime::now();
    if let Some(col) = dados.banco.mensagens_das_denuncias()
        && col
            .update_one(
                doc! { "threadId": thread.to_string(), "mensagemId": m.to_string() },
                doc! { "$set": { "apagadaEm": agora } },
            )
            .await
            .is_ok_and(|r| r.matched_count > 0)
    {
        return;
    }
    if let Err(erro) = dados
        .banco
        .denuncias()
        .update_one(
            doc! { "guildId": guild.to_string(), "threadId": thread.to_string(), "mensagens.mensagemId": m.to_string() },
            doc! { "$set": { "mensagens.$.apagadaEm": agora } },
        )
        .await
    {
        tracing::warn!(%erro, "Não foi possível marcar mensagem apagada da denúncia");
    }
}

// ---------- avisoResposta ----------

static CABECALHO_DO_SITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:📎 \*\*Enviado pelo site\*\* por|Enviado por) <@!?([0-9]{15,21})>")
        .expect("regex")
});
static ULTIMO_AVISO: LazyLock<Mutex<HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `autorReal`: o autor ou, nas mensagens do site, quem está no cabeçalho.
pub fn autor_real(bot: bool, autor: u64, conteudo: &str) -> Option<u64> {
    if !bot {
        return Some(autor);
    }
    CABECALHO_DO_SITE
        .captures(conteudo)
        .and_then(|c| c[1].parse().ok())
}

/// `podeAvisar`: no máximo um aviso a cada 10 minutos por pessoa e tópico.
fn pode_avisar(user: &str, thread: &str) -> bool {
    let chave = format!("{user}:{thread}");
    let mut mapa = ULTIMO_AVISO.lock().unwrap_or_else(|e| e.into_inner());
    if mapa
        .get(&chave)
        .is_some_and(|t| t.elapsed() < INTERVALO_AVISO_ACUSADO)
    {
        return false;
    }
    if mapa.len() > 5000 {
        mapa.clear();
    }
    mapa.insert(chave, Instant::now());
    true
}

/// `avisarAcusadosDaResposta`.
async fn avisar_acusados(ctx: &Context, dados: &Dados, d: &Document, m: &Message) {
    if !status_denuncia::avisos_extras() || dados.dms.pausada() {
        return;
    }
    let Some(autor) = autor_real(m.author.bot, m.author.id.get(), &m.content) else {
        return;
    };
    let autor = autor.to_string();
    let destinatarios: Vec<String> = lista(d, "acusadoUserIds")
        .into_iter()
        .filter(|i| !i.is_empty() && *i != autor)
        .collect();
    if destinatarios.is_empty() {
        return;
    }
    let thread = texto(d, "threadId");
    let servidor = m
        .guild_id
        .and_then(|g| g.to_guild_cached(&ctx.cache).map(|g| g.name.clone()))
        .unwrap_or_else(|| "servidor".into());
    let mut linhas = vec![format!(
        "💬 **Nova mensagem na denúncia em que você é acusado** ({servidor})."
    )];
    if let Some(site) = dados.site_url.as_deref() {
        let id = d
            .get_object_id("_id")
            .map(|o| o.to_hex())
            .unwrap_or_default();
        linhas.push(format!("Acompanhe pelo site: {site}/#/d/{id}"));
    }
    linhas.push(format!(
        "Tópico no Discord: https://discord.com/channels/{}/{thread}",
        texto(d, "guildId")
    ));
    let texto_dm = linhas.join("\n");
    for u in destinatarios {
        if !pode_avisar(&u, &thread) {
            continue;
        }
        let Ok(uid) = u.parse::<u64>() else { continue };
        let r = match UserId::new(uid).create_dm_channel(&ctx.http).await {
            Ok(c) => c.say(&ctx.http, &texto_dm).await.map(|_| ()),
            Err(e) => Err(e),
        };
        if let Err(erro) = r {
            dados.dms.registrar_erro(codigo(&erro));
        }
        if dados.dms.pausada() {
            break;
        }
    }
}

fn codigo(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

// ---------- restricaoTopicos ----------

type Restricao = (Instant, bool, HashSet<String>);
static RESTRICOES: LazyLock<Mutex<HashMap<u64, Restricao>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `registrarTopicoRestrito`: atualiza a restrição guardada do tópico.
pub fn registrar_topico_restrito(
    thread: u64,
    criado_por: &str,
    acusados: &[String],
    restrito: bool,
) {
    let mut a: HashSet<String> = acusados.iter().cloned().collect();
    a.insert(criado_por.to_owned());
    a.remove("");
    let mut cache = RESTRICOES.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 300
        && !cache.contains_key(&thread)
        && let Some(k) = cache.keys().next().copied()
    {
        cache.remove(&k);
    }
    cache.insert(thread, (Instant::now(), restrito, a));
}

/// `obterRestricaoTopico` (cache de 1 hora, até 300 tópicos).
async fn restricao(dados: &Dados, thread: ChannelId) -> (bool, HashSet<String>) {
    if let Some((em, r, a)) = RESTRICOES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&thread.get())
        && em.elapsed() < Duration::from_secs(3600)
    {
        return (*r, a.clone());
    }
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": thread.to_string() })
        .projection(doc! { "criadoPor": 1, "acusadoUserIds": 1, "restritoParticipacao": 1 })
        .await
        .ok()
        .flatten();
    let (restrito, autorizados) = match d {
        Some(d) => {
            let mut a: HashSet<String> = lista(&d, "acusadoUserIds").into_iter().collect();
            a.insert(texto(&d, "criadoPor"));
            a.remove("");
            (d.get_bool("restritoParticipacao").unwrap_or(false), a)
        }
        None => (false, HashSet::new()),
    };
    let mut cache = RESTRICOES.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 300
        && let Some(k) = cache.keys().next().copied()
    {
        cache.remove(&k);
    }
    cache.insert(
        thread.get(),
        (Instant::now(), restrito, autorizados.clone()),
    );
    (restrito, autorizados)
}

/// `usuarioAutorizadoNoTopico`.
async fn autorizado_no_topico(dados: &Dados, thread: ChannelId, user: u64) -> bool {
    if crate::isentos::usuario_isento(&dados.banco, user).await {
        return true;
    }
    let (restrito, autorizados) = restricao(dados, thread).await;
    !restrito || autorizados.contains(&user.to_string())
}

// ---------- YouTube ----------

async fn log_do_youtube(
    ctx: &Context,
    m: &Message,
    config: &ConfigServidor,
    motivo: &str,
    titulo: &str,
) {
    let Some(log) = config.canais.log.or(config.canais.logs).map(ChannelId::new) else {
        tracing::error!(
            "Canal de log não encontrado em config.channels.log / config.channels.logs"
        );
        return;
    };
    let Some(guild) = m.guild_id else { return };
    let servidor = guild
        .to_guild_cached(&ctx.cache)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let avatar = m.author.face();
    let bot = ctx.cache.current_user().clone();
    let original = if m.content.is_empty() {
        "N/A".to_owned()
    } else {
        crate::motivos::cortar(&m.content, 1024)
    };
    let titulo_txt = if titulo.is_empty() {
        String::new()
    } else {
        format!(" — *{titulo}*")
    };
    let embed = CreateEmbed::new()
        .color(0xd7_26_3d)
        .title("🚨 Registro de Remoção de Mensagem do YouTube")
        .author(CreateEmbedAuthor::new(format!("{} ({})", m.author.tag(), m.author.id)).icon_url(&avatar))
        .thumbnail(&avatar)
        .description(format!(
            "Mensagem removida no canal <#{c}>\n[Acessar canal](https://discord.com/channels/{guild}/{c})\n\n**Motivo:** {motivo}{titulo_txt}",
            c = m.channel_id
        ))
        .field("Usuário", format!("<@{}>", m.author.id), true)
        .field("ID do Usuário", m.author.id.to_string(), true)
        .field("Staff (Bot)", format!("<@{}>", bot.id), true)
        .field("Mensagem Original", original, false)
        .field("Data/Hora", data_hora_brasilia(std::time::SystemTime::now()), true)
        .field("ID da Mensagem", m.id.to_string(), true)
        .field("Canal", format!("<#{}>", m.channel_id), true)
        .field("Servidor", format!("{servidor} ({guild})"), false)
        .footer(CreateEmbedFooter::new("Log de auditoria • Sistema Althea").icon_url(bot.face()))
        .timestamp(Timestamp::now());
    if let Err(erro) = log
        .send_message(&ctx.http, CreateMessage::new().embed(embed))
        .await
    {
        tracing::error!(%erro, "Erro ao enviar log de auditoria");
    }
}

/// `handleHLDivulgacao`.
async fn remover_video(ctx: &Context, m: &Message, config: &ConfigServidor, titulo: &str) {
    let _ = m.delete(&ctx.http).await;
    let agora = data_hora_brasilia(std::time::SystemTime::now());
    let rodape = || CreateEmbedFooter::new("Mensagem removida automaticamente • Sistema Althea");
    let titulo_video = if titulo.is_empty() {
        "Não identificado"
    } else {
        titulo
    };
    let no_canal = CreateEmbed::new()
        .color(0xd7_26_3d)
        .title("🚫 Divulgação Indevida de Conteúdo do YouTube")
        .description(format!(
            "<@{}>, sua mensagem foi removida por divulgação indevida de vídeo do YouTube.",
            m.author.id
        ))
        .image(GIF_YOUTUBE)
        .field("Título do Vídeo", titulo_video, false)
        .field("Horário", &agora, true)
        .field("Canal", format!("<#{}>", m.channel_id), true)
        .footer(rodape())
        .timestamp(Timestamp::now());
    if let Ok(aviso) = m
        .channel_id
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(no_canal)
                .allowed_mentions(CreateAllowedMentions::new().users(vec![m.author.id])),
        )
        .await
    {
        let http = ctx.http.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let _ = aviso.delete(&http).await;
        });
    }
    let servidor = m
        .guild_id
        .and_then(|g| g.to_guild_cached(&ctx.cache).map(|g| g.name.clone()))
        .unwrap_or_default();
    let na_dm = CreateEmbed::new()
        .color(0xd7_26_3d)
        .title("🚫 Divulgação Indevida de Conteúdo do YouTube")
        .description("Sua mensagem foi removida por divulgação indevida de vídeo do YouTube.")
        .image(GIF_YOUTUBE)
        .field("Título do Vídeo", titulo_video, false)
        .field("Servidor", servidor, true)
        .field("Horário", agora, true)
        .footer(rodape())
        .timestamp(Timestamp::now());
    if let Ok(c) = m.author.create_dm_channel(&ctx.http).await {
        let _ = c
            .send_message(&ctx.http, CreateMessage::new().embed(na_dm))
            .await;
    }
    log_do_youtube(ctx, m, config, "Remoção de vídeo do YouTube (HL)", titulo).await;
}

/// `handleYoutubeDenuncia`: vídeo de HL (ou sem título) no canal de denúncia sai.
async fn youtube(
    ctx: &Context,
    dados: &Dados,
    m: &Message,
    config: &ConfigServidor,
    nome_canal: &str,
) -> bool {
    if crate::isentos::usuario_isento(&dados.banco, m.author.id.get()).await {
        return false;
    }
    if !nome_canal.to_lowercase().contains("denúncia") || m.content.is_empty() {
        return false;
    }
    for link in crate::validacao::links_do_youtube(&m.content) {
        let titulo = match crate::validacao::id_do_video(&link) {
            Some(id) => crate::validacao::titulo_do_video(&dados.http, &id).await,
            None => None,
        };
        if titulo
            .as_ref()
            .is_none_or(|t| t.to_lowercase().contains("hl"))
        {
            remover_video(
                ctx,
                m,
                config,
                titulo.as_deref().unwrap_or("Link inválido ou indevido"),
            )
            .await;
            return true;
        }
    }
    false
}

// ---------- eventos ----------

async fn config_ou_vazia(dados: &Dados, guild: GuildId) -> ConfigServidor {
    dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| ConfigServidor::do_documento(&doc! {}))
}

/// Mensagem no tópico de uma denúncia: guarda, avisa e copia para os espelhos;
/// no tópico público, copia para o privado.
async fn no_topico(ctx: &Context, dados: &'static Dados, m: &Message, guild: GuildId) {
    let achada = dados
        .banco
        .denuncias()
        .find_one(doc! {
            "guildId": guild.to_string(),
            "$or": [ { "threadId": m.channel_id.to_string() }, { "topicoPublicoId": m.channel_id.to_string() } ],
        })
        .await
        .ok()
        .flatten();
    let Some(achada) = achada else { return };
    if texto(&achada, "threadId") != m.channel_id.to_string() {
        if !m.author.bot
            && let Some(privado) = id(&achada, "threadId")
        {
            match privado.send_message(&ctx.http, payload_do_espelho(m)).await {
                Ok(_) => enviar_anexos_espelho(ctx, privado, guild, m).await,
                Err(erro) => {
                    tracing::warn!(%erro, "Não foi possível copiar a mensagem do tópico aberto para o privado")
                }
            }
        }
        return;
    }
    let d = achada;
    if let Ok(did) = d.get_object_id("_id") {
        let expira = match d.get("dataExpiracao") {
            Some(Bson::DateTime(t)) => *t,
            _ => DateTime::from_millis(0),
        };
        if let Err(erro) = dados
            .banco
            .registrar_mensagens(
                did,
                guild.get(),
                m.channel_id.get(),
                expira,
                vec![serializar_mensagem(m)],
            )
            .await
        {
            tracing::warn!(%erro, "Não foi possível registrar mensagem da denúncia");
        }
    }
    avisar_acusados(ctx, dados, &d, m).await;
    // Quem ativou as notificações do site recebe o aviso no navegador.
    if let Some(autor) = autor_real(m.author.bot, m.author.id.get(), &m.content) {
        let (d, autor) = (d.clone(), autor.to_string());
        tokio::spawn(async move {
            crate::site::push::notificar_mensagem(dados, &d, &autor).await;
        });
    }
    for espelho in [id(&d, "armazemThreadId"), id(&d, "registroThreadId")]
        .into_iter()
        .flatten()
    {
        if canal(ctx, espelho).await.is_none() {
            tracing::warn!(%espelho, "Thread espelho não encontrada");
            continue;
        }
        match espelho.send_message(&ctx.http, payload_do_espelho(m)).await {
            Ok(copia) => {
                enviar_anexos_espelho(ctx, espelho, guild, m).await;
                registrar_espelho(
                    dados,
                    &d,
                    m.id,
                    doc! { "threadId": espelho.to_string(), "messageId": copia.id.to_string() },
                )
                .await;
            }
            Err(erro) => {
                tracing::warn!(%erro, %espelho, "Não foi possível espelhar mensagem na thread")
            }
        }
    }
}

/// "recusado" escrito no tópico pelo responsável (ou isento): recusa a denúncia.
async fn recusa_por_mensagem(
    ctx: &Context,
    dados: &Dados,
    m: &Message,
    config: &ConfigServidor,
    guild: GuildId,
) -> bool {
    let cargos: Vec<RoleId> = match m.member.as_ref() {
        Some(p) => p.roles.clone(),
        None => guild
            .member(ctx, m.author.id)
            .await
            .map(|x| x.roles)
            .unwrap_or_default(),
    };
    let pode = crate::isentos::usuario_isento(&dados.banco, m.author.id.get()).await
        || config
            .cargos
            .responsavel_admin
            .is_some_and(|c| cargos.contains(&RoleId::new(c)));
    if !pode {
        return false;
    }
    let Some(d) = dados
        .banco
        .denuncias()
        .find_one(doc! {
            "guildId": guild.to_string(), "threadId": m.channel_id.to_string(),
            "status": { "$nin": ["aceita", "recusada"] },
        })
        .await
        .ok()
        .flatten()
    else {
        return false;
    };
    let a = Acao {
        guild_id: guild.get(),
        topico: m.channel_id,
        staff: Staff::de_cargos(&m.author, cargos),
        clicada: None,
        url_clicada: m.link(),
    };
    let r = Resposta::nenhuma(ctx.http.clone());
    status_denuncia::recusar(
        ctx,
        dados,
        &a,
        &r,
        &d,
        config,
        &m.link(),
        config.canais.logs,
        "palavra-chave",
    )
    .await;
    let _ = m.delete(&ctx.http).await;
    true
}

/// `messageCreate`.
pub async fn criada(ctx: &Context, dados: &'static Dados, m: &Message) {
    let Some(guild) = m.guild_id else { return };
    let config = config_ou_vazia(dados, guild).await;
    let info = canal(ctx, m.channel_id).await;
    let topico = info.as_ref().is_some_and(eh_topico);
    let pai = info
        .as_ref()
        .filter(|c| eh_topico(c))
        .and_then(|c| c.parent_id)
        .map(|p| p.get());
    if !m.author.bot && crate::apagadas::vale_guardar(&config, m.channel_id.get(), pai) {
        crate::apagadas::guardar(m);
    }
    if topico {
        no_topico(ctx, dados, m, guild).await;
    }
    if m.author.bot {
        return;
    }
    if topico
        && matches!(
            m.content.trim().to_lowercase().as_str(),
            "recusado" | "recusada"
        )
        && recusa_por_mensagem(ctx, dados, m, &config, guild).await
    {
        return;
    }
    let sem_bloqueio = strikes::pode_falar_sem_bloqueio(ctx, dados, m, &config).await;
    if !sem_bloqueio
        && topico
        && let Some(pai) = info.as_ref().and_then(|c| c.parent_id)
        && [config.canais.pc, config.canais.mobile].contains(&Some(pai.get()))
        && !autorizado_no_topico(dados, m.channel_id, m.author.id.get()).await
    {
        let _ = m.delete(&ctx.http).await;
        if let Ok(aviso) = m
            .channel_id
            .say(
                &ctx.http,
                format!(
                    "<@{}> Este tópico é restrito ao denunciante e ao(s) acusado(s). Sua mensagem foi removida.",
                    m.author.id
                ),
            )
            .await
        {
            let http = ctx.http.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let _ = aviso.delete(&http).await;
            });
        }
        return;
    }
    if !sem_bloqueio && strikes::conferir(ctx, dados, m, &config).await {
        return;
    }
    let nome = info.map(|c| c.name).unwrap_or_default();
    youtube(ctx, dados, m, &config, &nome).await;
    // Os comandos com "!" ficam com o poise.
}

/// `messageUpdate`.
pub async fn editada(
    ctx: &Context,
    dados: &Dados,
    antiga: Option<&Message>,
    nova: Option<&Message>,
    evento: &MessageUpdateEvent,
) {
    let Some(guild) = evento.guild_id else { return };
    let buscar = || async {
        match nova {
            Some(m) => Some(m.clone()),
            None => evento.channel_id.message(&ctx.http, evento.id).await.ok(),
        }
    };
    let info = canal(ctx, evento.channel_id).await;
    let mut atual: Option<Message> = None;
    if info.as_ref().is_some_and(eh_topico)
        && let Some(m) = buscar().await
    {
        if let Some(espelhos) =
            atualizar_mensagem_editada(dados, guild, evento.channel_id, &m).await
        {
            for e in espelhos {
                let (Some(t), Some(msg)) = (
                    id(&e, "threadId"),
                    texto(&e, "messageId")
                        .parse::<u64>()
                        .ok()
                        .filter(|&n| n != 0),
                ) else {
                    continue;
                };
                let Some(c) = canal(ctx, t).await else {
                    continue;
                };
                if c.thread_metadata.is_some_and(|x| x.archived) {
                    let _ = t
                        .edit_thread(
                            &ctx.http,
                            EditThread::new()
                                .archived(false)
                                .audit_log_reason("Atualização da cópia da denúncia."),
                        )
                        .await;
                }
                let Ok(mut copia) = t.message(&ctx.http, MessageId::new(msg)).await else {
                    continue;
                };
                if let Err(erro) = copia
                    .edit(
                        &ctx.http,
                        EditMessage::new()
                            .content(texto_do_espelho(
                                Some(m.author.id.get()),
                                ms(m.timestamp),
                                &m.content,
                            ))
                            .embeds(embeds_do_espelho(&m))
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    tracing::warn!(%erro, "Não foi possível atualizar mensagem espelho {msg}");
                }
                enviar_anexos_espelho(ctx, t, guild, &m).await;
            }
        }
        atual = Some(m);
    }
    if let Some(m) = atual.as_ref().or(nova) {
        crate::apagadas::atualizar(m);
    }
    // verificaEdicao: só quando o texto mudou.
    let Some(conteudo) = evento.content.as_deref() else {
        return;
    };
    if evento.author.as_ref().is_some_and(|a| a.bot)
        || antiga.is_some_and(|a| a.content == conteudo)
    {
        return;
    }
    let m = match atual {
        Some(m) => m,
        None => match buscar().await {
            Some(m) => m,
            None => return,
        },
    };
    if m.author.bot {
        return;
    }
    let config = config_ou_vazia(dados, guild).await;
    if strikes::pode_falar_sem_bloqueio(ctx, dados, &m, &config).await {
        return;
    }
    strikes::conferir(ctx, dados, &m, &config).await;
}

/// A parte do `messageDelete` que marca a mensagem da denúncia como apagada.
pub async fn apagada(
    ctx: &Context,
    dados: &Dados,
    canal_id: ChannelId,
    m: MessageId,
    guild: Option<GuildId>,
) {
    let Some(guild) = guild else { return };
    if canal(ctx, canal_id).await.as_ref().is_some_and(eh_topico) {
        marcar_mensagem_apagada(dados, guild, canal_id, m).await;
    }
    crate::apagadas::tratar(ctx, dados, canal_id, m, Some(guild)).await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn textos_do_espelho_e_autor() {
        assert_eq!(data_hora_local(1_797_562_200_000), "17/12/2026, 23:50:00");
        assert_eq!(
            texto_do_espelho(Some(5), 1_797_562_200_000, ""),
            "Autor: <@5>\nData/Hora: 17/12/2026, 23:50:00\n\n*Apenas mídia*"
        );
        assert_eq!(autor_real(false, 7, "x"), Some(7));
        assert_eq!(
            autor_real(
                true,
                1,
                "📎 **Enviado pelo site** por <@123456789012345678> oi"
            ),
            Some(123_456_789_012_345_678)
        );
        assert_eq!(
            autor_real(true, 1, "Enviado por <@!123456789012345678>"),
            Some(123_456_789_012_345_678)
        );
        assert_eq!(autor_real(true, 1, "oi"), None);
        assert!(pode_avisar("1", "2"));
        assert!(!pode_avisar("1", "2"));
        assert!(pode_avisar("1", "3"));
    }
}
