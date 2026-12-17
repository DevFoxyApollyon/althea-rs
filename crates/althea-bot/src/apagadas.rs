//! Porta de `Handlers/messageDeleteHandler.js`: mensagem apagada nos canais de
//! denúncia (PC e Mobile) ou nos tópicos deles e do Log vai para o canal de log, com
//! os anexos recuperados num tópico.
//!
//! O serenity tira a mensagem do cache antes de avisar que foi apagada; por isso as
//! mensagens desses canais ficam guardadas aqui por 30 minutos (o mesmo tempo do
//! cache do Node).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    AutoArchiveDuration, ChannelId, Context, CreateAttachment, CreateEmbed, CreateEmbedAuthor,
    CreateEmbedFooter, CreateMessage, CreateThread, GuildId, Message, MessageId, Timestamp, UserId,
};

use crate::estado::Dados;
use crate::servidor::ConfigServidor;
use crate::util::{data_brasilia, hora_brasilia};

const VIDA: Duration = Duration::from_secs(30 * 60);
const MAX_ARQUIVO: usize = 50 * 1024 * 1024;
const TEMPO_DOWNLOAD: Duration = Duration::from_secs(5);

static GUARDADAS: LazyLock<Mutex<HashMap<u64, (Instant, Message)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static TOPICOS: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Guarda (ou atualiza) a mensagem para o caso de ser apagada.
pub fn guardar(m: &Message) {
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() > 5000 {
        g.retain(|_, (em, _)| em.elapsed() < VIDA);
    }
    g.insert(m.id.get(), (Instant::now(), m.clone()));
}

/// Atualiza a guardada depois de editada (se estava guardada).
pub fn atualizar(m: &Message) {
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, antiga)) = g.get_mut(&m.id.get()) {
        *antiga = m.clone();
    }
}

fn tirar(id: MessageId) -> Option<Message> {
    let (em, m) = GUARDADAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id.get())?;
    (em.elapsed() < VIDA).then_some(m)
}

/// Canais cujas mensagens são guardadas: PC, Mobile e tópicos deles e do Log.
pub fn vale_guardar(config: &ConfigServidor, canal: u64, pai_de_topico: Option<u64>) -> bool {
    let denuncia = [config.canais.pc, config.canais.mobile];
    denuncia.contains(&Some(canal))
        || pai_de_topico
            .is_some_and(|p| denuncia.contains(&Some(p)) || config.canais.log == Some(p))
}

/// `truncate`.
pub fn truncar(texto: &str, max: usize) -> String {
    if texto.is_empty() {
        return "*Apenas mídia*".into();
    }
    let u: Vec<u16> = texto.encode_utf16().collect();
    if u.len() <= max {
        texto.to_owned()
    } else {
        format!("{}...", String::from_utf16_lossy(&u[..max - 3]))
    }
}

/// `getDisplayMessageText`.
fn texto_da_mensagem(m: &Message) -> String {
    if !m.content.trim().is_empty() {
        return m.content.clone();
    }
    if let Some(r) = m.message_reference.as_ref()
        && let (Some(g), Some(id)) = (r.guild_id, r.message_id)
    {
        return format!(
            "[Mensagem encaminhada](https://discord.com/channels/{g}/{}/{id})",
            r.channel_id
        );
    }
    "*Apenas mídia*".into()
}

/// `extractUrls`.
pub fn links(texto: &str) -> Vec<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://\S+").expect("regex"));
    let mut v: Vec<String> = Vec::new();
    for m in RE.find_iter(texto) {
        if !v.iter().any(|x| x == m.as_str()) {
            v.push(m.as_str().to_owned());
        }
    }
    v
}

fn agora() -> (String, String) {
    let t = std::time::SystemTime::now();
    let hora = hora_brasilia(t);
    (format!("{} {hora}", data_brasilia(t)), hora)
}

/// `buildContentFile`.
fn arquivo_do_texto(m: &Message, data: &str) -> CreateAttachment {
    let cabecalho = [
        "Mensagem deletada".to_owned(),
        format!("Autor: {} ({})", m.author.name, m.author.id),
        format!("Data: {data}"),
        format!("ID da mensagem: {}", m.id),
        String::new(),
        "─".repeat(40),
        String::new(),
    ]
    .join("\n");
    let corpo = if m.content.is_empty() {
        "(sem texto)"
    } else {
        &m.content
    };
    CreateAttachment::bytes(
        format!("{cabecalho}{corpo}").into_bytes(),
        format!("mensagem-{}.txt", m.id),
    )
}

/// `processAttachments`: baixa (5 s, até 50 MB); o que falhar volta como (nome, link).
async fn baixar_anexos(
    dados: &Dados,
    m: &Message,
) -> (Vec<CreateAttachment>, Vec<(String, String)>) {
    let mut ok = Vec::new();
    let mut falhou = Vec::new();
    for a in &m.attachments {
        let baixado = async {
            let r = dados
                .http
                .get(&a.url)
                .timeout(TEMPO_DOWNLOAD)
                .send()
                .await
                .ok()?;
            if !r.status().is_success() {
                return None;
            }
            let b = r.bytes().await.ok()?;
            (b.len() <= MAX_ARQUIVO)
                .then(|| CreateAttachment::bytes(b.to_vec(), a.filename.clone()))
        }
        .await;
        match baixado {
            Some(x) => ok.push(x),
            None => falhou.push((a.filename.clone(), a.url.clone())),
        }
    }
    (ok, falhou)
}

/// `sendWithRetry`: até 3 vezes, esperando 1 s, 2 s.
async fn com_tentativas<T, F, Fut>(mut f: F) -> serenity::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = serenity::Result<T>>,
{
    let mut tentativa = 1;
    loop {
        match f().await {
            Ok(x) => return Ok(x),
            Err(e) if tentativa >= 3 => return Err(e),
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(tentativa)).await;
                tentativa += 1;
            }
        }
    }
}

struct ParaOLog {
    embed: CreateEmbed,
    anexos: Vec<CreateAttachment>,
    nome_do_topico: String,
    autor: u64,
    contexto: u64,
    arquivo_longo: Option<CreateAttachment>,
}

/// `sendToLogWithThread`.
async fn mandar_ao_log(ctx: &Context, log: ChannelId, p: ParaOLog) {
    let enviada =
        com_tentativas(|| log.send_message(&ctx.http, CreateMessage::new().embed(p.embed.clone())))
            .await;
    let msg = match enviada {
        Ok(m) => m,
        Err(erro) => {
            tracing::error!(%erro, "[messageDelete] Falha ao enviar no canal log");
            return;
        }
    };
    if p.anexos.is_empty() && p.arquivo_longo.is_none() {
        return;
    }
    let chave = format!("{}:{}", p.autor, p.contexto);
    let guardado = TOPICOS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&chave)
        .copied();
    let mut topico = None;
    if let Some(id) = guardado {
        let c = ChannelId::new(id)
            .to_channel(ctx)
            .await
            .ok()
            .and_then(|c| c.guild());
        if let Some(c) = c
            && !c.thread_metadata.is_some_and(|t| t.archived || t.locked)
        {
            topico = Some(c.id);
        } else {
            TOPICOS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&chave);
        }
    }
    let topico = match topico {
        Some(t) => {
            let _ = t
                .send_message(
                    &ctx.http,
                    CreateMessage::new().embed(
                        CreateEmbed::new()
                            .color(0x2b_2d_31)
                            .description(format!("🔗 Nova deleção — [ver no log]({})", msg.link())),
                    ),
                )
                .await;
            t
        }
        None => {
            let Ok(t) = log
                .create_thread_from_message(
                    &ctx.http,
                    msg.id,
                    CreateThread::new(crate::motivos::cortar(&p.nome_do_topico, 100))
                        .auto_archive_duration(AutoArchiveDuration::OneWeek)
                        .audit_log_reason("Evidências de deleção em denúncia"),
                )
                .await
            else {
                return;
            };
            TOPICOS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(chave, t.id.get());
            t.id
        }
    };
    if let Some(arquivo) = p.arquivo_longo
        && let Err(erro) = com_tentativas(|| {
            topico.send_message(
                &ctx.http,
                CreateMessage::new()
                    .content("📄 **Conteúdo completo**:")
                    .add_file(arquivo.clone()),
            )
        })
        .await
    {
        tracing::error!(%erro, "[messageDelete] Erro no tópico");
        return;
    }
    if !p.anexos.is_empty()
        && let Err(erro) = com_tentativas(|| {
            topico.send_message(
                &ctx.http,
                CreateMessage::new()
                    .content("✅ **Mídia recuperada**:")
                    .add_files(p.anexos.clone()),
            )
        })
        .await
    {
        tracing::error!(%erro, "[messageDelete] Erro no tópico");
    }
}

fn autor_embed(m: &Message, extra: &str) -> CreateEmbedAuthor {
    CreateEmbedAuthor::new(format!("{}{extra}", m.author.name)).icon_url(m.author.face())
}

fn campo_links(e: CreateEmbed, m: &Message) -> CreateEmbed {
    let l = links(&m.content);
    if l.is_empty() {
        e
    } else {
        e.field(
            "🔗 Links",
            l.iter()
                .map(|u| format!("[Link]({u})"))
                .collect::<Vec<_>>()
                .join("\n"),
            true,
        )
    }
}

/// `handleThreadDeletion`.
async fn no_topico(
    ctx: &Context,
    dados: &Dados,
    m: &Message,
    topico: ChannelId,
    pai: ChannelId,
    log: ChannelId,
    denuncia: bool,
) {
    let (anexos, _) = baixar_anexos(dados, m).await;
    let (data, hora) = agora();
    let autor = format!("<@{}>\n`{}`", m.author.id, m.author.id);
    let aviso = campo_links(
        CreateEmbed::new()
            .color(0xff_00_00)
            .author(autor_embed(m, ""))
            .title("🚨 Remoção de Conteúdo em Tópico de Denúncia")
            .description("> ⛔ **Remover mensagens neste tópico é proibido.**\n> O conteúdo foi preservado e registrado no canal de log para auditoria.")
            .field("👤 Autor", &autor, true)
            .field("⏰ Data/Hora", &data, true),
        m,
    )
    .field("📝 Conteúdo", truncar(&texto_da_mensagem(m), 1024), false)
    .footer(CreateEmbedFooter::new(format!("ID: {} • {hora}", m.id)))
    .timestamp(Timestamp::now());
    if let Ok(enviado) =
        com_tentativas(|| topico.send_message(&ctx.http, CreateMessage::new().embed(aviso.clone())))
            .await
        && denuncia
    {
        let http = ctx.http.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let _ = enviado.delete(&http).await;
        });
    }
    let origem = if denuncia { pai } else { topico };
    let n = m.attachments.len();
    let embed = campo_links(
        CreateEmbed::new()
            .color(0xff_00_00)
            .author(autor_embed(m, ""))
            .title("🚨 Conteúdo Removido em Tópico de Denúncia")
            .description(format!(
                "Mensagem removida em <#{topico}>\nCanal pai: <#{pai}>"
            ))
            .field("👤 Autor", autor, true)
            .field("⏰ Data/Hora", &data, true),
        m,
    )
    .field(
        "📎 Anexos",
        if n > 0 {
            format!("{n} arquivo(s) — ver tópico")
        } else {
            "Nenhum".into()
        },
        true,
    )
    .field("📝 Conteúdo", truncar(&texto_da_mensagem(m), 1024), false)
    .footer(CreateEmbedFooter::new(format!(
        "ID da mensagem: {} • {hora}",
        m.id
    )))
    .timestamp(Timestamp::now());
    let longo = m.content.encode_utf16().count() > 1024;
    mandar_ao_log(
        ctx,
        log,
        ParaOLog {
            embed,
            anexos,
            nome_do_topico: format!("🚨 {} • canal {origem}", m.author.name),
            autor: m.author.id.get(),
            contexto: topico.get(),
            arquivo_longo: longo.then(|| arquivo_do_texto(m, &data)),
        },
    )
    .await;
}

/// `fetchDeletedBy`: quem apagou, pelo registro de auditoria dos últimos 5 s.
async fn quem_apagou(ctx: &Context, guild: GuildId, autor: UserId) -> Option<UserId> {
    let registro = guild
        .audit_logs(
            &ctx.http,
            Some(serenity::audit_log::Action::Message(
                serenity::audit_log::MessageAction::Delete,
            )),
            None,
            None,
            Some(5),
        )
        .await
        .ok()?;
    let e = registro
        .entries
        .iter()
        .find(|e| e.target_id.map(|t| t.get()) == Some(autor.get()))?;
    let idade =
        Timestamp::now().unix_timestamp() * 1000 - e.id.created_at().unix_timestamp() * 1000;
    (idade < 5000).then_some(e.user_id)
}

/// `handleDeletedMessage`.
pub async fn tratar(
    ctx: &Context,
    dados: &Dados,
    canal: ChannelId,
    id: MessageId,
    guild: Option<GuildId>,
) {
    let Some(guild) = guild else { return };
    let Some(config) = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let Some(m) = tirar(id) else {
        nao_recuperavel(ctx, &config, canal, id).await;
        return;
    };
    if m.author.bot {
        return;
    }
    let Some(log) = config.canais.log.map(ChannelId::new) else {
        return;
    };
    let info = canal.to_channel(ctx).await.ok().and_then(|c| c.guild());
    if let Some(c) = info.as_ref()
        && c.thread_metadata.is_some()
        && let Some(pai) = c.parent_id
    {
        let denuncia = [config.canais.pc, config.canais.mobile].contains(&Some(pai.get()));
        if denuncia || pai == log {
            no_topico(ctx, dados, &m, canal, pai, log, denuncia).await;
            return;
        }
    }
    if ![config.canais.pc, config.canais.mobile].contains(&Some(canal.get())) {
        return;
    }
    let (anexos, falhos) = baixar_anexos(dados, &m).await;
    let por = quem_apagou(ctx, guild, m.author.id).await;
    let proprio = por.is_none_or(|p| p == m.author.id);
    let (data, hora) = agora();
    let longo = m.content.encode_utf16().count() > 1024;
    let tipo = if config.canais.pc == Some(canal.get()) {
        "💻 PC"
    } else {
        "📱 Mobile"
    };
    let mencoes: Vec<String> = m.mentions.iter().map(|u| format!("<@{}>", u.id)).collect();
    let n = m.attachments.len();
    let mut embed = campo_links(
        CreateEmbed::new()
            .color(if proprio { 0xff_00_00 } else { 0xff_66_00 })
            .author(autor_embed(&m, &format!(" • {tipo}")))
            .title("🗑️ Mensagem Deletada em Denúncia")
            .description(format!("Canal: <#{canal}> • `{canal}`"))
            .field(
                "👤 Autor",
                format!("<@{}>\n`{}`", m.author.id, m.author.id),
                true,
            )
            .field(
                "🗑️ Deletada por",
                match por {
                    Some(p) if !proprio => format!("<@{p}>\n`{p}`"),
                    _ => "**Próprio autor**".into(),
                },
                true,
            )
            .field("⏰ Data/Hora", &data, true),
        &m,
    )
    .field(
        "💬 Menções",
        if mencoes.is_empty() {
            "Nenhuma".into()
        } else {
            mencoes.join(", ")
        },
        true,
    )
    .field(
        "📎 Anexos",
        if n > 0 {
            format!(
                "{n} arquivo(s){}",
                if anexos.is_empty() {
                    ""
                } else {
                    " — ver tópico"
                }
            )
        } else {
            "Nenhum".into()
        },
        true,
    )
    .field(
        "↩️ Resposta a",
        m.message_reference
            .as_ref()
            .and_then(|r| r.message_id)
            .map_or("Não era resposta".into(), |r| format!("`{r}`")),
        true,
    )
    .field(
        if longo {
            "📝 Conteúdo (truncado — completo no tópico)"
        } else {
            "📝 Conteúdo"
        },
        truncar(&texto_da_mensagem(&m), 1024),
        false,
    )
    .footer(CreateEmbedFooter::new(format!("ID: {} • {hora}", m.id)))
    .timestamp(Timestamp::now());
    if !falhos.is_empty() {
        embed = embed.field(
            "⚠️ Anexos não recuperados",
            crate::motivos::cortar(
                &falhos
                    .iter()
                    .map(|(n, u)| format!("• [{n}]({u})"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                1024,
            ),
            false,
        );
    }
    mandar_ao_log(
        ctx,
        log,
        ParaOLog {
            embed,
            anexos,
            nome_do_topico: format!("📁 {} • canal {canal}", m.author.name),
            autor: m.author.id.get(),
            contexto: canal.get(),
            arquivo_longo: longo.then(|| arquivo_do_texto(&m, &data)),
        },
    )
    .await;
}

/// `notifyUncacheable`: apagada fora do cache no canal de denúncia.
async fn nao_recuperavel(ctx: &Context, config: &ConfigServidor, canal: ChannelId, id: MessageId) {
    let Some(log) = config.canais.log.map(ChannelId::new) else {
        return;
    };
    if ![config.canais.pc, config.canais.mobile].contains(&Some(canal.get())) {
        return;
    }
    let (_, hora) = agora();
    let embed = CreateEmbed::new()
        .color(0x55_55_55)
        .title("🗑️ Deleção Não Recuperável")
        .description(format!(
            "Mensagem deletada em <#{canal}> fora do cache.\n*(enviada antes do último restart — conteúdo indisponível)*"
        ))
        .field("🆔 ID da mensagem", format!("`{id}`"), true)
        .field("📍 Canal", format!("<#{canal}>"), true)
        .footer(CreateEmbedFooter::new(format!("Detectado às {hora}")))
        .timestamp(Timestamp::now());
    if let Err(erro) = log
        .send_message(&ctx.http, CreateMessage::new().embed(embed))
        .await
    {
        tracing::error!(%erro, "[messageDelete] Erro ao notificar não-cacheada");
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn textos() {
        assert_eq!(truncar("", 1024), "*Apenas mídia*");
        assert_eq!(truncar("abc", 1024), "abc");
        let longo = "a".repeat(1030);
        let t = truncar(&longo, 1024);
        assert_eq!(t.len(), 1024);
        assert!(t.ends_with("..."));
        assert_eq!(
            links("veja https://a.com e https://a.com e http://b.com/x"),
            ["https://a.com", "http://b.com/x"]
        );
        let mut c = ConfigServidor::do_documento(&althea_mongo::bson::doc! {});
        c.canais.pc = Some(1);
        c.canais.log = Some(9);
        assert!(vale_guardar(&c, 1, None));
        assert!(vale_guardar(&c, 5, Some(9)));
        assert!(vale_guardar(&c, 5, Some(1)));
        assert!(!vale_guardar(&c, 5, Some(2)));
        assert!(!vale_guardar(&c, 2, None));
    }
}
