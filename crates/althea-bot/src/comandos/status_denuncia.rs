//! Porta de `Handlers/statusDenuncia/` (reivindicar, acoesStatus, modalPunicao,
//! mensagensStatus, botoesStatus, adicionarJogador), `Handlers/LogManager.js`,
//! `utils/atualizarStatus.js` e da parte de menu de `utils/feedback.js`.
//!
//! Botões do tópico: Reivindicar, Analisar, Aceitar (formulário de punição), Recusar e
//! Add Player; e o "Aceitar" e o "Recusar" da Cadeia Staff (`log_aceitar_`, `log_recusar_`).
//! O "Aceitar" põe a punição na fila da gamemode (ponte) e já envia.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use mongodb::options::ReturnDocument;
use poise::serenity_prelude as serenity;
use serde_json::json;
use serenity::{
    ActionRowComponent, ButtonKind, ButtonStyle, ChannelId, ChannelType, ComponentInteraction,
    Context, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter,
    CreateMessage, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, EditMessage,
    EditThread, GetMessages, Http, InteractionId, Message, MessageId, ModalInteraction, RoleId,
    Timestamp, UserId,
};

use crate::comandos::denuncia_envio::botao_entrar_no_topico;
use crate::estado::{Dados, Erro};
use crate::servidor::{ConfigServidor, tempo_restante};
use crate::util::{
    data_brasilia, data_hora_brasilia, inicio_da_semana_ms, marca_discord, numero_da_semana,
    separar_contas,
};

pub const BOTOES: [&str; 5] = [
    "reivindicar",
    "analiser",
    "aceitar",
    "recusar",
    "add_player",
];
pub const PREFIXO_LOG_RECUSAR: &str = "log_recusar_";
pub const PREFIXO_LOG_ACEITAR: &str = "log_aceitar_";
pub const MODAL_PUNICAO: &str = "punishment_modal";
pub const MODAL_ADD_PLAYER: &str = "add_player_modal";
const TRAVA_EXPIRA_MS: i64 = 2 * 60 * 1000;
const DIAS_CONFLITO: i64 = 7;
const PRAZO_ACOES_DIAS: i64 = 30;

pub fn e_botao(id: &str) -> bool {
    BOTOES.contains(&id)
        || id.starts_with(PREFIXO_LOG_RECUSAR)
        || id.starts_with(PREFIXO_LOG_ACEITAR)
}

pub fn e_modal(id: &str) -> bool {
    id == MODAL_PUNICAO || id == MODAL_ADD_PLAYER
}

// ---------- resposta à interação ----------

/// A resposta à interação (`safeDefer` / `safeReplyOrEdit`). Sem alvo (análise automática),
/// não responde nada.
pub struct Resposta {
    http: Arc<Http>,
    alvo: Option<(InteractionId, String)>,
    adiada: AtomicBool,
    /// Pelo site (`criarInteracaoSite`): guarda o que seria respondido no Discord.
    coleta: Option<std::sync::Mutex<Vec<String>>>,
    modal_aberto: AtomicBool,
}

impl Resposta {
    pub fn de(http: Arc<Http>, id: InteractionId, token: &str) -> Self {
        Self {
            http,
            alvo: Some((id, token.to_owned())),
            adiada: AtomicBool::new(false),
            coleta: None,
            modal_aberto: AtomicBool::new(false),
        }
    }

    pub fn nenhuma(http: Arc<Http>) -> Self {
        Self {
            http,
            alvo: None,
            adiada: AtomicBool::new(true),
            coleta: None,
            modal_aberto: AtomicBool::new(false),
        }
    }

    /// Para o site: nada vai ao Discord, as respostas ficam guardadas.
    pub fn do_site(http: Arc<Http>) -> Self {
        Self {
            http,
            alvo: None,
            adiada: AtomicBool::new(false),
            coleta: Some(std::sync::Mutex::default()),
            modal_aberto: AtomicBool::new(false),
        }
    }

    fn guardar(&self, texto: &str) -> bool {
        let Some(c) = &self.coleta else { return false };
        let t = texto.trim();
        if !t.is_empty() {
            c.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(t.to_owned());
        }
        true
    }

    /// O que foi respondido (só pelo site).
    pub fn respostas(&self) -> Vec<String> {
        self.coleta
            .as_ref()
            .map(|c| c.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .unwrap_or_default()
    }

    /// O fluxo abriu um formulário (só pelo site).
    pub fn abriu_modal(&self) -> bool {
        self.modal_aberto.load(Ordering::SeqCst)
    }

    /// Mensagem a mais, só para quem clicou (`followUp`).
    pub async fn seguir(&self, texto: &str) {
        if self.guardar(texto) {
            return;
        }
        let Some((_, token)) = &self.alvo else {
            return;
        };
        let _ = self
            .http
            .create_followup_message(token, &json!({ "content": texto, "flags": 64 }), vec![])
            .await;
    }

    pub async fn adiar(&self) {
        let Some((id, token)) = &self.alvo else {
            return;
        };
        if self.adiada.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self
            .http
            .create_interaction_response(
                *id,
                token,
                &json!({ "type": 5, "data": { "flags": 64 } }),
                vec![],
            )
            .await;
    }

    pub async fn dizer(&self, texto: &str) {
        if self.guardar(texto) {
            return;
        }
        let Some((id, token)) = &self.alvo else {
            return;
        };
        if self.adiada.load(Ordering::SeqCst) {
            let _ = self
                .http
                .edit_original_interaction_response(token, &json!({ "content": texto }), vec![])
                .await;
        } else {
            self.adiada.store(true, Ordering::SeqCst);
            let _ = self
                .http
                .create_interaction_response(
                    *id,
                    token,
                    &json!({ "type": 4, "data": { "content": texto, "flags": 64 } }),
                    vec![],
                )
                .await;
        }
    }

    /// Responde com um corpo pronto (embeds, componentes), sempre só para quem clicou.
    pub async fn corpo(&self, mut corpo: serde_json::Value) {
        if self.guardar(corpo["content"].as_str().unwrap_or_default()) {
            return;
        }
        let Some((id, token)) = &self.alvo else {
            return;
        };
        if self.adiada.load(Ordering::SeqCst) {
            let _ = self
                .http
                .edit_original_interaction_response(token, &corpo, vec![])
                .await;
        } else {
            self.adiada.store(true, Ordering::SeqCst);
            corpo["flags"] = json!(64);
            let _ = self
                .http
                .create_interaction_response(
                    *id,
                    token,
                    &json!({ "type": 4, "data": corpo }),
                    vec![],
                )
                .await;
        }
    }

    pub async fn modal(&self, modal: &serde_json::Value) -> Result<(), serenity::Error> {
        if self.coleta.is_some() {
            self.modal_aberto.store(true, Ordering::SeqCst);
            return Ok(());
        }
        let Some((id, token)) = &self.alvo else {
            return Ok(());
        };
        self.adiada.store(true, Ordering::SeqCst);
        self.http
            .create_interaction_response(*id, token, modal, vec![])
            .await
    }
}

/// Quem fez a ação.
#[derive(Clone)]
pub struct Staff {
    pub id: u64,
    pub tag: String,
    pub avatar: String,
    pub cargos: Vec<RoleId>,
}

impl Staff {
    fn mencao(&self) -> String {
        format!("<@{}>", self.id)
    }

    fn tem(&self, cargo: Option<u64>) -> bool {
        cargo.is_some_and(|c| self.cargos.contains(&RoleId::new(c)))
    }

    /// De quem escreveu uma mensagem (cargos do membro parcial).
    pub(crate) fn de_cargos(user: &serenity::User, cargos: Vec<RoleId>) -> Self {
        Self {
            id: user.id.get(),
            tag: tag(user),
            avatar: user.face(),
            cargos,
        }
    }

    fn de_membro(user: &serenity::User, membro: Option<&serenity::Member>) -> Self {
        Self {
            id: user.id.get(),
            tag: tag(user),
            avatar: user.face(),
            cargos: membro.map(|m| m.roles.clone()).unwrap_or_default(),
        }
    }
}

pub fn tag(u: &serenity::User) -> String {
    match u.discriminator {
        Some(d) => format!("{}#{:04}", u.name, d.get()),
        None => u.name.clone(),
    }
}

fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn opcional(d: &Document, campo: &str) -> Option<String> {
    Some(texto(d, campo)).filter(|s| !s.is_empty())
}

fn id_de(d: &Document, campo: &str) -> Option<u64> {
    texto(d, campo).parse().ok()
}

fn ids(d: &Document, campo: &str) -> Vec<String> {
    d.get_array(campo)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn link_principal(guild_id: u64, d: &Document) -> Option<String> {
    let (c, m) = (opcional(d, "channelId")?, opcional(d, "messageId")?);
    Some(format!("https://discord.com/channels/{guild_id}/{c}/{m}"))
}

// ---------- textos (mensagensStatus) ----------

pub const REANALISE_PADROES: [&str; 4] = [
    "📝 **Reanálise / Recurso**",
    "📝 Reanálise / Recurso",
    "Caso queira uma **reanálise**, abra um **ticket** no canal",
    "Caso queira uma reanálise, abra um ticket",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Limpeza {
    Analise,
    Aceita,
    Recusada,
    Reanalise,
}

/// A mensagem do bot entra na limpeza deste tipo?
pub fn entra_na_limpeza(conteudo: &str, tipo: Limpeza) -> bool {
    match tipo {
        Limpeza::Analise => conteudo.contains("🔎 Esta denúncia está em análise por"),
        Limpeza::Aceita => conteudo.contains("✅ Denúncia aceita por"),
        Limpeza::Recusada => conteudo.contains("❌ Denúncia recusada por"),
        Limpeza::Reanalise => REANALISE_PADROES.iter().any(|p| conteudo.contains(p)),
    }
}

pub fn mensagem_de_status_analise(
    staff: &str,
    acusado: &str,
    motivo: &str,
    link_log: &str,
) -> String {
    format!(
        "🔎 Esta denúncia está em análise por {staff} Acusado: ({acusado}) Motivo: ({motivo}) Link: {link_log}"
    )
}

pub fn mensagem_de_status_aceita(
    staff: &str,
    acusado: &str,
    motivo: &str,
    data: &str,
    link_log: &str,
) -> String {
    format!(
        "✅ Denúncia aceita por {staff} Acusado: ({acusado}) Tomará punição por ({motivo}) Data {data} Link: {link_log}"
    )
}

pub fn mensagem_de_log_aceita(acusado: &str, motivo: &str, data: &str, url: &str) -> String {
    format!(
        "➱ Denúncia aceita Acusado ({acusado}) tomará punição por ({motivo}) Data {data} Link:|| {url} ||"
    )
}

/// `atualizarTextoDeStatus` (utils/atualizarStatus.js).
pub fn atualizar_texto_de_status(conteudo: &str, status: &str) -> String {
    const LINHA_EM_BRANCO: &str = "⠀";
    let rotulo = match status {
        "pendente" => "Pendente",
        "analise" => "Em Análise",
        "reivindicacao" | "reivindicado" => "Reivindicada",
        "aceita" => "Aceita ✅",
        "recusada" => "Recusada ❌",
        "finalizada" => "Finalizado 📦",
        outro => outro,
    };
    let nova = format!("➱ **Status**: `{rotulo}`");
    let mut t = conteudo.to_owned();
    let com_linha = t.trim_end().ends_with(&format!("\n{LINHA_EM_BRANCO}"));
    if com_linha {
        let corte = t.trim_end();
        t = corte[..corte.len() - LINHA_EM_BRANCO.len()].to_owned();
    }
    // Tira as linhas de status (`^➱ **Status**: `...`$`, multilinha).
    let sem: Vec<&str> = t
        .split('\n')
        .map(|l| {
            let e_status = l.starts_with("➱ **Status**: `")
                && l.ends_with('`')
                && l.len() > "➱ **Status**: `".len()
                && !l["➱ **Status**: `".len()..l.len() - 1].contains('`');
            if e_status { "" } else { l }
        })
        .collect();
    let mut sem = sem.join("\n").trim().to_owned();
    while sem.contains("\n\n") {
        sem = sem.replace("\n\n", "\n");
    }
    let com = if sem.ends_with(&nova) {
        sem
    } else {
        format!("{sem}\n{nova}")
    };
    if com_linha {
        format!("{com}\n{LINHA_EM_BRANCO}")
    } else {
        com
    }
}

/// Quais botões de status ficam desativados em cada situação (`botoesDesativados`).
pub fn botoes_desativados(status: &str) -> &'static [&'static str] {
    match status {
        "reivindicacao" => &["reivindicar"],
        "analise" => &["reivindicar", "analiser"],
        "aceita" => &["reivindicar", "aceitar"],
        "recusada" => &["reivindicar", "recusar"],
        "finalizada" => &["reivindicar", "analiser", "aceitar", "recusar"],
        _ => &[],
    }
}

/// Linha "Aceitar / Recusar" da Cadeia Staff (`createLogActionRow`).
pub fn linha_da_cadeia(message_id: &str, topico_privado: Option<u64>) -> CreateActionRow {
    let mut b = vec![
        CreateButton::new(format!("log_aceitar_{message_id}"))
            .label("Aceitar")
            .emoji('✅')
            .style(ButtonStyle::Success),
        CreateButton::new(format!("log_recusar_{message_id}"))
            .label("Recusar")
            .emoji('❌')
            .style(ButtonStyle::Danger),
    ];
    if let Some(t) = topico_privado {
        b.push(
            CreateButton::new(format!("entrar_topico:{t}"))
                .label("Entrar no tópico")
                .emoji('🔒')
                .style(ButtonStyle::Secondary),
        );
    }
    CreateActionRow::Buttons(b)
}

/// Linha "Corrigir dados" (+ "Abrir Ticket") da mensagem de aceite (`createCorrectionButtonRow`).
pub fn linha_de_correcao(config: Option<&ConfigServidor>) -> CreateActionRow {
    let mut b = vec![
        CreateButton::new("corrigir_denuncia_aceita")
            .label("Corrigir dados")
            .emoji('🛠')
            .style(ButtonStyle::Secondary),
    ];
    if let Some(c) = config
        && c.canais.ponte_tickets.is_some()
        && c.botao_ticket_revisao
    {
        b.push(
            CreateButton::new("abrir_ticket_denuncia")
                .label("Abrir Ticket")
                .emoji('🎫')
                .style(ButtonStyle::Primary),
        );
    }
    CreateActionRow::Buttons(b)
}

/// Menu de avaliação do atendimento (`criarMenuFeedback`).
pub fn menu_de_avaliacao(denuncia_id: &str) -> CreateActionRow {
    let rotulo = |n: u8| match n {
        9.. => "Excelente",
        7..=8 => "Bom",
        5..=6 => "Regular",
        3..=4 => "Ruim",
        _ => "Pessimo",
    };
    let emoji = |n: u8| match n {
        9.. => "🌟",
        7..=8 => "✅",
        5..=6 => "⚠️",
        _ => "❌",
    };
    let opcoes = (1..=10u8)
        .map(|n| {
            CreateSelectMenuOption::new(format!("{n} — {}", rotulo(n)), n.to_string())
                .description(format!("Nota {n} de 10 {}", emoji(n)))
        })
        .collect();
    CreateActionRow::SelectMenu(
        CreateSelectMenu::new(
            format!("feedback:select:{denuncia_id}"),
            CreateSelectMenuKind::String { options: opcoes },
        )
        .placeholder("⭐ Avalie o atendimento recebido (1 a 10)"),
    )
}

// ---------- operações no Discord ----------

/// O canal é tópico privado?
async fn e_privado(ctx: &Context, canal: ChannelId) -> bool {
    matches!(canal.to_channel(ctx).await, Ok(serenity::Channel::Guild(g)) if g.kind == ChannelType::PrivateThread)
}

/// `sendOnce`: não repete a mesma mensagem do bot nas últimas 50.
async fn enviar_uma_vez(
    ctx: &Context,
    dados: &Dados,
    canal: ChannelId,
    conteudo: &str,
) -> Option<Message> {
    let chave = format!(
        "{canal}:{}",
        conteudo.trim().chars().take(100).collect::<String>()
    );
    {
        let mut travas = dados
            .envios_unicos
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !travas.insert(chave.clone()) {
            return None;
        }
    }
    let resultado = async {
        if let Ok(msgs) = canal
            .messages(&ctx.http, GetMessages::new().limit(50))
            .await
            && let Some(ja) = msgs
                .into_iter()
                .find(|m| m.author.bot && m.content.trim() == conteudo.trim())
        {
            return Some(ja);
        }
        match canal
            .send_message(ctx, CreateMessage::new().content(conteudo))
            .await
        {
            Ok(m) => Some(m),
            Err(erro) => {
                tracing::error!(%erro, "erro ao enviar mensagem");
                None
            }
        }
    }
    .await;
    let travas = dados.envios_unicos.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        travas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&chave);
    });
    resultado
}

/// `cleanupStatusMessages`: apaga as mensagens de status do bot deste tipo (até 200).
async fn limpar(ctx: &Context, canal: ChannelId, tipo: Limpeza) {
    if let Ok(serenity::Channel::Guild(g)) = canal.to_channel(ctx).await
        && g.thread_metadata.is_some_and(|m| m.archived)
    {
        let _ = canal
            .edit_thread(&ctx.http, EditThread::new().archived(false))
            .await;
    }
    let mut antes: Option<MessageId> = None;
    for _ in 0..2 {
        let mut pedido = GetMessages::new().limit(100);
        if let Some(a) = antes {
            pedido = pedido.before(a);
        }
        let Ok(msgs) = canal.messages(&ctx.http, pedido).await else {
            break;
        };
        if msgs.is_empty() {
            break;
        }
        for m in msgs
            .iter()
            .filter(|m| m.author.bot && entra_na_limpeza(&m.content, tipo))
        {
            if let Err(erro) = canal.delete_message(&ctx.http, m.id).await
                && !matches!(codigo(&erro), Some(10008 | 50001))
            {
                tracing::warn!(%erro, "falha ao deletar mensagem");
            }
        }
        antes = msgs.last().map(|m| m.id);
        if antes.is_none() {
            break;
        }
    }
}

pub(crate) fn codigo(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

/// `sendReanaliseNotice`.
async fn aviso_de_reanalise(ctx: &Context, dados: &Dados, guild_id: u64, canal: ChannelId) {
    limpar(ctx, canal, Limpeza::Reanalise).await;
    let ticket = ctx
        .cache
        .guild(serenity::GuildId::new(guild_id))
        .and_then(|g| {
            g.channels
                .values()
                .find(|c| c.is_text_based() && c.name.to_lowercase().contains("abrir-ticket"))
                .map(|c| c.id)
        });
    let mencao = ticket.map_or("`abrir-ticket`".to_owned(), |t| format!("<#{t}>"));
    enviar_uma_vez(
        ctx,
        dados,
        canal,
        &format!("📝 **Reanálise / Recurso**\nCaso queira uma **reanálise**, abra um **ticket** no canal {mencao}."),
    )
    .await;
}

/// `sincronizarBotoes`: desativa os botões de status já usados.
async fn sincronizar_botoes(
    ctx: &Context,
    canal: ChannelId,
    status: &str,
    clicada: Option<&Message>,
) {
    let tem = |m: &Message| {
        m.components.iter().any(|l| {
            l.components.iter().any(|b| {
                matches!(b, ActionRowComponent::Button(b) if matches!(&b.data, ButtonKind::NonLink { custom_id, .. } if custom_id == "reivindicar"))
            })
        })
    };
    let mensagem = match clicada.filter(|m| tem(m)) {
        Some(m) => Some(m.clone()),
        None => canal
            .messages(
                &ctx.http,
                GetMessages::new()
                    .after(MessageId::new(canal.get()))
                    .limit(10),
            )
            .await
            .ok()
            .and_then(|msgs| msgs.into_iter().find(|m| tem(m))),
    };
    let Some(mut mensagem) = mensagem else {
        return;
    };
    let desativar = botoes_desativados(status);
    let mut mudou = false;
    let linhas: Vec<CreateActionRow> = mensagem
        .components
        .iter()
        .map(|l| {
            let botoes = l
                .components
                .iter()
                .filter_map(|c| match c {
                    ActionRowComponent::Button(b) => {
                        let mut b = b.clone();
                        if let ButtonKind::NonLink { custom_id, .. } = &b.data
                            && BOTOES[..4].contains(&custom_id.as_str())
                        {
                            let ja_analisada =
                                custom_id == "analiser" && b.disabled && status != "pendente";
                            let desativado =
                                desativar.contains(&custom_id.as_str()) || ja_analisada;
                            if b.disabled != desativado {
                                mudou = true;
                            }
                            b.disabled = desativado;
                        }
                        Some(CreateButton::from(b))
                    }
                    _ => None,
                })
                .collect();
            CreateActionRow::Buttons(botoes)
        })
        .collect();
    if mudou
        && let Err(erro) = mensagem
            .edit(ctx, EditMessage::new().components(linhas))
            .await
    {
        tracing::warn!(%erro, "falha ao atualizar os botões da denúncia");
    }
}

/// `atualizarStatusNaMensagem`: troca o status na mensagem do canal e nos espelhos.
pub async fn atualizar_status_na_mensagem(
    ctx: &Context,
    dados: &Dados,
    d: &Document,
    status: &str,
) {
    let mut alvos: Vec<(ChannelId, MessageId, bool)> = Vec::new();
    if let (Some(c), Some(m)) = (id_de(d, "channelId"), id_de(d, "messageId")) {
        alvos.push((ChannelId::new(c), MessageId::new(m), true));
    }
    for campo in ["armazemThreadId", "registroThreadId"] {
        let Some(t) = id_de(d, campo) else { continue };
        // A mensagem inicial do espelho tem o mesmo ID do tópico, no canal pai.
        if let Ok(serenity::Channel::Guild(g)) = ChannelId::new(t).to_channel(ctx).await
            && let Some(pai) = g.parent_id
        {
            alvos.push((pai, MessageId::new(t), false));
        }
    }
    for (canal, id, principal) in alvos {
        let Ok(mut m) = canal.message(&ctx.http, id).await else {
            if principal {
                tracing::warn!("não foi possível buscar a mensagem principal");
            }
            continue;
        };
        if !m.content.contains("➱ **") {
            continue;
        }
        let novo = atualizar_texto_de_status(&m.content, status);
        if novo == m.content {
            continue;
        }
        if let Err(erro) = m.edit(ctx, EditMessage::new().content(&novo)).await {
            tracing::warn!(%erro, "não foi possível atualizar o status da mensagem");
            continue;
        }
        if principal
            && let (Some(col), Ok(did)) = (
                dados.banco.mensagens_das_denuncias(),
                d.get_object_id("_id"),
            )
        {
            let _ = col
                .update_one(
                    doc! { "denunciaId": did, "mensagemId": id.to_string() },
                    doc! { "$set": { "conteudo": &novo } },
                )
                .await;
        }
    }
}

/// Embed do Log Admin (`LogManager.createLogEmbed`).
pub async fn embed_de_log(
    ctx: &Context,
    dados: &Dados,
    guild_id: u64,
    tipo: &str,
    staff: &Staff,
    thread_id: u64,
) -> Option<CreateEmbed> {
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": thread_id.to_string() })
        .await
        .ok()
        .flatten()?;
    let (cor, titulo) = match tipo {
        "analise" => (0xFF_A5_00, "📋 Denúncia em Análise"),
        "aceita" => (0x00_FF_00, "✅ Denúncia Aceita"),
        "recusada" => (0xFF_00_00, "❌ Denúncia Recusada"),
        _ => (0x2f_31_36, "📋 Registro de Denúncia"),
    };
    let cortar = |t: String| {
        if t.is_empty() {
            "Não informado".to_owned()
        } else if t.encode_utf16().count() > 1024 {
            format!("{}...", t.chars().take(1021).collect::<String>())
        } else {
            t
        }
    };
    let quando = d
        .get_datetime("createdAt")
        .or_else(|_| d.get_datetime("dataCriacao"))
        .map(|t| t.timestamp_millis())
        .unwrap_or_else(|_| DateTime::now().timestamp_millis());
    let message_id = opcional(&d, "messageId")
        .or_else(|| d.get_object_id("_id").ok().map(|o| o.to_hex()))
        .unwrap_or_else(|| "N/A".into());
    let acusado = if tipo == "aceita" {
        opcional(&d, "acusadoId").or_else(|| opcional(&d, "acusado"))
    } else {
        opcional(&d, "acusado")
    }
    .unwrap_or_else(|| "Não informado".into());
    let url = link_principal(guild_id, &d);
    let mut e = CreateEmbed::new()
        .colour(cor)
        .title(titulo)
        .timestamp(Timestamp::now())
        .author(
            CreateEmbedAuthor::new("Sistema de Denúncias")
                .icon_url(ctx.cache.current_user().face()),
        )
        .footer(
            CreateEmbedFooter::new(format!(
                "Staff: {} • Brasília: {}",
                staff.tag,
                data_hora_brasilia(SystemTime::now())
            ))
            .icon_url(&staff.avatar),
        )
        .field("👤 Responsável", staff.mencao(), true)
        .field(
            "⏱️ Criado por",
            format!(
                "<@{}> ({})",
                texto(&d, "criadoPor"),
                marca_discord(quando, 'R')
            ),
            false,
        )
        .field("🆔 Denúncia", format!("`{message_id}`"), true)
        .field("🎯 Acusado", cortar(format!("`{acusado}`")), false);
    if let Some(u) = &url {
        e = e.url(u);
    }
    e = e.field(
        "🔗 Denúncia",
        cortar(url.map_or("Não disponível".into(), |u| {
            format!("🔗 [Abrir denúncia]({u})")
        })),
        false,
    );
    if let Ok(h) = d.get_array("historico")
        && !h.is_empty()
    {
        let linhas: Vec<String> = h
            .iter()
            .rev()
            .take(3)
            .filter_map(|i| i.as_document())
            .map(|i| {
                let t = i
                    .get_datetime("data")
                    .map(|t| t.timestamp_millis())
                    .unwrap_or(0);
                format!(
                    "{} - {} por <@{}>",
                    marca_discord(t, 'R'),
                    texto(i, "acao"),
                    texto(i, "staffId")
                )
            })
            .collect();
        e = e.field("📜 Histórico Recente", cortar(linhas.join("\n")), false);
    }
    Some(e)
}

async fn mandar_log(
    ctx: &Context,
    dados: &Dados,
    config: &ConfigServidor,
    guild_id: u64,
    tipo: &str,
    staff: &Staff,
    thread_id: u64,
) {
    let Some(log) = config.canais.log else { return };
    if let Some(e) = embed_de_log(ctx, dados, guild_id, tipo, staff, thread_id).await {
        let _ = ChannelId::new(log)
            .send_message(ctx, CreateMessage::new().embed(e))
            .await;
    }
}

// ---------- banco ----------

async fn registrar_acao(
    dados: &Dados,
    staff: u64,
    acao: &str,
    denuncia: ObjectId,
    guild_id: u64,
) -> Result<(), Erro> {
    let acao = match acao {
        "reivindicar" => "reivindicacao",
        "aceitar" => "aceita",
        "recusar" => "recusada",
        "analiser" => "analise",
        outra => outra,
    };
    let agora = DateTime::now();
    let ms = agora.timestamp_millis();
    dados
        .banco
        .principal("moderationactions")
        .insert_one(doc! {
            "moderatorId": staff.to_string(),
            "guildId": guild_id.to_string(),
            "action": acao,
            "denunciaId": denuncia.to_hex(),
            "timestamp": agora,
            "weekOf": DateTime::from_millis(inicio_da_semana_ms(ms)),
            "weekNumber": numero_da_semana(ms),
            "dataRetencaoAte": DateTime::from_millis(ms + PRAZO_ACOES_DIAS * 86_400_000),
            "createdAt": agora,
            "updatedAt": agora,
            "__v": 0,
        })
        .await?;
    Ok(())
}

/// `updateDenunciaStatus` (campos sem valor ficam como estão).
async fn atualizar_denuncia(dados: &Dados, id: ObjectId, mut campos: Document) -> Result<(), Erro> {
    let agora = DateTime::now();
    campos.insert("updatedAt", agora);
    campos.insert("ultimaEdicao.data", agora);
    dados
        .banco
        .denuncias()
        .update_one(doc! { "_id": id }, doc! { "$set": campos })
        .await?;
    Ok(())
}

async fn destravar(dados: &Dados, id: ObjectId) {
    if let Err(erro) = dados
        .banco
        .denuncias()
        .update_one(
            doc! { "_id": id },
            doc! { "$set": { "processingLock": false, "updatedAt": DateTime::now() } },
        )
        .await
    {
        tracing::error!(%erro, "erro ao liberar processingLock");
    }
}

async fn existe(dados: &Dados, thread_id: u64) -> bool {
    dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": thread_id.to_string() })
        .projection(doc! { "_id": 1 })
        .await
        .ok()
        .flatten()
        .is_some()
}

// ---------- permissões ----------

/// `checkModPermission`.
async fn tem_permissao(
    dados: &Dados,
    guild_id: u64,
    staff: &Staff,
    r: &Resposta,
) -> Option<ConfigServidor> {
    let config = match dados.banco.config_do_servidor(guild_id).await {
        Ok(Some(c)) => c,
        Ok(None) => {
            r.dizer("❌ Configurações do servidor não encontradas.")
                .await;
            return None;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro ao verificar permissão");
            r.dizer("❌ Erro ao verificar permissões.").await;
            return None;
        }
    };
    if config.cargos.administrador.is_none() && config.cargos.responsavel_admin.is_none() {
        r.dizer("❌ Cargos de administração não configurados.")
            .await;
        return None;
    }
    if !staff.tem(config.cargos.administrador) && !staff.tem(config.cargos.responsavel_admin) {
        r.dizer("❌ Você precisa ter o cargo de administrador ou responsável admin para realizar esta ação.").await;
        return None;
    }
    Some(config)
}

// ---------- roteamento ----------

pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) -> Result<(), Erro> {
    let Some(guild) = c.guild_id.map(|g| g.get()) else {
        return Ok(());
    };
    let staff = Staff::de_membro(&c.user, c.member.as_ref());
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    let acao = Acao {
        guild_id: guild,
        topico: c.channel_id,
        staff,
        clicada: Some((*c.message).clone()),
        url_clicada: c.message.link(),
    };
    match c.data.custom_id.as_str() {
        "reivindicar" => {
            let cargos = c
                .member
                .as_ref()
                .map(|m| m.roles.clone())
                .unwrap_or_default();
            if !crate::reivindicacao::bloqueada(
                ctx,
                dados,
                guild,
                c.channel_id,
                c.user.id.get(),
                &cargos,
                &r,
            )
            .await
            {
                reivindicar(ctx, dados, &acao, &r).await;
            }
        }
        "add_player" => abrir_add_player(ctx, dados, &acao, &r).await,
        s @ ("analiser" | "aceitar" | "recusar") => mudar_status(ctx, dados, &acao, &r, s).await,
        id if id.starts_with(PREFIXO_LOG_RECUSAR) => {
            let clique = Clique::de_botao(c, PREFIXO_LOG_RECUSAR);
            if senha_da_cadeia(ctx, dados, c, &r, "recusar", clique.message_id).await {
                recusar_pela_cadeia(ctx, dados, &clique, &acao, &r).await;
            }
        }
        id if id.starts_with(PREFIXO_LOG_ACEITAR) => {
            let clique = Clique::de_botao(c, PREFIXO_LOG_ACEITAR);
            if senha_da_cadeia(ctx, dados, c, &r, "aceitar", clique.message_id).await {
                aceitar_pela_cadeia(ctx, dados, &clique, &acao, &r).await;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Ação feita pelo site (`site/rotas/staff.js`): a mesma regra do botão do Discord.
/// `campos` (acusado, motivo, data) só no aceite. Devolve o que seria respondido.
#[allow(clippy::too_many_arguments, reason = "o que o botão do Discord traria")]
pub async fn acao_pelo_site(
    ctx: &Context,
    dados: &Dados,
    guild_id: u64,
    topico: ChannelId,
    user: &serenity::User,
    membro: &serenity::Member,
    clicada: Option<Message>,
    url_clicada: String,
    acao: &str,
    campos: (&str, &str, &str),
) -> Vec<String> {
    let staff = Staff::de_membro(user, Some(membro));
    let a = Acao {
        guild_id,
        topico,
        staff,
        clicada,
        url_clicada,
    };
    let r = Resposta::do_site(ctx.http.clone());
    match acao {
        "reivindicar" => {
            if !crate::reivindicacao::bloqueada(
                ctx,
                dados,
                guild_id,
                topico,
                user.id.get(),
                &membro.roles,
                &r,
            )
            .await
            {
                reivindicar(ctx, dados, &a, &r).await;
            }
        }
        "aceitar" => {
            mudar_status(ctx, dados, &a, &r, "aceitar").await;
            if r.abriu_modal() {
                let r2 = Resposta::do_site(ctx.http.clone());
                punicao(ctx, dados, &a, &r2, campos.0, campos.1, campos.2).await;
                return r2.respostas();
            }
        }
        "analisar" => mudar_status(ctx, dados, &a, &r, "analiser").await,
        "recusar" => mudar_status(ctx, dados, &a, &r, "recusar").await,
        _ => {}
    }
    r.respostas()
}

pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    let Some(guild) = m.guild_id.map(|g| g.get()) else {
        return Ok(());
    };
    let staff = Staff::de_membro(&m.user, m.member.as_ref());
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    let acao = Acao {
        guild_id: guild,
        topico: m.channel_id,
        staff,
        clicada: m.message.as_deref().cloned(),
        url_clicada: m.message.as_ref().map(|x| x.link()).unwrap_or_default(),
    };
    let campo = |nome: &str| {
        m.data
            .components
            .iter()
            .flat_map(|l| &l.components)
            .find_map(|c| match c {
                ActionRowComponent::InputText(t) if t.custom_id == nome => t.value.clone(),
                _ => None,
            })
            .unwrap_or_default()
    };
    match m.data.custom_id.as_str() {
        MODAL_PUNICAO => {
            punicao(
                ctx,
                dados,
                &acao,
                &r,
                &campo("acusadoId"),
                &campo("motivo"),
                &campo("data"),
            )
            .await
        }
        MODAL_ADD_PLAYER => add_player(ctx, dados, &acao, &r, &campo("player_id")).await,
        _ => {}
    }
    Ok(())
}

/// Onde e por quem a ação foi feita.
pub struct Acao {
    pub guild_id: u64,
    /// O tópico da denúncia.
    pub topico: ChannelId,
    pub staff: Staff,
    /// A mensagem clicada (os botões de status), quando houve clique.
    pub clicada: Option<Message>,
    pub url_clicada: String,
}

// ---------- Reivindicar ----------

async fn conflito_de_interesse(dados: &Dados, d: &Document, staff: u64) -> Option<String> {
    let staff_s = staff.to_string();
    if texto(d, "criadoPor") == staff_s {
        return Some("Você é o denunciante desta denúncia.".into());
    }
    let acusados: Vec<String> = ids(d, "acusadoUserIds")
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    if acusados.contains(&staff_s) {
        return Some("Você é acusado nesta denúncia.".into());
    }
    if acusados.is_empty() {
        return None;
    }
    let desde =
        DateTime::from_millis(DateTime::now().timestamp_millis() - DIAS_CONFLITO * 86_400_000);
    let achou = dados
        .banco
        .denuncias()
        .find_one(doc! { "guildId": texto(d, "guildId"), "criadoPor": { "$in": &acusados }, "acusadoUserIds": &staff_s, "dataCriacao": { "$gte": desde } })
        .projection(doc! { "_id": 1 })
        .await
        .ok()
        .flatten();
    achou.map(|_| format!("O acusado denunciou você nos últimos {DIAS_CONFLITO} dias."))
}

async fn reivindicar(ctx: &Context, dados: &Dados, a: &Acao, r: &Resposta) {
    r.adiar().await;
    let Some(config) = tem_permissao(dados, a.guild_id, &a.staff, r).await else {
        return;
    };
    let responsavel = a.staff.tem(config.cargos.responsavel_admin);
    let topico = a.topico.get().to_string();
    let col = dados.banco.denuncias();
    if !responsavel && config.espera_entre_reivindicacoes_ativa(a.guild_id) {
        let espera = (config.minutos_entre_reivindicacoes() * 60_000) as i64;
        let agora = DateTime::now().timestamp_millis();
        let ultima = col
            .find_one(doc! { "guildId": a.guild_id.to_string(), "claimedBy": a.staff.id.to_string(), "claimedAt": { "$gt": DateTime::from_millis(agora - espera) } })
            .sort(doc! { "claimedAt": -1 })
            .projection(doc! { "claimedAt": 1 })
            .await
            .ok()
            .flatten();
        if let Some(t) = ultima.and_then(|u| u.get_datetime("claimedAt").ok().copied()) {
            let falta = espera - (agora - t.timestamp_millis());
            if falta > 0 {
                r.dizer(&format!(
                    "⏳ Você precisa aguardar **{}** antes de reivindicar outra denúncia.",
                    tempo_restante(falta as u64)
                ))
                .await;
                return;
            }
        }
    }
    let atual = col
        .find_one(doc! { "threadId": &topico })
        .sort(doc! { "createdAt": -1 })
        .projection(doc! { "guildId": 1, "criadoPor": 1, "acusadoUserIds": 1 })
        .await
        .ok()
        .flatten();
    if let Some(d) = &atual
        && let Some(c) = conflito_de_interesse(dados, d, a.staff.id).await
    {
        r.dizer(&format!("⚖️ {c} Deixe outra pessoa da staff cuidar dela."))
            .await;
        return;
    }
    let agora = DateTime::now();
    let feita = col
        .find_one_and_update(
            doc! { "threadId": &topico, "$or": [ { "claimedBy": Bson::Null }, { "claimedBy": { "$exists": false } } ] },
            doc! { "$set": { "claimedBy": a.staff.id.to_string(), "claimedAt": agora, "status": "reivindicacao", "updatedAt": agora } },
        )
        .sort(doc! { "createdAt": -1 })
        .return_document(ReturnDocument::After)
        .await;
    let d = match feita {
        Ok(Some(d)) => d,
        Ok(None) => {
            if !existe(dados, a.topico.get()).await {
                r.dizer("❌ Não foi possível encontrar uma denúncia neste canal.")
                    .await;
                return;
            }
            let dono = col
                .find_one(doc! { "threadId": &topico })
                .sort(doc! { "createdAt": -1 })
                .projection(doc! { "claimedBy": 1 })
                .await
                .ok()
                .flatten()
                .and_then(|d| id_de(&d, "claimedBy"));
            if dono == Some(a.staff.id) {
                r.dizer("❌ Você já reivindicou esta denúncia.").await;
                return;
            }
            let nome = match dono {
                Some(u) => UserId::new(u).to_user(ctx).await.ok().map(|u| tag(&u)),
                None => None,
            };
            r.dizer(&format!(
                "❌ Esta denúncia já foi reivindicada por {}.",
                nome.as_deref().unwrap_or("outro moderador")
            ))
            .await;
            return;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro ao reivindicar denúncia");
            r.dizer("❌ Ocorreu um erro ao reivindicar a denúncia.")
                .await;
            return;
        }
    };
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    if let Err(erro) = registrar_acao(dados, a.staff.id, "reivindicar", did, a.guild_id).await {
        tracing::error!(%erro, "erro ao registrar ação");
        r.dizer("❌ Ocorreu um erro ao reivindicar a denúncia.")
            .await;
        return;
    }
    let canal = a.topico.to_channel(ctx).await.ok();
    let (privado, nome) = match &canal {
        Some(serenity::Channel::Guild(g)) => (g.kind == ChannelType::PrivateThread, g.name.clone()),
        _ => (false, String::new()),
    };
    if privado {
        let _ = a
            .topico
            .add_thread_member(&ctx.http, UserId::new(a.staff.id))
            .await;
    }
    enviar_uma_vez(
        ctx,
        dados,
        a.topico,
        &format!(
            "📌 O administrador {} reivindicou esta denúncia e estará analisando.",
            a.staff.mencao()
        ),
    )
    .await;
    let base = ["📌│", "❌│", "✅│", "🔎│"]
        .iter()
        .fold(nome.clone(), |n, p| {
            n.strip_prefix(p).map(str::to_owned).unwrap_or(n)
        });
    if let Err(erro) = a
        .topico
        .edit_thread(&ctx.http, EditThread::new().name(format!("📌│{base}")))
        .await
    {
        tracing::error!(%erro, "erro ao atualizar nome do canal");
    }
    r.dizer("✅ Você reivindicou esta denúncia com sucesso!")
        .await;
    atualizar_status_na_mensagem(ctx, dados, &d, "reivindicacao").await;
    // DM ao denunciante só com DM_AVISOS_EXTRAS ligado (padrão desligado), como no Node.
    if avisos_extras() && !dados.dms.pausada() {
        avisar_reivindicacao(ctx, dados, &d, a).await;
    }
    sincronizar_botoes(ctx, a.topico, "reivindicacao", a.clicada.as_ref()).await;
}

/// `avisosExtrasLigados` (DM_AVISOS_EXTRAS=1/true/sim).
pub fn avisos_extras() -> bool {
    matches!(
        std::env::var("DM_AVISOS_EXTRAS")
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str(),
        "1" | "true" | "sim"
    )
}

async fn mandar_dm(
    ctx: &Context,
    dados: &Dados,
    user: u64,
    msg: CreateMessage,
) -> Result<(), serenity::Error> {
    let r = async {
        let canal = UserId::new(user).create_dm_channel(ctx).await?;
        canal.id.send_message(ctx, msg).await
    }
    .await;
    if let Err(erro) = &r {
        dados.dms.registrar_erro(codigo(erro));
    }
    r.map(|_| ())
}

fn erro_de_dm_esperado(erro: &serenity::Error) -> bool {
    codigo(erro).is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c))
}

async fn avisar_reivindicacao(ctx: &Context, dados: &Dados, d: &Document, a: &Acao) {
    let criador = texto(d, "criadoPor");
    let valido = (15..=21).contains(&criador.len()) && criador.bytes().all(|b| b.is_ascii_digit());
    if !valido || criador == a.staff.id.to_string() {
        return;
    }
    let nome = ctx
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let mut e = CreateEmbed::new()
        .colour(0x34_98_DB)
        .title("📌 Sua denúncia foi reivindicada")
        .description(format!(
            "Um administrador de **{nome}** assumiu a sua denúncia e vai analisar as provas."
        ))
        .field(
            "🎯 ID do acusado",
            format!("`{}`", texto(d, "acusado")),
            true,
        )
        .field(
            "🔗 Tópico no Discord",
            format!(
                "[Abrir tópico](https://discord.com/channels/{}/{})",
                texto(d, "guildId"),
                texto(d, "threadId")
            ),
            false,
        );
    if let Some(site) = &dados.site_url
        && let Ok(id) = d.get_object_id("_id")
    {
        e = e.field(
            "🌐 Acompanhar pelo site",
            format!("{site}/#/d/{}", id.to_hex()),
            false,
        );
    }
    e = e
        .footer(CreateEmbedFooter::new(
            "Sistema de Denúncias • Brasil RolePlay",
        ))
        .timestamp(Timestamp::now());
    if let Ok(u) = criador.parse::<u64>()
        && let Err(erro) = mandar_dm(ctx, dados, u, CreateMessage::new().embed(e)).await
        && !erro_de_dm_esperado(&erro)
    {
        tracing::warn!(%erro, "não foi possível avisar o denunciante da reivindicação");
    }
}

// ---------- Analisar / Aceitar / Recusar ----------

async fn mudar_status(ctx: &Context, dados: &Dados, a: &Acao, r: &Resposta, botao: &str) {
    let abre_formulario = botao == "aceitar";
    if !abre_formulario {
        r.adiar().await;
    }
    let Some(config) = tem_permissao(dados, a.guild_id, &a.staff, r).await else {
        return;
    };
    let agora = DateTime::now();
    let travada = dados
        .banco
        .denuncias()
        .find_one_and_update(
            doc! {
                "threadId": a.topico.get().to_string(),
                "$or": [ { "processingLock": { "$ne": true } }, { "processingLockEm": { "$lt": DateTime::from_millis(agora.timestamp_millis() - TRAVA_EXPIRA_MS) } } ],
            },
            doc! { "$set": { "processingLock": true, "processingLockEm": agora, "updatedAt": agora } },
        )
        .sort(doc! { "createdAt": -1 })
        .return_document(ReturnDocument::After)
        .await;
    let d = match travada {
        Ok(Some(d)) => d,
        Ok(None) => {
            if existe(dados, a.topico.get()).await {
                r.dizer("⏳ Esta denúncia já está sendo processada. Aguarde um instante.")
                    .await;
            } else {
                r.dizer("❌ Não foi possível encontrar uma denúncia neste canal.")
                    .await;
            }
            return;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro ao processar status");
            r.dizer("❌ Ocorreu um erro ao processar o status.").await;
            return;
        }
    };
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    let manter_trava = depois_da_trava(ctx, dados, a, r, botao, &config, &d).await;
    if !manter_trava {
        destravar(dados, did).await;
    }
}

/// O corpo de `handleStatusButton` com a denúncia travada. `true`: o formulário de punição
/// abriu e a trava fica até o envio (ou expira em 2 min).
async fn depois_da_trava(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    r: &Resposta,
    botao: &str,
    config: &ConfigServidor,
    d: &Document,
) -> bool {
    let normalizado = match botao {
        "aceitar" => "aceita",
        "recusar" => "recusada",
        "analiser" => "analise",
        outro => outro,
    };
    let responsavel = a.staff.tem(config.cargos.responsavel_admin);
    if texto(d, "status") == normalizado {
        let msg = match botao {
            "analiser" => "❌ Esta denúncia já está em análise.".to_owned(),
            "aceitar" => "❌ Esta denúncia já está denúncia aceita.".to_owned(),
            "recusar" => "❌ Esta denúncia já está denúncia recusada.".to_owned(),
            _ => format!("❌ Esta denúncia já está {normalizado}."),
        };
        r.dizer(&msg).await;
        return false;
    }
    let Ok(did) = d.get_object_id("_id") else {
        return false;
    };
    if a.staff.tem(config.cargos.administrador) && !responsavel {
        let anterior = dados
            .banco
            .principal("moderationactions")
            .find_one(doc! { "moderatorId": a.staff.id.to_string(), "denunciaId": did.to_hex(), "action": { "$ne": "reivindicacao" } })
            .await
            .ok()
            .flatten();
        if anterior.is_some() {
            r.dizer("❌ Administradores só podem interagir uma vez com os botões após reivindicar esta denúncia.").await;
            return false;
        }
    }
    let dono = id_de(d, "claimedBy") == Some(a.staff.id);
    if !responsavel && !dono {
        r.dizer("❌ Apenas quem reivindicou a denúncia ou responsáveis admin podem modificá-la.")
            .await;
        return false;
    }
    let url = a.url_clicada.clone();
    match botao {
        "analiser" => {
            analisar(ctx, dados, a, r, d, config, &url).await;
            false
        }
        "aceitar" => abrir_punicao(dados, a, r, d, &url).await,
        "recusar" => {
            recusar(
                ctx,
                dados,
                a,
                r,
                d,
                config,
                &url,
                config.canais.logs,
                "botão",
            )
            .await;
            false
        }
        _ => false,
    }
}

/// O que `manageStatusMessages` devolve.
#[derive(Default)]
struct Mensagens {
    log: Option<Message>,
    analise: Option<Message>,
}

struct DadosStatus<'a> {
    denuncia: &'a Document,
    url: String,
    logs: Option<ChannelId>,
    log_id: Option<u64>,
    canal_analise: Option<u64>,
    analise_id: Option<u64>,
    acusado_id: String,
    acusado_texto: String,
    motivo: String,
    data: String,
}

/// `manageStatusMessages`: mensagens no tópico, na Cadeia Staff (logs) e no canal de análise.
async fn mensagens_de_status(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    novo: &str,
    mut x: DadosStatus<'_>,
) -> Mensagens {
    let canal = a.topico;
    let privado = e_privado(ctx, canal).await;
    let principal = link_principal(a.guild_id, x.denuncia);
    if privado && let Some(l) = &principal {
        x.url = l.clone();
    }
    let linha_entrar = if privado {
        vec![botao_entrar_no_topico(canal.get())]
    } else {
        vec![]
    };
    let compartilhar = principal.as_ref().map_or(String::new(), |l| {
        format!("\n🔗 **Link para compartilhar:** {l}")
    });
    let mut log = match (x.logs, x.log_id) {
        (Some(c), Some(id)) => c.message(&ctx.http, MessageId::new(id)).await.ok(),
        _ => None,
    };
    let mut canal_status = canal;
    let canal_analise = match x.canal_analise {
        Some(id) => match ChannelId::new(id).to_channel(ctx).await {
            Ok(serenity::Channel::Guild(g)) if g.is_text_based() => {
                canal_status = g.id;
                Some(g.id)
            }
            _ => None,
        },
        None => None,
    };
    let mut analise = match (canal_analise, x.analise_id) {
        (Some(c), Some(id)) => c.message(&ctx.http, MessageId::new(id)).await.ok(),
        _ => None,
    };
    let staff = a.staff.mencao();
    let acusado_den = opcional(x.denuncia, "acusado").unwrap_or_else(|| "Não informado".into());
    let motivo_den = opcional(x.denuncia, "motivo").unwrap_or_else(|| "Não informado".into());
    let link_log = |log: &Option<Message>, id: Option<u64>| -> String {
        match (log, id, x.logs) {
            (Some(m), _, Some(c)) => {
                format!("https://discord.com/channels/{}/{c}/{}", a.guild_id, m.id)
            }
            (None, Some(id), Some(c)) => {
                format!("https://discord.com/channels/{}/{c}/{id}", a.guild_id)
            }
            _ => String::new(),
        }
    };
    match novo {
        "analise" => {
            limpar(ctx, canal, Limpeza::Aceita).await;
            limpar(ctx, canal, Limpeza::Recusada).await;
            let mut novo_log_id = None;
            if let Some(logs) = x.logs {
                let conteudo =
                    mensagem_de_status_analise(&staff, &acusado_den, &motivo_den, &x.url);
                match &mut log {
                    Some(m) => {
                        let _ = m
                            .edit(
                                ctx,
                                EditMessage::new()
                                    .content(&conteudo)
                                    .components(linha_entrar.clone()),
                            )
                            .await;
                        novo_log_id = Some(m.id.get());
                    }
                    None => {
                        if let Ok(m) = logs
                            .send_message(
                                ctx,
                                CreateMessage::new()
                                    .content(&conteudo)
                                    .components(linha_entrar.clone()),
                            )
                            .await
                        {
                            novo_log_id = Some(m.id.get());
                            log = Some(m);
                        }
                    }
                }
            }
            let conteudo_analise = format!(
                "{}{}",
                mensagem_de_status_analise(&staff, &acusado_den, &motivo_den, &x.url),
                if canal_status == canal {
                    compartilhar.as_str()
                } else {
                    ""
                }
            );
            analise = enviar_uma_vez(ctx, dados, canal_status, &conteudo_analise).await;
            if let Some(m) = &mut analise
                && !linha_entrar.is_empty()
                && canal_status != canal
            {
                let _ = m
                    .edit(ctx, EditMessage::new().components(linha_entrar.clone()))
                    .await;
            }
            let status_msg = format!(
                "{}{compartilhar}",
                mensagem_de_status_analise(
                    &staff,
                    &acusado_den,
                    &motivo_den,
                    &link_log(&log, novo_log_id)
                )
            );
            if canal != canal_status {
                enviar_uma_vez(ctx, dados, canal, &status_msg).await;
            }
        }
        "aceita" => {
            limpar(ctx, canal, Limpeza::Recusada).await;
            limpar(ctx, canal, Limpeza::Analise).await;
            if let Some(logs) = x.logs {
                let conteudo = mensagem_de_log_aceita(&x.acusado_id, &x.motivo, &x.data, &x.url);
                let mid = opcional(x.denuncia, "messageId").unwrap_or_else(|| x.url.clone());
                let linha = linha_da_cadeia(&mid, privado.then_some(canal.get()));
                let r = match &mut log {
                    Some(m) => m
                        .edit(
                            ctx,
                            EditMessage::new()
                                .content(&conteudo)
                                .components(vec![linha]),
                        )
                        .await
                        .map(|_| ()),
                    None => logs
                        .send_message(
                            ctx,
                            CreateMessage::new()
                                .content(&conteudo)
                                .components(vec![linha]),
                        )
                        .await
                        .map(|m| log = Some(m)),
                };
                if let Err(erro) = r {
                    tracing::error!(%erro, "erro ao enviar/editar mensagem de log");
                }
            }
            let status_msg = format!(
                "{}{compartilhar}",
                mensagem_de_status_aceita(
                    &staff,
                    &x.acusado_texto,
                    &x.motivo,
                    &x.data,
                    &link_log(&log, log.as_ref().map(|m| m.id.get()).or(x.log_id))
                )
            );
            if let Some(mut m) = enviar_uma_vez(ctx, dados, canal, &status_msg).await {
                let config = dados
                    .banco
                    .config_do_servidor(a.guild_id)
                    .await
                    .ok()
                    .flatten();
                if let Err(erro) = m
                    .edit(
                        ctx,
                        EditMessage::new()
                            .content(&status_msg)
                            .components(vec![linha_de_correcao(config.as_ref())]),
                    )
                    .await
                {
                    tracing::warn!(%erro, "falha ao adicionar botão de correção à mensagem aceita");
                }
            }
            if let Some(m) = &mut analise {
                let acusado = if x.acusado_id.is_empty() {
                    acusado_den.clone()
                } else {
                    x.acusado_id.clone()
                };
                let _ = m
                    .edit(
                        ctx,
                        EditMessage::new().content(format!(
                            "✅ Denúncia contra ({acusado}) foi aceita. Link: {}",
                            x.url
                        )),
                    )
                    .await;
            }
        }
        "recusada" => {
            limpar(ctx, canal, Limpeza::Aceita).await;
            limpar(ctx, canal, Limpeza::Analise).await;
            let status_msg = format!("❌ Denúncia recusada por {staff}{compartilhar}");
            if let Some(mut m) = enviar_uma_vez(ctx, dados, canal, &status_msg).await {
                let _ = m.edit(ctx, EditMessage::new().components(vec![])).await;
            }
            if let Some(m) = log.take()
                && let Err(erro) = m.delete(ctx).await
            {
                tracing::warn!(%erro, "falha ao deletar mensagem de log");
            }
            if let Some(m) = &mut analise {
                let _ = m
                    .edit(
                        ctx,
                        EditMessage::new().content(format!(
                            "❌ Denúncia contra ({acusado_den}) foi recusada. Link: {}",
                            x.url
                        )),
                    )
                    .await;
            }
        }
        _ => {}
    }
    Mensagens { log, analise }
}

fn dados_status<'a>(
    d: &'a Document,
    url: &str,
    config: &ConfigServidor,
    log_id: Option<u64>,
) -> DadosStatus<'a> {
    DadosStatus {
        denuncia: d,
        url: url.to_owned(),
        logs: config.canais.logs.map(ChannelId::new),
        log_id,
        canal_analise: id_de(d, "analysisChannelId").or(config.canais.analysis),
        analise_id: id_de(d, "analysisMessageId"),
        acusado_id: String::new(),
        acusado_texto: String::new(),
        motivo: String::new(),
        data: String::new(),
    }
}

/// `handleAnalise` (também a análise automática, sem interação).
pub async fn analisar(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    r: &Resposta,
    d: &Document,
    config: &ConfigServidor,
    url: &str,
) -> bool {
    r.adiar().await;
    r.dizer("⏳ Processando...").await;
    let Ok(did) = d.get_object_id("_id") else {
        return false;
    };
    let mut x = dados_status(d, url, config, id_de(d, "logMessageId"));
    x.canal_analise = config.canais.analysis;
    let m = mensagens_de_status(ctx, dados, a, "analise", x).await;
    if let Err(erro) = registrar_acao(dados, a.staff.id, "analise", did, a.guild_id).await {
        tracing::error!(%erro, "erro ao manejar análise");
        r.dizer("❌ Ocorreu um erro ao marcar a denúncia como em análise.")
            .await;
        return false;
    }
    let valor = |novo: Option<&Message>, antigo: Option<u64>| {
        novo.map(|m| m.id.get())
            .or(antigo)
            .map_or(Bson::Null, |v| Bson::String(v.to_string()))
    };
    let campos = doc! {
        "status": "analise",
        "staffId": a.staff.id.to_string(),
        "ultimaEdicao.staffId": a.staff.id.to_string(),
        "ultimaEdicao.motivoEdicao": "Em análise",
        "logMessageId": valor(m.log.as_ref(), id_de(d, "logMessageId")),
        "analysisMessageId": valor(m.analise.as_ref(), id_de(d, "analysisMessageId")),
        "analysisChannelId": config.canais.analysis.map_or(Bson::Null, |v| Bson::String(v.to_string())),
    };
    if let Err(erro) = atualizar_denuncia(dados, did, campos).await {
        tracing::error!(%erro, "erro ao manejar análise");
        r.dizer("❌ Ocorreu um erro ao marcar a denúncia como em análise.")
            .await;
        return false;
    }
    mandar_log(
        ctx,
        dados,
        config,
        a.guild_id,
        "analise",
        &a.staff,
        a.topico.get(),
    )
    .await;
    r.dizer("🔎 Denúncia marcada como em análise!").await;
    atualizar_status_na_mensagem(ctx, dados, d, "analise").await;
    sincronizar_botoes(ctx, a.topico, "analise", a.clicada.as_ref()).await;
    true
}

/// Formulário de punição do Aceitar (`handleAceitar`).
pub fn formulario_de_punicao(data_atual: &str) -> serde_json::Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": MODAL_PUNICAO,
            "title": "Aplicar Punição",
            "components": [
                { "type": 1, "components": [{ "type": 4, "custom_id": "acusadoId", "label": "ID do Acusado", "style": 1, "required": true, "placeholder": "Digite o ID do acusado" }] },
                { "type": 1, "components": [{ "type": 4, "custom_id": "motivo", "label": "Motivo da Punição", "style": 2, "required": true, "placeholder": "Digite o motivo da punição...", "max_length": 1000 }] },
                { "type": 1, "components": [{ "type": 4, "custom_id": "data", "label": "Data da Punição", "style": 1, "required": true, "placeholder": "DD/MM/YYYY", "value": data_atual }] }
            ]
        }
    })
}

async fn abrir_punicao(dados: &Dados, a: &Acao, r: &Resposta, d: &Document, url: &str) -> bool {
    dados
        .aceites_abertos
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(a.staff.id, (d.clone(), url.to_owned()));
    match r
        .modal(&formulario_de_punicao(&data_brasilia(SystemTime::now())))
        .await
    {
        Ok(()) => true,
        Err(erro) => {
            tracing::warn!(%erro, "formulário de punição não abriu");
            dados
                .aceites_abertos
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&a.staff.id);
            false
        }
    }
}

/// `dateRegex` do formulário: DD/MM/AAAA com dia 01–31 e mês 01–12.
pub fn data_valida(data: &str) -> bool {
    let b = data.as_bytes();
    if b.len() != 10 || b[2] != b'/' || b[5] != b'/' {
        return false;
    }
    let num = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    matches!(
        (num(&data[0..2]), num(&data[3..5]), num(&data[6..10])),
        (Some(1..=31), Some(1..=12), Some(_))
    )
}

#[allow(clippy::too_many_arguments, reason = "os campos do formulário")]
async fn punicao(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    r: &Resposta,
    digitado: &str,
    motivo: &str,
    data: &str,
) {
    let aberto = dados
        .aceites_abertos
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&a.staff.id);
    r.adiar().await;
    r.dizer("⏳ Processando aceitação...").await;
    let Some((d, url)) = aberto else {
        r.dizer("❌ Dados da denúncia não encontrados. Tente novamente.")
            .await;
        return;
    };
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    aplicar_punicao(ctx, dados, a, r, &d, &url, digitado, motivo, data).await;
    destravar(dados, did).await;
}

#[allow(clippy::too_many_arguments, reason = "os campos do formulário")]
async fn aplicar_punicao(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    r: &Resposta,
    d: &Document,
    url: &str,
    digitado: &str,
    motivo: &str,
    data: &str,
) {
    let contas = separar_contas(digitado);
    let acusado_id = if contas.is_empty() {
        digitado.trim().to_owned()
    } else {
        contas.join("+")
    };
    if !data_valida(data) {
        r.dizer("❌ Formato de data inválido. Use o formato: DD/MM/YYYY")
            .await;
        return;
    }
    let config = dados
        .banco
        .config_do_servidor(a.guild_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    let ids_aceitos: Vec<String> = acusado_id
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut achados: Vec<Option<u64>> = Vec::new();
    let mut faltou = false;
    for id in &ids_aceitos {
        let u = dados
            .banco
            .usuario_da_conta(a.guild_id, id)
            .await
            .ok()
            .flatten();
        if u.is_none() {
            faltou = true;
        }
        achados.push(u);
    }
    let mut finais: Vec<String> = ids(d, "acusadoUserIds")
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    for u in achados.iter().flatten() {
        let s = u.to_string();
        if !finais.contains(&s) {
            finais.push(s);
        }
    }
    let restrito = !finais.is_empty() && !faltou;
    let acusado_texto = {
        let t = ids_aceitos
            .iter()
            .zip(&achados)
            .map(|(id, u)| u.map_or(id.clone(), |u| format!("{id} <@{u}>")))
            .collect::<Vec<_>>()
            .join(" + ");
        if t.is_empty() { acusado_id.clone() } else { t }
    };
    let mut x = dados_status(d, url, &config, id_de(d, "logMessageId"));
    x.acusado_id = acusado_id.clone();
    x.acusado_texto = acusado_texto;
    x.motivo = motivo.to_owned();
    x.data = data.to_owned();
    let m = mensagens_de_status(ctx, dados, a, "aceita", x).await;
    if let Err(erro) = registrar_acao(dados, a.staff.id, "aceita", did, a.guild_id).await {
        tracing::error!(%erro, "erro ao processar punição");
        r.dizer("❌ Ocorreu um erro ao processar a punição.").await;
        return;
    }
    let log_id = m
        .log
        .as_ref()
        .map(|m| m.id.get())
        .or(id_de(d, "logMessageId"));
    let campos = doc! {
        "status": "aceita",
        "staffId": a.staff.id.to_string(),
        "acusadoId": &acusado_id,
        "motivoAceite": motivo,
        "dataPunicao": data,
        "ultimaEdicao.staffId": a.staff.id.to_string(),
        "ultimaEdicao.motivoEdicao": motivo,
        "logMessageId": log_id.map_or(Bson::Null, |v| Bson::String(v.to_string())),
        "acusadoUserIds": &finais,
        "restritoParticipacao": restrito,
    };
    if let Err(erro) = atualizar_denuncia(dados, did, campos).await {
        tracing::error!(%erro, "erro ao processar punição");
        r.dizer("❌ Ocorreu um erro ao processar a punição.").await;
        return;
    }
    // Acusado identificado só no aceite também entra no tópico privado.
    if e_privado(ctx, a.topico).await {
        for u in finais.iter().filter(|u| (15..=21).contains(&u.len())) {
            if let Ok(id) = u.parse::<u64>() {
                let _ = a.topico.add_thread_member(&ctx.http, UserId::new(id)).await;
            }
        }
    }
    if faltou {
        abrir_topico_publico_do_aceite(ctx, dados, d, &acusado_id, motivo, data, &a.staff.mencao())
            .await;
    }
    mandar_log(
        ctx,
        dados,
        &config,
        a.guild_id,
        "aceita",
        &a.staff,
        a.topico.get(),
    )
    .await;
    let link = if url.is_empty() {
        format!("https://discord.com/channels/{}/{}", a.guild_id, a.topico)
    } else {
        url.to_owned()
    };
    let corpo = |cor: u32, titulo: &str, descricao: String, rotulo_id: &str| {
        CreateEmbed::new()
            .colour(cor)
            .title(titulo)
            .description(descricao)
            .field(rotulo_id, format!("`{acusado_id}`"), true)
            .field("📅 Data da punição", format!("`{data}`"), true)
            .field("⚖️ Motivo da punição", if motivo.is_empty() { "Não informado" } else { motivo }, false)
            .field("🔗 Acessar denúncia", format!("[Abrir tópico]({link})"), false)
            .field("ℹ️ Reanálise", "Caso discorde da decisão, procure um responsável por denúncias para solicitar uma reanálise.", false)
            .footer(CreateEmbedFooter::new("Sistema de Denúncias • Brasil RolePlay"))
            .timestamp(Timestamp::now())
    };
    let criador = texto(d, "criadoPor");
    if !dados.dms.pausada() {
        match criador.parse::<u64>() {
            Ok(u) => {
                let e = corpo(
                    0x2E_CC_71,
                    "✅ Denúncia aceita",
                    "Sua denúncia foi analisada e aceita pela equipe.".into(),
                    "🎯 ID do acusado",
                );
                if let Err(erro) = mandar_dm(ctx, dados, u, CreateMessage::new().embed(e)).await
                    && !erro_de_dm_esperado(&erro)
                {
                    tracing::error!(%erro, "erro ao enviar DM para o denunciante");
                }
            }
            Err(_) => {
                tracing::warn!("não foi possível enviar DM: criadoPor da denúncia é inválido")
            }
        }
    }
    let nome = ctx
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|g| g.name.clone())
        .unwrap_or_default();
    for u in &finais {
        if !avisos_extras() || dados.dms.pausada() {
            break;
        }
        if !(15..=21).contains(&u.len()) || *u == criador {
            continue;
        }
        let Ok(id) = u.parse::<u64>() else { continue };
        let e = corpo(
            0xE7_4C_3C,
            "⚠️ Você foi punido em uma denúncia",
            format!("Uma denúncia contra você em **{nome}** foi analisada e aceita pela equipe."),
            "🎯 ID da conta",
        );
        if let Err(erro) = mandar_dm(ctx, dados, id, CreateMessage::new().embed(e)).await
            && !erro_de_dm_esperado(&erro)
        {
            tracing::error!(%erro, "erro ao enviar DM para o acusado");
        }
    }
    r.dizer("✅ Denúncia aceita com sucesso!").await;
    sincronizar_botoes(ctx, a.topico, "aceita", a.clicada.as_ref()).await;
    aviso_de_reanalise(ctx, dados, a.guild_id, a.topico).await;
    inserir_menu_de_avaliacao(ctx, d).await;
    atualizar_status_na_mensagem(ctx, dados, d, "aceita").await;
}

/// `abrirTopicoPublicoDoAceite`: acusado fora do banco num tópico privado.
#[allow(clippy::too_many_arguments, reason = "o resumo da decisão")]
async fn abrir_topico_publico_do_aceite(
    ctx: &Context,
    dados: &Dados,
    d: &Document,
    acusado: &str,
    motivo: &str,
    data: &str,
    staff: &str,
) {
    let Some(privado) = id_de(d, "threadId") else {
        return;
    };
    if !e_privado(ctx, ChannelId::new(privado)).await {
        return;
    }
    let (Some(c), Some(m)) = (id_de(d, "channelId"), id_de(d, "messageId")) else {
        return;
    };
    let canal = ChannelId::new(c);
    let Ok(msg) = canal.message(&ctx.http, MessageId::new(m)).await else {
        return;
    };
    if msg.thread.is_some() {
        return;
    }
    let publico = match canal
        .create_thread_from_message(
            &ctx.http,
            msg.id,
            serenity::CreateThread::new(format!("Denúncia: {} (decisão)", texto(d, "denunciante")))
                .auto_archive_duration(serenity::AutoArchiveDuration::OneDay),
        )
        .await
    {
        Ok(t) => t.id,
        Err(erro) => {
            tracing::warn!(%erro, "não foi possível abrir o tópico público da decisão");
            return;
        }
    };
    if let Ok(id) = d.get_object_id("_id") {
        let _ = dados
            .banco
            .denuncias()
            .update_one(
                doc! { "_id": id },
                doc! { "$set": { "topicoPublicoId": publico.get().to_string() } },
            )
            .await;
    }
    let conteudo = [
        "✅ **Denúncia aceita**".to_owned(),
        format!("➱ **Denunciante**: `{}`", texto(d, "denunciante")),
        format!("➱ **Acusado**: `{acusado}`"),
        format!("➱ **Motivo da punição**: {}", if motivo.is_empty() { "Não informado" } else { motivo }),
        format!("➱ **Data da punição**: `{data}`"),
        format!("➱ **Aceita por**: {staff}"),
        String::new(),
        "As provas ficaram no tópico privado da denúncia. O que for escrito aqui também vai para ele. Caso discorde da decisão, procure um responsável por denúncias para pedir uma reanálise.".to_owned(),
    ]
    .join("\n");
    let _ = publico
        .send_message(
            ctx,
            CreateMessage::new()
                .content(conteudo)
                .allowed_mentions(serenity::CreateAllowedMentions::new()),
        )
        .await;
}

/// `inserirFeedbackMenu`.
async fn inserir_menu_de_avaliacao(ctx: &Context, d: &Document) {
    let (Some(t), Ok(id)) = (id_de(d, "threadId"), d.get_object_id("_id")) else {
        return;
    };
    let canal = ChannelId::new(t);
    let id = id.to_hex();
    let menu_id = format!("feedback:select:{id}");
    let eu = ctx.cache.current_user().id;
    let existente = canal
        .messages(&ctx.http, GetMessages::new().limit(50))
        .await
        .ok()
        .and_then(|msgs| {
            msgs.into_iter()
                .find(|m| m.author.id == eu && tem_componente(m, &menu_id))
        });
    let r = match existente {
        Some(mut m) => m
            .edit(
                ctx,
                EditMessage::new().components(vec![menu_de_avaliacao(&id)]),
            )
            .await
            .map(|_| ()),
        None => canal
            .send_message(
                ctx,
                CreateMessage::new()
                    .content("⭐ **Avalie o atendimento da sua denúncia:**")
                    .components(vec![menu_de_avaliacao(&id)]),
            )
            .await
            .map(|_| ()),
    };
    if let Err(erro) = r {
        tracing::error!(%erro, "erro ao inserir menu de feedback");
    }
}

fn tem_componente(m: &Message, id: &str) -> bool {
    m.components.iter().any(|l| {
        l.components.iter().any(|c| match c {
            ActionRowComponent::Button(b) => {
                matches!(&b.data, ButtonKind::NonLink { custom_id, .. } if custom_id == id)
            }
            ActionRowComponent::SelectMenu(s) => s.custom_id.as_deref() == Some(id),
            _ => false,
        })
    })
}

/// `removerFeedbackMenu`.
async fn remover_menu_de_avaliacao(ctx: &Context, d: &Document) {
    let (Some(t), Ok(id)) = (id_de(d, "threadId"), d.get_object_id("_id")) else {
        return;
    };
    let canal = ChannelId::new(t);
    let menu_id = format!("feedback:select:{}", id.to_hex());
    if let Ok(msgs) = canal
        .messages(&ctx.http, GetMessages::new().limit(50))
        .await
    {
        for m in msgs.iter().filter(|m| tem_componente(m, &menu_id)) {
            let _ = canal.delete_message(&ctx.http, m.id).await;
        }
    }
}

/// `recusarDenunciaDesfeita`: /desbanir desfez a punição; a denúncia passa a recusada pelo
/// mesmo caminho do botão Recusar.
pub async fn recusar_denuncia_desfeita(
    ctx: &Context,
    dados: &Dados,
    guild_id: u64,
    user: &serenity::User,
    member: Option<&serenity::Member>,
    denuncia_id: ObjectId,
) -> bool {
    let Ok(Some(d)) = dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": denuncia_id })
        .await
    else {
        return false;
    };
    if d.get_str("status").unwrap_or_default() == "recusada" {
        return false;
    }
    let Some(config) = dados
        .banco
        .config_do_servidor(guild_id)
        .await
        .ok()
        .flatten()
    else {
        return false;
    };
    let Some(topico) = id_de(&d, "threadId") else {
        return false;
    };
    let acao = Acao {
        guild_id,
        topico: ChannelId::new(topico),
        staff: Staff::de_membro(user, member),
        clicada: None,
        url_clicada: String::new(),
    };
    let url = format!(
        "https://discord.com/channels/{guild_id}/{}/{}",
        d.get_str("channelId").unwrap_or_default(),
        d.get_str("messageId").unwrap_or_default()
    );
    let r = Resposta::nenhuma(ctx.http.clone());
    let logs = config.canais.logs;
    recusar(ctx, dados, &acao, &r, &d, &config, &url, logs, "desbanir").await;
    true
}

/// `processarAnaliseAutomatica`: o fluxo do botão Analisar, sem clique, em nome
/// de quem reivindicou.
pub async fn processar_analise_automatica(
    ctx: &Context,
    dados: &Dados,
    d: &Document,
    config: &ConfigServidor,
) -> bool {
    let (Some(guild_id), Some(topico), Some(quem)) = (
        id_de(d, "guildId"),
        id_de(d, "threadId"),
        id_de(d, "claimedBy"),
    ) else {
        return false;
    };
    if ctx.cache.guild(serenity::GuildId::new(guild_id)).is_none()
        || ChannelId::new(topico).to_channel(ctx).await.is_err()
    {
        return false;
    }
    let staff = match serenity::UserId::new(quem).to_user(ctx).await {
        Ok(u) => Staff::de_membro(&u, None),
        Err(_) => Staff {
            id: quem,
            tag: quem.to_string(),
            avatar: String::new(),
            cargos: Vec::new(),
        },
    };
    let url = format!(
        "https://discord.com/channels/{guild_id}/{}/{}",
        d.get_str("channelId").unwrap_or_default(),
        d.get_str("messageId").unwrap_or_default()
    );
    let acao = Acao {
        guild_id,
        topico: ChannelId::new(topico),
        staff,
        clicada: None,
        url_clicada: url.clone(),
    };
    let r = Resposta::nenhuma(ctx.http.clone());
    analisar(ctx, dados, &acao, &r, d, config, &url).await
}

/// `handleRecusar`.
#[allow(
    clippy::too_many_arguments,
    reason = "os mesmos dados que o Node passa"
)]
pub async fn recusar(
    ctx: &Context,
    dados: &Dados,
    a: &Acao,
    r: &Resposta,
    d: &Document,
    config: &ConfigServidor,
    url: &str,
    logs: Option<u64>,
    origem: &str,
) {
    r.adiar().await;
    r.dizer("⏳ Processando...").await;
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    if let (Some(l), Some(id)) = (logs, id_de(d, "logMessageId"))
        && let Err(erro) = ChannelId::new(l)
            .delete_message(&ctx.http, MessageId::new(id))
            .await
        && !matches!(codigo(&erro), Some(10008 | 50001))
    {
        tracing::warn!(%erro, "erro ao deletar mensagem de log");
    }
    let mut x = dados_status(d, url, config, None);
    x.logs = logs.map(ChannelId::new);
    mensagens_de_status(ctx, dados, a, "recusada", x).await;
    remover_menu_de_avaliacao(ctx, d).await;
    let historico = doc! {
        "acao": if origem == "palavra-chave" { "recusa_automatica" } else { "recusada" },
        "staffId": a.staff.id.to_string(),
        "data": DateTime::now(),
        "detalhes": { "origem": origem },
        "_id": ObjectId::new(),
    };
    let r1 = dados
        .banco
        .denuncias()
        .update_one(
            doc! { "_id": did },
            doc! { "$push": { "historico": historico } },
        )
        .await;
    let r2 = registrar_acao(dados, a.staff.id, "recusada", did, a.guild_id).await;
    let r3 = atualizar_denuncia(
        dados,
        did,
        doc! {
            "status": "recusada",
            "staffId": a.staff.id.to_string(),
            "ultimaEdicao.staffId": a.staff.id.to_string(),
            "ultimaEdicao.motivoEdicao": "Denúncia recusada",
            "acusadoId": Bson::Null,
            "motivoAceite": Bson::Null,
            "dataPunicao": Bson::Null,
            "logMessageId": Bson::Null,
        },
    )
    .await;
    if r1.is_err() || r2.is_err() || r3.is_err() {
        tracing::error!("erro ao manejar recusa");
        r.dizer("❌ Ocorreu um erro ao recusar a denúncia.").await;
        return;
    }
    mandar_log(
        ctx,
        dados,
        config,
        a.guild_id,
        "recusada",
        &a.staff,
        a.topico.get(),
    )
    .await;
    if !dados.dms.pausada() {
        match texto(d, "criadoPor").parse::<u64>() {
            Ok(u) => {
                let link = if url.is_empty() {
                    format!("https://discord.com/channels/{}/{}", a.guild_id, a.topico)
                } else {
                    url.to_owned()
                };
                let e = CreateEmbed::new()
                    .colour(0xE7_4C_3C)
                    .title("❌ Denúncia recusada")
                    .description("Sua denúncia foi analisada pela equipe e não foi aprovada.")
                    .field("🎯 Acusado", format!("`{}`", opcional(d, "acusado").unwrap_or_else(|| "Não informado".into())), true)
                    .field("📌 Status", "Recusada", true)
                    .field("🔗 Acessar denúncia", format!("[Abrir tópico]({link})"), false)
                    .field("ℹ️ Próximos passos", "Se você acredita que houve um erro, procure um responsável por denúncias para solicitar uma reanálise.", false)
                    .footer(CreateEmbedFooter::new("Sistema de Denúncias • Brasil RolePlay"))
                    .timestamp(Timestamp::now());
                if let Err(erro) = mandar_dm(ctx, dados, u, CreateMessage::new().embed(e)).await
                    && !erro_de_dm_esperado(&erro)
                {
                    tracing::error!(%erro, "erro ao enviar DM para o denunciante");
                }
            }
            Err(_) => {
                tracing::warn!("não foi possível enviar DM: criadoPor da denúncia é inválido")
            }
        }
    }
    r.dizer("❌ Denúncia recusada com sucesso!").await;
    aviso_de_reanalise(ctx, dados, a.guild_id, a.topico).await;
    atualizar_status_na_mensagem(ctx, dados, d, "recusada").await;
    sincronizar_botoes(ctx, a.topico, "recusada", a.clicada.as_ref()).await;
}

/// Mensagens da Cadeia Staff com o "Aceitar" em andamento (`_logButtonLocks`).
static ACEITES_DA_CADEIA: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<u64>>> =
    std::sync::LazyLock::new(Default::default);

/// O clique no Aceitar ou Recusar da Cadeia Staff: pelo botão ou depois do formulário da
/// senha (a mensagem é a da Cadeia Staff nos dois casos).
pub struct Clique<'a> {
    pub message: &'a Message,
    pub user: &'a serenity::User,
    pub member: Option<&'a serenity::Member>,
    pub token: &'a str,
    pub channel_id: ChannelId,
    /// O id da mensagem da denúncia (no fim do customId do botão).
    pub message_id: &'a str,
}

impl<'a> Clique<'a> {
    fn de_botao(c: &'a ComponentInteraction, prefixo: &str) -> Self {
        Self {
            message: &c.message,
            user: &c.user,
            member: c.member.as_ref(),
            token: &c.token,
            channel_id: c.channel_id,
            message_id: c.data.custom_id.trim_start_matches(prefixo),
        }
    }
}

/// Depois do formulário da senha: faz o Aceitar ou o Recusar que a pessoa clicou.
pub async fn acao_da_cadeia_pela_senha(
    ctx: &Context,
    dados: &Dados,
    m: &ModalInteraction,
    acao: &str,
    message_id: &str,
    r: &Resposta,
) {
    let (Some(guild), Some(msg)) = (m.guild_id, m.message.as_deref()) else {
        return;
    };
    let a = Acao {
        guild_id: guild.get(),
        topico: m.channel_id,
        staff: Staff::de_membro(&m.user, m.member.as_ref()),
        clicada: Some(msg.clone()),
        url_clicada: msg.link(),
    };
    let c = Clique {
        message: msg,
        user: &m.user,
        member: m.member.as_ref(),
        token: &m.token,
        channel_id: m.channel_id,
        message_id,
    };
    if acao == "aceitar" {
        aceitar_pela_cadeia(ctx, dados, &c, &a, r).await;
    } else {
        recusar_pela_cadeia(ctx, dados, &c, &a, r).await;
    }
}

/// Senha da Cadeia Staff ligada e vencida: só o responsável segue, e abre o formulário.
/// Devolve true se a ação pode seguir agora.
async fn senha_da_cadeia(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
    r: &Resposta,
    acao: &str,
    message_id: &str,
) -> bool {
    let config = dados
        .banco
        .config_do_servidor(c.guild_id.map_or(0, |g| g.get()))
        .await
        .ok()
        .flatten();
    if !crate::senha::senha_ativa(config.as_ref()) {
        return true;
    }
    let cargo = config.as_ref().and_then(|c| c.cargos.responsavel_admin);
    let tem = cargo.is_some_and(|cargo| {
        c.member
            .as_ref()
            .is_some_and(|m| m.roles.iter().any(|x| x.get() == cargo))
    });
    if !tem {
        let nome = cargo.map_or("`Responsável Admin não configurado`".to_owned(), |c| {
            format!("<@&{c}>")
        });
        r.dizer(&format!("❌ Apenas o cargo {nome} pode usar estes botões."))
            .await;
        return false;
    }
    let (liberado, tem_senha) =
        crate::senha::situacao(dados, c.user.id.get(), DateTime::now().timestamp_millis()).await;
    if liberado {
        return true;
    }
    let _ = ctx
        .http
        .create_interaction_response(
            c.id,
            &c.token,
            &crate::senha::modal_da_senha(tem_senha, acao, message_id),
            vec![],
        )
        .await;
    false
}

/// "Aceitar" da Cadeia Staff (`executarAcaoDaCadeia` + `handleLogAceitarButton`): marca a
/// confirmação, põe a punição na fila da gamemode e já envia.
async fn aceitar_pela_cadeia(ctx: &Context, dados: &Dados, c: &Clique<'_>, a: &Acao, r: &Resposta) {
    r.adiar().await;
    let message_id = c.message_id.to_owned();
    let guild = a.guild_id.to_string();
    let denuncia = dados
        .banco
        .denuncias()
        .find_one(doc! { "messageId": &message_id, "guildId": &guild })
        .await
        .ok()
        .flatten();
    let (denuncia, provas) = match denuncia {
        Some(d) => (d, None),
        None => {
            let p = dados
                .banco
                .principal("denunciastaffs")
                .find_one(doc! { "messageId": &message_id, "guildId": &guild })
                .await
                .ok()
                .flatten();
            let Some(p) = p else {
                r.dizer("❌ Denúncia não encontrada.").await;
                return;
            };
            (
                super::provastaff::como_denuncia(&p),
                p.get_object_id("_id").ok(),
            )
        }
    };
    let chave = c.message.id.get();
    if !ACEITES_DA_CADEIA
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(chave)
    {
        r.dizer("⏳ Esta confirmação já está sendo processada.")
            .await;
        return;
    }
    aceitar_na_cadeia(ctx, dados, c, a, r, &denuncia).await;
    ACEITES_DA_CADEIA
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&chave);
    if let Some(id) = provas {
        let _ = dados
            .banco
            .principal("denunciastaffs")
            .update_one(
                doc! { "_id": id, "cadeia.status": "" },
                doc! { "$set": { "cadeia.status": "aceita" } },
            )
            .await;
    }
}

async fn aceitar_na_cadeia(
    ctx: &Context,
    dados: &Dados,
    c: &Clique<'_>,
    a: &Acao,
    r: &Resposta,
    denuncia: &Document,
) {
    let config = dados
        .banco
        .config_do_servidor(a.guild_id)
        .await
        .ok()
        .flatten();
    let cargo = config.as_ref().and_then(|c| c.cargos.responsavel_admin);
    if !a.staff.tem(cargo) {
        let nome = cargo.map_or("`Responsável Admin não configurado`".to_owned(), |c| {
            format!("<@&{c}>")
        });
        r.dizer(&format!("❌ Apenas o cargo {nome} pode usar estes botões."))
            .await;
        return;
    }
    let botoes: Vec<String> = c
        .message
        .components
        .iter()
        .flat_map(|l| l.components.iter())
        .filter_map(|b| match b {
            ActionRowComponent::Button(b) => match &b.data {
                ButtonKind::NonLink { custom_id, .. } => Some(custom_id.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    if !botoes.iter().any(|b| b.starts_with("log_")) {
        r.dizer("ℹ️ Esta confirmação já foi processada.").await;
        return;
    }
    let confirmacao = format!(
        " ||{}|| por <@{}>",
        data_hora_brasilia(SystemTime::now()),
        c.user.id
    );
    let thread = id_de(denuncia, "threadId");
    let componentes = match thread {
        Some(t) if botoes.iter().any(|b| b.starts_with("entrar_topico:")) => {
            vec![botao_entrar_no_topico(t)]
        }
        _ => vec![],
    };
    let editada = c
        .channel_id
        .edit_message(
            &ctx.http,
            c.message.id,
            EditMessage::new()
                .content(format!("{}{confirmacao}", c.message.content))
                .components(componentes),
        )
        .await;
    let editada = match editada {
        Ok(m) => m,
        Err(erro) if codigo(&erro) == Some(10008) => {
            r.dizer("⚠️ A mensagem de confirmação não existe mais.")
                .await;
            return;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro ao confirmar aceite no canal de logs");
            r.dizer("❌ Não foi possível atualizar a confirmação no canal de logs.")
                .await;
            return;
        }
    };
    let quem = crate::ponte::punicao::Quem {
        id: c.user.id.to_string(),
        nome: c
            .member
            .as_ref()
            .map(|m| m.display_name().to_owned())
            .unwrap_or_else(|| c.user.name.clone()),
    };
    use crate::ponte::punicao::{self as ponte, Aceite};
    let resultado = ponte::registrar_aceite(
        ctx,
        dados,
        denuncia,
        "canal_staff",
        &quem,
        Some((editada.channel_id.get(), editada.id.get())),
    )
    .await;
    let mut linha = match &resultado {
        Some(Aceite::SoRegistro) => {
            "\n📝 Motivo neutro: só visual, não vai para o jogo.".to_owned()
        }
        Some(Aceite::Reaberta(_)) => "\n🔁 Punição reaberta: estava cancelada.".to_owned(),
        Some(Aceite::Atualizada(_)) => {
            "\n🔁 Punição para o jogo refeita com o ID e o motivo deste aceite.".to_owned()
        }
        Some(Aceite::JaExistia { aceito_por, status }) => match status.as_str() {
            "aplicada" => "\nℹ️ Esta punição já foi aplicada no jogo.".to_owned(),
            "executando" => {
                "\nℹ️ Esta punição já foi enviada ao jogo e está esperando a resposta.".to_owned()
            }
            "cancelada" => "\nℹ️ Esta punição foi cancelada.".to_owned(),
            _ => format!(
                "\nℹ️ Já está na fila do jogo (aceita por {}).",
                if aceito_por.is_empty() {
                    "outra pessoa"
                } else {
                    aceito_por
                }
            ),
        },
        Some(Aceite::Criado(_)) => {
            "\n⏳ Esperando envio ao jogo no Relatório de punições.".to_owned()
        }
        None => String::new(),
    };
    if resultado.is_some()
        && let Ok(did) = denuncia.get_object_id("_id")
    {
        match ponte::enviar_no_aceite(ctx, dados, &a.guild_id.to_string(), did, &quem).await {
            Some(Ok(e)) => {
                linha = format!(
                    "\n📤 Enviada à gamemode ({} pedido(s)).{}",
                    e.pedidos,
                    if e.teste {
                        " 🧪 Modo teste: só simula."
                    } else {
                        ""
                    }
                );
            }
            Some(Err(erro)) => {
                linha.push_str(&format!(
                    "\n⚠️ Não foi para a gamemode: {erro} Use \"Enviar ao jogo\" no Relatório de punições."
                ));
                tracing::warn!(denuncia = %did, %erro, "não foi para a gamemode no aceite da Cadeia Staff");
            }
            None => {}
        }
    }
    r.dizer(&format!("✅ Cadeia staff aceita{linha}")).await;
    let http = ctx.http.clone();
    let token = c.token.to_owned();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if let Err(erro) = http.delete_original_interaction_response(&token).await
            && !matches!(codigo(&erro), Some(10008 | 10062))
        {
            tracing::warn!(%erro, "não foi possível remover a confirmação ephemeral");
        }
    });
}

/// "Recusar" da Cadeia Staff (`handleLogRecusarButton`), só para o responsável.
async fn recusar_pela_cadeia(ctx: &Context, dados: &Dados, c: &Clique<'_>, a: &Acao, r: &Resposta) {
    r.adiar().await;
    let config = dados
        .banco
        .config_do_servidor(a.guild_id)
        .await
        .ok()
        .flatten();
    let cargo = config.as_ref().and_then(|c| c.cargos.responsavel_admin);
    if !a.staff.tem(cargo) {
        let nome = cargo.map_or("`Responsável Admin não configurado`".to_owned(), |c| {
            format!("<@&{c}>")
        });
        r.dizer(&format!("❌ Apenas o cargo {nome} pode usar estes botões."))
            .await;
        return;
    }
    let Some(config) = config else { return };
    let message_id = c.message_id;
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "guildId": a.guild_id.to_string(), "messageId": message_id })
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        // Provas da staff (/provastaff) na Cadeia Staff.
        let provas = dados
            .banco
            .principal("denunciastaffs")
            .find_one(doc! { "guildId": a.guild_id.to_string(), "messageId": message_id })
            .await
            .ok()
            .flatten();
        match provas {
            Some(p) => super::provastaff::recusar_na_cadeia(ctx, dados, c, r, &p).await,
            None => r.dizer("❌ Denúncia não encontrada.").await,
        }
        return;
    };
    let Some(topico) = id_de(&d, "threadId") else {
        r.dizer("❌ Tópico da denúncia não encontrado.").await;
        return;
    };
    if ChannelId::new(topico).to_channel(ctx).await.is_err() {
        r.dizer("❌ Tópico da denúncia não encontrado.").await;
        return;
    }
    let acao = Acao {
        guild_id: a.guild_id,
        topico: ChannelId::new(topico),
        staff: a.staff.clone(),
        clicada: None,
        url_clicada: String::new(),
    };
    let url = link_principal(a.guild_id, &d).unwrap_or_default();
    recusar(
        ctx,
        dados,
        &acao,
        r,
        &d,
        &config,
        &url,
        Some(c.channel_id.get()),
        "botão de log",
    )
    .await;
}

// ---------- Add Player ----------

async fn abrir_add_player(_ctx: &Context, dados: &Dados, a: &Acao, r: &Resposta) {
    let Ok(Some(config)) = dados.banco.config_do_servidor(a.guild_id).await else {
        r.dizer("❌ Configurações do servidor não encontradas.")
            .await;
        return;
    };
    if !a.staff.tem(config.cargos.responsavel_admin) && !a.staff.tem(config.cargos.administrador) {
        r.dizer("❌ Apenas administradores e responsáveis admin podem adicionar players.")
            .await;
        return;
    }
    if !existe(dados, a.topico.get()).await {
        r.dizer("❌ Não foi possível encontrar uma denúncia neste canal.")
            .await;
        return;
    }
    let modal = json!({
        "type": 9,
        "data": {
            "custom_id": MODAL_ADD_PLAYER,
            "title": "Adicionar Player ao Tópico",
            "components": [{ "type": 1, "components": [{
                "type": 4, "custom_id": "player_id", "label": "ID ou Conta do Player", "style": 1,
                "required": true, "placeholder": "Digite o ID ou conta do player...", "max_length": 50
            }]}]
        }
    });
    if let Err(erro) = r.modal(&modal).await {
        tracing::debug!(%erro, "modal já foi respondido ou interação expirou");
    }
}

/// `colocarNoTopico`: põe no tópico privado e diz o que aconteceu.
async fn colocar_no_topico(
    ctx: &Context,
    canal: ChannelId,
    user: u64,
) -> Option<Result<bool, String>> {
    if !e_privado(ctx, canal).await {
        return None;
    }
    if canal
        .get_thread_member(&ctx.http, UserId::new(user), false)
        .await
        .is_ok()
    {
        return Some(Ok(true));
    }
    match canal.add_thread_member(&ctx.http, UserId::new(user)).await {
        Ok(()) => Some(Ok(false)),
        Err(erro) => {
            let motivo = match codigo(&erro) {
                Some(10007) => "a pessoa não está mais no servidor".to_owned(),
                Some(10013) => "esse ID do Discord não existe".to_owned(),
                Some(50001) => "o bot não tem acesso a este tópico".to_owned(),
                Some(50013) => "o bot está sem permissão para adicionar gente ao tópico".to_owned(),
                Some(50083) => "o tópico está arquivado".to_owned(),
                _ => format!("o Discord recusou ({erro})"),
            };
            tracing::warn!(user, topico = %canal, %motivo, "Add Player: não deu para pôr no tópico");
            Some(Err(motivo))
        }
    }
}

fn linha_do_topico(r: &Option<Result<bool, String>>, quem: &str) -> String {
    match r {
        Some(Ok(true)) => format!("\n👥 {quem} já está no tópico."),
        Some(Ok(false)) => format!("\n👥 {quem} foi colocado no tópico."),
        Some(Err(m)) => format!("\n⚠️ Não deu para pôr {quem} no tópico: {m}."),
        None => String::new(),
    }
}

fn e_id_do_discord(s: &str) -> bool {
    (18..=19).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

async fn add_player(ctx: &Context, dados: &Dados, a: &Acao, r: &Resposta, digitado: &str) {
    r.adiar().await;
    r.dizer("⏳ Processando...").await;
    if dados
        .banco
        .config_do_servidor(a.guild_id)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        r.dizer("❌ Configurações do servidor não encontradas.")
            .await;
        return;
    }
    let player = digitado.trim();
    if player.is_empty() {
        r.dizer("❌ ID do player não pode estar vazio.").await;
        return;
    }
    let discord = e_id_do_discord(player);
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": a.topico.get().to_string() })
        .sort(doc! { "createdAt": -1 })
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        r.dizer("❌ Não foi possível encontrar a denúncia neste canal.")
            .await;
        return;
    };
    let achado = match dados.banco.usuarios() {
        Some(col) => col
            .find_one(doc! { "guildId": a.guild_id.to_string(), "$or": [ { "conta": player }, { "userId": player } ] })
            .sort(doc! { "updatedAt": -1 })
            .await
            .map(|u| u.and_then(|u| opcional(&u, "userId"))),
        None => Ok(None),
    };
    let user = match achado {
        Ok(Some(u)) => u,
        Ok(None) | Err(_) if discord => player.to_owned(),
        Ok(None) => {
            r.dizer(&format!(
                "❌ Não foi encontrado nenhum player com ID ou conta `{player}` no banco de dados."
            ))
            .await;
            return;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro ao buscar player no banco");
            r.dizer("❌ Erro ao buscar player no banco de dados.").await;
            return;
        }
    };
    let Ok(user_id) = user.parse::<u64>() else {
        r.dizer("❌ Ocorreu um erro ao adicionar o player.").await;
        return;
    };
    let mut atuais = ids(&d, "acusadoUserIds");
    let quem = format!("<@{user}>");
    if atuais.contains(&user) {
        let no = colocar_no_topico(ctx, a.topico, user_id).await;
        r.dizer(&format!(
            "✅ O player `{player}` já estava na lista de autorização.{}",
            linha_do_topico(&no, &quem)
        ))
        .await;
        return;
    }
    atuais.push(user.clone());
    let Ok(did) = d.get_object_id("_id") else {
        return;
    };
    if let Err(erro) = dados
        .banco
        .denuncias()
        .update_one(doc! { "_id": did }, doc! { "$set": { "acusadoUserIds": &atuais, "restritoParticipacao": true, "updatedAt": DateTime::now() } })
        .await
    {
        tracing::error!(%erro, "erro ao processar modal de adicionar player");
        r.dizer("❌ Ocorreu um erro ao adicionar o player.").await;
        return;
    }
    let no = colocar_no_topico(ctx, a.topico, user_id).await;
    let (tipo, exibicao) = if discord {
        ("Discord", quem.clone())
    } else {
        ("Player", format!("`{player}`"))
    };
    r.dizer(&format!(
        "✅ {tipo} {exibicao} adicionado com sucesso à lista de autorização deste tópico!{}",
        linha_do_topico(&no, &quem)
    ))
    .await;
    let _ = a
        .topico
        .send_message(ctx, CreateMessage::new().content(format!(
            "✅ **Player Autorizado**: O {tipo} {exibicao} foi autorizado a falar neste tópico pelo administrador {}.",
            a.staff.mencao()
        )))
        .await;
    let nome = ctx
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let _ = mandar_dm(
        ctx,
        dados,
        user_id,
        CreateMessage::new().content(format!(
            "✅ Você foi autorizado a falar no tópico de denúncia do servidor {nome} pelo administrador {}.",
            a.staff.tag
        )),
    )
    .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn texto_de_status_igual_ao_node() {
        let t = "|| <@1> ||\n➱ **Denunciante**: `1`\n➱ **Status**: `Pendente`";
        assert_eq!(
            atualizar_texto_de_status(t, "aceita"),
            "|| <@1> ||\n➱ **Denunciante**: `1`\n➱ **Status**: `Aceita ✅`"
        );
        let com_linha = format!("{t}\n⠀");
        assert_eq!(
            atualizar_texto_de_status(&com_linha, "analise"),
            "|| <@1> ||\n➱ **Denunciante**: `1`\n➱ **Status**: `Em Análise`\n⠀"
        );
        let topo = "a\n➱ **Tópico**: <#4>\n➱ **Status**: `Pendente`\n⠀";
        assert_eq!(
            atualizar_texto_de_status(topo, "finalizada"),
            "a\n➱ **Tópico**: <#4>\n➱ **Status**: `Finalizado 📦`\n⠀"
        );
    }

    #[test]
    fn botoes_e_limpeza() {
        assert_eq!(botoes_desativados("aceita"), ["reivindicar", "aceitar"]);
        assert!(botoes_desativados("pendente").is_empty());
        assert!(entra_na_limpeza(
            "✅ Denúncia aceita por <@1> Acusado",
            Limpeza::Aceita
        ));
        assert!(entra_na_limpeza(
            "📝 **Reanálise / Recurso**\nx",
            Limpeza::Reanalise
        ));
        assert!(!entra_na_limpeza("oi", Limpeza::Analise));
        assert!(
            e_botao("log_recusar_123")
                && e_botao("aceitar")
                && e_botao("log_aceitar_1")
                && !e_botao("log_x")
        );
    }

    #[test]
    fn data_do_formulario() {
        assert!(data_valida("17/12/2026"));
        assert!(!data_valida("32/12/2026"));
        assert!(!data_valida("1/12/2026"));
        assert!(!data_valida("17/13/2026"));
        let f = formulario_de_punicao("17/12/2026");
        assert_eq!(
            f["data"]["components"][2]["components"][0]["value"],
            "17/12/2026"
        );
    }

    #[test]
    fn mensagens_iguais_ao_node() {
        assert_eq!(
            mensagem_de_status_aceita("<@1>", "55 <@2>", "dm", "17/12/2026", ""),
            "✅ Denúncia aceita por <@1> Acusado: (55 <@2>) Tomará punição por (dm) Data 17/12/2026 Link: "
        );
        assert_eq!(
            mensagem_de_log_aceita("55", "dm", "17/12/2026", "u"),
            "➱ Denúncia aceita Acusado (55) tomará punição por (dm) Data 17/12/2026 Link:|| u ||"
        );
    }
}
