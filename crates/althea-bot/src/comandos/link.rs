//! Porta de `commands/link.js`: `/link` abre um formulário para colar o link de um
//! tópico privado de denúncia (ou de uma mensagem dele). A resposta, que só quem usou
//! vê, traz o link da mensagem principal no canal e o botão de entrar no tópico.
//! Só administrador e responsável usam.

use std::sync::LazyLock;

use althea_mongo::bson::{Document, doc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serde_json::json;
use serenity::{
    ActionRowComponent, Context, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage, ModalInteraction,
};

use crate::estado::{Contexto, Dados, Erro};

pub const MODAL_LINK: &str = "link_modal";
const SEM_PERMISSAO: &str =
    "🚫 Só quem tem o cargo de administrador ou de responsável pode usar este comando.";

/// `lerLinkDoDiscord`: (servidor, canal ou tópico, mensagem).
pub fn ler_link(texto: &str) -> Option<(u64, u64, Option<u64>)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)https?://(?:(?:ptb|canary)\.)?discord(?:app)?\.com/channels/(\d{15,21})/(\d{15,21})(?:/(\d{15,21}))?")
            .expect("regex")
    });
    let c = RE.captures(texto)?;
    Some((
        c[1].parse().ok()?,
        c[2].parse().ok()?,
        c.get(3).and_then(|m| m.as_str().parse().ok()),
    ))
}

async fn pode_usar(dados: &Dados, guild: u64, cargos: &[u64]) -> bool {
    let Some(config) = dados.banco.config_do_servidor(guild).await.ok().flatten() else {
        return false;
    };
    [config.cargos.administrador, config.cargos.responsavel_admin]
        .into_iter()
        .flatten()
        .any(|c| cargos.contains(&c))
}

/// Acha a denúncia pelo tópico ou pela mensagem do link.
pub async fn achar(
    dados: &Dados,
    guild: u64,
    canal: u64,
    mensagem: Option<u64>,
) -> Result<Option<Document>, mongodb::error::Error> {
    let mut filtros = vec![doc! { "threadId": canal.to_string() }];
    if let Some(m) = mensagem {
        filtros.push(doc! { "messageId": m.to_string() });
    }
    dados
        .banco
        .denuncias()
        .find_one(doc! { "guildId": guild.to_string(), "$or": filtros })
        .projection(doc! { "guildId": 1, "channelId": 1, "messageId": 1, "threadId": 1, "acusado": 1, "status": 1 })
        .await
}

/// Texto da resposta (`handleLinkModal`).
pub fn texto(guild: u64, d: &Document) -> String {
    let s = |k: &str| d.get_str(k).ok().filter(|v| !v.is_empty());
    let principal = match (s("channelId"), s("messageId")) {
        (Some(c), Some(m)) => format!("https://discord.com/channels/{guild}/{c}/{m}"),
        _ => "indisponível".into(),
    };
    let mut linhas = vec![
        "🔗 **Denúncia encontrada**".to_owned(),
        format!("➱ **Mensagem principal**: {principal}"),
    ];
    if let Some(t) = s("threadId") {
        linhas.push(format!(
            "➱ **Tópico**: https://discord.com/channels/{guild}/{t}"
        ));
    }
    if let Some(a) = s("acusado") {
        linhas.push(format!("➱ **Acusado**: `{a}`"));
    }
    if let Some(st) = s("status") {
        linhas.push(format!("➱ **Status**: `{st}`"));
    }
    linhas.join("\n")
}

/// Pega o link de um tópico de denúncia e devolve o link da mensagem principal.
#[poise::command(slash_command, guild_only, rename = "link")]
pub async fn link(ctx: Contexto<'_>) -> Result<(), Erro> {
    let Some(guild) = ctx.guild_id() else {
        return Ok(());
    };
    let cargos: Vec<u64> = ctx
        .author_member()
        .await
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default();
    if !pode_usar(ctx.data(), guild.get(), &cargos).await {
        ctx.send(
            poise::CreateReply::default()
                .content(SEM_PERMISSAO)
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let corpo = json!({ "type": 9, "data": {
        "custom_id": MODAL_LINK,
        "title": "Achar denúncia pelo link",
        "components": [{ "type": 1, "components": [{
            "type": 4, "custom_id": "link", "label": "Link do tópico ou de uma mensagem dele",
            "placeholder": "https://discord.com/channels/...", "style": 1,
            "required": true, "max_length": 200
        }] }]
    } });
    ctx.http()
        .create_interaction_response(app.interaction.id, &app.interaction.token, &corpo, vec![])
        .await?;
    app.has_sent_initial_response
        .store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// `handleLinkModal`.
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    m.create_response(
        &ctx.http,
        CreateInteractionResponse::Defer(CreateInteractionResponseMessage::new().ephemeral(true)),
    )
    .await?;
    let responder = |texto: String| {
        m.create_followup(
            &ctx.http,
            CreateInteractionResponseFollowup::new()
                .content(texto)
                .ephemeral(true),
        )
    };
    let Some(guild) = m.guild_id else {
        return Ok(());
    };
    let cargos: Vec<u64> = m
        .member
        .as_ref()
        .map(|x| x.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default();
    if !pode_usar(dados, guild.get(), &cargos).await {
        responder(SEM_PERMISSAO.into()).await?;
        return Ok(());
    }
    let valor = m
        .data
        .components
        .iter()
        .flat_map(|r| r.components.iter())
        .find_map(|c| match c {
            ActionRowComponent::InputText(t) if t.custom_id == "link" => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default();
    let Some((g, canal, mensagem)) = ler_link(&valor) else {
        responder("❌ Link inválido. Cole o link do tópico ou de uma mensagem dele, como `https://discord.com/channels/...`.".into()).await?;
        return Ok(());
    };
    if g != guild.get() {
        responder("❌ Esse link é de outro servidor.".into()).await?;
        return Ok(());
    }
    let Some(d) = achar(dados, guild.get(), canal, mensagem).await? else {
        responder("❌ Não achei nenhuma denúncia com esse link.".into()).await?;
        return Ok(());
    };
    let mut resposta = CreateInteractionResponseFollowup::new()
        .content(texto(guild.get(), &d))
        .ephemeral(true)
        .allowed_mentions(CreateAllowedMentions::new());
    if let Some(t) = d
        .get_str("threadId")
        .ok()
        .and_then(|t| t.parse::<u64>().ok())
    {
        resposta = resposta.components(vec![super::denuncia_envio::botao_entrar_no_topico(t)]);
    }
    m.create_followup(&ctx.http, resposta).await?;
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_links() {
        let g = "123456789012345678";
        assert_eq!(
            ler_link(&format!(
                "https://discord.com/channels/{g}/223456789012345678"
            )),
            Some((123_456_789_012_345_678, 223_456_789_012_345_678, None))
        );
        assert_eq!(
            ler_link(&format!(
                "veja https://PTB.discordapp.com/channels/{g}/223456789012345678/323456789012345678 ok"
            )),
            Some((
                123_456_789_012_345_678,
                223_456_789_012_345_678,
                Some(323_456_789_012_345_678)
            ))
        );
        assert_eq!(ler_link("https://discord.com/channels/1/2"), None);
        assert_eq!(ler_link("nada"), None);
        let d = doc! { "channelId": "5", "messageId": "6", "threadId": "7", "acusado": "1039", "status": "pendente" };
        assert_eq!(
            texto(1, &d),
            "🔗 **Denúncia encontrada**\n➱ **Mensagem principal**: https://discord.com/channels/1/5/6\n➱ **Tópico**: https://discord.com/channels/1/7\n➱ **Acusado**: `1039`\n➱ **Status**: `pendente`"
        );
        assert_eq!(
            texto(1, &doc! {}),
            "🔗 **Denúncia encontrada**\n➱ **Mensagem principal**: indisponível"
        );
    }
}
