//! Porta de `commands/denuncia.js`: `/denuncia` (mensagem do sistema de denúncias no canal),
//! os botões da mensagem (Denúncia PC, Denúncia Mobile, Minhas Denúncias), "Entrar no tópico"
//! e a consulta de denúncias por ID.
//!
//! O envio do formulário (criar a denúncia e o tópico) vem na etapa 3b (MIGRACAO.md).

use std::time::{Duration, SystemTime};

use althea_mongo::bson::{Bson, Document};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{
    ActionRowComponent, ButtonStyle, ChannelId, ComponentInteraction, Context, CreateActionRow,
    CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditInteractionResponse, EditMessage,
    EditThread, GetMessages, Message, ModalInteraction, RoleId, Timestamp,
};

use crate::estado::{Contexto, Dados, Erro};
use crate::servidor::ConfigServidor;
use crate::util::{extrair_conta_do_nickname, hora_brasilia};

/// Títulos das duas versões da mensagem do canal (para achar a mensagem e editar).
pub const TITULO_ABERTO: &str = "🚨 Sistema de Denúncias";
pub const TITULO_MANUTENCAO: &str = "🛠️ Sistema de Denúncias em Manutenção";

/// customIds dos botões tratados aqui (os com dados no fim, como `entrar_topico:ID`, à parte).
pub const BOTOES: [&str; 5] = [
    "denuncia_pc",
    "denuncia_mobile",
    "minhas_denuncias",
    "entrar_topico",
    "consulta_denuncias_id",
];
pub const PREFIXO_ENTRAR: &str = "entrar_topico:";
pub const MODAL_CONSULTA: &str = "consulta_denuncias_modal";

/// O botão com o customId é deste módulo?
pub fn e_botao(custom_id: &str) -> bool {
    BOTOES.contains(&custom_id) || custom_id.starts_with(PREFIXO_ENTRAR)
}

// ---------- mensagem do canal ----------

/// Botões da mensagem do canal. Com o site ligado, "Minhas Denúncias" abre a lista no site.
pub fn botoes_da_mensagem(site_url: Option<&str>) -> CreateActionRow {
    let minhas = match site_url {
        Some(url) => CreateButton::new_link(url)
            .label("Minhas Denúncias")
            .emoji('📂'),
        None => CreateButton::new("minhas_denuncias")
            .label("Minhas Denúncias")
            .emoji('📂')
            .style(ButtonStyle::Secondary),
    };
    CreateActionRow::Buttons(vec![
        CreateButton::new("denuncia_pc")
            .label("Denúncia PC")
            .emoji('🖥')
            .style(ButtonStyle::Primary),
        CreateButton::new("denuncia_mobile")
            .label("Denúncia Mobile")
            .emoji('📱')
            .style(ButtonStyle::Success),
        minhas,
    ])
}

/// Texto da mensagem aberta (igual ao Node, com a parte do site só quando há site).
pub fn descricao_aberta(site_url: Option<&str>, hora: &str) -> String {
    let mut linhas: Vec<String> = [
        "### Faça sua Denúncia",
        "Para realizar a sua denúncia, você deverá apertar no botão abaixo de acordo com o seu dispositivo, lembrando que:",
        "",
        "• É obrigatório estar com o Discord autenticado com o jogo",
        "• Após o envio da Denúncia, você **NÃO** poderá apagar",
        "• Caso seja constatado que foi apagada alguma prova, você poderá tomar punição",
        "• O mau uso das denúncias resultará em punição",
        "",
        "### Regras do Tópico:",
        "• O tópico é exclusivo para denúncia e contra-prova",
        "• Conversas paralelas resultarão em punição",
        "• Apagar mensagens ou provas resultará em punição",
        "• Todas as mensagens apagadas serão registradas",
        "",
        "### Sobre as Provas em Vídeo:",
        "• É recomendado enviar vídeos pelo YouTube",
        "• O vídeo deve mostrar claramente a infração",
        "• Você pode deixar o vídeo como \"não listado\"",
        "• Links de outros sites podem não funcionar",
        "",
        "### Como enviar provas:",
        "**Opção 1 - No formulário:**",
        "1. Faça upload do vídeo no YouTube",
        "2. Copie o link do vídeo",
        "3. Cole o link no campo \"Provas\" da denúncia",
        "**Opção 2 - No tópico:**",
        "1. Envie sua denúncia normalmente",
        "2. Aguarde o tópico ser criado",
        "3. Envie suas provas (vídeos/imagens) diretamente no tópico",
        "",
        "### Tutorial:",
        "Confira nosso tutorial detalhado aqui: https://www.instagram.com/p/DPcEkcHlHDe/",
        "",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    if let Some(url) = site_url {
        linhas.push("### Também pelo site:".into());
        linhas.push(format!(
            "Você pode abrir a denúncia, enviar as provas e acompanhar cada etapa pelo navegador, sem precisar ficar no Discord: {url}"
        ));
        linhas.push("• Entre com a mesma conta do Discord que você usa aqui".into());
        linhas.push("• Tudo o que você envia pelo site aparece no tópico, e vice-versa".into());
        linhas.push(String::new());
    }
    linhas.push(format!("📍 **Horário de Brasília:** `{hora}`"));
    linhas.join("\n")
}

pub const DESCRICAO_MANUTENCAO: &str = "O sistema de denúncias está temporariamente indisponível para manutenção.\n\nA equipe está realizando ajustes para melhorar a estabilidade, a segurança e o armazenamento das denúncias.\n\n📌 **Durante a manutenção:**\n• Novas denúncias não poderão ser enviadas.\n• Denúncias já abertas continuam preservadas.\n• As provas e mensagens existentes permanecem armazenadas.\n\nAguarde a liberação do sistema e tente novamente mais tarde.";

pub fn embed_da_mensagem(
    config: &ConfigServidor,
    nome_servidor: &str,
    site_url: Option<&str>,
) -> CreateEmbed {
    if config.manutencao_denuncia {
        CreateEmbed::new()
            .colour(0xF0_A5_00)
            .title(TITULO_MANUTENCAO)
            .description(DESCRICAO_MANUTENCAO)
            .footer(CreateEmbedFooter::new(format!(
                "{nome_servidor} • Sistema Althea"
            )))
            .timestamp(Timestamp::now())
    } else {
        CreateEmbed::new()
            .colour(0xFF_00_00)
            .title(TITULO_ABERTO)
            .description(descricao_aberta(
                site_url,
                &hora_brasilia(SystemTime::now()),
            ))
            .footer(CreateEmbedFooter::new("Brasil RolePlay"))
    }
}

/// Publica ou edita a mensagem do sistema de denúncias no canal configurado
/// (`atualizarMensagemDenuncia`). `None`: canal não configurado ou sem acesso.
pub async fn atualizar_mensagem_denuncia(
    ctx: &Context,
    dados: &Dados,
    nome_servidor: &str,
    config: &ConfigServidor,
) -> Result<Option<Message>, Erro> {
    let Some(canal) = config.canais.canal_denuncia.map(ChannelId::new) else {
        return Ok(None);
    };
    if canal.to_channel(ctx).await.is_err() {
        return Ok(None);
    }
    let site = dados.site_url.as_deref();
    let embed = embed_da_mensagem(config, nome_servidor, site);
    let componentes = if config.manutencao_denuncia {
        vec![]
    } else {
        vec![botoes_da_mensagem(site)]
    };
    let eu = ctx.cache.current_user().id;
    let existente = canal
        .messages(&ctx.http, GetMessages::new().limit(50))
        .await
        .ok()
        .and_then(|msgs| {
            msgs.into_iter().find(|m| {
                m.author.id == eu
                    && m.embeds
                        .first()
                        .and_then(|e| e.title.as_deref())
                        .is_some_and(|t| t == TITULO_ABERTO || t == TITULO_MANUTENCAO)
            })
        });
    let mensagem = match existente {
        Some(mut m) => {
            m.edit(ctx, EditMessage::new().embed(embed).components(componentes))
                .await?;
            m
        }
        None => {
            canal
                .send_message(
                    ctx,
                    CreateMessage::new().embed(embed).components(componentes),
                )
                .await?
        }
    };
    Ok(Some(mensagem))
}

// Também como `!denuncia` (como no Node: no `!`, só responde quando falta permissão).
/// Publica ou atualiza a mensagem do sistema de denúncias no canal configurado.
#[poise::command(slash_command, prefix_command, guild_only)]
pub async fn denuncia(ctx: Contexto<'_>) -> Result<(), Erro> {
    let prefixo = matches!(ctx, poise::Context::Prefix(_));
    if !prefixo {
        ctx.defer_ephemeral().await?;
    }
    let dados = ctx.data();
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let resposta = match dados.banco.config_do_servidor(guild_id.get()).await {
        Ok(None) if prefixo => return Ok(()),
        Ok(None) => "⚠️ Configure o servidor primeiro com `/painel`.".to_owned(),
        Err(erro) => {
            tracing::error!(%erro, "erro no /denuncia");
            if prefixo {
                return Ok(());
            }
            "❌ Não foi possível atualizar a mensagem de denúncias.".to_owned()
        }
        Ok(Some(config)) => {
            let tem_cargo = match (config.cargos.responsavel_admin, ctx.author_member().await) {
                (Some(cargo), Some(m)) => m.roles.contains(&RoleId::new(cargo)),
                _ => false,
            };
            let e_suporte = dados.suporte_bot_id == Some(ctx.author().id.get());
            if !tem_cargo && !e_suporte {
                "❌ Sem permissão.".to_owned()
            } else {
                let nome = ctx.guild().map(|g| g.name.clone()).unwrap_or_default();
                let r = atualizar_mensagem_denuncia(ctx.serenity_context(), dados, &nome, &config)
                    .await;
                if let Err(erro) = &r {
                    tracing::error!(%erro, "erro no /denuncia");
                }
                if prefixo {
                    return Ok(());
                }
                match r {
                    Ok(Some(m)) => format!(
                        "✅ Mensagem do sistema de denúncias atualizada em <#{}>.",
                        m.channel_id
                    ),
                    Ok(None) => "⚠️ O canal de denúncias não está configurado (ou o bot não tem acesso a ele). Ajuste em `/painel` > Canais externos.".to_owned(),
                    Err(_) => "❌ Não foi possível atualizar a mensagem de denúncias.".to_owned(),
                }
            }
        }
    };
    ctx.say(resposta).await?;
    Ok(())
}

// ---------- botões ----------

async fn responder_efemero(ctx: &Context, c: &ComponentInteraction, texto: impl Into<String>) {
    let _ = c
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(texto)
                    .ephemeral(true),
            ),
        )
        .await;
}

async fn adiar_efemero(ctx: &Context, c: &ComponentInteraction) -> Result<(), Erro> {
    c.create_response(
        &ctx.http,
        CreateInteractionResponse::Defer(CreateInteractionResponseMessage::new().ephemeral(true)),
    )
    .await?;
    Ok(())
}

async fn editar(ctx: &Context, c: &ComponentInteraction, r: EditInteractionResponse) {
    if let Err(erro) = c.edit_response(&ctx.http, r).await {
        tracing::warn!(%erro, "não foi possível editar a resposta");
    }
}

/// Tem o cargo? Usa os cargos que vieram na interação; sem eles, busca o membro.
async fn tem_cargo(ctx: &Context, c: &ComponentInteraction, cargo: u64) -> Result<bool, Erro> {
    if let Some(m) = &c.member {
        return Ok(m.roles.contains(&RoleId::new(cargo)));
    }
    let Some(guild) = c.guild_id else {
        return Ok(false);
    };
    let m = guild.member(ctx, c.user.id).await?;
    Ok(m.roles.contains(&RoleId::new(cargo)))
}

/// Trata os botões deste módulo.
pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) -> Result<(), Erro> {
    let id = c.data.custom_id.as_str();
    match id {
        "denuncia_pc" => por_plataforma(ctx, dados, c, Plataforma::Pc).await,
        "denuncia_mobile" => por_plataforma(ctx, dados, c, Plataforma::Mobile).await,
        // "Minhas Denúncias" e "consulta_denuncias_id" abrem a consulta por ID.
        "minhas_denuncias" | "consulta_denuncias_id" => abrir_consulta(ctx, c).await,
        _ if id == "entrar_topico" || id.starts_with(PREFIXO_ENTRAR) => {
            entrar_no_topico(ctx, dados, c).await
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plataforma {
    Pc,
    Mobile,
}

impl Plataforma {
    pub fn nome(self) -> &'static str {
        match self {
            Self::Pc => "PC",
            Self::Mobile => "Mobile",
        }
    }

    fn cargo(self, config: &ConfigServidor) -> Option<u64> {
        match self {
            Self::Pc => config.cargos.pc,
            Self::Mobile => config.cargos.permitido,
        }
    }

    pub fn id_do_modal(self) -> &'static str {
        match self {
            Self::Pc => "denuncia_pc_modal",
            Self::Mobile => "denuncia_mobile_modal",
        }
    }
}

async fn por_plataforma(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
    plataforma: Plataforma,
) -> Result<(), Erro> {
    let Some(guild) = c.guild_id else {
        responder_efemero(ctx, c, "❌ Este botão só pode ser usado em um servidor.").await;
        return Ok(());
    };
    // O Discord dá 3 s para abrir o formulário: com o banco lento, a config tem prazo.
    let config = match tokio::time::timeout(
        Duration::from_millis(1800),
        dados.banco.config_do_servidor(guild.get()),
    )
    .await
    {
        Err(_) => {
            responder_efemero(
                ctx,
                c,
                "⏳ O bot está demorando para responder agora. Tente de novo em alguns segundos.",
            )
            .await;
            return Ok(());
        }
        Ok(Ok(Some(config))) => config,
        Ok(_) => {
            responder_efemero(ctx, c, "⚠️ Este servidor ainda não tem configuração salva. Configure-o pelo `/painel` ou migre a configuração existente para o banco secundário.").await;
            return Ok(());
        }
    };
    let Some(cargo) = plataforma.cargo(&config) else {
        responder_efemero(
            ctx,
            c,
            format!(
                "⚠️ O cargo permitido para denúncias {} não está configurado. Ajuste-o pelo `/painel`.",
                plataforma.nome()
            ),
        )
        .await;
        return Ok(());
    };
    match tem_cargo(ctx, c, cargo).await {
        Err(erro) => {
            tracing::error!(%erro, plataforma = plataforma.nome(), "erro ao verificar o cargo para denúncia");
            responder_efemero(
                ctx,
                c,
                "❌ Não foi possível verificar seu cargo. Tente novamente.",
            )
            .await;
        }
        Ok(false) => {
            responder_efemero(
                ctx,
                c,
                format!(
                    "❌ Você não tem permissão para usar o botão de denúncia {}. É necessário o cargo <@&{cargo}>.",
                    plataforma.nome()
                ),
            )
            .await;
        }
        Ok(true) => abrir_formulario(ctx, dados, c, plataforma, guild.get()).await?,
    }
    Ok(())
}

/// Quanto ainda dá para gastar antes de abrir o formulário (3 s desde o clique; o Node usa 2,5).
fn tempo_que_sobra_ms(c: &ComponentInteraction) -> i64 {
    // Snowflake: milissegundos desde 2015-01-01 nos bits de cima.
    let criado = ((c.id.get() >> 22) + 1_420_070_400_000) as i64;
    let agora = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(criado);
    2500 - (agora - criado)
}

/// O formulário da denúncia em JSON: o serenity 0.12 não tem o campo de envio de arquivos
/// (Label + File Upload), que o Node usa.
pub fn formulario(plataforma: Plataforma, conta_salva: Option<&str>) -> Value {
    let (max_acusado, max_provas) = match plataforma {
        Plataforma::Pc => (70, 500),
        Plataforma::Mobile => (120, 1000),
    };
    let mut denunciante = json!({
        "type": 4, "custom_id": "denunciante_input", "label": "Denunciante (somente números)",
        "style": 1, "required": true, "placeholder": "Ex: 123456", "max_length": 15
    });
    if let Some(conta) = conta_salva
        .filter(|c| !c.is_empty() && c.len() <= 15 && c.bytes().all(|b| b.is_ascii_digit()))
    {
        denunciante["value"] = json!(conta);
    }
    let linha = |campo: Value| json!({ "type": 1, "components": [campo] });
    json!({
        "type": 9,
        "data": {
            "custom_id": plataforma.id_do_modal(),
            "title": format!("Formulário de Denúncia - {}", plataforma.nome()),
            "components": [
                linha(denunciante),
                linha(json!({ "type": 4, "custom_id": "acusado_input", "label": "ID do Acusado (use + para múltiplos)", "style": 1, "required": true, "max_length": max_acusado })),
                linha(json!({ "type": 4, "custom_id": "motivo_input", "label": "Motivo da Denúncia", "style": 2, "required": true, "max_length": 100 })),
                linha(json!({ "type": 4, "custom_id": "provas_input", "label": "Provas", "style": 2, "required": false, "max_length": max_provas })),
                {
                    "type": 18,
                    "label": "Vídeos / imagens (opcional)",
                    "description": "Até 10 arquivos — serão enviados no tópico da denúncia",
                    "component": { "type": 19, "custom_id": "anexos_input", "required": false, "min_values": 0, "max_values": 10 }
                }
            ]
        }
    })
}

async fn abrir_formulario(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
    plataforma: Plataforma,
    guild_id: u64,
) -> Result<(), Erro> {
    let apelido = c.member.as_ref().and_then(|m| m.nick.clone());
    let mut conta = extrair_conta_do_nickname(apelido.as_deref());
    if conta.is_none() {
        // Só o tempo que sobrar (até 1,5 s): o campo vem preenchido quando dá.
        let prazo = (tempo_que_sobra_ms(c) - 300).min(1500);
        if prazo > 0 {
            conta = tokio::time::timeout(
                Duration::from_millis(prazo as u64),
                dados.banco.conta_do_usuario(guild_id, c.user.id.get()),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        }
    }
    let modal = formulario(plataforma, conta.as_deref());
    if let Err(erro) = ctx
        .http
        .create_interaction_response(c.id, &c.token, &modal, vec![])
        .await
    {
        tracing::error!(%erro, plataforma = plataforma.nome(), "erro ao abrir o formulário");
    }
    Ok(())
}

async fn abrir_consulta(ctx: &Context, c: &ComponentInteraction) -> Result<(), Erro> {
    let modal = json!({
        "type": 9,
        "data": {
            "custom_id": MODAL_CONSULTA,
            "title": "🔍 Consultar Denúncias por ID",
            "components": [{ "type": 1, "components": [{
                "type": 4, "custom_id": "id_consulta_input",
                "label": "ID do Jogador/Denunciante (Separe com , ou +)",
                "style": 1, "placeholder": "Ex: 1921 ou ID Discord", "required": true, "max_length": 20
            }]}]
        }
    });
    if let Err(erro) = ctx
        .http
        .create_interaction_response(c.id, &c.token, &modal, vec![])
        .await
    {
        tracing::error!(%erro, "erro ao abrir modal de consulta");
    }
    Ok(())
}

/// Código de erro do Discord (10003 canal desconhecido, 50001 sem acesso...).
fn codigo_discord(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

async fn entrar_no_topico(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
) -> Result<(), Erro> {
    adiar_efemero(ctx, c).await?;
    let Some(guild) = c.guild_id else {
        return Ok(());
    };
    let config = dados
        .banco
        .config_do_servidor(guild.get())
        .await?
        .unwrap_or_default();
    let cargos: Vec<u64> = [config.cargos.administrador, config.cargos.responsavel_admin]
        .into_iter()
        .flatten()
        .collect();
    let mut autorizado = false;
    for cargo in cargos {
        if tem_cargo(ctx, c, cargo).await.unwrap_or(false) {
            autorizado = true;
            break;
        }
    }
    if !autorizado {
        editar(
            ctx,
            c,
            EditInteractionResponse::new().content(
                "🚫 Só quem tem o cargo de administrador ou de responsável pode entrar por aqui.",
            ),
        )
        .await;
        return Ok(());
    }
    // Botão com o ID do tópico (Log Admin, análise) ou sem ele (mensagem principal).
    let do_botao = c
        .data
        .custom_id
        .split(':')
        .nth(1)
        .and_then(|t| t.parse::<u64>().ok());
    let Some(topico) = dados
        .banco
        .topico_da_denuncia(guild.get(), do_botao, c.message.id.get())
        .await?
    else {
        editar(
            ctx,
            c,
            EditInteractionResponse::new().content("❌ Esta denúncia não tem tópico salvo no bot."),
        )
        .await;
        return Ok(());
    };
    let canal = ChannelId::new(topico);
    let arquivado = match canal.to_channel(ctx).await {
        Ok(serenity::Channel::Guild(g)) if g.thread_metadata.is_some() => {
            g.thread_metadata.is_some_and(|m| m.archived)
        }
        Ok(_) => {
            tracing::warn!(topico, "não é um tópico");
            editar(
                ctx,
                c,
                EditInteractionResponse::new().content("❌ Não encontrei o tópico desta denúncia."),
            )
            .await;
            return Ok(());
        }
        Err(erro) => {
            let texto = match codigo_discord(&erro) {
                Some(10003) => "❌ O tópico desta denúncia foi apagado no Discord.",
                Some(50001 | 50013) => {
                    "❌ O bot não tem acesso ao tópico desta denúncia. Dê a ele \"Ver canal\", \"Gerenciar tópicos\" e \"Enviar mensagens em tópicos\" no canal das denúncias."
                }
                _ => {
                    tracing::warn!(topico, %erro, "tópico não encontrado");
                    "❌ Não encontrei o tópico desta denúncia."
                }
            };
            editar(ctx, c, EditInteractionResponse::new().content(texto)).await;
            return Ok(());
        }
    };
    // Tópico arquivado não aceita membros novos: reabre antes.
    if arquivado {
        let _ = canal
            .edit_thread(&ctx.http, EditThread::new().archived(false))
            .await;
    }
    if let Err(erro) = canal.add_thread_member(&ctx.http, c.user.id).await {
        tracing::warn!(topico, usuario = %c.user.id, %erro, "não foi possível pôr no tópico");
        editar(ctx, c, EditInteractionResponse::new().content(
            "❌ O Discord não deixou pôr você no tópico. Confira se o bot tem permissão no canal.",
        ))
        .await;
        return Ok(());
    }
    // O bot não muda a tela de ninguém: o botão de link leva ao tópico com um clique.
    let url = format!("https://discord.com/channels/{guild}/{topico}");
    editar(
        ctx,
        c,
        EditInteractionResponse::new()
            .content(format!("✅ Você entrou no tópico: <#{topico}>"))
            .components(vec![CreateActionRow::Buttons(vec![
                CreateButton::new_link(url).label("Abrir tópico").emoji('➡'),
            ])]),
    )
    .await;
    Ok(())
}

// ---------- consulta por ID ----------

/// Separa os IDs digitados por espaço, `,`, `+` ou `|` (`handleConsultaModalSubmit`).
pub fn ids_da_consulta(bruto: &str) -> Vec<String> {
    bruto
        .split(|c: char| c.is_whitespace() || c == '+' || c == ',' || c == '|')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn texto(d: &Document, campo: &str) -> Option<String> {
    match d.get(campo) {
        Some(Bson::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// Os campos de cada denúncia na resposta da consulta (5 por embed, até 5 embeds).
pub fn embeds_da_consulta(denuncias: &[Document]) -> Vec<CreateEmbed> {
    let total = denuncias.len();
    denuncias
        .chunks(5)
        .take(5)
        .map(|pedaco| {
            let mut e = CreateEmbed::new()
                .colour(0x00_99_ff)
                .title(format!("🔎 Resultados da Consulta — Total: {total}"))
                .timestamp(Timestamp::now());
            for d in pedaco {
                let status = texto(d, "status").unwrap_or_default();
                let (emoji, nome) = match status.as_str() {
                    "aceita" => ("✅", "ACEITA"),
                    "recusada" => ("❌", "RECUSADA"),
                    _ => ("⏳", "PENDENTE / EM ANÁLISE"),
                };
                let motivo = match texto(d, "motivoAceite").filter(|m| status == "aceita" && !m.is_empty()) {
                    Some(m) => m,
                    None => texto(d, "motivo").filter(|m| !m.is_empty()).unwrap_or_else(|| "N/A".into()),
                };
                let motivo = if motivo.chars().count() > 150 {
                    format!("{}...", motivo.chars().take(150).collect::<String>())
                } else {
                    motivo
                };
                let id = d
                    .get_object_id("_id")
                    .map(|o| o.to_hex())
                    .unwrap_or_default();
                let link = format!(
                    "https://discord.com/channels/{}/{}/{}",
                    texto(d, "guildId").unwrap_or_default(),
                    texto(d, "channelId").unwrap_or_default(),
                    texto(d, "messageId").unwrap_or_default()
                );
                e = e.field(
                    format!("{emoji} Denuncia #{} [{nome}]", &id[..id.len().min(8)]),
                    format!(
                        "**Denunciante:** <@{}> (`{}`)\n**Acusado:** `{}`\n**Motivo:** {motivo}\n**Link:** [Ver Mensagem]({link})",
                        texto(d, "criadoPor").unwrap_or_default(),
                        texto(d, "denunciante").unwrap_or_else(|| "?".into()),
                        texto(d, "acusado").unwrap_or_else(|| "?".into()),
                    ),
                    false,
                );
            }
            e
        })
        .collect()
}

fn valor_do_campo(m: &ModalInteraction, campo: &str) -> Option<String> {
    m.data
        .components
        .iter()
        .flat_map(|linha| &linha.components)
        .find_map(|c| match c {
            ActionRowComponent::InputText(t) if t.custom_id == campo => t.value.clone(),
            _ => None,
        })
}

/// Envio do modal de consulta por ID.
pub async fn consulta(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    m.create_response(
        &ctx.http,
        CreateInteractionResponse::Defer(CreateInteractionResponseMessage::new().ephemeral(true)),
    )
    .await?;
    let ids = ids_da_consulta(
        valor_do_campo(m, "id_consulta_input")
            .unwrap_or_default()
            .trim(),
    );
    let resposta = if ids.is_empty() {
        EditInteractionResponse::new().content("❌ Forneça pelo menos um ID válido.")
    } else {
        let guild = m.guild_id.map(|g| g.get()).unwrap_or_default();
        match tokio::time::timeout(
            Duration::from_secs(10),
            dados.banco.consultar_denuncias(guild, &ids),
        )
        .await
        {
            Ok(Ok(lista)) if lista.is_empty() => EditInteractionResponse::new().content(format!(
                "✅ Nenhuma denúncia (pendente ou finalizada) encontrada para os IDs: `{}`.",
                ids.join(", ")
            )),
            Ok(Ok(lista)) => EditInteractionResponse::new().embeds(embeds_da_consulta(&lista)),
            Ok(Err(erro)) => {
                tracing::error!(%erro, "erro no modal de consulta");
                EditInteractionResponse::new().content("❌ Erro ao consultar o banco de dados.")
            }
            Err(_) => {
                tracing::error!("erro no modal de consulta: consulta expirou (timeout)");
                EditInteractionResponse::new().content("❌ Erro ao consultar o banco de dados.")
            }
        }
    };
    if let Err(erro) = m.edit_response(&ctx.http, resposta).await {
        tracing::error!(%erro, "não foi possível editar a resposta da consulta");
    }
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;
    use althea_mongo::bson::{DateTime, doc, oid::ObjectId};

    #[test]
    fn rotas_dos_botoes() {
        for id in [
            "denuncia_pc",
            "denuncia_mobile",
            "minhas_denuncias",
            "entrar_topico",
            "entrar_topico:123",
            "consulta_denuncias_id",
        ] {
            assert!(e_botao(id), "{id}");
        }
        assert!(!e_botao("reivindicar"));
    }

    #[test]
    fn descricao_com_e_sem_site() {
        let sem = descricao_aberta(None, "10:00:00");
        assert!(!sem.contains("Também pelo site"));
        assert!(sem.ends_with("📍 **Horário de Brasília:** `10:00:00`"));
        let com = descricao_aberta(Some("https://x.com"), "10:00:00");
        assert!(com.contains("sem precisar ficar no Discord: https://x.com"));
    }

    #[test]
    fn formulario_igual_ao_node() {
        let f = formulario(Plataforma::Pc, Some("1039"));
        assert_eq!(f["data"]["custom_id"], "denuncia_pc_modal");
        assert_eq!(f["data"]["title"], "Formulário de Denúncia - PC");
        let c = &f["data"]["components"];
        assert_eq!(c[0]["components"][0]["value"], "1039");
        assert_eq!(c[1]["components"][0]["max_length"], 70);
        assert_eq!(c[3]["components"][0]["max_length"], 500);
        assert_eq!(c[4]["component"]["custom_id"], "anexos_input");
        let f = formulario(Plataforma::Mobile, Some("12a"));
        assert!(
            f["data"]["components"][0]["components"][0]
                .get("value")
                .is_none()
        );
        assert_eq!(
            f["data"]["components"][1]["components"][0]["max_length"],
            120
        );
    }

    #[test]
    fn separa_ids_da_consulta() {
        assert_eq!(
            ids_da_consulta("1921 + 33,44 | 5"),
            ["1921", "33", "44", "5"]
        );
        assert!(ids_da_consulta("  ").is_empty());
    }

    #[test]
    fn embeds_da_consulta_no_maximo_5() {
        let id = ObjectId::new();
        let d = doc! {
            "_id": id, "status": "aceita", "motivoAceite": "x".repeat(200), "motivo": "m",
            "guildId": "1", "channelId": "2", "messageId": "3", "criadoPor": "9",
            "acusado": "55", "dataCriacao": DateTime::from_millis(5_000)
        };
        let lista: Vec<Document> = std::iter::repeat_n(d.clone(), 27).collect();
        assert_eq!(embeds_da_consulta(&lista).len(), 5);
    }
}
