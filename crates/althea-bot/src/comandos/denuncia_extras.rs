//! Porta de `Handlers/corrigirHandler.js` (Corrigir dados), `utils/feedback.js` (avaliação
//! do atendimento) e `Handlers/ticketExterno.js` (Abrir Ticket pelo bot de tickets).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use mongodb::options::ReturnDocument;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{
    ActionRowComponent, ChannelId, ComponentInteraction, ComponentInteractionDataKind, Context,
    CreateEmbed, CreateEmbedFooter, CreateMessage, EditMessage, GetMessages, MessageCollector,
    MessageId, ModalInteraction, RoleId, Timestamp, UserId,
};

use crate::comandos::status_denuncia::{Resposta, avisos_extras, data_valida, linha_de_correcao};
use crate::estado::{Dados, Erro};
use crate::servidor::ConfigServidor;
use crate::util::separar_contas;

pub const BOTAO_CORRIGIR: &str = "corrigir_denuncia_aceita";
pub const PREFIXO_MODAL_CORRIGIR: &str = "corrigir_modal_aceite_";
pub const BOTAO_ABRIR_TICKET: &str = "abrir_ticket_denuncia";
pub const PREFIXO_MENU_AVALIACAO: &str = "feedback:select:";
pub const PREFIXO_MODAL_AVALIACAO: &str = "feedback:modal:";
const APAGAR_RESPOSTA: Duration = Duration::from_secs(5);
const ESPERA_TICKET_MS: u128 = 60 * 1000;
const RESPOSTA_TICKET: Duration = Duration::from_secs(20);
const MOTIVO_MAX: usize = 900;

pub fn e_botao(id: &str) -> bool {
    id == BOTAO_CORRIGIR || id == BOTAO_ABRIR_TICKET || id.starts_with(PREFIXO_MENU_AVALIACAO)
}

pub fn e_modal(id: &str) -> bool {
    id.starts_with(PREFIXO_MODAL_CORRIGIR) || id.starts_with(PREFIXO_MODAL_AVALIACAO)
}

fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn link_da_denuncia(d: &Document) -> String {
    format!(
        "https://discord.com/channels/{}/{}/{}",
        texto(d, "guildId"),
        texto(d, "channelId"),
        texto(d, "messageId")
    )
}

fn tem_cargo(membro: Option<&serenity::Member>, cargo: Option<u64>) -> bool {
    match (membro, cargo) {
        (Some(m), Some(c)) => m.roles.contains(&RoleId::new(c)),
        _ => false,
    }
}

fn campo_do_modal(m: &ModalInteraction, nome: &str) -> String {
    m.data
        .components
        .iter()
        .flat_map(|l| &l.components)
        .find_map(|c| match c {
            ActionRowComponent::InputText(t) if t.custom_id == nome => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default()
}

pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) -> Result<(), Erro> {
    let id = c.data.custom_id.as_str();
    if id == BOTAO_CORRIGIR {
        abrir_correcao(ctx, dados, c).await;
    } else if id == BOTAO_ABRIR_TICKET {
        abrir_ticket(ctx, dados, c).await;
    } else if let Some(den) = id.strip_prefix(PREFIXO_MENU_AVALIACAO) {
        let nota = match &c.data.kind {
            ComponentInteractionDataKind::StringSelect { values } => values.first().cloned(),
            _ => None,
        };
        if let Some(nota) = nota {
            abrir_avaliacao(ctx, c, den, &nota).await;
        }
    }
    Ok(())
}

pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    let id = m.data.custom_id.as_str();
    if let Some(message_id) = id.strip_prefix(PREFIXO_MODAL_CORRIGIR) {
        salvar_correcao(ctx, dados, m, message_id).await;
    } else if let Some(resto) = id.strip_prefix(PREFIXO_MODAL_AVALIACAO) {
        salvar_avaliacao(ctx, dados, m, resto).await;
    }
    Ok(())
}

// ---------- Corrigir dados ----------

fn erro_de_permissao(config: Option<&ConfigServidor>) -> String {
    let cargo = config
        .and_then(|c| c.cargos.responsavel_admin)
        .map_or("`Responsável Admin não configurado`".to_owned(), |c| {
            format!("<@&{c}>")
        });
    format!("❌ Você não tem permissão para corrigir denúncias. É necessário o cargo {cargo}.")
}

/// `respondAndDelete`: responde e apaga a resposta em 5 s.
async fn responder_e_apagar(ctx: &Context, r: &Resposta, token: &str, corpo: Value) {
    r.corpo(corpo).await;
    let http = ctx.http.clone();
    let token = token.to_owned();
    tokio::spawn(async move {
        tokio::time::sleep(APAGAR_RESPOSTA).await;
        let _ = http.delete_original_interaction_response(&token).await;
    });
}

/// Formulário de correção (`createCorrectionModal`).
pub fn formulario_de_correcao(d: &Document) -> Value {
    let ou = |a: &str, b: &str| {
        let v = texto(d, a);
        if v.is_empty() { texto(d, b) } else { v }
    };
    json!({
        "type": 9,
        "data": {
            "custom_id": format!("{PREFIXO_MODAL_CORRIGIR}{}", texto(d, "messageId")),
            "title": "Corrigir denúncia aceita",
            "components": [
                { "type": 1, "components": [{ "type": 4, "custom_id": "acusadoId", "label": "ID do Acusado", "style": 1, "required": true, "value": ou("acusadoId", "acusado") }] },
                { "type": 1, "components": [{ "type": 4, "custom_id": "motivoAceite", "label": "Motivo da Punição", "style": 2, "required": true, "value": ou("motivoAceite", "motivo") }] },
                { "type": 1, "components": [{ "type": 4, "custom_id": "dataPunicao", "label": "Data da Punição (DD/MM/YYYY)", "style": 1, "required": true, "value": texto(d, "dataPunicao") }] }
            ]
        }
    })
}

async fn abrir_correcao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let Some(guild) = c.guild_id else { return };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    let config = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten();
    if !tem_cargo(
        c.member.as_ref(),
        config.as_ref().and_then(|c| c.cargos.responsavel_admin),
    ) {
        responder_e_apagar(
            ctx,
            &r,
            &c.token,
            json!({ "content": erro_de_permissao(config.as_ref()) }),
        )
        .await;
        return;
    }
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "guildId": guild.to_string(), "threadId": c.channel_id.to_string() })
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        responder_e_apagar(
            ctx,
            &r,
            &c.token,
            json!({ "content": "❌ Esta mensagem não está vinculada a uma denúncia." }),
        )
        .await;
        return;
    };
    if texto(&d, "status") != "aceita" {
        responder_e_apagar(
            ctx,
            &r,
            &c.token,
            json!({ "content": "❌ Apenas denúncias aceitas podem ser corrigidas." }),
        )
        .await;
        return;
    }
    if let Err(erro) = r.modal(&formulario_de_correcao(&d)).await {
        tracing::warn!(%erro, "formulário de correção não abriu");
    }
}

/// `linhasDeBaixo`: tudo depois da primeira linha (com o `\n`).
pub fn linhas_de_baixo(t: &str) -> &str {
    t.find('\n').map_or("", |i| &t[i..])
}

/// `depoisDoLink`: o que a Cadeia Staff pôs depois de `Link: ||url||` na primeira linha.
pub fn depois_do_link(t: &str) -> String {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"Link: ?\|\| ?\S+ ?\|\|(.*)$").expect("regex"));
    let primeira = t.split('\n').next().unwrap_or("");
    RE.captures(primeira)
        .and_then(|c| c.get(1))
        .map_or(String::new(), |m| m.as_str().to_owned())
}

fn cortar_2000(s: String) -> String {
    if s.encode_utf16().count() <= 2000 {
        return s;
    }
    let mut n = 0;
    s.chars()
        .take_while(|c| {
            n += c.len_utf16();
            n <= 2000
        })
        .collect()
}

async fn salvar_correcao(ctx: &Context, dados: &Dados, m: &ModalInteraction, message_id: &str) {
    let Some(guild) = m.guild_id else { return };
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    let config = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten();
    if !tem_cargo(
        m.member.as_ref(),
        config.as_ref().and_then(|c| c.cargos.responsavel_admin),
    ) {
        responder_e_apagar(
            ctx,
            &r,
            &m.token,
            json!({ "content": erro_de_permissao(config.as_ref()) }),
        )
        .await;
        return;
    }
    let digitado = campo_do_modal(m, "acusadoId");
    let contas = separar_contas(&digitado);
    let acusado = if contas.is_empty() {
        digitado.trim().to_owned()
    } else {
        contas.join("+")
    };
    let motivo = campo_do_modal(m, "motivoAceite").trim().to_owned();
    let data = campo_do_modal(m, "dataPunicao").trim().to_owned();
    if !data_valida(&data) {
        responder_e_apagar(
            ctx,
            &r,
            &m.token,
            json!({ "content": "❌ Formato de data inválido. Use DD/MM/YYYY." }),
        )
        .await;
        return;
    }
    r.adiar().await;
    let col = dados.banco.denuncias();
    let d = col
        .find_one(doc! { "messageId": message_id })
        .await
        .ok()
        .flatten();
    let Some(d) = d.filter(|d| texto(d, "status") == "aceita") else {
        responder_e_apagar(
            ctx,
            &r,
            &m.token,
            json!({ "content": "❌ Apenas denúncias aceitas podem ser corrigidas." }),
        )
        .await;
        return;
    };
    let log_id = texto(&d, "logMessageId");
    if log_id.is_empty() {
        responder_e_apagar(
            ctx,
            &r,
            &m.token,
            json!({ "content": "❌ Esta denúncia não possui uma mensagem de log vinculada." }),
        )
        .await;
        return;
    }
    let staff = m.user.id.to_string();
    let agora = DateTime::now();
    let salvo = col
        .update_one(
            doc! { "_id": d.get_object_id("_id").unwrap_or_default() },
            doc! {
                "$set": {
                    "acusadoId": &acusado, "motivoAceite": &motivo, "dataPunicao": &data,
                    "ultimaEdicao": { "staffId": &staff, "data": agora, "motivoEdicao": &motivo },
                    "updatedAt": agora,
                },
                "$push": { "historico": {
                    "acao": "correcao_aceite", "staffId": &staff, "data": agora,
                    "detalhes": { "novo": { "acusadoId": &acusado, "motivoAceite": &motivo, "dataPunicao": &data } },
                    "_id": ObjectId::new(),
                } },
            },
        )
        .await;
    if let Err(erro) = salvo {
        tracing::error!(%erro, "erro ao salvar correção da denúncia");
        responder_e_apagar(
            ctx,
            &r,
            &m.token,
            json!({ "content": "❌ Erro ao corrigir a denúncia." }),
        )
        .await;
        return;
    }
    // A punição para o jogo ainda na fila também é refeita com o ID e o motivo novos.
    let ponte_atualizada = match d.get_object_id("_id") {
        Ok(did) => {
            crate::ponte::punicao::atualizar_punicao_da_correcao(ctx, dados, did, &acusado, &motivo)
                .await
        }
        Err(_) => false,
    };
    let url = link_da_denuncia(&d);
    let mut erros: Vec<&str> = Vec::new();
    let mut log_url = None;
    let mut log_ok = false;
    match config.as_ref().and_then(|c| c.canais.logs) {
        Some(logs) => {
            let canal = ChannelId::new(logs);
            match canal
                .message(&ctx.http, MessageId::new(log_id.parse().unwrap_or(1)))
                .await
            {
                Ok(mut msg) => {
                    let novo = format!(
                        "➱ Denúncia aceita Acusado ({acusado}) tomará punição por ({motivo}) Data {data} Link: ||{url}||"
                    );
                    let conteudo = cortar_2000(format!(
                        "{novo}{}{}",
                        depois_do_link(&msg.content),
                        linhas_de_baixo(&msg.content)
                    ));
                    if msg
                        .edit(ctx, EditMessage::new().content(conteudo))
                        .await
                        .is_ok()
                    {
                        log_ok = true;
                        log_url = Some(format!(
                            "https://discord.com/channels/{guild}/{logs}/{log_id}"
                        ));
                    }
                }
                Err(_) => erros.push("mensagem de log não encontrada"),
            }
        }
        None => erros.push("canal de log não configurado"),
    }
    let mut topico_ok = false;
    match texto(&d, "threadId").parse::<u64>() {
        Ok(t) => {
            let eu = ctx.cache.current_user().id;
            let msgs = ChannelId::new(t)
                .messages(&ctx.http, GetMessages::new().limit(50))
                .await
                .unwrap_or_default();
            match msgs
                .into_iter()
                .find(|x| x.author.id == eu && x.content.starts_with("✅ Denúncia aceita por"))
            {
                Some(mut msg) => {
                    let novo = format!(
                        "✅ Denúncia aceita por <@{staff}> ({acusado}) tomará punição por ({motivo}) Data {data} Link: {}",
                        log_url.as_deref().unwrap_or(&url)
                    );
                    let conteudo = cortar_2000(format!("{novo}{}", linhas_de_baixo(&msg.content)));
                    topico_ok = msg
                        .edit(
                            ctx,
                            EditMessage::new()
                                .content(conteudo)
                                .components(vec![linha_de_correcao(config.as_ref())]),
                        )
                        .await
                        .is_ok();
                }
                None => erros.push("mensagem de aceite não encontrada no tópico"),
            }
        }
        Err(_) => erros.push("tópico não encontrado"),
    }
    let tudo = log_ok && topico_ok;
    let linhas: Vec<String> = [
        "Os dados foram atualizados no banco de dados.".to_owned(),
        if log_ok {
            "✅ Canal de logs atualizado."
        } else {
            "❌ O canal de logs não foi atualizado."
        }
        .to_owned(),
        if topico_ok {
            "✅ Mensagem do tópico atualizada."
        } else {
            "❌ Mensagem do tópico não foi atualizada."
        }
        .to_owned(),
        if ponte_atualizada {
            "🎮 Punição para o jogo atualizada com o ID e o motivo novos.".to_owned()
        } else {
            String::new()
        },
        if erros.is_empty() {
            String::new()
        } else {
            format!("Detalhes: {}", erros.join("; "))
        },
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let embed = json!({
        "title": if tudo { "✅ Denúncia corrigida" } else { "⚠️ Correção salva com ressalvas" },
        "description": linhas.join("\n"),
        "color": if tudo { 0x27_ae_60 } else { 0xe6_7e_22 },
    });
    responder_e_apagar(ctx, &r, &m.token, json!({ "embeds": [embed] })).await;
}

// ---------- Avaliação do atendimento ----------

pub fn rotulo_da_nota(n: u8) -> &'static str {
    match n {
        9.. => "Excelente",
        7..=8 => "Bom",
        5..=6 => "Regular",
        3..=4 => "Ruim",
        _ => "Pessimo",
    }
}

fn emoji_da_nota(n: u8) -> &'static str {
    match n {
        9.. => "🌟",
        7..=8 => "✅",
        5..=6 => "⚠️",
        _ => "❌",
    }
}

fn cor_da_nota(n: u8) -> u32 {
    match n {
        8.. => 0x00_b8_94,
        5..=7 => 0xfd_cb_6e,
        _ => 0xd6_30_31,
    }
}

pub fn estrelas(n: u8) -> String {
    let n = usize::from(n.min(10));
    format!("{}{}", "⭐".repeat(n), "◦".repeat(10 - n))
}

async fn abrir_avaliacao(ctx: &Context, c: &ComponentInteraction, denuncia: &str, nota: &str) {
    let modal = json!({
        "type": 9,
        "data": {
            "custom_id": format!("{PREFIXO_MODAL_AVALIACAO}{denuncia}:{nota}"),
            "title": "📝 Avaliação do Atendimento",
            "components": [{ "type": 1, "components": [{
                "type": 4, "custom_id": "comentario", "label": "Deixe um comentário (opcional)",
                "placeholder": "Ex: Atendimento rápido e eficiente...", "style": 2, "required": false, "max_length": 300
            }]}]
        }
    });
    if let Err(erro) = ctx
        .http
        .create_interaction_response(c.id, &c.token, &modal, vec![])
        .await
    {
        tracing::error!(%erro, "erro no feedback select");
        let _ = ctx
            .http
            .create_interaction_response(c.id, &c.token, &json!({ "type": 4, "data": { "content": "❌ Erro ao processar feedback.", "flags": 64 } }), vec![])
            .await;
    }
}

/// Embed da avaliação no canal de log ou na DM do staff (`criarEmbedFeedback`).
fn embed_da_avaliacao(
    nota: u8,
    comentario: &str,
    denunciante: &str,
    staff: Option<&str>,
    codigo: &str,
    url: &str,
    dm: bool,
) -> CreateEmbed {
    let descricao = if dm {
        "> 📋 Uma denúncia que você atendeu foi avaliada pelo denunciante."
    } else {
        "> 📋 Registro de avaliação pós-atendimento."
    };
    let traco = "―".repeat(20);
    CreateEmbed::new()
        .colour(cor_da_nota(nota))
        .title(format!("{}  Avaliação de Atendimento", emoji_da_nota(nota)))
        .description(format!("{descricao}\n\u{200B}"))
        .field("🔑  Código", format!("```{codigo}```"), true)
        .field("👤  Denunciante", format!("<@{denunciante}>"), true)
        .field(
            "🛡️  Staff",
            staff.map_or("`Não registrado`".to_owned(), |s| format!("<@{s}>")),
            true,
        )
        .field("\u{200B}", traco.clone(), false)
        .field(
            format!("⭐  Nota — {nota}/10 — {}", rotulo_da_nota(nota)),
            estrelas(nota),
            false,
        )
        .field(
            "💬  Comentário",
            if comentario.is_empty() {
                "*Nenhum comentário fornecido.*".to_owned()
            } else {
                format!("```{comentario}```")
            },
            false,
        )
        .field("\u{200B}", traco, false)
        .field(
            "🔗  Denúncia",
            format!("[📌 Clique aqui para acessar a thread]({url})"),
            false,
        )
        .footer(CreateEmbedFooter::new(format!(
            "Sistema de Feedback • {}",
            crate::util::data_hora_brasilia(std::time::SystemTime::now())
        )))
        .timestamp(Timestamp::now())
}

async fn salvar_avaliacao(ctx: &Context, dados: &Dados, m: &ModalInteraction, resto: &str) {
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    r.adiar().await;
    let mut partes = resto.split(':');
    let (Some(den), Some(nota)) = (partes.next(), partes.next()) else {
        return;
    };
    let nota: u8 = nota.parse().unwrap_or(0).min(10);
    let comentario = campo_do_modal(m, "comentario");
    avaliar(ctx, dados, &r, m.user.id.get(), den, nota, comentario).await;
}

/// Avaliação pelo site (`registrarFeedback`): `Ok(())` registrada; `Err` com a resposta.
pub async fn avaliar_pelo_site(
    ctx: &Context,
    dados: &Dados,
    user: u64,
    denuncia_id: &str,
    nota: u8,
    comentario: String,
) -> Result<(), String> {
    let r = Resposta::do_site(ctx.http.clone());
    avaliar(ctx, dados, &r, user, denuncia_id, nota, comentario).await;
    match r.respostas().into_iter().find(|t| t.starts_with('❌')) {
        Some(erro) => Err(erro),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_lines, reason = "o fluxo do Node em ordem")]
async fn avaliar(
    ctx: &Context,
    dados: &Dados,
    r: &Resposta,
    user: u64,
    den: &str,
    nota: u8,
    comentario: String,
) {
    let col = dados.banco.denuncias();
    let Ok(id) = ObjectId::parse_str(den) else {
        r.dizer("❌ Denúncia não encontrada.").await;
        return;
    };
    let Some(d) = col.find_one(doc! { "_id": id }).await.ok().flatten() else {
        r.dizer("❌ Denúncia não encontrada.").await;
        return;
    };
    if d.get_bool("feedbackEnviado").unwrap_or(false) {
        r.dizer("❌ Você já avaliou esta denúncia.").await;
        return;
    }
    if user.to_string() != texto(&d, "criadoPor") {
        r.dizer("❌ Apenas o denunciante pode enviar feedback.")
            .await;
        return;
    }
    let staff = Some(texto(&d, "staffId"))
        .filter(|s| !s.is_empty())
        .or_else(|| Some(texto(&d, "claimedBy")).filter(|s| !s.is_empty()));
    let marcada = col
        .find_one_and_update(
            doc! { "_id": id, "feedbackEnviado": { "$ne": true } },
            doc! { "$set": {
                "feedbackEnviado": true, "feedbackNota": i32::from(nota), "feedbackComentario": &comentario,
                "feedbackStaffId": staff.clone().map_or(Bson::Null, Bson::String), "feedbackEm": DateTime::now(),
                "updatedAt": DateTime::now(),
            } },
        )
        .return_document(ReturnDocument::After)
        .await;
    match marcada {
        Ok(Some(_)) => {}
        Ok(None) => {
            r.dizer("❌ Você já avaliou esta denúncia.").await;
            return;
        }
        Err(erro) => {
            tracing::error!(%erro, "erro no modal de feedback");
            r.dizer("❌ Erro ao enviar feedback.").await;
            return;
        }
    }
    let guild = texto(&d, "guildId");
    if let Some(s) = &staff
        && let Some(perfis) = dados.banco.secundaria("staffprofiles")
        && let Err(erro) = perfis
            .update_one(
                doc! { "guildId": &guild, "userId": s },
                doc! {
                    "$inc": { "feedback.count": 1, "feedback.soma": i32::from(nota) },
                    "$set": { "feedback.ultimaNota": i32::from(nota), "feedback.ultimoEm": DateTime::now() },
                },
            )
            .upsert(true)
            .await
    {
        tracing::error!(%erro, "falha ao atualizar o perfil do staff");
    }
    let codigo = uuid::Uuid::new_v4()
        .to_string()
        .split('-')
        .next()
        .unwrap_or_default()
        .to_uppercase();
    let url = link_da_denuncia(&d);
    let config = guild.parse::<u64>().ok();
    let config = match config {
        Some(g) => dados.banco.config_do_servidor(g).await.ok().flatten(),
        None => None,
    };
    let denunciante = texto(&d, "criadoPor");
    if let Some(log) = config.as_ref().and_then(|c| c.canais.log) {
        let e = embed_da_avaliacao(
            nota,
            &comentario,
            &denunciante,
            staff.as_deref(),
            &codigo,
            &url,
            false,
        );
        if let Err(erro) = ChannelId::new(log)
            .send_message(ctx, CreateMessage::new().embed(e))
            .await
        {
            tracing::error!(%erro, "falha ao enviar no canal de log");
        }
    }
    if let Some(s) = staff.as_deref().and_then(|s| s.parse::<u64>().ok())
        && avisos_extras()
        && !dados.dms.pausada()
    {
        let e = embed_da_avaliacao(
            nota,
            &comentario,
            &denunciante,
            staff.as_deref(),
            &codigo,
            &url,
            true,
        );
        let enviado = async {
            let canal = UserId::new(s).create_dm_channel(ctx).await?;
            canal
                .id
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content("📬 **Voce recebeu uma avaliacao pela denuncia que atendeu!**")
                        .embed(e),
                )
                .await
        }
        .await;
        if let Err(erro) = enviado {
            let cod = match &erro {
                serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(x)) => {
                    Some(x.error.code)
                }
                _ => None,
            };
            if !dados.dms.registrar_erro(cod)
                && !cod.is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c))
            {
                tracing::warn!(%erro, "DM de avaliação não enviada para a staff");
            }
        }
    }
    // Tira o menu do tópico.
    if let Ok(t) = texto(&d, "threadId").parse::<u64>() {
        let menu = format!("{PREFIXO_MENU_AVALIACAO}{den}");
        if let Ok(msgs) = ChannelId::new(t)
            .messages(&ctx.http, GetMessages::new().limit(50))
            .await
        {
            for x in msgs.iter().filter(|x| {
                x.components.iter().any(|l| l.components.iter().any(|c| matches!(c, ActionRowComponent::SelectMenu(s) if s.custom_id.as_deref() == Some(menu.as_str()))))
            }) {
                let _ = ChannelId::new(t).delete_message(&ctx.http, x.id).await;
            }
        }
    }
    let confirmacao = json!({
        "color": cor_da_nota(nota),
        "title": format!("{}  Feedback Enviado com Sucesso!", emoji_da_nota(nota)),
        "description": "> Obrigado por avaliar o atendimento. Sua opinião é muito importante!\n\u{200B}",
        "fields": [
            { "name": "⭐  Sua Avaliação", "value": format!("{}\n`{nota}/10 — {}`", estrelas(nota), rotulo_da_nota(nota)), "inline": false },
            { "name": "💬  Comentário", "value": if comentario.is_empty() { "*Nenhum comentário fornecido.*".to_owned() } else { format!("```{comentario}```") }, "inline": false },
            { "name": "🔑  Código de Registro", "value": format!("`{codigo}`"), "inline": true }
        ],
        "footer": { "text": "Apenas você pode ver esta mensagem." },
        "timestamp": Timestamp::now().to_string(),
    });
    r.corpo(json!({ "embeds": [confirmacao] })).await;
}

// ---------- Abrir Ticket ----------

static ULTIMO_PEDIDO: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `montarInfo`.
pub fn info_do_ticket(d: &Document) -> String {
    let mut motivo = texto(d, "motivo").trim().to_owned();
    if motivo.is_empty() {
        motivo = "Não informado".into();
    }
    if motivo.encode_utf16().count() > MOTIVO_MAX {
        let mut n = 0;
        motivo = motivo
            .chars()
            .take_while(|c| {
                n += c.len_utf16();
                n < MOTIVO_MAX
            })
            .collect::<String>()
            + "…";
    }
    format!(
        "📌 **Denúncia:** {}\n📝 **Motivo:** {motivo}",
        link_da_denuncia(d)
    )
}

/// `lerResposta`: a resposta do bot de tickets a este pedido.
pub fn ler_resposta(
    conteudo: &str,
    autor_bot: bool,
    autor: u64,
    eu: u64,
    pedido: &str,
) -> Option<Value> {
    if !autor_bot || autor == eu {
        return None;
    }
    let v: Value = serde_json::from_str(conteudo).ok()?;
    (v.get("pedido").and_then(Value::as_str) == Some(pedido)).then_some(v)
}

async fn abrir_ticket(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let Some(guild) = c.guild_id else { return };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    let config = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten();
    let Some(ponte) = config.as_ref().and_then(|c| c.canais.ponte_tickets) else {
        r.dizer("❌ A ponte com o bot de tickets não está configurada.")
            .await;
        return;
    };
    if !config.as_ref().is_some_and(|c| c.botao_ticket_revisao) {
        r.dizer("❌ A abertura de ticket pela denúncia está desativada.")
            .await;
        return;
    }
    let user = c.user.id.get();
    let ultimo = ULTIMO_PEDIDO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&user)
        .copied();
    if let Some(t) = ultimo {
        let passou = t.elapsed().as_millis();
        if passou < ESPERA_TICKET_MS {
            r.dizer(&format!(
                "⏳ Aguarde {}s para pedir outro ticket.",
                (ESPERA_TICKET_MS - passou).div_ceil(1000)
            ))
            .await;
            return;
        }
    }
    r.adiar().await;
    let d = dados
        .banco
        .denuncias()
        .find_one(doc! { "threadId": c.channel_id.to_string() })
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        r.dizer("❌ Não encontrei a denúncia deste tópico.").await;
        return;
    };
    let canal = ChannelId::new(ponte);
    if !matches!(canal.to_channel(ctx).await, Ok(serenity::Channel::Guild(g)) if g.is_text_based())
    {
        tracing::warn!(canal = ponte, "canal ponte de tickets não encontrado");
        r.dizer("❌ Não encontrei o canal ponte com o bot de tickets. Avise a staff.")
            .await;
        return;
    }
    ULTIMO_PEDIDO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(user, Instant::now());
    let esquecer = || {
        ULTIMO_PEDIDO
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&user);
    };
    let pedido = uuid::Uuid::new_v4().to_string();
    let eu = ctx.cache.current_user().id.get();
    // O coletor começa antes do envio para não perder uma resposta rápida.
    let p = pedido.clone();
    let espera = MessageCollector::new(ctx)
        .channel_id(canal)
        .timeout(RESPOSTA_TICKET)
        .filter(move |m| {
            ler_resposta(&m.content, m.author.bot, m.author.id.get(), eu, &p).is_some()
        })
        .next();
    let corpo = json!({
        "tipo_msg": "pedido_ticket", "pedido": &pedido, "guild_id": guild.to_string(),
        "user_id": user.to_string(), "tipo": "revisao_denuncia", "info": info_do_ticket(&d),
    });
    let espera = tokio::spawn(espera);
    if let Err(erro) = canal
        .send_message(
            ctx,
            CreateMessage::new()
                .content(corpo.to_string())
                .allowed_mentions(serenity::CreateAllowedMentions::new()),
        )
        .await
    {
        espera.abort();
        esquecer();
        tracing::warn!(%erro, "falha ao pedir ticket no canal ponte");
        r.dizer("❌ Não consegui enviar o pedido ao bot de tickets. Confira as permissões do Althea no canal ponte.").await;
        return;
    }
    let resposta = espera
        .await
        .ok()
        .flatten()
        .and_then(|m| ler_resposta(&m.content, m.author.bot, m.author.id.get(), eu, &pedido));
    let Some(resposta) = resposta else {
        esquecer();
        r.dizer("❌ O bot de tickets não respondeu. Ele pode estar fora do ar; tente de novo em instantes.").await;
        return;
    };
    let ok = resposta.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok
        && let Some(url) = resposta
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
    {
        let ticket = resposta
            .get("ticket_id")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty());
        r.corpo(json!({
            "content": format!("✅ Ticket{} aberto com o link e o motivo desta denúncia.", ticket.map_or(String::new(), |t| format!(" **{t}**"))),
            "components": [{ "type": 1, "components": [{ "type": 2, "style": 5, "label": "Ir para o Ticket", "emoji": { "name": "🎫" }, "url": url }] }],
        }))
        .await;
        return;
    }
    let erro = resposta
        .get("erro")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .unwrap_or("❌ O bot de tickets recusou o pedido.");
    r.dizer(&cortar_2000(erro.to_owned())).await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn linhas_da_correcao_iguais_ao_node() {
        assert_eq!(linhas_de_baixo("a\nb\nc"), "\nb\nc");
        assert_eq!(linhas_de_baixo("a"), "");
        assert_eq!(
            depois_do_link("➱ x Link: ||https://a/b|| 12/12 por <@1>\nz"),
            " 12/12 por <@1>"
        );
        assert_eq!(depois_do_link("➱ x Link: https://a"), "");
    }

    #[test]
    fn avaliacao() {
        assert_eq!(estrelas(3), "⭐⭐⭐◦◦◦◦◦◦◦");
        assert_eq!(rotulo_da_nota(10), "Excelente");
        assert_eq!(rotulo_da_nota(2), "Pessimo");
        assert_eq!(cor_da_nota(7), 0xfd_cb_6e);
    }

    #[test]
    fn ticket() {
        let d = doc! { "guildId": "1", "channelId": "2", "messageId": "3", "motivo": "" };
        assert_eq!(
            info_do_ticket(&d),
            "📌 **Denúncia:** https://discord.com/channels/1/2/3\n📝 **Motivo:** Não informado"
        );
        let longo =
            doc! { "guildId": "1", "channelId": "2", "messageId": "3", "motivo": "a".repeat(1000) };
        assert!(info_do_ticket(&longo).ends_with(&format!("{}…", "a".repeat(899))));
        assert!(ler_resposta(r#"{"pedido":"x","ok":true}"#, true, 5, 9, "x").is_some());
        assert!(ler_resposta(r#"{"pedido":"x"}"#, true, 9, 9, "x").is_none());
        assert!(ler_resposta(r#"{"pedido":"y"}"#, true, 5, 9, "x").is_none());
        assert!(ler_resposta("oi", true, 5, 9, "x").is_none());
    }

    #[test]
    fn formulario_de_correcao_preenchido() {
        let d =
            doc! { "messageId": "7", "acusado": "55", "motivo": "dm", "dataPunicao": "01/01/2026" };
        let f = formulario_de_correcao(&d);
        assert_eq!(f["data"]["custom_id"], "corrigir_modal_aceite_7");
        assert_eq!(f["data"]["components"][0]["components"][0]["value"], "55");
        assert_eq!(f["data"]["components"][1]["components"][0]["value"], "dm");
    }
}
