//! Porta de `handleDenunciaSubmit` (commands/denuncia.js): o envio do formulário de denúncia.
//! Confere os campos, cria o tópico (privado quando todos os acusados são conhecidos),
//! grava a denúncia, espelha nos canais de registro e armazém, reenvia os anexos, alerta
//! motivo crítico e denúncias em massa, avisa o acusado por DM e põe o aviso no fim do canal.

use std::time::{Duration, Instant, SystemTime};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use poise::serenity_prelude as serenity;
use serenity::{
    AutoArchiveDuration, ButtonStyle, ChannelId, ChannelType, Context, CreateActionRow,
    CreateAllowedMentions, CreateAttachment, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateMessage, CreateThread, GetMessages, Message, MessageId, PermissionOverwrite,
    PermissionOverwriteType, Permissions, RoleId, Timestamp, UserId,
};

use crate::comandos::denuncia::Plataforma;
use crate::estado::{Dados, Erro};
use crate::formulario::{Anexo, EnvioFormulario};
use crate::servidor::{ConfigServidor, tempo_restante};
use crate::util::{data_hora_brasilia, extrair_conta_do_nickname, hora_brasilia, marca_discord};
use crate::validacao;

/// Tópicos espelho arquivam depois de 1 hora parados (`ARQUIVAR_APOS_MINUTOS`).
const ESPELHO_ARQUIVA_MINUTOS: u16 = 60;
const BOTAO_ABRIR_TICKET: &str = "abrir_ticket_denuncia";

/// A plataforma do formulário pelo customId, se é um formulário de denúncia.
pub fn plataforma_do_formulario(custom_id: &str) -> Option<Plataforma> {
    match custom_id {
        "denuncia_pc_modal" => Some(Plataforma::Pc),
        "denuncia_mobile_modal" => Some(Plataforma::Mobile),
        _ => None,
    }
}

// ---------- botões e textos ----------

/// Primeira linha de botões do tópico (`createStatusButtons`).
pub fn botoes_de_status() -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new("reivindicar")
            .label("Reivindicar")
            .emoji('🤝')
            .style(ButtonStyle::Primary),
        CreateButton::new("analiser")
            .label("Analisar")
            .emoji('🔍')
            .style(ButtonStyle::Secondary),
        CreateButton::new("aceitar")
            .label("Aceitar")
            .emoji('✅')
            .style(ButtonStyle::Success),
        CreateButton::new("recusar")
            .label("Recusar")
            .emoji('❌')
            .style(ButtonStyle::Danger),
    ])
}

/// Segunda linha (`createStatusButtonsRow2`): "Abrir Ticket" só com a integração do bot de
/// tickets ligada.
pub fn botoes_de_status_2(config: &ConfigServidor) -> CreateActionRow {
    let mut botoes = vec![
        CreateButton::new("add_player")
            .label("Add Player")
            .emoji('➕')
            .style(ButtonStyle::Secondary),
        CreateButton::new("finalizar_denuncia")
            .label("Finalizar")
            .emoji('🔒')
            .style(ButtonStyle::Secondary),
    ];
    if config.canais.ponte_tickets.is_some() && config.botao_ticket_revisao {
        botoes.push(
            CreateButton::new(BOTAO_ABRIR_TICKET)
                .label("Abrir Ticket")
                .emoji('🎫')
                .style(ButtonStyle::Primary),
        );
    }
    CreateActionRow::Buttons(botoes)
}

/// "Entrar no tópico" com o ID do tópico (`botaoEntrarNoTopico`).
pub fn botao_entrar_no_topico(thread_id: u64) -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(format!("entrar_topico:{thread_id}"))
            .label("Entrar no tópico")
            .emoji('🔒')
            .style(ButtonStyle::Secondary),
    ])
}

pub struct Textos {
    /// Mensagem do canal (com o status).
    pub canal: String,
    /// Primeira mensagem do tópico (sem o status).
    pub topico: String,
}

pub fn textos(
    usuario: u64,
    denunciante: &str,
    acusado: &str,
    motivo: &str,
    provas: &str,
) -> Textos {
    let base = [
        format!("|| <@{usuario}> ||"),
        format!("➱ **Denunciante**: `{denunciante}`"),
        format!("➱ **Acusado**: {acusado}"),
        format!("➱ **Motivo**: `{motivo}`"),
        format!("➱ **Prova(s)**: {provas}"),
    ];
    Textos {
        canal: format!("{}\n➱ **Status**: `Pendente`", base.join("\n")),
        topico: base.join("\n"),
    }
}

/// Texto do canal com o link do tópico privado e a linha em branco (⠀) que separa uma
/// denúncia da outra.
pub fn texto_com_topico(texto_canal: &str, thread_id: u64) -> String {
    format!(
        "{}\n⠀",
        texto_canal.replacen(
            "➱ **Status**",
            &format!("➱ **Tópico**: <#{thread_id}>\n➱ **Status**"),
            1
        )
    )
}

/// `detectarMotivosCriticos` (utils/alertaMotivoCritico.js), sobre o texto sem acento.
pub fn motivos_criticos(motivo: &str) -> Vec<&'static str> {
    use std::sync::OnceLock;
    use unicode_normalization::UnicodeNormalization;
    static REGRAS: OnceLock<Vec<(&'static str, regex::Regex)>> = OnceLock::new();
    let regras = REGRAS.get_or_init(|| {
        [
            ("Zaralho", r"(?-u:\b)zaralho[A-Za-z0-9_]*"),
            ("Dark RP", r"(?-u:\b)dark\s*-?\s*rp(?-u:\b)"),
            ("Hack", r"(?-u:\b)hack[A-Za-z0-9_]*"),
            ("Mods proibidos", r"(?-u:\b)mods?\s+proibid[oa]s?(?-u:\b)"),
        ]
        .into_iter()
        .map(|(n, r)| (n, regex::Regex::new(r).expect("regex de motivo crítico")))
        .collect()
    });
    let texto: String = motivo
        .to_lowercase()
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    regras
        .iter()
        .filter(|(_, r)| r.is_match(&texto))
        .map(|(n, _)| *n)
        .collect()
}

/// Aviso fixo do fim do canal (`criarAvisoDenuncia`).
pub fn aviso_do_canal(canal_do_comando: u64) -> String {
    format!(
        "Brasil RolePlay • DENUNCIAS\n\n**Faça sua denúncia aqui** → <#{canal_do_comando}>\n\n📝 **COMO ENVIAR SUAS PROVAS:**\n\n**1. Através do YouTube (Recomendado):**\n   • Faça o upload do vídeo (pode ser como \"Não listado\").\n   • Utilize qualidade **720p** ou superior para melhor análise.\n   • Cole o link do vídeo no campo de provas do formulário.\n\n**2. Diretamente no Tópico:**\n   • Caso não consiga upar no YouTube, você pode enviar o arquivo de vídeo ou imagem **diretamente no tópico** que será aberto após o envio da denúncia.\n\n**3. Capturas de Tela (Prints):**\n   • Utilize imagens em tela cheia e com boa qualidade.\n   • É proibido o envio de prints cortadas ou editadas.\n\n❌ **SUA DENÚNCIA SERÁ RECUSADA SE CONTER:**\n• Vídeos com menos de 10 segundos (sem contexto da situação).\n• Arquivos que exijam download externo (.rar, .zip, .mp4 anexado).\n• Links de sites de hospedagem de arquivos desconhecidos.\n• Videos com mais de 48 horas apos ocorrido ( adm ao analisar ou recusar nao tem essa regra para setar essa punição).\n\n⚠️ **REGRAS E PUNIÇÕES:**\n• **PROVAS DELETADAS:** Apagar provas após o envio resultará em punição severa.\n• **TOPICO RESTRITO:** O canal é exclusivo para denúncia/contra-prova. Conversas desnecessárias ou \"farpas\" resultarão em **7 dias de castigo**.\n• **ATAQUES PESSOAIS:** Mute de 7 dias para qualquer desrespeito.\n• **DENÚNCIAS FALSAS:** Má fé ou provas forjadas resultarão em banimento grave.\n• **ANT-RP NA PROPRIA DENUNCIA:** Caso comenta ant-rp na denuncia sera punido de acordo com a gravidade.\n\n💡 **DICA:** Seja claro, objetivo e respeite os administradores. Aguarde o prazo de análise da nossa equipe.\n\n **Bom RP a todos** 🦊"
    )
}

/// Mensagem de sucesso para quem enviou.
pub fn confirmacao(hora: &str, link_no_site: Option<&str>, thread_id: u64) -> String {
    let mut l = vec![format!(
        "✅ Sua denúncia foi criada com sucesso às `{hora}`."
    )];
    if let Some(link) = link_no_site {
        l.push(String::new());
        l.push(format!("🌐 **Acompanhe pelo site:** {link}"));
    }
    l.extend(
        [
            "",
            "⚠️ **Atenção — leia antes de interagir no tópico:**",
            "• Utilize linguagem respeitosa. Xingamentos e palavras ofensivas resultarão em **punição imediata**.",
            "• Enviar **imagens ofensivas**, memes ou qualquer conteúdo por brincadeira dentro do tópico resultará em **banimento permanente do servidor**, sem direito a recurso.",
            "• O tópico é exclusivo para apresentação de provas e contra-provas. Mensagens fora desse contexto serão removidas e o responsável punido.",
            "",
        ]
        .map(str::to_owned),
    );
    l.push(format!("💬 **Tópico no Discord:** <#{thread_id}>"));
    l.join("\n")
}

/// DM para o acusado.
pub fn mensagem_ao_acusado(
    nome_servidor: &str,
    denunciante: &str,
    motivo: &str,
    provas: &str,
    link_topico: &str,
    link_no_site: Option<&str>,
) -> String {
    let mut l = vec![
        format!("⚠️ **Você foi denunciado no servidor {nome_servidor}!**"),
        String::new(),
        format!("**Denunciante:** {denunciante}"),
        format!("**Motivo:** {motivo}"),
        format!("**Provas:** {provas}"),
        String::new(),
        link_topico.to_owned(),
    ];
    if let Some(link) = link_no_site {
        l.push(format!("🌐 **Pelo site:** {link}"));
    }
    l.push(String::new());
    l.push("Se você acredita que esta denúncia é injusta, responda no tópico da denúncia (ou pelo site) com as contraprovas ou aguarde a análise da equipe.".into());
    l.join("\n")
}

/// O que conferir no formulário antes de criar qualquer coisa. `Err(texto)` é a resposta.
pub struct Campos {
    pub denunciante: String,
    pub acusado: String,
    pub motivo: String,
    pub provas: String,
    pub acusado_ids: Vec<String>,
}

/// As conferências síncronas de `handleDenunciaSubmit`, na mesma ordem.
pub fn conferir_campos(
    envio: &EnvioFormulario,
    conta_do_apelido: &str,
    guild_id: u64,
) -> Result<Campos, String> {
    let digitado = envio
        .campo("denunciante_input")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let denunciante = digitado.unwrap_or(conta_do_apelido).to_owned();
    if denunciante.is_empty() || !denunciante.bytes().all(|b| b.is_ascii_digit()) {
        return Err("❌ O campo **Denunciante** deve conter apenas números.".into());
    }
    if denunciante.len() > 15 {
        return Err("❌ O campo **Denunciante** deve ter no máximo 15 dígitos.".into());
    }
    if denunciante != conta_do_apelido {
        return Err(format!(
            "❌ O ID informado (`{denunciante}`) é diferente do ID presente no seu apelido do servidor (`{conta_do_apelido}`).\nUtilize o comando `/menu` dentro do jogo e altere o seu nick no Discord (exemplo: `foxy_apollyon 1039`) para que fiquem iguais, depois tente novamente."
        ));
    }
    let acusado = envio.campo("acusado_input").unwrap_or_default().to_owned();
    let motivo = envio.campo("motivo_input").unwrap_or_default().to_owned();
    let provas = envio
        .campo("provas_input")
        .filter(|p| !p.is_empty())
        .unwrap_or("Tópico")
        .to_owned();
    if !validacao::acusado_tem_so_caracteres_validos(&acusado) {
        return Err("❌ O campo **Acusado** só pode conter letras, números e o símbolo \"+\" para múltiplos IDs.".into());
    }
    if let Some(e) = validacao::validar_acusado_vazio(&acusado)
        .or_else(|| validacao::validar_motivo_tamanho(&motivo))
        .or_else(|| validacao::validar_motivo(&motivo))
    {
        return Err(e);
    }
    for (texto, nome) in [
        (&acusado, "Acusado"),
        (&motivo, "Motivo"),
        (&provas, "Provas"),
    ] {
        if let Some(e) = validacao::validar_conteudo_proibido(texto, nome)
            .or_else(|| validacao::validar_risada_spam(texto, nome))
        {
            return Err(e);
        }
    }
    if provas != "Tópico"
        && let Some(e) = validacao::validar_provas_links(&provas, guild_id)
    {
        return Err(e);
    }
    let acusado_ids: Vec<String> = acusado
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Campos {
        denunciante,
        acusado,
        motivo,
        provas,
        acusado_ids,
    })
}

// ---------- envio ----------

/// Trata o envio. Erros depois da confirmação só vão para o log, como no Node.
pub async fn tratar(ctx: &Context, dados: &Dados, envio: EnvioFormulario) {
    let Some(plataforma) = plataforma_do_formulario(&envio.custom_id) else {
        return;
    };
    if let Err(erro) = envio.adiar(&ctx.http).await {
        tracing::error!(%erro, "falha ao deferir interação");
        return;
    }
    let mut confirmado = false;
    if let Err(erro) = enviar(ctx, dados, &envio, plataforma, &mut confirmado).await {
        tracing::error!(%erro, "erro ao processar a denúncia");
        if !confirmado {
            let _ = envio
                .editar(&ctx.http, "❌ Erro ao processar sua denúncia.")
                .await;
        }
    }
}

/// Abrir denúncia pelo site (`POST /api/denuncias`): o mesmo processamento do formulário
/// do Discord. `envio.site` precisa ser uma [`crate::formulario::Coleta::nova`].
pub async fn tratar_pelo_site(ctx: &Context, dados: &Dados, envio: EnvioFormulario) -> Vec<String> {
    tratar(ctx, dados, envio.clone()).await;
    envio.site.respostas()
}

async fn responder(ctx: &Context, envio: &EnvioFormulario, texto: &str) -> Result<(), Erro> {
    envio.editar(&ctx.http, texto).await?;
    Ok(())
}

fn codigo_discord(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

async fn enviar(
    ctx: &Context,
    dados: &Dados,
    envio: &EnvioFormulario,
    plataforma: Plataforma,
    confirmado: &mut bool,
) -> Result<(), Erro> {
    let Some(guild_id) = envio.guild_id else {
        return Ok(());
    };
    let usuario = envio.usuario_id;
    let config = dados
        .banco
        .config_do_servidor(guild_id)
        .await?
        .unwrap_or_default();

    // Espera entre uma denúncia e outra (liga e desliga no painel).
    if config.espera_entre_denuncias {
        let ultima = dados
            .ultimas_denuncias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&usuario)
            .copied();
        let espera = Duration::from_millis(config.espera_entre_denuncias_ms());
        if let Some(t) = ultima
            && t.elapsed() < espera
        {
            let falta = (espera - t.elapsed()).as_millis() as u64;
            return responder(
                ctx,
                envio,
                &format!(
                    "⏳ Você precisa aguardar **{}** antes de enviar outra denúncia.",
                    tempo_restante(falta)
                ),
            )
            .await;
        }
    }
    if config.manutencao_denuncia {
        return responder(
            ctx,
            envio,
            "🛠️ O sistema de denúncias está em manutenção no momento. Tente novamente mais tarde.",
        )
        .await;
    }
    let Some(conta) = extrair_conta_do_nickname(envio.apelido.as_deref()) else {
        return responder(ctx, envio, "❌ Seu apelido no Discord não contém o ID da sua conta.\nUtilize `/menu` dentro do jogo para corrigir seu apelido no Discord (exemplo: `foxy_apollyon 1039`) e tente novamente.").await;
    };

    // Primeira parte das conferências: o denunciante, antes de gravar a conta.
    let digitado = envio
        .campo("denunciante_input")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&conta);
    let denunciante_ok = !digitado.is_empty()
        && digitado.bytes().all(|b| b.is_ascii_digit())
        && digitado.len() <= 15
        && digitado == conta;
    if !denunciante_ok {
        // A mesma ordem de mensagens do Node.
        if let Err(texto) = conferir_campos(envio, &conta, guild_id) {
            return responder(ctx, envio, &texto).await;
        }
    }
    if let Err(erro) = dados
        .banco
        .salvar_conta_do_usuario(
            guild_id,
            usuario,
            &envio.usuario_nome,
            envio.apelido.as_deref(),
            &conta,
        )
        .await
    {
        tracing::warn!(%erro, "não foi possível registrar/atualizar nick do denunciante");
    }
    let campos = match conferir_campos(envio, &conta, guild_id) {
        Ok(c) => c,
        Err(texto) => return responder(ctx, envio, &texto).await,
    };
    if campos.provas != "Tópico"
        && let Some(e) = validacao::validar_videos_hl(&dados.http, &campos.provas).await
    {
        return responder(ctx, envio, &e).await;
    }
    let Campos {
        denunciante,
        acusado,
        motivo,
        provas,
        acusado_ids,
    } = campos;
    if acusado_ids
        .iter()
        .any(|id| id.to_lowercase() == denunciante.to_lowercase())
    {
        return responder(ctx, envio, "❌ Você não pode denunciar a si mesmo.").await;
    }

    // Acusados conhecidos no banco: com todos achados, o tópico pode ser privado.
    let mut partes = Vec::new();
    let mut ids_achados = Vec::new();
    for id in &acusado_ids {
        match dados.banco.usuario_da_conta(guild_id, id).await {
            Ok(Some(u)) => {
                partes.push(format!("`{id}` (<@{u}>)"));
                ids_achados.push(u);
            }
            _ => partes.push(format!("`{id}`")),
        }
    }
    let acusado_texto = partes.join(" ");
    let mut acusado_user_ids: Vec<u64> = Vec::new();
    let restrito = ids_achados.len() == acusado_ids.len();
    if restrito {
        for u in ids_achados {
            if !acusado_user_ids.contains(&u) {
                acusado_user_ids.push(u);
            }
        }
    }

    let canal = match plataforma {
        Plataforma::Pc => config.canais.pc,
        Plataforma::Mobile => config.canais.mobile,
    };
    let textos = textos(usuario, &denunciante, &acusado_texto, &motivo, &provas);
    let nome_topico = format!("Denúncia: {denunciante}");
    let arquivar = AutoArchiveDuration::from(config.minutos_arquivar_topico());

    let criado = criar_topico(
        ctx,
        &config,
        canal,
        &nome_topico,
        arquivar,
        usuario,
        &acusado_user_ids,
        restrito,
        &textos.canal,
    )
    .await;
    let (canal, principal, topico) = match criado {
        Ok(v) => v,
        Err(erro) => {
            tracing::error!(%erro, "erro ao criar o tópico da denúncia");
            return responder(ctx, envio, "❌ Erro ao criar o tópico da denúncia. Isso pode ocorrer por falta de permissão, limite de tópicos ou configuração do canal. Por favor, tente novamente ou contate um administrador.").await;
        }
    };

    let msg_topico = topico
        .send_message(ctx, CreateMessage::new().content(&textos.topico))
        .await?;
    let msg_controles = topico
        .send_message(
            ctx,
            CreateMessage::new().components(vec![botoes_de_status(), botoes_de_status_2(&config)]),
        )
        .await?;
    if let Err(erro) = dados.banco.tocar_usuario(guild_id, usuario).await {
        tracing::warn!(%erro, "não foi possível atualizar o usuário");
    }

    let agora = DateTime::now();
    let expira = DateTime::from_millis(agora.timestamp_millis() + 45 * 24 * 60 * 60 * 1000);
    let documento = documento_da_denuncia(&NovaDenuncia {
        guild_id,
        message_id: principal.id.get(),
        channel_id: canal.get(),
        thread_id: topico.get(),
        denunciante: &denunciante,
        acusado: &acusado,
        motivo: &motivo,
        provas: &provas,
        plataforma,
        acusado_user_ids: &acusado_user_ids,
        restrito,
        criado_por: usuario,
        agora,
        expira,
    });
    let denuncia_id = dados.banco.inserir_denuncia(documento).await?;

    // As três foram enviadas antes de a denúncia existir no banco.
    let mensagens = [&principal, &msg_topico, &msg_controles]
        .into_iter()
        .map(serializar_mensagem)
        .collect();
    if let Err(erro) = dados
        .banco
        .registrar_mensagens(denuncia_id, guild_id, topico.get(), expira, mensagens)
        .await
    {
        tracing::warn!(%erro, "não foi possível registrar as mensagens iniciais da denúncia");
    }
    dados
        .ultimas_denuncias
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(usuario, Instant::now());

    let link_no_site = dados
        .site_url
        .as_deref()
        .map(|s| format!("{s}/#/d/{}", denuncia_id.to_hex()));
    responder(
        ctx,
        envio,
        &confirmacao(
            &hora_brasilia(SystemTime::now()),
            link_no_site.as_deref(),
            topico.get(),
        ),
    )
    .await?;
    *confirmado = true;

    // Daqui em diante, falha só vai para o log.
    if config.alerta_motivo_critico && !motivos_criticos(&motivo).is_empty() {
        match config.cargos.responsavel_admin {
            Some(cargo) => {
                let r = topico
                    .send_message(
                        ctx,
                        CreateMessage::new()
                            .content(format!("<@&{cargo}>"))
                            .allowed_mentions(
                                CreateAllowedMentions::new().roles(vec![RoleId::new(cargo)]),
                            ),
                    )
                    .await;
                if let Err(erro) = r {
                    tracing::error!(%erro, "erro ao enviar alerta de motivo crítico");
                }
            }
            None => tracing::warn!(
                "cargo responsavel_admin não configurado; alerta de motivo crítico não marcado"
            ),
        }
    }

    let link_principal = format!(
        "https://discord.com/channels/{guild_id}/{canal}/{}",
        principal.id
    );
    let (armazem, registro) = espelhar(ctx, &config, &textos, &link_principal, principal.id).await;
    if (armazem.is_some() || registro.is_some())
        && let Err(erro) = dados
            .banco
            .salvar_espelhos(denuncia_id, armazem, registro)
            .await
    {
        tracing::warn!(%erro, "não foi possível salvar os tópicos espelho");
    }

    enviar_anexos(ctx, guild_id, topico, &envio.anexos, usuario).await;

    alertar_em_massa(ctx, dados, &config, guild_id, &acusado).await;

    let nome_servidor = ctx
        .cache
        .guild(serenity::GuildId::new(guild_id))
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let dm = mensagem_ao_acusado(
        &nome_servidor,
        &denunciante,
        &motivo,
        &provas,
        &format!("https://discord.com/channels/{guild_id}/{topico}"),
        link_no_site.as_deref(),
    );
    for id in &acusado_ids {
        avisar_acusado(ctx, dados, guild_id, id, &dm).await;
    }

    if let Some(canal_do_comando) = envio.canal_id {
        aviso_no_fim(ctx, canal, canal_do_comando).await;
    }
    Ok(())
}

/// Cria o tópico. Privado com todos os acusados conhecidos (e a opção ligada); se não der,
/// público na própria mensagem, como no Node.
#[allow(
    clippy::too_many_arguments,
    reason = "os mesmos dados que o Node passa"
)]
async fn criar_topico(
    ctx: &Context,
    config: &ConfigServidor,
    canal: Option<u64>,
    nome: &str,
    arquivar: AutoArchiveDuration,
    usuario: u64,
    acusados: &[u64],
    restrito: bool,
    texto_canal: &str,
) -> Result<(ChannelId, Message, ChannelId), Erro> {
    let canal = ChannelId::new(canal.ok_or("canal da plataforma não configurado")?);
    let mencoes = || CreateAllowedMentions::new().all_users(true);
    if restrito && config.topicos_privados {
        if let Some(cargo) = config.cargos.responsavel_admin {
            liberar_topicos_privados(ctx, canal, cargo).await;
        }
        if let Some(topico) =
            criar_topico_privado(ctx, canal, nome, arquivar, usuario, acusados).await
        {
            let enviada = canal
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(texto_com_topico(texto_canal, topico.get()))
                        .components(vec![botao_entrar_no_topico(topico.get())])
                        .allowed_mentions(mencoes()),
                )
                .await;
            match enviada {
                Ok(m) => return Ok((canal, m, topico)),
                Err(erro) => {
                    let _ = topico.delete(&ctx.http).await;
                    return Err(erro.into());
                }
            }
        }
    }
    let principal = canal
        .send_message(
            ctx,
            CreateMessage::new()
                .content(texto_canal)
                .allowed_mentions(mencoes()),
        )
        .await?;
    let topico = canal
        .create_thread_from_message(
            &ctx.http,
            principal.id,
            CreateThread::new(nome).auto_archive_duration(arquivar),
        )
        .await?;
    Ok((canal, principal, topico.id))
}

/// `criarTopicoPrivado`: o denunciante tem de entrar; acusado sem acesso fica de fora.
async fn criar_topico_privado(
    ctx: &Context,
    canal: ChannelId,
    nome: &str,
    arquivar: AutoArchiveDuration,
    usuario: u64,
    acusados: &[u64],
) -> Option<ChannelId> {
    let topico = match canal
        .create_thread(
            &ctx.http,
            CreateThread::new(nome)
                .kind(ChannelType::PrivateThread)
                .invitable(false)
                .auto_archive_duration(arquivar)
                .audit_log_reason(
                    "Denúncia com acusado identificado: tópico visível só para as partes e a staff.",
                ),
        )
        .await
    {
        Ok(t) => t.id,
        Err(erro) => {
            tracing::warn!(%erro, "tópico privado não criado, a denúncia abre pública");
            return None;
        }
    };
    if let Err(erro) = topico
        .add_thread_member(&ctx.http, UserId::new(usuario))
        .await
    {
        tracing::warn!(%erro, "tópico privado não criado, a denúncia abre pública");
        let _ = topico.delete(&ctx.http).await;
        return None;
    }
    for id in acusados.iter().filter(|id| **id != usuario) {
        if let Err(erro) = topico.add_thread_member(&ctx.http, UserId::new(*id)).await {
            tracing::warn!(acusado = id, %erro, "acusado não entrou no tópico privado");
        }
    }
    Some(topico)
}

/// `liberarTopicosPrivadosParaCargos`: "Ver canal" e "Gerenciar tópicos" ao cargo no canal,
/// uma vez só (se já tem as duas, não mexe).
pub async fn liberar_topicos_privados(ctx: &Context, canal: ChannelId, cargo: u64) {
    let bits = Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS;
    let atual = match canal.to_channel(ctx).await {
        Ok(serenity::Channel::Guild(g)) => g
            .permission_overwrites
            .into_iter()
            .find(|o| o.kind == PermissionOverwriteType::Role(RoleId::new(cargo))),
        _ => return,
    };
    if atual.as_ref().is_some_and(|o| o.allow.contains(bits)) {
        return;
    }
    let (allow, deny) = atual.map_or((bits, Permissions::empty()), |o| {
        (o.allow | bits, o.deny - bits)
    });
    if let Err(erro) = canal
        .create_permission(
            &ctx.http,
            PermissionOverwrite {
                allow,
                deny,
                kind: PermissionOverwriteType::Role(RoleId::new(cargo)),
            },
        )
        .await
    {
        tracing::warn!(cargo, canal = %canal, %erro, "não foi possível dar \"Gerenciar tópicos\" ao cargo");
    }
}

pub struct NovaDenuncia<'a> {
    pub guild_id: u64,
    pub message_id: u64,
    pub channel_id: u64,
    pub thread_id: u64,
    pub denunciante: &'a str,
    pub acusado: &'a str,
    pub motivo: &'a str,
    pub provas: &'a str,
    pub plataforma: Plataforma,
    pub acusado_user_ids: &'a [u64],
    pub restrito: bool,
    pub criado_por: u64,
    pub agora: DateTime,
    pub expira: DateTime,
}

/// O documento igual ao que o mongoose grava em `new Denuncia({...}).save()`, com os padrões
/// do schema, `dataExpiracao` (+45 dias) e `createdAt`/`updatedAt`.
pub fn documento_da_denuncia(n: &NovaDenuncia<'_>) -> Document {
    doc! {
        "_id": ObjectId::new(),
        "guildId": n.guild_id.to_string(),
        "messageId": n.message_id.to_string(),
        "channelId": n.channel_id.to_string(),
        "threadId": n.thread_id.to_string(),
        "armazemThreadId": Bson::Null,
        "registroThreadId": Bson::Null,
        "topicoPublicoId": Bson::Null,
        "denunciante": n.denunciante,
        "acusado": n.acusado,
        "acusadoUserIds": n.acusado_user_ids.iter().map(|u| u.to_string()).collect::<Vec<_>>(),
        "restritoParticipacao": n.restrito,
        "motivo": n.motivo,
        "provas": n.provas,
        "platform": n.plataforma.nome(),
        "criadoPor": n.criado_por.to_string(),
        "status": "pendente",
        "topicoApagadoEm": Bson::Null,
        "topicoApagadoPor": "",
        "dataCriacao": n.agora,
        "logMessageId": Bson::Null,
        "analysisMessageId": Bson::Null,
        "analysisChannelId": Bson::Null,
        "processingLock": false,
        "processingLockEm": Bson::Null,
        "claimedBy": Bson::Null,
        "claimedAt": Bson::Null,
        "claimedReminderSentAt": Bson::Null,
        "claimedWarningMessageId": Bson::Null,
        "claimedWarningExpiresAt": Bson::Null,
        "autoAnalysisAt": Bson::Null,
        "autoAnalysisMessageId": Bson::Null,
        "autoAnalysisExpiresAt": Bson::Null,
        "isInAnalysis": false,
        "feedbackEnviado": false,
        "feedbackNota": Bson::Null,
        "feedbackComentario": "",
        "feedbackStaffId": Bson::Null,
        "feedbackEm": Bson::Null,
        "mensagens": [],
        "dataExpiracao": n.expira,
        "historico": [],
        "createdAt": n.agora,
        "updatedAt": n.agora,
        "__v": 0,
    }
}

/// `serializarMensagem` de utils/denunciaMensagens.js (com os padrões do schema).
pub fn serializar_mensagem(m: &Message) -> Document {
    let tag = match m.author.discriminator {
        Some(d) => format!("{}#{:04}", m.author.name, d.get()),
        None => m.author.name.clone(),
    };
    let anexos: Vec<Document> = m
        .attachments
        .iter()
        .map(|a| {
            doc! {
                "id": a.id.to_string(),
                "nome": &a.filename,
                "url": &a.url,
                "tipo": a.content_type.clone().unwrap_or_default(),
                "tamanho": i64::from(a.size),
            }
        })
        .collect();
    let embeds: Vec<Bson> = m
        .embeds
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .filter_map(|v| Bson::try_from(v).ok())
        .collect();
    doc! {
        "mensagemId": m.id.to_string(),
        "autorId": m.author.id.to_string(),
        "autorNome": tag,
        "conteudo": &m.content,
        "dataCriacao": DateTime::from_millis(m.timestamp.unix_timestamp() * 1000),
        "anexos": anexos,
        "embeds": embeds,
        "editadaEm": Bson::Null,
        "espelhos": [],
        "apagadaEm": Bson::Null,
        "viaSite": false,
    }
}

/// Cópia da denúncia nos canais de registro e armazém, com um tópico em cada.
async fn espelhar(
    ctx: &Context,
    config: &ConfigServidor,
    textos: &Textos,
    link_principal: &str,
    principal: MessageId,
) -> (Option<u64>, Option<u64>) {
    let mut canais: Vec<u64> = Vec::new();
    for c in [config.canais.registro, config.canais.armazem]
        .into_iter()
        .flatten()
    {
        if !canais.contains(&c) {
            canais.push(c);
        }
    }
    let (mut armazem, mut registro) = (None, None);
    for id in canais {
        let canal = ChannelId::new(id);
        let copia = canal
            .send_message(
                ctx,
                CreateMessage::new()
                    .content(format!(
                        "🗄️ **Cópia da denúncia original**\n{}\n\n🔗 [Abrir denúncia original]({link_principal})",
                        textos.canal
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
        let copia = match copia {
            Ok(m) => m,
            Err(erro) => {
                tracing::warn!(canal = id, %erro, "não foi possível espelhar a denúncia");
                continue;
            }
        };
        let topico = canal
            .create_thread_from_message(
                &ctx.http,
                copia.id,
                CreateThread::new(format!("Denúncia {principal}"))
                    .auto_archive_duration(AutoArchiveDuration::from(ESPELHO_ARQUIVA_MINUTOS))
                    .audit_log_reason("Espelho permanente da denúncia"),
            )
            .await;
        let topico = match topico {
            Ok(t) => t.id,
            Err(erro) => {
                tracing::warn!(canal = id, %erro, "não foi possível criar thread espelho");
                continue;
            }
        };
        let _ = topico
            .send_message(ctx, CreateMessage::new().content(&textos.topico))
            .await;
        if Some(id) == config.canais.armazem {
            armazem = Some(topico.get());
        } else {
            registro = Some(topico.get());
        }
    }
    (armazem, registro)
}

/// Limite de envio do servidor pelo nível de impulso (10, 50 ou 100 MB).
pub fn limite_mb(nivel: u8) -> u64 {
    match nivel {
        n if n >= 3 => 100,
        2 => 50,
        _ => 10,
    }
}

/// `enviarAnexosNoTopico`: um anexo por mensagem; grande demais vai como link.
pub(crate) async fn enviar_anexos(
    ctx: &Context,
    guild_id: u64,
    topico: ChannelId,
    anexos: &[Anexo],
    autor: u64,
) {
    let nivel = ctx
        .cache
        .guild(serenity::GuildId::new(guild_id))
        .map(|g| u8::from(g.premium_tier))
        .unwrap_or(0);
    let limite = limite_mb(nivel);
    let so_autor = || CreateAllowedMentions::new().users(vec![UserId::new(autor)]);
    for anexo in anexos {
        let nome = if anexo.nome.is_empty() {
            format!("anexo-{}", anexo.id)
        } else {
            anexo.nome.clone()
        };
        let mb = |t: u64| format!("{:.1}", t as f64 / 1_048_576.0);
        if let Some(t) = anexo.tamanho.filter(|t| *t > limite * 1_048_576) {
            let _ = topico
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(format!(
                            "📎 Prova anexada por <@{autor}>: **{nome}** ({} MB) passa do limite de {limite} MB deste servidor para o bot reenviar.\nLink do arquivo (vale por pouco tempo): {}\n<@{autor}>, se puder, envie o arquivo direto aqui no tópico ou um link do YouTube.",
                            mb(t),
                            anexo.url
                        ))
                        .allowed_mentions(so_autor()),
                )
                .await;
            continue;
        }
        let enviado = async {
            let mut arquivo = CreateAttachment::url(&ctx.http, &anexo.url).await?;
            arquivo.filename = nome.clone();
            topico
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(format!("📎 Prova anexada por <@{autor}>"))
                        .add_file(arquivo)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await
        }
        .await;
        if let Err(erro) = enviado {
            let tamanho = anexo
                .tamanho
                .map(|t| format!(" ({} MB)", mb(t)))
                .unwrap_or_default();
            let grande = codigo_discord(&erro) == Some(40005)
                || erro.to_string().to_lowercase().contains("too large");
            if grande {
                tracing::warn!(
                    "não foi possível reenviar o anexo {nome}{tamanho} no tópico: passa do limite de {limite} MB deste servidor (nível de impulso {nivel})"
                );
            } else {
                tracing::warn!(%erro, "não foi possível reenviar o anexo {nome}{tamanho} no tópico");
            }
            let _ = topico
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(format!(
                            "⚠️ Não foi possível anexar **{nome}** (provavelmente grande demais para este servidor). <@{autor}>, envie o arquivo direto aqui no tópico."
                        ))
                        .allowed_mentions(so_autor()),
                )
                .await;
        }
    }
}

/// Alerta no Log Admin com 5 denúncias ou mais contra o mesmo acusado em 3 horas.
async fn alertar_em_massa(
    ctx: &Context,
    dados: &Dados,
    config: &ConfigServidor,
    guild_id: u64,
    acusado: &str,
) {
    let desde = DateTime::from_millis(DateTime::now().timestamp_millis() - 3 * 60 * 60 * 1000);
    let recentes = match dados
        .banco
        .denuncias_recentes_contra(guild_id, acusado, desde)
        .await
    {
        Ok(r) => r,
        Err(erro) => {
            tracing::error!(%erro, "erro ao enviar alerta de tendência");
            return;
        }
    };
    if recentes.len() < 5 {
        return;
    }
    let (Some(log), Some(cargo)) = (config.canais.log, config.cargos.responsavel_admin) else {
        return;
    };
    let texto = |d: &Document, c: &str| d.get_str(c).unwrap_or_default().to_owned();
    let links = recentes
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let quando = d
                .get_datetime("dataCriacao")
                .map(|t| t.timestamp_millis())
                .unwrap_or(0);
            format!(
                "**{}.** [{}] https://discord.com/channels/{}/{}/{}",
                i + 1,
                marca_discord(quando, 'R'),
                texto(d, "guildId"),
                texto(d, "channelId"),
                texto(d, "messageId")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let links = if links.chars().count() > 1024 {
        format!("{}...", links.chars().take(1020).collect::<String>())
    } else {
        links
    };
    let embed = CreateEmbed::new()
        .colour(0xd7_26_3d)
        .title("⚠️ Tendência de denúncias em massa")
        .description(format!(
            "O acusado **{acusado}** recebeu **{} denúncias** nas últimas 3 horas.",
            recentes.len()
        ))
        .field("Acusado", acusado, true)
        .field(
            "Horário do alerta",
            data_hora_brasilia(SystemTime::now()),
            true,
        )
        .field("Links das denúncias", links, false)
        .footer(CreateEmbedFooter::new(
            "Brasil RolePlay - Sistema de Denúncias",
        ))
        .timestamp(Timestamp::now());
    if let Err(erro) = ChannelId::new(log)
        .send_message(
            ctx,
            CreateMessage::new()
                .content(format!(
                    "<@&{cargo}> **Alerta:** Muitas denúncias para o acusado **{acusado}**!"
                ))
                .embed(embed),
        )
        .await
    {
        tracing::error!(%erro, "erro ao enviar alerta de tendência");
    }
}

/// `notificarAcusadoPv`: DM ao acusado achado pelo ID do Discord ou pela conta.
async fn avisar_acusado(ctx: &Context, dados: &Dados, guild_id: u64, id: &str, texto: &str) {
    if dados.dms.pausada() {
        return;
    }
    let Ok(Some(user)) = dados.banco.usuario_por_id_ou_conta(guild_id, id).await else {
        return;
    };
    let r = async {
        let canal = UserId::new(user).create_dm_channel(ctx).await?;
        canal
            .id
            .send_message(ctx, CreateMessage::new().content(texto))
            .await
    }
    .await;
    if let Err(erro) = r {
        let codigo = codigo_discord(&erro);
        dados.dms.registrar_erro(codigo);
        if codigo != Some(50_001)
            && !codigo.is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c))
        {
            tracing::warn!(acusado = id, %erro, "não foi possível notificar acusado no PV");
        }
    }
}

/// `garantirAvisoNoTopo`: manda o aviso de novo e apaga os antigos do bot.
async fn aviso_no_fim(ctx: &Context, canal: ChannelId, canal_do_comando: u64) {
    let nova = match canal
        .send_message(
            ctx,
            CreateMessage::new().content(aviso_do_canal(canal_do_comando)),
        )
        .await
    {
        Ok(m) => m.id,
        Err(erro) => {
            tracing::error!(%erro, "erro ao gerenciar aviso no topo");
            return;
        }
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let eu = ctx.cache.current_user().id;
        let Ok(msgs) = canal
            .messages(&ctx.http, GetMessages::new().limit(50))
            .await
        else {
            return;
        };
        let antigas: Vec<MessageId> = msgs
            .iter()
            .filter(|m| {
                m.author.id == eu
                    && m.content.contains("Brasil RolePlay • DENUNCIAS")
                    && m.id != nova
            })
            .map(|m| m.id)
            .collect();
        if antigas.is_empty() {
            return;
        }
        let em_lote = if antigas.len() >= 2 {
            canal.delete_messages(&ctx.http, &antigas).await.is_ok()
        } else {
            false
        };
        if !em_lote {
            for id in antigas {
                let _ = canal.delete_message(&ctx.http, id).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    });
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::formulario::testes::interacao_de_exemplo;

    fn envio(campos: &[(&str, &str)]) -> EnvioFormulario {
        let mut e = EnvioFormulario::do_json(&interacao_de_exemplo()).expect("envio");
        for (k, v) in campos {
            e.campos.insert((*k).into(), (*v).into());
        }
        e
    }

    #[test]
    fn conferencias_na_ordem_do_node() {
        let g = 3;
        let c = conferir_campos(&envio(&[]), "1039", g).expect("válido");
        assert_eq!(c.acusado_ids, ["55", "66"]);
        assert_eq!(c.provas, "Tópico");
        let erro = |campos: &[(&str, &str)]| conferir_campos(&envio(campos), "1039", g).err();
        assert!(
            erro(&[("denunciante_input", "12a")])
                .expect("erro")
                .contains("apenas números")
        );
        assert!(
            erro(&[("denunciante_input", "1234567890123456")])
                .expect("erro")
                .contains("15 dígitos")
        );
        assert!(
            erro(&[("denunciante_input", "1040")])
                .expect("erro")
                .contains("diferente do ID")
        );
        assert!(
            erro(&[("acusado_input", "55;1")])
                .expect("erro")
                .contains("só pode conter")
        );
        assert!(
            erro(&[("motivo_input", "x")])
                .expect("erro")
                .contains("muito curto")
        );
        assert!(
            erro(&[("motivo_input", "veja https://a")])
                .expect("erro")
                .contains("não pode conter links")
        );
        assert!(
            erro(&[("motivo_input", "kkkkkk")])
                .expect("erro")
                .contains("risada")
        );
        assert!(
            erro(&[("provas_input", "https://x.com/a")])
                .expect("erro")
                .contains("não permitido")
        );
        // Campo vazio usa a conta do apelido.
        assert!(conferir_campos(&envio(&[("denunciante_input", " ")]), "1039", g).is_ok());
    }

    #[test]
    fn textos_da_denuncia() {
        let t = textos(9, "1039", "`55` (<@7>)", "dark rp", "Tópico");
        assert_eq!(
            t.canal,
            "|| <@9> ||\n➱ **Denunciante**: `1039`\n➱ **Acusado**: `55` (<@7>)\n➱ **Motivo**: `dark rp`\n➱ **Prova(s)**: Tópico\n➱ **Status**: `Pendente`"
        );
        assert!(!t.topico.contains("Status"));
        let c = texto_com_topico(&t.canal, 44);
        assert!(c.contains("➱ **Tópico**: <#44>\n➱ **Status**"));
        assert!(c.ends_with("\n⠀"));
    }

    #[test]
    fn motivos_criticos_igual_ao_node() {
        assert_eq!(motivos_criticos("fez Dark-RP"), ["Dark RP"]);
        assert_eq!(
            motivos_criticos("usou HACKS e mods proibidos"),
            ["Hack", "Mods proibidos"]
        );
        assert_eq!(motivos_criticos("zaralhô"), ["Zaralho"]);
        assert!(motivos_criticos("shack").is_empty());
        assert!(motivos_criticos("matou").is_empty());
    }

    #[test]
    fn documento_tem_os_padroes_do_mongoose() {
        let agora = DateTime::from_millis(1_000);
        let d = documento_da_denuncia(&NovaDenuncia {
            guild_id: 1,
            message_id: 2,
            channel_id: 3,
            thread_id: 4,
            denunciante: "10",
            acusado: "20",
            motivo: "m",
            provas: "Tópico",
            plataforma: Plataforma::Mobile,
            acusado_user_ids: &[7],
            restrito: true,
            criado_por: 9,
            agora,
            expira: DateTime::from_millis(2_000),
        });
        assert_eq!(d.get_str("platform").ok(), Some("Mobile"));
        assert_eq!(d.get_str("status").ok(), Some("pendente"));
        assert_eq!(d.get_array("acusadoUserIds").map(Vec::len).ok(), Some(1));
        for campo in [
            "claimedBy",
            "logMessageId",
            "feedbackNota",
            "topicoPublicoId",
        ] {
            assert_eq!(d.get(campo), Some(&Bson::Null), "{campo}");
        }
        assert_eq!(d.get_bool("isInAnalysis").ok(), Some(false));
        assert!(d.contains_key("createdAt") && d.contains_key("dataExpiracao"));
    }

    #[test]
    fn limite_por_impulso_e_botoes() {
        assert_eq!(limite_mb(0), 10);
        assert_eq!(limite_mb(2), 50);
        assert_eq!(limite_mb(3), 100);
        assert_eq!(
            plataforma_do_formulario("denuncia_pc_modal"),
            Some(Plataforma::Pc)
        );
        assert_eq!(plataforma_do_formulario("x"), None);
        assert_eq!(
            aviso_do_canal(5),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/aviso_denuncia_canal_5.txt"
            ))
            .replace("\r\n", "\n")
        );
        let m = mensagem_ao_acusado("BR", "10", "m", "p", "https://l", None);
        assert!(m.starts_with("⚠️ **Você foi denunciado no servidor BR!**"));
    }
}
