//! Porta (em partes) de `Handlers/messageEvents.js`, na mesma ordem do Node.
//!
//! Feito: strikes (link, emoji/figurinha/GIF, palavra ou marcação) ao enviar e ao editar.
//! Falta (etapa 6): registrar a mensagem da denúncia e os espelhos, copiar do tópico
//! público, "recusado" por mensagem, tópico restrito, vídeo do YouTube e o
//! `messageDelete`.

use poise::serenity_prelude as serenity;
use serenity::{Context, Message, MessageUpdateEvent};

use crate::estado::Dados;
use crate::strikes;

/// `messageCreate`.
pub async fn criada(ctx: &Context, dados: &Dados, m: &Message) {
    let Some(guild) = m.guild_id else { return };
    let Some(config) = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    // Etapa 6: registrar a mensagem da denúncia, espelhos e tópico público.
    if m.author.bot {
        return;
    }
    // Etapa 6: "recusado" por mensagem e tópico restrito ao denunciante e acusados.
    if strikes::pode_falar_sem_bloqueio(ctx, dados, m, &config).await {
        return;
    }
    strikes::conferir(ctx, dados, m, &config).await;
    // Etapa 6: vídeo do YouTube no tópico. Os comandos com "!" ficam com o poise.
}

/// `messageUpdate` (a parte do `verificaEdicao`).
pub async fn editada(
    ctx: &Context,
    dados: &Dados,
    antiga: Option<&Message>,
    nova: Option<&Message>,
    evento: &MessageUpdateEvent,
) {
    let Some(guild) = evento.guild_id else { return };
    // Etapa 6: atualizar a mensagem da denúncia e os espelhos.
    let Some(conteudo) = evento.content.as_deref() else {
        return;
    };
    if evento.author.as_ref().is_some_and(|a| a.bot) {
        return;
    }
    if antiga.is_some_and(|a| a.content == conteudo) {
        return;
    }
    let m = match nova {
        Some(m) => m.clone(),
        None => match evento.channel_id.message(&ctx.http, evento.id).await {
            Ok(m) => m,
            Err(_) => return,
        },
    };
    if m.author.bot {
        return;
    }
    let Some(config) = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    if strikes::pode_falar_sem_bloqueio(ctx, dados, &m, &config).await {
        return;
    }
    strikes::conferir(ctx, dados, &m, &config).await;
}
