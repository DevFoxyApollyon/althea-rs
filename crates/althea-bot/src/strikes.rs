//! Porta de `utils/strikeWords.js` e do modelo `Strike` (coleção `strikes`, banco
//! secundário, some 24 h depois da última atualização).
//!
//! Nos canais de denúncia (e nos tópicos deles), quem não é isento nem staff leva
//! strike por link proibido, por emoji/figurinha/GIF e por palavra proibida ou
//! marcação. 1º: 10 minutos de silêncio; 2º: 1 hora; 3º: 1 dia e zera aquele tipo.

use std::time::Duration;

use althea_mongo::bson::{DateTime, Document, doc, oid::ObjectId};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    ChannelId, Context, CreateAllowedMentions, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter,
    CreateMessage, EditMember, GuildId, Message, MessageReferenceKind, Timestamp,
};
use std::sync::LazyLock;

use crate::estado::Dados;
use crate::servidor::ConfigServidor;
use crate::validacao::juntar_letras_repetidas;

const GIFS: [&str; 3] = [
    "https://media1.giphy.com/media/v1.Y2lkPTc5MGI3NjExaDdqbzhjczU2aGZ2MXFhd3N0b3BsNHhqdTBsYzdwdnR5MGVmZWdpZyZlcD12MV9pbnRlcm5hbF9naWZfYnlfaWQmY3Q9Zw/geslvCFM31sFW/giphy.gif",
    "https://media2.giphy.com/media/v1.Y2lkPTc5MGI3NjExeWUxaXN0cm5ldmc0cHZoZzllam5ucnVyZGQ2dTBvNjB4OXg2bjFqeiZlcD12MV9pbnRlcm5hbF9naWZfYnlfaWQmY3Q9Zw/eSwGh3YK54JKU/giphy.gif",
    "https://media3.giphy.com/media/v1.Y2lkPTc5MGI3NjExOG0yZTY1bmRoN3huMXFwY3V6c3ZvNTZ3eHh0Z3Flc2lvNnZpY2lvYiZlcD12MV9pbnRlcm5hbF9naWZfYnlfaWQmY3Q9Zw/0u7x2NpbMwtToOoSsY/giphy.gif",
];
const TEMPO_AVISO_CANAL: Duration = Duration::from_secs(5);

/// `PALAVRAS_PROIBIDAS_NO_CHAT` (`utils/palavrasProibidas.js`).
const PALAVRAS_PROIBIDAS: &[&str] = &[
    "animal",
    "anta",
    "arrombada",
    "arrombado",
    "chorão",
    "mds",
    "mds",
    "babaca",
    "besta",
    "bobalhão",
    "bobalhona",
    "bocó",
    "bosta",
    "burra",
    "burrice",
    "burro",
    "canalha",
    "caralho",
    "corna",
    "corno",
    "cretina",
    "cretino",
    "crápula",
    "cuzão",
    "cuzona",
    "desgraçado",
    "doente",
    "doida",
    "doido",
    "PCD",
    "deficiente",
    "deficiente mental",
    "deficiente físico",
    "energúmeno",
    "escrota",
    "escroto",
    "fdp",
    "v conta",
    "vendo conta",
    "Choro",
    "galinha",
    "mds",
    "seu buraquinho",
    "mrd",
    "idiota",
    "idiotice",
    "imbecil",
    "Chora n",
    "Desgracado",
    "vacilão",
    "vacilão",
    "jegue",
    "jumento",
    "lambe botas",
    "lixo",
    "maluca",
    "maluco",
    "mané",
    "merda",
    "mongoloide",
    "mongol",
    "mula",
    "noob",
    "otaria",
    "otário",
    "otária",
    "palhaça",
    "palhaço",
    "panaca",
    "passa pano",
    "piranha",
    "pnc",
    "porra",
    "prostituta",
    "puta",
    "puto",
    "puxa saco",
    "retardada",
    "retardado",
    "tanso",
    "tapada",
    "tapado",
    "traste",
    "trouxa",
    "vadia",
    "vagabunda",
    "vagabundo",
    "viado",
    "zé ninguém",
    "zé povinho",
    "zé ruela",
    "chorao",
    "gordo",
    "gorda",
];

static JUNTAS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut v: Vec<String> = Vec::new();
    for p in PALAVRAS_PROIBIDAS {
        let j = juntar_letras_repetidas(p);
        if !v.contains(&j) {
            v.push(j);
        }
    }
    v
});

fn palavra_ascii(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `/\bk+\b/i` (fronteira de palavra do JS, só ASCII) no texto em minúsculas.
fn k_solto(lower: &str) -> Option<String> {
    let cs: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == 'k' && (i == 0 || !palavra_ascii(cs[i - 1])) {
            let mut j = i;
            while j < cs.len() && cs[j] == 'k' {
                j += 1;
            }
            if j == cs.len() || !palavra_ascii(cs[j]) {
                return Some(cs[i..j].iter().collect());
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

/// `palavraProibidaUsada`.
pub fn palavra_proibida_usada(texto: &str) -> Option<String> {
    if texto.is_empty() {
        return None;
    }
    let junto = juntar_letras_repetidas(texto);
    if let Some(p) = JUNTAS.iter().find(|p| junto.contains(p.as_str())) {
        return Some(p.clone());
    }
    k_solto(&texto.to_lowercase())
}

/// `contemPalavraProibida`.
pub fn contem_palavra_proibida(texto: &str) -> bool {
    palavra_proibida_usada(texto).is_some()
}

static CONVITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(discord\.gg|discord\.com/invite|discordapp\.com/invite)/\S+").expect("regex")
});
static MENCAO_CANAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<#[0-9]+>").expect("regex"));
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(https?://\S+|www\.\S+)").expect("regex"));
const DOMINIOS_PERMITIDOS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "twitch.tv",
    "clips.twitch.tv",
    "kick.com",
    "cdn.discordapp.com",
    "media.discordapp.net",
];

/// `linkPermitido`: confere o domínio, não o texto todo.
fn link_permitido(link: &str) -> bool {
    let com_esquema = if link.starts_with("http://") || link.starts_with("https://") {
        link.to_owned()
    } else {
        format!("http://{link}")
    };
    let Ok(url) = reqwest::Url::parse(&com_esquema) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    DOMINIOS_PERMITIDOS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// `linkProibidoUsado`.
pub fn link_proibido_usado(texto: &str) -> Option<String> {
    if texto.is_empty() {
        return None;
    }
    let lower = texto.to_lowercase();
    if let Some(m) = CONVITE.find(&lower) {
        return Some(m.as_str().to_owned());
    }
    if let Some(m) = MENCAO_CANAL.find(texto) {
        return Some(format!("menção de canal: {}", m.as_str()));
    }
    LINK.find_iter(&lower)
        .map(|m| m.as_str())
        .find(|l| !link_permitido(l))
        .map(str::to_owned)
}

/// `contemLinkProibido`.
pub fn contem_link_proibido(texto: &str) -> bool {
    link_proibido_usado(texto).is_some()
}

static EMOJI_CUSTOM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<a?:[A-Za-z0-9_]+:[0-9]+>").expect("regex"));
static EMOJI_UNICODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x{1F300}-\x{1FAFF}\x{2600}-\x{27BF}\x{1F1E6}-\x{1F1FF}\x{2190}-\x{21FF}\x{2B00}-\x{2BFF}\x{FE0F}]")
        .expect("regex")
});
static LINK_GIF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(tenor\.com|giphy\.com|media\.tenor\.com)/\S+|\.gif(\?\S*)?(\s|$)")
        .expect("regex")
});

/// O que a mensagem tem de emoji/figurinha/GIF. `figurinhas`: nomes; `anexos`: (nome, tipo).
pub fn motivo_emoji(
    texto: &str,
    figurinhas: &[String],
    anexos: &[(String, String)],
) -> Option<String> {
    if !figurinhas.is_empty() {
        return Some(format!("figurinha: {}", figurinhas.join(", ")));
    }
    if let Some(m) = EMOJI_CUSTOM.find(texto) {
        return Some(format!("emoji customizado: {}", m.as_str()));
    }
    if let Some(m) = EMOJI_UNICODE.find(texto) {
        return Some(format!("emoji: {}", m.as_str()));
    }
    if LINK_GIF.is_match(&texto.to_lowercase()) {
        return Some("link de gif".into());
    }
    anexos
        .iter()
        .find(|(nome, tipo)| {
            nome.to_lowercase().ends_with(".gif") || tipo.to_lowercase().contains("gif")
        })
        .map(|(nome, _)| format!("arquivo gif: {nome}"))
}

fn emoji_da_mensagem(m: &Message) -> Option<String> {
    let figurinhas: Vec<String> = m.sticker_items.iter().map(|s| s.name.clone()).collect();
    let anexos: Vec<(String, String)> = m
        .attachments
        .iter()
        .map(|a| {
            (
                a.filename.clone(),
                a.content_type.clone().unwrap_or_default(),
            )
        })
        .collect();
    motivo_emoji(&m.content, &figurinhas, &anexos)
}

/// `ehMensagemEncaminhada`.
fn encaminhada(m: &Message) -> bool {
    !m.message_snapshots.is_empty()
        || m.message_reference
            .as_ref()
            .is_some_and(|r| r.kind == MessageReferenceKind::Forward)
}

/// `extrairLinkMensagemEncaminhada`.
fn link_encaminhado(m: &Message) -> Option<String> {
    let r = m.message_reference.as_ref()?;
    Some(format!(
        "https://discord.com/channels/{}/{}/{}",
        r.guild_id?, r.channel_id, r.message_id?
    ))
}

fn marcacao(m: &Message) -> bool {
    m.mention_everyone
        || !m.mention_roles.is_empty()
        || m.mentions.iter().any(|u| u.id != m.author.id)
}

/// `getMotivoMarcacao`.
fn motivo_marcacao(ctx: &Context, m: &Message) -> String {
    if m.mention_everyone {
        return "@everyone/@here".into();
    }
    if !m.mention_roles.is_empty() {
        let nomes = m
            .mention_roles
            .iter()
            .map(|r| {
                let nome = m
                    .guild_id
                    .and_then(|g| g.to_guild_cached(&ctx.cache))
                    .and_then(|g| g.roles.get(r).map(|x| x.name.clone()))
                    .unwrap_or_default();
                format!("@{nome}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        return format!("marcação de cargo: {nomes}");
    }
    let outros: Vec<String> = m
        .mentions
        .iter()
        .filter(|u| u.id != m.author.id)
        .map(serenity::User::tag)
        .collect();
    if outros.is_empty() {
        "marcação".into()
    } else {
        format!("marcação de usuário: {}", outros.join(", "))
    }
}

/// Os três tipos de strike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    Palavra,
    Link,
    Emoji,
}

impl Tipo {
    fn campo(self) -> &'static str {
        match self {
            Tipo::Palavra => "strikes",
            Tipo::Link => "strikesLink",
            Tipo::Emoji => "strikesEmoji",
        }
    }
}

/// (título, descrição, motivo, minutos de silêncio, cor) do aviso.
pub fn aviso(
    tipo: Tipo,
    n: usize,
    autor: u64,
    motivo_base: &str,
) -> (String, String, String, i64, u32) {
    let quem = format!("<@{autor}>");
    let (silencio, minutos, cor) = match n {
        1 => ("**10 minutos**", 10, 0xff_99_00),
        2 => ("**1 hora**", 60, 0xff_66_00),
        _ => ("**1 dia**", 24 * 60, 0xff_00_00),
    };
    let ordinal = match n {
        1 => "Primeiro",
        2 => "Segundo",
        _ => "Terceiro",
    };
    let fracao = format!("{}/3", n.min(3));
    let (titulo, descricao, motivo) = match tipo {
        Tipo::Palavra => (
            if n >= 3 {
                "⛔ Terceiro aviso! (3/3)".to_owned()
            } else {
                format!("⚠️ {ordinal} aviso! ({fracao})")
            },
            match n {
                1 => format!(
                    "{quem}, evite usar palavras proibidas ou marcar @everyone, @here, cargos ou qualquer pessoa do servidor.\nVocê foi silenciado por {silencio}."
                ),
                2 => format!(
                    "{quem}, esta é sua última chance antes de um silenciamento longo.\nVocê foi silenciado por {silencio}."
                ),
                _ => format!(
                    "{quem}, você atingiu o limite. Seus strikes foram zerados.\nVocê foi silenciado por {silencio}."
                ),
            },
            format!("{fracao} - Palavra/cargo: {motivo_base}"),
        ),
        Tipo::Link => {
            let base = "Aqui só é permitido enviar links do **YouTube**, **Twitch** (incluindo clips) e **Kick**. Prints, capturas de tela e outros vídeos devem ser enviados como **anexo/imagem**, não como link.";
            (
                if n >= 3 {
                    "⛔ Terceiro aviso de link! (3/3)".to_owned()
                } else {
                    format!("🔗 {ordinal} aviso de link! ({fracao})")
                },
                match n {
                    1 => format!("{quem}, {base}\nVocê foi silenciado por {silencio}."),
                    2 => format!(
                        "{quem}, {base}\nEsta é sua última chance antes de um silenciamento longo.\nVocê foi silenciado por {silencio}."
                    ),
                    _ => format!(
                        "{quem}, você atingiu o limite de links proibidos. Seus strikes de link foram zerados.\nVocê foi silenciado por {silencio}."
                    ),
                },
                format!("{fracao} - Link proibido: {motivo_base}"),
            )
        }
        Tipo::Emoji => {
            let base = "Aqui é proibido enviar **emojis, figurinhas ou GIFs** nas mensagens.";
            (
                if n >= 3 {
                    "⛔ Terceiro aviso de emoji/figurinha/gif! (3/3)".to_owned()
                } else {
                    format!("😶 {ordinal} aviso de emoji/figurinha/gif! ({fracao})")
                },
                match n {
                    1 => format!("{quem}, {base}\nVocê foi silenciado por {silencio}."),
                    2 => format!(
                        "{quem}, {base}\nEsta é sua última chance antes de um silenciamento longo.\nVocê foi silenciado por {silencio}."
                    ),
                    _ => format!(
                        "{quem}, você atingiu o limite de emoji/figurinha/gif. Seus strikes foram zerados.\nVocê foi silenciado por {silencio}."
                    ),
                },
                format!("{fracao} - Emoji/figurinha/gif: {motivo_base}"),
            )
        }
    };
    (titulo, descricao, motivo, minutos, cor)
}

/// `somarStrike`: tira os de mais de 24 h e soma um, direto no banco.
pub async fn somar_strike(
    col: &mongodb::Collection<Document>,
    user: u64,
    guild: u64,
    tipo: Tipo,
) -> mongodb::error::Result<(Document, usize)> {
    let filtro = doc! { "userId": user.to_string(), "guildId": guild.to_string() };
    let agora = DateTime::now();
    let limite = DateTime::from_millis(agora.timestamp_millis() - 86_400_000);
    let campo = tipo.campo();
    col.update_one(
        filtro.clone(),
        doc! { "$pull": { campo: { "timestamp": { "$lt": limite } } }, "$set": { "updatedAt": agora } },
    )
    .await?;
    let mut ao_criar = doc! { "createdAt": agora };
    for t in [Tipo::Palavra, Tipo::Link, Tipo::Emoji] {
        if t != tipo {
            ao_criar.insert(t.campo(), Vec::<Document>::new());
        }
    }
    let strike = col
        .find_one_and_update(
            filtro,
            doc! {
                "$push": { campo: { "_id": ObjectId::new(), "timestamp": agora } },
                "$set": { "updatedAt": agora },
                "$setOnInsert": ao_criar,
            },
        )
        .upsert(true)
        .return_document(mongodb::options::ReturnDocument::After)
        .await?
        .unwrap_or_default();
    let n = strike.get_array(campo).map_or(0, Vec::len);
    Ok((strike, n))
}

/// `zerarStrikes`.
pub async fn zerar_strikes(
    col: &mongodb::Collection<Document>,
    strike: &Document,
    tipo: Tipo,
) -> mongodb::error::Result<()> {
    if let Ok(id) = strike.get_object_id("_id") {
        col.update_one(
            doc! { "_id": id },
            doc! { "$set": { tipo.campo(): Vec::<Document>::new(), "updatedAt": DateTime::now() } },
        )
        .await?;
    }
    Ok(())
}

/// Canal ou tópico de canal de denúncia (`estaEmCanalDeDenuncia`).
async fn em_canal_de_denuncia(ctx: &Context, m: &Message, config: &ConfigServidor) -> bool {
    let canais: Vec<u64> = [config.canais.pc, config.canais.mobile]
        .into_iter()
        .flatten()
        .collect();
    if canais.contains(&m.channel_id.get()) {
        return true;
    }
    match m
        .channel_id
        .to_channel(ctx)
        .await
        .ok()
        .and_then(|c| c.guild())
    {
        Some(c) => {
            c.thread_metadata.is_some() && c.parent_id.is_some_and(|p| canais.contains(&p.get()))
        }
        None => false,
    }
}

/// `processaStrike`, `processaStrikeLink` e `processaStrikeEmoji`.
pub async fn processar(
    ctx: &Context,
    dados: &Dados,
    m: &Message,
    config: &ConfigServidor,
    tipo: Tipo,
) {
    let Some(guild) = m.guild_id else { return };
    if !em_canal_de_denuncia(ctx, m, config).await {
        return;
    }
    let Some(col) = dados.banco.secundaria("strikes") else {
        return;
    };
    let (strike, n) = match somar_strike(&col, m.author.id.get(), guild.get(), tipo).await {
        Ok(x) => x,
        Err(erro) => {
            tracing::error!(%erro, "Erro no sistema de strikes");
            return;
        }
    };
    let encaminhado = link_encaminhado(m);
    let motivo_base = match tipo {
        Tipo::Palavra => {
            palavra_proibida_usada(&m.content).unwrap_or_else(|| motivo_marcacao(ctx, m))
        }
        Tipo::Link => link_proibido_usado(&m.content)
            .or_else(|| {
                encaminhada(m).then(|| match &encaminhado {
                    Some(l) => format!("mensagem encaminhada (forward): {l}"),
                    None => "mensagem encaminhada (forward) de outro canal/servidor".into(),
                })
            })
            .unwrap_or_else(|| "link não permitido".into()),
        Tipo::Emoji => emoji_da_mensagem(m).unwrap_or_else(|| "emoji/figurinha/gif".into()),
    };
    let (titulo, descricao, motivo, minutos, cor) = aviso(tipo, n, m.author.id.get(), &motivo_base);
    let gif = GIFS[n.clamp(1, 3) - 1];
    let _ = m.delete(&ctx.http).await;
    let no_canal = CreateEmbed::new()
        .color(cor)
        .title(&titulo)
        .description(format!(
            "{descricao}\n\n*(Esta mensagem some em 5 segundos)*"
        ))
        .image(gif)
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
            tokio::time::sleep(TEMPO_AVISO_CANAL).await;
            let _ = aviso.delete(&http).await;
        });
    }
    let nome_servidor = guild
        .to_guild_cached(&ctx.cache)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let na_dm = CreateEmbed::new()
        .color(cor)
        .title(&titulo)
        .description(&descricao)
        .image(gif)
        .field("Servidor", nome_servidor, true)
        .timestamp(Timestamp::now());
    let dm_enviada = match m.author.create_dm_channel(&ctx.http).await {
        Ok(c) => c
            .send_message(&ctx.http, CreateMessage::new().embed(na_dm))
            .await
            .is_ok(),
        Err(_) => false,
    };
    if guild.member(ctx, m.author.id).await.is_ok() {
        let ate = Timestamp::from_millis(DateTime::now().timestamp_millis() + minutos * 60_000)
            .unwrap_or_else(|_| Timestamp::now());
        let _ = guild
            .edit_member(
                &ctx.http,
                m.author.id,
                EditMember::new()
                    .disable_communication_until_datetime(ate)
                    .audit_log_reason(&motivo),
            )
            .await;
        if n >= 3
            && let Err(erro) = zerar_strikes(&col, &strike, tipo).await
        {
            tracing::error!(%erro, "erro ao zerar strikes");
        }
    }
    if let Some(log) = config.canais.log {
        log_do_strike(
            ctx,
            m,
            guild,
            ChannelId::new(log),
            tipo,
            &motivo,
            n,
            encaminhado.as_deref(),
            dm_enviada,
        )
        .await;
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "um campo por linha do log, como no Node"
)]
async fn log_do_strike(
    ctx: &Context,
    m: &Message,
    guild: GuildId,
    log: ChannelId,
    tipo: Tipo,
    motivo: &str,
    n: usize,
    encaminhado: Option<&str>,
    dm_enviada: bool,
) {
    let (titulo, onde, campo) = match tipo {
        Tipo::Palavra => (
            "🚨 Log de Strike Aplicado",
            "Strike aplicado",
            "Strikes Acumulados",
        ),
        Tipo::Link => (
            "🔗🚨 Log de Strike de Link Aplicado",
            "Strike de link aplicado",
            "Strikes de Link",
        ),
        Tipo::Emoji => (
            "😶🚨 Log de Strike de Emoji/Figurinha/Gif Aplicado",
            "Strike de emoji/figurinha/gif aplicado",
            "Strikes Emoji",
        ),
    };
    let cortar = |t: &str| crate::motivos::cortar(t, 1024);
    let base = if m.content.is_empty() {
        "N/A".to_owned()
    } else {
        cortar(&m.content)
    };
    let original = match (tipo, encaminhado) {
        (Tipo::Link, Some(l)) => cortar(&format!("{base}\n\n[🔗 Link encaminhado]({l})")),
        _ => base,
    };
    let avatar = m.author.face();
    let bot = ctx.cache.current_user().id;
    let embed = CreateEmbed::new()
        .color(0xff_99_00)
        .title(titulo)
        .author(
            CreateEmbedAuthor::new(format!("{} ({})", m.author.tag(), m.author.id))
                .icon_url(&avatar),
        )
        .thumbnail(&avatar)
        .description(format!(
            "{onde} no canal <#{c}>\n[Ir para o canal](https://discord.com/channels/{guild}/{c})",
            c = m.channel_id
        ))
        .field("Usuário", format!("<@{}>", m.author.id), true)
        .field("Staff (Bot)", format!("<@{bot}>"), true)
        .field("Motivo", motivo, false)
        .field("Mensagem Original", original, false)
        .field(campo, n.to_string(), true)
        .field(
            "Data/Hora",
            crate::util::data_hora_brasilia(std::time::SystemTime::now()),
            true,
        )
        .field("ID da Mensagem", m.id.to_string(), true)
        .field("Canal", format!("<#{}>", m.channel_id), true)
        .field(
            "Aviso via DM",
            if dm_enviada {
                "✅ Enviado"
            } else {
                "❌ DMs fechadas"
            },
            true,
        )
        .footer(CreateEmbedFooter::new(format!("Servidor: {guild}")))
        .timestamp(Timestamp::now());
    let _ = log
        .send_message(&ctx.http, CreateMessage::new().embed(embed))
        .await;
}

/// `podeFalarSemBloqueio`: isento, administrador ou responsável.
pub async fn pode_falar_sem_bloqueio(
    ctx: &Context,
    dados: &Dados,
    m: &Message,
    config: &ConfigServidor,
) -> bool {
    if crate::isentos::usuario_isento(&dados.banco, m.author.id.get()).await {
        return true;
    }
    // Mensagem buscada pela API vem sem o membro: busca os cargos.
    let cargos: Vec<u64> = match (m.member.as_ref(), m.guild_id) {
        (Some(membro), _) => membro.roles.iter().map(|r| r.get()).collect(),
        (None, Some(g)) => match g.member(ctx, m.author.id).await {
            Ok(membro) => membro.roles.iter().map(|r| r.get()).collect(),
            Err(_) => return false,
        },
        (None, None) => return false,
    };
    [config.cargos.administrador, config.cargos.responsavel_admin]
        .into_iter()
        .flatten()
        .any(|c| cargos.contains(&c))
}

/// A parte dos strikes do `messageCreate` e do `verificaEdicao`: link, depois
/// emoji/figurinha/GIF, depois palavra ou marcação. `true` se aplicou strike.
pub async fn conferir(ctx: &Context, dados: &Dados, m: &Message, config: &ConfigServidor) -> bool {
    let tipo = if contem_link_proibido(&m.content) || encaminhada(m) {
        Tipo::Link
    } else if emoji_da_mensagem(m).is_some() {
        Tipo::Emoji
    } else if contem_palavra_proibida(&m.content) || marcacao(m) {
        Tipo::Palavra
    } else {
        return false;
    };
    processar(ctx, dados, m, config, tipo).await;
    true
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::Value;

    #[test]
    fn detecta_igual_ao_node() {
        let v: Value = serde_json::from_str(include_str!("../../../fixtures/vetores_strikes.json"))
            .expect("json");
        for c in v.as_array().expect("lista") {
            let t = c["t"].as_str().expect("t");
            assert_eq!(juntar_letras_repetidas(t), c["junto"], "junto {t}");
            assert_eq!(contem_palavra_proibida(t), c["palavra"], "palavra {t}");
            assert_eq!(
                palavra_proibida_usada(t).as_deref(),
                c["palavraUsada"].as_str(),
                "palavraUsada {t}"
            );
            assert_eq!(contem_link_proibido(t), c["link"], "link {t}");
            assert_eq!(
                link_proibido_usado(t).as_deref(),
                c["linkUsado"].as_str(),
                "linkUsado {t}"
            );
            let e = motivo_emoji(t, &[], &[]);
            assert_eq!(e.is_some(), c["emoji"], "emoji {t}");
            assert_eq!(
                e.unwrap_or_else(|| "emoji/figurinha/gif".into()),
                c["emojiMotivo"],
                "emojiMotivo {t}"
            );
        }
        assert_eq!(
            motivo_emoji("", &["gato".into()], &[]).as_deref(),
            Some("figurinha: gato")
        );
        assert_eq!(
            motivo_emoji("", &[], &[("A.GIF".into(), String::new())]).as_deref(),
            Some("arquivo gif: A.GIF")
        );
    }

    #[test]
    fn avisos() {
        let (t, d, m, min, cor) = aviso(Tipo::Link, 2, 7, "evil.com");
        assert_eq!(t, "🔗 Segundo aviso de link! (2/3)");
        assert!(d.starts_with("<@7>, Aqui só é permitido"));
        assert_eq!(m, "2/3 - Link proibido: evil.com");
        assert_eq!((min, cor), (60, 0xff_66_00));
        let (t, _, m, min, _) = aviso(Tipo::Palavra, 4, 7, "puta");
        assert_eq!(t, "⛔ Terceiro aviso! (3/3)");
        assert_eq!(m, "3/3 - Palavra/cargo: puta");
        assert_eq!(min, 1440);
    }

    #[tokio::test]
    async fn soma_e_zera_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_strikes_p?"),
            Some(&uri.replace("/?", "/althea_strikes_s?")),
        )
        .await
        .expect("conecta");
        let col = banco.secundaria("strikes").expect("sec");
        col.drop().await.ok();
        let velho = DateTime::from_millis(DateTime::now().timestamp_millis() - 90_000_000);
        col.insert_one(doc! { "userId": "1", "guildId": "2", "strikes": [ { "timestamp": velho } ], "strikesLink": [], "strikesEmoji": [] })
            .await
            .expect("insere");
        let (_, n) = somar_strike(&col, 1, 2, Tipo::Palavra).await.expect("soma");
        assert_eq!(n, 1, "o de mais de 24 h sai");
        let (_, n) = somar_strike(&col, 1, 2, Tipo::Palavra).await.expect("soma");
        assert_eq!(n, 2);
        let (s, n) = somar_strike(&col, 1, 2, Tipo::Link).await.expect("soma");
        assert_eq!(n, 1);
        zerar_strikes(&col, &s, Tipo::Palavra).await.expect("zera");
        let d = col
            .find_one(doc! { "userId": "1" })
            .await
            .expect("busca")
            .expect("doc");
        assert!(d.get_array("strikes").expect("strikes").is_empty());
        assert_eq!(d.get_array("strikesLink").expect("link").len(), 1);
        let (_, n) = somar_strike(&col, 9, 2, Tipo::Emoji).await.expect("novo");
        assert_eq!(n, 1);
        let novo = col
            .find_one(doc! { "userId": "9" })
            .await
            .expect("busca")
            .expect("doc");
        assert!(novo.get_array("strikes").expect("padrão").is_empty());
    }
}
