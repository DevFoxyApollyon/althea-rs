//! Porta de `commands/provaStaff.js`, com o `/tempban`.
//!
//! `/provastaff` publica, no canal fixo, o painel para a staff registrar uma punição
//! com as provas. Cada registro ganha um tópico com os arquivos e os botões Aceitar e
//! Recusar (só o responsável). Fica no banco principal (`denunciastaffs`).
//!
//! Aceitar grava a decisão e manda a punição para a fila do jogo (`registrarAceite`) e, no
//! modo gamemode, já envia (`enviarAoJogoNoAceite`). O `/tempban` registra já aceito, sem
//! botões, e manda direto; com o link de uma denúncia aceita, corrige a punição dela.

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{
    AutoArchiveDuration, ButtonStyle, ChannelId, ChannelType, ComponentInteraction, Context,
    CreateActionRow, CreateAllowedMentions, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateMessage, CreateThread, EditMessage, EditThread, GuildId, Message, MessageId,
    ModalInteraction, Timestamp, UserId,
};

use super::status_denuncia::Resposta;
use crate::estado::{Contexto, Dados, Erro};
use crate::formulario::{Anexo, EnvioFormulario};
use crate::motivos::{self, cortar};
use crate::servidor::ConfigServidor;
use crate::util::separar_contas;

pub const BOTAO_UPAR: &str = "provastaff_upar";
pub const MODAL_REGISTRO: &str = "provastaff_modal";
pub const BOTAO_ACEITAR: &str = "provastaff_aceitar:";
pub const BOTAO_RECUSAR: &str = "provastaff_recusar:";
pub const MODAL_ACEITE: &str = "provastaff_aceite:";
const MAX_IDS: usize = 10;
const PRAZO_DIAS: i64 = 4;
const SO_STAFF: &str = "🚫 Só a staff (administrador, responsável ou suporte) registra provas.";
const SO_RESPONSAVEL: &str = "🚫 Só o responsável aceita ou recusa as provas.";
const SEM_CANAL: &str = "❌ Configure o canal das provas da staff no `/painel` (Canais principais) ou no site (Painel do bot) antes.";
/// `resultadoNoJogo` sem ponte.
const SEM_PONTE: &str = "⚠️ A ponte com o jogo não está ativa neste servidor: nada foi enviado.";

pub fn e_botao(id: &str) -> bool {
    id == BOTAO_UPAR || id.starts_with(BOTAO_ACEITAR) || id.starts_with(BOTAO_RECUSAR)
}

pub fn e_modal(id: &str) -> bool {
    id.starts_with(MODAL_ACEITE)
}

/// `papeis`: (responsável, staff).
fn papeis(config: Option<&ConfigServidor>, cargos: &[u64]) -> (bool, bool) {
    let tem = |c: Option<u64>| c.is_some_and(|c| cargos.contains(&c));
    let Some(c) = config else {
        return (false, false);
    };
    let responsavel = tem(c.cargos.responsavel_admin);
    (
        responsavel,
        responsavel || tem(c.cargos.administrador) || tem(c.cargos.suporte),
    )
}

async fn config(dados: &Dados, guild: u64) -> Option<ConfigServidor> {
    dados.banco.config_do_servidor(guild).await.ok().flatten()
}

fn cargos_de(m: Option<&serenity::Member>) -> Vec<u64> {
    m.map(|m| m.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default()
}

fn nome_de(user: &serenity::User, m: Option<&serenity::Member>) -> String {
    m.and_then(|m| m.nick.clone())
        .or_else(|| user.global_name.clone())
        .unwrap_or_else(|| user.name.clone())
}

fn embed_do_painel() -> CreateEmbed {
    CreateEmbed::new()
        .color(0x58_65_f2)
        .title("📋 Provas da staff")
        .description("> Registre aqui a punição com as provas.\n\n**Só a staff (administrador, responsável ou suporte) usa este botão.**")
        .field(
            "📌 Como funciona",
            "1. Clique em **Upar provas**\n2. Preencha o ID e o motivo (e anexe vídeos ou imagens); a punição sai da tabela de motivos\n3. Um tópico guarda as provas e o responsável aceita ou recusa",
            false,
        )
        .footer(CreateEmbedFooter::new("Provas da staff · Apenas staff"))
        .timestamp(Timestamp::now())
}

/// `publicarPainel`: sempre no fim do canal (apaga o anterior).
pub async fn publicar_painel(
    ctx: &Context,
    dados: &Dados,
    guild: u64,
    canal: ChannelId,
) -> Result<Message, Erro> {
    let configs = dados.banco.principal("configs");
    let antiga = configs
        .find_one(doc! { "guildId": guild.to_string() })
        .projection(doc! { "provasStaffPainelMsgId": 1 })
        .await
        .ok()
        .flatten()
        .and_then(|c| c.get_str("provasStaffPainelMsgId").ok().map(str::to_owned))
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|&n| n != 0);
    if let Some(id) = antiga {
        let _ = canal.delete_message(&ctx.http, MessageId::new(id)).await;
    }
    let msg = canal
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(embed_do_painel())
                .components(vec![CreateActionRow::Buttons(vec![
                    CreateButton::new(BOTAO_UPAR)
                        .label("Upar provas")
                        .emoji('📤')
                        .style(ButtonStyle::Primary),
                ])]),
        )
        .await?;
    let _ = configs
        .update_one(
            doc! { "guildId": guild.to_string() },
            doc! { "$set": { "provasStaffPainelMsgId": msg.id.to_string(), "updatedAt": DateTime::now() } },
        )
        .await;
    Ok(msg)
}

/// O canal fixo, se existe e aceita mensagens.
async fn canal_fixo(ctx: &Context, config: Option<&ConfigServidor>) -> Option<ChannelId> {
    let id = config?.canais.provas_staff?;
    let canal = ChannelId::new(id).to_channel(ctx).await.ok()?.guild()?;
    matches!(
        canal.kind,
        ChannelType::Text
            | ChannelType::News
            | ChannelType::Voice
            | ChannelType::Stage
            | ChannelType::PublicThread
            | ChannelType::PrivateThread
            | ChannelType::NewsThread
    )
    .then_some(canal.id)
}

/// Publica o painel de provas da staff no canal fixo (configurado no /painel ou no site).
#[poise::command(slash_command, guild_only, rename = "provastaff")]
pub async fn provastaff(ctx: Contexto<'_>) -> Result<(), Erro> {
    let Some(guild) = ctx.guild_id() else {
        return Ok(());
    };
    let membro = ctx.author_member().await;
    let config = config(ctx.data(), guild.get()).await;
    let (responsavel, _) = papeis(config.as_ref(), &cargos_de(membro.as_deref()));
    if !responsavel {
        ctx.send(
            poise::CreateReply::default()
                .content("🚫 Só o responsável publica o painel de provas.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(canal) = canal_fixo(ctx.serenity_context(), config.as_ref()).await else {
        ctx.send(
            poise::CreateReply::default()
                .content(SEM_CANAL)
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    publicar_painel(ctx.serenity_context(), ctx.data(), guild.get(), canal).await?;
    ctx.say(format!("✅ Painel de provas publicado em <#{canal}>."))
        .await?;
    Ok(())
}

/// `modalDoRegistro` (com o campo de arquivos, que o serenity não conhece).
pub fn modal_do_registro() -> Value {
    let campo = |id: &str,
                 rotulo: &str,
                 estilo: u8,
                 min: u32,
                 max: u32,
                 obrigatorio: bool,
                 exemplo: &str| {
        json!({ "type": 1, "components": [{
            "type": 4, "custom_id": id, "label": rotulo, "style": estilo, "required": obrigatorio,
            "min_length": if obrigatorio { min } else { 0 }, "max_length": max, "placeholder": exemplo
        }] })
    };
    json!({
        "type": 9,
        "data": {
            "custom_id": MODAL_REGISTRO,
            "title": "📋 Registrar punição",
            "components": [
                campo("id", "ID(s) do(s) acusado(s), separe com +", 1, 1, 200, true, "Ex.: 123456 ou 123+456+789"),
                campo("motivo", "Motivo da punição", 2, 2, 500, true, "Descreva o motivo de forma clara"),
                campo("provas", "Provas (opcional: links ou texto)", 2, 1, 1000, false, "Links das provas, ou deixe em branco e use o tópico"),
                {
                    "type": 18,
                    "label": "Vídeos / imagens (opcional)",
                    "description": "Até 10 arquivos: vão para o tópico das provas",
                    "component": { "type": 19, "custom_id": "arquivos", "required": false, "min_values": 0, "max_values": 10 }
                }
            ]
        }
    })
}

/// Dados lidos do formulário.
#[derive(Debug, Clone, PartialEq)]
pub struct Formulario {
    pub contas: Vec<String>,
    pub motivo: String,
    pub provas: String,
}

fn conta_valida(c: &str) -> bool {
    (1..=9).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_digit())
}

/// `lerFormulario`.
pub fn ler_formulario(id: &str, motivo: &str, provas: &str) -> Result<Formulario, String> {
    let contas = separar_contas(id.trim());
    let motivo = motivo.trim().to_owned();
    if contas.is_empty() {
        return Err("❌ Nenhum ID informado.".into());
    }
    if let Some(inv) = contas.iter().find(|c| !conta_valida(c)) {
        return Err(format!(
            "❌ ID inválido: `{}`. Use só os números da conta; vários com `+` (ex.: `123+456`).",
            cortar(inv, 30)
        ));
    }
    if contas.len() > MAX_IDS {
        return Err(format!("❌ No máximo {MAX_IDS} IDs por registro."));
    }
    if motivo.encode_utf16().count() < 2 {
        return Err("❌ Preencha o motivo.".into());
    }
    Ok(Formulario {
        contas,
        motivo,
        provas: provas.trim().to_owned(),
    })
}

/// `rotuloIds` do nome do tópico.
pub fn rotulo_ids(contas: &[String]) -> String {
    if contas.len() <= 3 {
        contas.join(", ")
    } else {
        format!("{} +{}", contas[..3].join(", "), contas.len() - 3)
    }
}

/// Texto do registro no canal.
#[allow(
    clippy::too_many_arguments,
    reason = "um campo por linha do registro, como no Node"
)]
pub fn texto_do_registro(
    staff: u64,
    contas: &[String],
    discord_de: &std::collections::HashMap<String, String>,
    motivo: &str,
    punicao: &str,
    provas: &str,
    arquivos: usize,
    status: &str,
) -> String {
    let linhas_ids = contas
        .iter()
        .map(|c| match discord_de.get(c) {
            Some(u) => format!("  • {c} — (<@{u}>)"),
            None => format!("  • {c}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let provas_texto = if !provas.is_empty() {
        provas.to_owned()
    } else if arquivos > 0 {
        format!("{arquivos} arquivo(s) no tópico")
    } else {
        "Tópico".to_owned()
    };
    cortar(
        &[
            format!("➥ Staff: ||<@{staff}>||"),
            format!("➥ ID(s):\n{linhas_ids}"),
            format!("➥ Motivo: {motivo}"),
            format!("➥ Punição: {punicao}"),
            format!("➥ Provas: {provas_texto}"),
            format!("➥ Status: {status}"),
        ]
        .join("\n"),
        2000,
    )
}

/// `editarRegistro`: troca a linha do status.
pub fn trocar_status(texto: &str, status: &str, quem: u64) -> String {
    let novo = format!("➥ Status: `{status}` por <@{quem}>");
    let mut saida = Vec::new();
    let mut trocou = false;
    for linha in texto.split('\n') {
        if !trocou
            && let Some(resto) = linha.strip_prefix("➥ Status: `")
            && resto.contains('`')
        {
            saida.push(novo.clone());
            trocou = true;
        } else {
            saida.push(linha.to_owned());
        }
    }
    cortar(&saida.join("\n"), 2000)
}

/// Discord de cada conta (quem tem a conta no nick), o mais recente primeiro.
async fn discord_das_contas(
    dados: &Dados,
    guild: u64,
    contas: &[String],
) -> std::collections::HashMap<String, String> {
    let mut mapa = std::collections::HashMap::new();
    let Some(col) = dados.banco.usuarios() else {
        return mapa;
    };
    let lista: Vec<Document> = match col
        .find(doc! { "guildId": guild.to_string(), "conta": { "$in": contas } })
        .projection(doc! { "conta": 1, "userId": 1 })
        .sort(doc! { "updatedAt": -1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    for u in lista {
        let conta = match u.get("conta") {
            Some(Bson::String(s)) => s.clone(),
            Some(b) => b.to_string(),
            None => continue,
        };
        if let Ok(user) = u.get_str("userId") {
            mapa.entry(conta).or_insert_with(|| user.to_owned());
        }
    }
    mapa
}

struct Novo<'a> {
    guild: u64,
    staff: u64,
    form: &'a Formulario,
    punicao: &'a str,
    anexos: &'a [Anexo],
    status: &'a str,
    botoes: bool,
}

/// `publicarRegistro`: mensagem no canal, tópico com as provas e DM a quem tem a conta.
async fn publicar_registro(
    ctx: &Context,
    dados: &Dados,
    canal: ChannelId,
    id: ObjectId,
    n: Novo<'_>,
) -> Result<(Message, Option<ChannelId>, u32), Erro> {
    let discord_de = discord_das_contas(dados, n.guild, &n.form.contas).await;
    let mut msg = CreateMessage::new()
        .content(texto_do_registro(
            n.staff,
            &n.form.contas,
            &discord_de,
            &n.form.motivo,
            n.punicao,
            &n.form.provas,
            n.anexos.len(),
            n.status,
        ))
        .allowed_mentions(CreateAllowedMentions::new());
    if n.botoes {
        msg = msg.components(vec![CreateActionRow::Buttons(vec![
            CreateButton::new(format!("{BOTAO_ACEITAR}{id}"))
                .label("Aceitar")
                .emoji('✅')
                .style(ButtonStyle::Success),
            CreateButton::new(format!("{BOTAO_RECUSAR}{id}"))
                .label("Recusar")
                .emoji('❌')
                .style(ButtonStyle::Danger),
        ])]);
    }
    let registro = canal.send_message(&ctx.http, msg).await?;
    let topico = canal
        .create_thread_from_message(
            &ctx.http,
            registro.id,
            CreateThread::new(cortar(
                &format!("Provas — {}", rotulo_ids(&n.form.contas)),
                100,
            ))
            .auto_archive_duration(AutoArchiveDuration::OneDay)
            .audit_log_reason("Provas da staff"),
        )
        .await
        .ok()
        .map(|t| t.id);
    if let Some(t) = topico {
        let acusados = n
            .form
            .contas
            .iter()
            .map(|c| match discord_de.get(c) {
                Some(u) => format!("• <@{u}> — `{c}`"),
                None => format!("• ID `{c}`"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let _ = t
            .send_message(
                &ctx.http,
                CreateMessage::new()
                    .content(format!(
                        "📌 **Provas da staff**\n> **Punição:** {}\n\n**Acusado(s):**\n{acusados}",
                        n.punicao
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
        if !n.anexos.is_empty() {
            super::denuncia_envio::enviar_anexos(ctx, n.guild, t, n.anexos, n.staff).await;
        }
    }
    let _ = dados
        .banco
        .principal("denunciastaffs")
        .update_one(
            doc! { "_id": id },
            doc! { "$set": {
                "channelId": registro.channel_id.to_string(),
                "messageId": registro.id.to_string(),
                "threadId": topico.map(|t| t.to_string()).unwrap_or_default(),
            } },
        )
        .await;
    let mut dms = 0;
    if !dados.dms.pausada() {
        let nome_servidor = GuildId::new(n.guild)
            .to_guild_cached(&ctx.cache)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let mut vistos = std::collections::HashSet::new();
        for c in &n.form.contas {
            let Some(u) = discord_de.get(c) else { continue };
            if !vistos.insert(u.clone()) {
                continue;
            }
            let Ok(uid) = u.parse::<u64>() else { continue };
            let mut embed = CreateEmbed::new()
                .color(0xe7_4c_3c)
                .title("⚠️ Registro de punição")
                .description(format!(
                    "A staff de **{nome_servidor}** registrou uma punição na sua conta."
                ))
                .field("⚖️ Punição", format!("`{}`", cortar(n.punicao, 100)), true)
                .timestamp(Timestamp::now());
            if let Some(t) = topico {
                embed = embed.field(
                    "🔗 Tópico",
                    format!("[Ver provas](https://discord.com/channels/{}/{t})", n.guild),
                    true,
                );
            }
            let enviado = match UserId::new(uid).create_dm_channel(&ctx.http).await {
                Ok(canal) => canal
                    .send_message(&ctx.http, CreateMessage::new().embed(embed))
                    .await
                    .map(|_| ()),
                Err(e) => Err(e),
            };
            match enviado {
                Ok(()) => dms += 1,
                Err(erro) => {
                    dados.dms.registrar_erro(codigo_discord(&erro));
                }
            }
        }
    }
    Ok((registro, topico, dms))
}

fn codigo_discord(erro: &serenity::Error) -> Option<isize> {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

/// O documento novo de `denunciastaffs`, com os padrões do mongoose.
pub fn documento_novo(
    guild: u64,
    autor: (u64, &str),
    form: &Formulario,
    punicao: &str,
    arquivos: usize,
    agora_ms: i64,
) -> Document {
    doc! {
        "guildId": guild.to_string(),
        "autor": { "id": autor.0.to_string(), "nome": autor.1 },
        "contas": form.contas.clone(),
        "motivo": &form.motivo,
        "punicao": punicao,
        "provas": &form.provas,
        "arquivos": arquivos as i32,
        "channelId": "", "messageId": "", "threadId": "",
        "status": "pendente",
        "decididoPor": { "id": "", "nome": "", "em": Bson::Null },
        "acusadoAceite": "", "motivoAceite": "",
        "cadeia": { "canalId": "", "msgId": "", "status": "" },
        "criadoEm": DateTime::from_millis(agora_ms),
        "dataRetencaoAte": DateTime::from_millis(agora_ms + PRAZO_DIAS * 86_400_000),
        "__v": 0,
    }
}

/// `handleModalRegistro` (chega cru, por causa do campo de arquivos).
pub async fn modal_registro(ctx: &Context, dados: &Dados, e: EnvioFormulario) {
    let _ = e.adiar(&ctx.http).await;
    let Some(guild) = e.guild_id else { return };
    let config = config(dados, guild).await;
    let (_, staff) = papeis(config.as_ref(), &e.cargos);
    if !staff {
        let _ = e.editar(&ctx.http, SO_STAFF).await;
        return;
    }
    let fixo = config.as_ref().and_then(|c| c.canais.provas_staff);
    let canal = match fixo {
        Some(id) if ChannelId::new(id).to_channel(ctx).await.is_ok() => ChannelId::new(id),
        _ => match e.canal_id {
            Some(c) => ChannelId::new(c),
            None => return,
        },
    };
    let form = match ler_formulario(
        e.campo("id").unwrap_or_default(),
        e.campo("motivo").unwrap_or_default(),
        e.campo("provas").unwrap_or_default(),
    ) {
        Ok(f) => f,
        Err(erro) => {
            let _ = e.editar(&ctx.http, &erro).await;
            return;
        }
    };
    let tabela = motivos::obter_tabela(&dados.banco)
        .await
        .unwrap_or_else(|_| motivos::tabela_padrao());
    let punicao = motivos::punicao_do_motivo(&motivos::classificar(&form.motivo, &tabela));
    let agora = DateTime::now().timestamp_millis();
    let novo = documento_novo(
        guild,
        (e.usuario_id, &e.nome_exibido),
        &form,
        &punicao,
        e.anexos.len(),
        agora,
    );
    let id = match dados
        .banco
        .principal("denunciastaffs")
        .insert_one(novo)
        .await
    {
        Ok(r) => r.inserted_id.as_object_id(),
        Err(erro) => {
            tracing::error!(%erro, "provas da staff: erro ao gravar");
            None
        }
    };
    let Some(id) = id else {
        let _ = e
            .editar(&ctx.http, "❌ Erro ao registrar. Tente novamente.")
            .await;
        return;
    };
    let publicado = publicar_registro(
        ctx,
        dados,
        canal,
        id,
        Novo {
            guild,
            staff: e.usuario_id,
            form: &form,
            punicao: &punicao,
            anexos: &e.anexos,
            status: "`Pendente`",
            botoes: true,
        },
    )
    .await;
    let (topico, dms) = match publicado {
        Ok((_, t, d)) => (t, d),
        Err(erro) => {
            tracing::error!(%erro, "provas da staff: erro ao publicar");
            let _ = e
                .editar(&ctx.http, "❌ Erro ao registrar. Tente novamente.")
                .await;
            return;
        }
    };
    if Some(canal.get()) == fixo {
        let _ = publicar_painel(ctx, dados, guild, canal).await;
    }
    let com_topico = topico.map_or(String::new(), |t| format!(" com o tópico <#{t}>"));
    let enviadas = if dms > 0 {
        format!("📨 {dms} DM(s) enviada(s).")
    } else {
        String::new()
    };
    let _ = e
        .editar(
            &ctx.http,
            &format!(
                "✅ Registro criado{com_topico}. {enviadas} O responsável vai aceitar ou recusar."
            ),
        )
        .await;
}

fn id_do_registro(custom_id: &str, prefixo: &str) -> Option<ObjectId> {
    let id = custom_id.strip_prefix(prefixo)?;
    (id.len() == 24 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| ObjectId::parse_str(id).ok())
        .flatten()
}

pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) -> Result<(), Erro> {
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    let Some(guild) = c.guild_id else {
        return Ok(());
    };
    let config = config(dados, guild.get()).await;
    let (responsavel, staff) = papeis(config.as_ref(), &cargos_de(c.member.as_ref()));
    let id = c.data.custom_id.as_str();
    if id == BOTAO_UPAR {
        if !staff {
            r.dizer(SO_STAFF).await;
            return Ok(());
        }
        r.modal(&modal_do_registro()).await?;
        return Ok(());
    }
    if !responsavel {
        r.dizer(SO_RESPONSAVEL).await;
        return Ok(());
    }
    let col = dados.banco.principal("denunciastaffs");
    if id.starts_with(BOTAO_ACEITAR) {
        let registro = match id_do_registro(id, BOTAO_ACEITAR) {
            Some(oid) => col
                .find_one(doc! { "_id": oid, "guildId": guild.to_string() })
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let Some(d) = registro else {
            r.dizer("❌ Registro não encontrado.").await;
            return Ok(());
        };
        let status = d.get_str("status").unwrap_or_default();
        if status != "pendente" {
            r.dizer(&format!("ℹ️ Este registro já foi {status}.")).await;
            return Ok(());
        }
        let contas: Vec<String> = d
            .get_array("contas")
            .map(|a| {
                a.iter()
                    .filter_map(Bson::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let campo = |id: &str, rotulo: &str, valor: &str, estilo: u8, max: usize| {
            json!({ "type": 1, "components": [{
                "type": 4, "custom_id": id, "label": rotulo, "style": estilo, "required": true,
                "max_length": max, "value": cortar(valor, max)
            }] })
        };
        let oid = d
            .get_object_id("_id")
            .map(|o| o.to_hex())
            .unwrap_or_default();
        r.modal(&json!({
            "type": 9,
            "data": {
                "custom_id": format!("{MODAL_ACEITE}{oid}"),
                "title": "Aceitar provas da staff",
                "components": [
                    campo("acusado", "ID(s) do(s) acusado(s), separe com +", &contas.join("+"), 1, 200),
                    campo("motivo", "Motivo (escolhe a punição no jogo)", d.get_str("motivo").unwrap_or_default(), 2, 300),
                ]
            }
        }))
        .await?;
        return Ok(());
    }
    // Recusar: não pune, vale com qualquer motivo.
    let Some(oid) = id_do_registro(id, BOTAO_RECUSAR) else {
        r.dizer("❌ Botão inválido.").await;
        return Ok(());
    };
    let quem = c
        .member
        .as_ref()
        .map_or_else(|| c.user.name.clone(), |m| nome_de(&c.user, Some(m)));
    let d = col
        .find_one_and_update(
            doc! { "_id": oid, "guildId": guild.to_string(), "status": "pendente" },
            doc! { "$set": { "status": "recusada", "decididoPor": { "id": c.user.id.to_string(), "nome": quem, "em": DateTime::now() } } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        r.dizer("ℹ️ Este registro já foi decidido.").await;
        return Ok(());
    };
    let _ = ctx
        .http
        .create_interaction_response(c.id, &c.token, &json!({ "type": 6 }), vec![])
        .await;
    registrar_recusa_no_log(ctx, config.as_ref(), &d, c.user.id.get()).await;
    let message_id = d.get_str("messageId").unwrap_or_default();
    let apagado = if c.message.id.to_string() == message_id {
        c.message.delete(&ctx.http).await.is_ok()
    } else {
        match buscar_registro(ctx, &d).await {
            Some(m) => m.delete(&ctx.http).await.is_ok(),
            None => false,
        }
    };
    if !apagado {
        editar_registro(ctx, &d, "Recusada", c.user.id.get()).await;
    }
    avisar_no_topico(
        ctx,
        &d,
        &format!("❌ Provas recusadas por <@{}>", c.user.id),
    )
    .await;
    Ok(())
}

async fn buscar_registro(ctx: &Context, d: &Document) -> Option<Message> {
    let canal = d.get_str("channelId").ok()?.parse::<u64>().ok()?;
    let msg = d.get_str("messageId").ok()?.parse::<u64>().ok()?;
    ChannelId::new(canal)
        .message(&ctx.http, MessageId::new(msg))
        .await
        .ok()
}

async fn editar_registro(ctx: &Context, d: &Document, status: &str, quem: u64) {
    let Some(mut msg) = buscar_registro(ctx, d).await else {
        return;
    };
    let texto = trocar_status(&msg.content, status, quem);
    let _ = msg
        .edit(
            &ctx.http,
            EditMessage::new()
                .content(texto)
                .components(vec![])
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
}

/// `recusarDenuncia` do /desbanir para as provas da staff: marca recusada e atualiza o
/// registro no canal.
pub async fn recusar_pelo_desbanir(
    ctx: &Context,
    dados: &Dados,
    user: &serenity::User,
    member: Option<&serenity::Member>,
    id: ObjectId,
) -> bool {
    let quem = member.map_or_else(|| user.name.clone(), |m| m.display_name().to_owned());
    let Ok(Some(d)) = dados
        .banco
        .principal("denunciastaffs")
        .find_one_and_update(
            doc! { "_id": id, "status": { "$ne": "recusada" } },
            doc! { "$set": { "status": "recusada", "decididoPor": { "id": user.id.to_string(), "nome": quem, "em": DateTime::now() } } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
    else {
        return false;
    };
    avisar_no_topico(
        ctx,
        &d,
        &format!(
            "❌ Provas recusadas por <@{}> (punição desfeita pelo /desbanir)",
            user.id
        ),
    )
    .await;
    let canal = d
        .get_str("channelId")
        .ok()
        .and_then(|c| c.parse::<u64>().ok())
        .filter(|c| *c != 0);
    let msg = d
        .get_str("messageId")
        .ok()
        .and_then(|c| c.parse::<u64>().ok())
        .filter(|c| *c != 0);
    if let (Some(canal), Some(msg)) = (canal, msg)
        && let Ok(m) = ChannelId::new(canal)
            .message(&ctx.http, MessageId::new(msg))
            .await
    {
        let status = format!("➥ Status: `Recusada (punição desfeita)` por <@{}>", user.id);
        // Como `content.replace(/➥ Status: .*$/m, ...)`: só a primeira, até o fim da linha.
        let nova = match m.content.find("➥ Status: ") {
            Some(i) => {
                let fim = m.content[i..].find('\n').map_or(m.content.len(), |f| i + f);
                format!("{}{status}{}", &m.content[..i], &m.content[fim..])
            }
            None => m.content.clone(),
        };
        let _ = ChannelId::new(canal)
            .edit_message(
                &ctx.http,
                MessageId::new(msg),
                EditMessage::new()
                    .content(nova)
                    .components(vec![])
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }
    true
}

/// `avisarNoTopico`.
pub async fn avisar_no_topico(ctx: &Context, d: &Document, texto: &str) {
    let Some(t) = d
        .get_str("threadId")
        .ok()
        .and_then(|t| t.parse::<u64>().ok())
        .filter(|&n| n != 0)
        .map(ChannelId::new)
    else {
        return;
    };
    let Ok(canal) = t.to_channel(ctx).await else {
        return;
    };
    if canal
        .clone()
        .guild()
        .and_then(|g| g.thread_metadata)
        .is_some_and(|m| m.archived)
    {
        let _ = t
            .edit_thread(&ctx.http, EditThread::new().archived(false))
            .await;
    }
    let _ = t
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .content(texto)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
}

/// `registrarRecusaNoLog`.
async fn registrar_recusa_no_log(
    ctx: &Context,
    config: Option<&ConfigServidor>,
    d: &Document,
    quem: u64,
) {
    let Some(canal) = config.and_then(|c| c.canais.log).map(ChannelId::new) else {
        return;
    };
    let autor = d.get_document("autor").ok();
    let autor_id = autor.and_then(|a| a.get_str("id").ok()).unwrap_or_default();
    let staff = if autor_id.is_empty() {
        autor
            .and_then(|a| a.get_str("nome").ok())
            .filter(|n| !n.is_empty())
            .unwrap_or("?")
            .to_owned()
    } else {
        format!("<@{autor_id}>")
    };
    let contas: Vec<&str> = d
        .get_array("contas")
        .map(|a| a.iter().filter_map(Bson::as_str).collect())
        .unwrap_or_default();
    let ids = cortar(&contas.join(", "), 1024);
    let texto = |campo: &str| {
        let t = d.get_str(campo).unwrap_or_default();
        cortar(if t.is_empty() { "?" } else { t }, 1024)
    };
    let mut embed = CreateEmbed::new()
        .color(0xe7_4c_3c)
        .title("❌ Provas da staff recusadas")
        .field("👮 Staff", staff, true)
        .field(
            "🎯 ID(s)",
            if ids.is_empty() { "?".into() } else { ids },
            true,
        )
        .field("🚫 Recusada por", format!("<@{quem}>"), true)
        .field("📝 Motivo", texto("motivo"), false)
        .field("⚖️ Punição", texto("punicao"), true)
        .timestamp(Timestamp::now());
    let topico = d.get_str("threadId").unwrap_or_default();
    if !topico.is_empty() {
        embed = embed.field(
            "🔗 Tópico das provas",
            format!(
                "https://discord.com/channels/{}/{topico}",
                d.get_str("guildId").unwrap_or_default()
            ),
            true,
        );
    }
    if let Err(erro) = canal
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(embed)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        tracing::warn!(%erro, "Recusa das provas não foi para o Log administrativo");
    }
}

/// `handleModalAceite`.
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    r.adiar().await;
    let Some(guild) = m.guild_id else {
        return Ok(());
    };
    let config = config(dados, guild.get()).await;
    let (responsavel, _) = papeis(config.as_ref(), &cargos_de(m.member.as_ref()));
    if !responsavel {
        r.dizer(SO_RESPONSAVEL).await;
        return Ok(());
    }
    let campo = |nome: &str| -> String {
        m.data
            .components
            .iter()
            .flat_map(|l| &l.components)
            .find_map(|c| match c {
                serenity::ActionRowComponent::InputText(t) if t.custom_id == nome => {
                    t.value.clone()
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    let acusado = separar_contas(&campo("acusado")).join("+");
    let motivo = campo("motivo").trim().to_owned();
    if acusado.is_empty() || !acusado.split('+').all(conta_valida) {
        r.dizer("❌ ID inválido: use só números, vários com `+`.")
            .await;
        return Ok(());
    }
    if motivo.encode_utf16().count() < 2 {
        r.dizer("❌ Escreva o motivo.").await;
        return Ok(());
    }
    if config.as_ref().is_none_or(|c| c.provas_exigir_motivo) {
        let tabela = motivos::obter_tabela(&dados.banco)
            .await
            .unwrap_or_else(|_| motivos::tabela_padrao());
        if motivos::classificar(&motivo, &tabela).regra.is_empty() {
            r.dizer(&format!(
                "❌ O motivo **{}** não está na tabela de motivos. Cadastre o motivo e o tempo em **Motivos de punição** no site (ou como \"Neutro\", se não for ban nem cadeia) e tente de novo.",
                cortar(&motivo, 100)
            ))
            .await;
            return Ok(());
        }
    }
    let Some(oid) = id_do_registro(&m.data.custom_id, MODAL_ACEITE) else {
        r.dizer("ℹ️ Este registro já foi decidido.").await;
        return Ok(());
    };
    let quem = nome_de(&m.user, m.member.as_ref());
    let col = dados.banco.principal("denunciastaffs");
    let d = col
        .find_one_and_update(
            doc! { "_id": oid, "guildId": guild.to_string(), "status": "pendente" },
            doc! { "$set": {
                "status": "aceita",
                "decididoPor": { "id": m.user.id.to_string(), "nome": &quem, "em": DateTime::now() },
                "acusadoAceite": &acusado, "motivoAceite": &motivo,
            } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten();
    let Some(d) = d else {
        r.dizer("ℹ️ Este registro já foi decidido.").await;
        return Ok(());
    };
    // Não passa pela Cadeia Staff: vai direto para a fila do jogo.
    let _ = col
        .update_one(
            doc! { "_id": oid },
            doc! { "$set": { "cadeia.status": "aceita" } },
        )
        .await;
    let ponte = crate::ponte::punicao::Quem {
        id: m.user.id.to_string(),
        nome: quem.clone(),
    };
    let jogo = mandar_para_o_jogo(ctx, dados, &d, &ponte).await;
    // O resultado no jogo só aparece para quem aceitou (o registro e o tópico ficam limpos).
    editar_registro(ctx, &d, "Aceita", m.user.id.get()).await;
    avisar_no_topico(ctx, &d, &format!("✅ Provas aceitas por <@{}>", m.user.id)).await;
    r.dizer(&format!("✅ Provas aceitas.\n{jogo}")).await;
    Ok(())
}

/// `comoDenuncia`: as provas no formato de denúncia que a ponte lê.
pub fn como_denuncia(d: &Document) -> Document {
    let campo = |k: &str| d.get(k).cloned().unwrap_or(althea_mongo::bson::Bson::Null);
    doc! {
        "_id": campo("_id"), "guildId": campo("guildId"), "acusado": campo("acusadoAceite"),
        "acusadoId": campo("acusadoAceite"), "motivo": campo("motivo"), "motivoAceite": campo("motivoAceite"),
        "provas": campo("provas"), "channelId": campo("channelId"), "messageId": campo("messageId"),
        "threadId": campo("threadId"),
    }
}

/// `recusarNaCadeia`: registro de provas recusado pela Cadeia Staff (só marca).
pub async fn recusar_na_cadeia(
    ctx: &Context,
    dados: &Dados,
    c: &super::status_denuncia::Clique<'_>,
    r: &Resposta,
    d: &Document,
) {
    let Ok(oid) = d.get_object_id("_id") else {
        return;
    };
    let feito = dados
        .banco
        .principal("denunciastaffs")
        .update_one(
            doc! { "_id": oid, "cadeia.status": "" },
            doc! { "$set": { "cadeia.status": "recusada" } },
        )
        .await
        .map(|x| x.modified_count)
        .unwrap_or(0);
    if feito == 0 {
        r.dizer("ℹ️ Esta confirmação já foi processada.").await;
        return;
    }
    let mut msg = c.message.clone();
    let texto = format!(
        "{}\n❌ Recusada na Cadeia Staff ||{}|| por <@{}>",
        msg.content,
        crate::util::data_hora_brasilia(std::time::SystemTime::now()),
        c.user.id
    );
    let _ = msg
        .edit(
            &ctx.http,
            EditMessage::new()
                .content(texto)
                .components(vec![])
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
    r.dizer("❌ Recusada na Cadeia Staff.").await;
}

/// Registros antigos ainda pendentes podem ter o texto anterior.
const TEXTOS_FORA: [&str; 2] = [
    motivos::FORA_DA_TABELA,
    "Motivo fora da tabela: o responsável confere no aceite",
];

/// `trocarFora`: troca "fora da tabela" pela punição só na linha da punição.
pub fn trocar_fora(texto: &str, punicao: &str) -> String {
    TEXTOS_FORA.iter().fold(texto.to_owned(), |t, fora| {
        t.replacen(
            &format!("Punição: {fora}"),
            &format!("Punição: {punicao}"),
            1,
        )
        .replacen(
            &format!("Punição:** {fora}"),
            &format!("Punição:** {punicao}"),
            1,
        )
    })
}

/// `atualizarProvasForaDaTabela`: motivo novo cadastrado; os registros pendentes que
/// estavam fora da tabela ganham a punição na mensagem e no resumo do tópico.
pub async fn atualizar_provas_fora_da_tabela(
    ctx: &Context,
    dados: &Dados,
    tabela: &[motivos::Item],
) -> usize {
    let col = dados.banco.principal("denunciastaffs");
    let pendentes: Vec<Document> = match col
        .find(doc! { "status": "pendente", "punicao": { "$in": TEXTOS_FORA.to_vec() } })
        .limit(200)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return 0,
    };
    let eu = ctx.cache.current_user().id;
    let mut atualizadas = 0;
    for d in pendentes {
        let regra = motivos::classificar(d.get_str("motivo").unwrap_or_default(), tabela);
        if regra.regra.is_empty() {
            continue;
        }
        let punicao = motivos::punicao_do_motivo(&regra);
        let mudou = col
            .update_one(
                doc! { "_id": d.get("_id").cloned().unwrap_or(Bson::Null), "status": "pendente", "punicao": { "$in": TEXTOS_FORA.to_vec() } },
                doc! { "$set": { "punicao": &punicao } },
            )
            .await
            .is_ok_and(|r| r.modified_count > 0);
        if !mudou {
            continue;
        }
        atualizadas += 1;
        let editar = async |canal: ChannelId, msg: Message| {
            let novo = trocar_fora(&msg.content, &punicao);
            if novo != msg.content {
                let _ = canal
                    .edit_message(
                        &ctx.http,
                        msg.id,
                        EditMessage::new()
                            .content(novo)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
            }
        };
        let id = |k: &str| {
            d.get_str(k)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n != 0)
        };
        if let (Some(c), Some(m)) = (id("channelId"), id("messageId"))
            && let Ok(msg) = ChannelId::new(c)
                .message(&ctx.http, MessageId::new(m))
                .await
        {
            editar(ChannelId::new(c), msg).await;
        }
        // Primeira mensagem do tópico (o resumo com a punição).
        if let Some(t) = id("threadId") {
            let topico = ChannelId::new(t);
            let resumo = topico
                .messages(
                    &ctx.http,
                    serenity::GetMessages::new()
                        .after(MessageId::new(1))
                        .limit(5),
                )
                .await
                .ok()
                .and_then(|lista| {
                    lista.into_iter().find(|m| {
                        m.author.id == eu && trocar_fora(&m.content, &punicao) != m.content
                    })
                });
            if let Some(m) = resumo {
                editar(topico, m).await;
            }
        }
    }
    atualizadas
}

// ---------- ponte: aceite das provas e /tempban ----------

/// `resultadoNoJogo`: texto do resultado conforme o que a ponte respondeu.
pub fn resultado_no_jogo(
    ponte: Option<&crate::ponte::punicao::Aceite>,
    envio: Option<&Result<crate::ponte::punicao::Envio, String>>,
) -> String {
    use crate::ponte::punicao::Aceite;
    if matches!(ponte, Some(Aceite::SoRegistro)) {
        return "📝 Motivo neutro: só visual, não vai para o jogo.".into();
    }
    let punicao = match ponte {
        Some(Aceite::Criado(p) | Aceite::Atualizada(p) | Aceite::Reaberta(p)) => Some(p),
        _ => None,
    };
    let permanente = punicao.is_some_and(|p| {
        p.get_array("alvos").is_ok_and(|a| {
            a.iter().filter_map(Bson::as_document).any(|x| {
                x.get_str("cmd").unwrap_or_default() == "ban"
                    && crate::ponte::troca::numero(x, "tempo") == 0
            })
        })
    });
    let deu_erro = matches!(envio, Some(Err(_)));
    if permanente && !deu_erro {
        return "🔨 Ban permanente: a conta já está sendo banida no jogo.".into();
    }
    match envio {
        Some(Ok(e)) => {
            return format!(
                "📤 Enviada à gamemode ({} pedido(s)).{}",
                e.pedidos,
                if e.teste {
                    " 🧪 Modo teste: só simula."
                } else {
                    ""
                }
            );
        }
        Some(Err(erro)) => {
            return format!(
                "⚠️ Não foi para a gamemode: {erro} Use \"Enviar ao jogo\" no Relatório de punições."
            );
        }
        None => {}
    }
    match ponte {
        Some(Aceite::Criado(_) | Aceite::Atualizada(_) | Aceite::Reaberta(_)) => {
            "⏳ Esperando envio ao jogo no Relatório de punições.".into()
        }
        Some(Aceite::JaExistia { .. }) => "ℹ️ Esta punição já estava na fila do jogo.".into(),
        _ => SEM_PONTE.into(),
    }
}

/// Registra o aceite na ponte e, no modo gamemode, já envia. Devolve (aceite, envio).
async fn aceite_e_envio(
    ctx: &Context,
    dados: &Dados,
    denuncia: &Document,
    quem: &crate::ponte::punicao::Quem,
) -> (
    Option<crate::ponte::punicao::Aceite>,
    Option<Result<crate::ponte::punicao::Envio, String>>,
) {
    use crate::ponte::punicao as ponte;
    let aceite = ponte::registrar_aceite(ctx, dados, denuncia, "canal_staff", quem, None).await;
    let envio = match (&aceite, denuncia.get_object_id("_id")) {
        (Some(_), Ok(did)) => {
            ponte::enviar_no_aceite(
                ctx,
                dados,
                denuncia.get_str("guildId").unwrap_or_default(),
                did,
                quem,
            )
            .await
        }
        _ => None,
    };
    if let Some(Err(erro)) = &envio {
        tracing::warn!(
            "[PonteGm] Provas da staff {} não foram para a gamemode: {erro}",
            denuncia
                .get_object_id("_id")
                .map(|o| o.to_hex())
                .unwrap_or_default()
        );
    }
    (aceite, envio)
}

/// `mandarParaOJogo`: a punição entra na fila e, no modo gamemode, já é enviada. A ponte
/// não escreve nada no registro (o andamento fica no Relatório de punições).
async fn mandar_para_o_jogo(
    ctx: &Context,
    dados: &Dados,
    d: &Document,
    quem: &crate::ponte::punicao::Quem,
) -> String {
    let (aceite, envio) = aceite_e_envio(ctx, dados, &como_denuncia(d), quem).await;
    resultado_no_jogo(aceite.as_ref(), envio.as_ref())
}

pub const MODAL_TEMPBAN: &str = "provastaff_tempban";

/// O formulário do /tempban: o do registro, com o campo do link da denúncia.
fn modal_do_tempban() -> Value {
    let mut m = modal_do_registro();
    m["data"]["custom_id"] = json!(MODAL_TEMPBAN);
    m["data"]["title"] = json!("🔨 Tempban direto no jogo");
    let link = json!({ "type": 1, "components": [{
        "type": 4, "custom_id": "link", "label": "Link da denúncia (opcional)", "style": 1,
        "required": false, "min_length": 0, "max_length": 200,
        "placeholder": "Cole o link do tópico: a punição dela vai direto para o jogo",
    }]});
    if let Some(campos) = m["data"]["components"].as_array_mut() {
        // Antes do campo de arquivos (o último).
        let pos = campos.len().saturating_sub(1);
        campos.insert(pos, link);
    }
    m
}

/// Manda a punição direto ao jogo; com link, corrige a de uma denúncia aceita (só o responsável).
#[poise::command(slash_command, guild_only, rename = "tempban")]
pub async fn tempban(ctx: Contexto<'_>) -> Result<(), Erro> {
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let i = app.interaction;
    let Some(guild) = i.guild_id else {
        return Ok(());
    };
    let dados = ctx.data();
    let sc = ctx.serenity_context();
    let efemero = |t: &str| json!({ "type": 4, "data": { "content": t, "flags": 64 } });
    let config = config(dados, guild.get()).await;
    let (responsavel, _) = papeis(config.as_ref(), &cargos_de(i.member.as_deref()));
    if !responsavel && !crate::bloqueio::eh_dono(i.user.id.get()) {
        let _ = sc
            .http
            .create_interaction_response(
                i.id,
                &i.token,
                &efemero("🚫 Só o responsável usa o /tempban."),
                vec![],
            )
            .await;
        return Ok(());
    }
    if canal_fixo(sc, config.as_ref()).await.is_none() {
        let _ = sc
            .http
            .create_interaction_response(i.id, &i.token, &efemero(SEM_CANAL), vec![])
            .await;
        return Ok(());
    }
    let mut corpo = modal_do_tempban();
    if crate::senha::senha_ativa(config.as_ref()) {
        let (liberado, tem) =
            crate::senha::situacao(dados, i.user.id.get(), DateTime::now().timestamp_millis())
                .await;
        if !liberado {
            corpo = crate::senha::modal_da_senha(tem, "jogo", "0");
        }
    }
    let _ = sc
        .http
        .create_interaction_response(i.id, &i.token, &corpo, vec![])
        .await;
    Ok(())
}

/// `handleModalTempban`: registro já aceito, sem botões, no canal das provas; a punição vai
/// direto para o jogo. Com link, corrige a punição da denúncia.
pub async fn modal_tempban(ctx: &Context, dados: &Dados, e: EnvioFormulario) {
    let _ = e.adiar(&ctx.http).await;
    let Some(guild) = e.guild_id else { return };
    let config = config(dados, guild).await;
    let (responsavel, _) = papeis(config.as_ref(), &e.cargos);
    if !responsavel && !crate::bloqueio::eh_dono(e.usuario_id) {
        let _ = e
            .editar(&ctx.http, "🚫 Só o responsável usa o /tempban.")
            .await;
        return;
    }
    if !crate::senha::senha_do_jogo_liberada(dados, config.as_ref(), e.usuario_id).await {
        let _ = e.editar(&ctx.http, crate::senha::SENHA_VENCEU).await;
        return;
    }
    let Some(canal) = canal_fixo(ctx, config.as_ref()).await else {
        let _ = e
            .editar(&ctx.http, "❌ Canal das provas da staff não configurado.")
            .await;
        return;
    };
    let form = match ler_formulario(
        e.campo("id").unwrap_or_default(),
        e.campo("motivo").unwrap_or_default(),
        e.campo("provas").unwrap_or_default(),
    ) {
        Ok(f) => f,
        Err(erro) => {
            let _ = e.editar(&ctx.http, &erro).await;
            return;
        }
    };
    // Vai direto para o jogo: o motivo precisa estar na tabela (escolhe tempo e avisos).
    let tabela = motivos::obter_tabela(&dados.banco)
        .await
        .unwrap_or_else(|_| motivos::tabela_padrao());
    let regra = motivos::classificar(&form.motivo, &tabela);
    if regra.regra.is_empty() {
        let texto = format!(
            "❌ O motivo **{}** não está na tabela de motivos. Cadastre o motivo e o tempo em **Motivos de punição** no site e tente de novo.",
            cortar(&form.motivo, 100)
        );
        let _ = e.editar(&ctx.http, &texto).await;
        return;
    }
    let punicao = motivos::punicao_do_motivo(&regra);
    let quem = crate::ponte::punicao::Quem {
        id: e.usuario_id.to_string(),
        nome: e.nome_exibido.clone(),
    };
    let digitado = e.campo("link").unwrap_or_default().trim().to_owned();
    if !digitado.is_empty() {
        let texto = tempban_pelo_link(ctx, dados, guild, &digitado, &form, &punicao, &quem).await;
        let _ = e.editar(&ctx.http, &texto).await;
        return;
    }
    let agora = DateTime::now().timestamp_millis();
    let mut novo = documento_novo(
        guild,
        (e.usuario_id, &e.nome_exibido),
        &form,
        &punicao,
        e.anexos.len(),
        agora,
    );
    aceito_por(
        &mut novo,
        &quem,
        &form.contas.join("+"),
        &form.motivo,
        agora,
    );
    let Some(id) = gravar(dados, novo).await else {
        let _ = e
            .editar(&ctx.http, "❌ Erro ao registrar. Tente novamente.")
            .await;
        return;
    };
    let status = format!("`Aceita` por <@{}>", e.usuario_id);
    let publicado = publicar_registro(
        ctx,
        dados,
        canal,
        id,
        Novo {
            guild,
            staff: e.usuario_id,
            form: &form,
            punicao: &punicao,
            anexos: &e.anexos,
            status: &status,
            botoes: false,
        },
    )
    .await;
    let (topico, dms) = match publicado {
        Ok((_, t, d)) => (t, d),
        Err(erro) => {
            tracing::error!(%erro, "/tempban: erro ao publicar");
            let _ = e
                .editar(&ctx.http, "❌ Erro ao registrar. Tente novamente.")
                .await;
            return;
        }
    };
    // O resultado no jogo só aparece para quem usou o comando.
    let d = dados
        .banco
        .principal("denunciastaffs")
        .find_one(doc! { "_id": id })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let jogo = mandar_para_o_jogo(ctx, dados, &d, &quem).await;
    let _ = publicar_painel(ctx, dados, guild, canal).await;
    let com_topico = topico.map_or(String::new(), |t| format!(" com o tópico <#{t}>"));
    let enviadas = if dms > 0 {
        format!("\n📨 {dms} DM(s) enviada(s).")
    } else {
        String::new()
    };
    let _ = e
        .editar(
            &ctx.http,
            &format!("✅ Tempban registrado{com_topico}.\n{jogo}{enviadas}"),
        )
        .await;
}

/// Marca o documento novo como já aceito por `quem` (o /tempban não tem botões).
fn aceito_por(
    d: &mut Document,
    quem: &crate::ponte::punicao::Quem,
    acusado: &str,
    motivo: &str,
    agora: i64,
) {
    d.insert("status", "aceita");
    d.insert(
        "decididoPor",
        doc! { "id": &quem.id, "nome": &quem.nome, "em": DateTime::from_millis(agora) },
    );
    d.insert("acusadoAceite", acusado);
    d.insert("motivoAceite", motivo);
    d.insert(
        "cadeia",
        doc! { "canalId": "", "msgId": "", "status": "aceita" },
    );
}

async fn gravar(dados: &Dados, d: Document) -> Option<ObjectId> {
    match dados.banco.principal("denunciastaffs").insert_one(d).await {
        Ok(r) => r.inserted_id.as_object_id(),
        Err(erro) => {
            tracing::error!(%erro, "provas da staff: erro ao gravar");
            None
        }
    }
}

/// `tempbanPeloLink`: a punição da denúncia aceita é refeita com o ID e o motivo do
/// formulário e, no modo gamemode, já vai para o jogo. Devolve a resposta.
async fn tempban_pelo_link(
    ctx: &Context,
    dados: &Dados,
    guild: u64,
    digitado: &str,
    form: &Formulario,
    punicao: &str,
    quem: &crate::ponte::punicao::Quem,
) -> String {
    use crate::ponte::punicao::Aceite;
    let Some((g, canal, msg)) = super::link::ler_link(digitado) else {
        return "❌ Link inválido: cole o link do tópico ou da mensagem da denúncia.".into();
    };
    if g != guild {
        return "❌ Esse link é de outro servidor.".into();
    }
    let guild_txt = guild.to_string();
    let Some(achada) =
        crate::ponte::desbanir::denuncia_pelo_link(dados, &guild_txt, canal, msg).await
    else {
        return "❌ Não achei a denúncia desse link.".into();
    };
    let Ok(did) = achada.get_object_id("_id") else {
        return "❌ Não achei a denúncia desse link.".into();
    };
    let original = match dados.banco.denuncias().find_one(doc! { "_id": did }).await {
        Ok(Some(d)) => Some(d),
        _ => dados
            .banco
            .principal("denunciastaffs")
            .find_one(doc! { "_id": did })
            .await
            .ok()
            .flatten(),
    };
    if original.as_ref().and_then(|o| o.get_str("status").ok()) != Some("aceita") {
        return "❌ Essa denúncia ainda não foi aceita. Aceite ela antes de mandar a punição ao jogo.".into();
    }
    let acusado = form.contas.join("+");
    let mut denuncia = achada.clone();
    denuncia.insert("guildId", &guild_txt);
    denuncia.insert("acusadoId", &acusado);
    denuncia.insert("motivoAceite", &form.motivo);
    let mut aceite =
        crate::ponte::punicao::registrar_aceite(ctx, dados, &denuncia, "canal_staff", quem, None)
            .await;
    if let Some(Aceite::JaExistia { status, .. }) = &aceite
        && status == "executando"
    {
        return "ℹ️ A punição dessa denúncia já foi enviada ao jogo e está esperando a resposta. Espere o resultado no Relatório de punições antes de mandar de novo.".into();
    }
    let mut titulo = "Punição da denúncia atualizada";
    if let Some(Aceite::JaExistia { status, .. }) = &aceite
        && status != "aceita"
    {
        // Já aplicada (ou cancelada sem dar para refazer): vira uma punição nova, ligada à
        // mesma denúncia (link e tópico), só com o que o formulário mandou.
        let agora = DateTime::now().timestamp_millis();
        let mut novo = documento_novo(
            guild,
            (quem.id.parse().unwrap_or(0), &quem.nome),
            form,
            punicao,
            0,
            agora,
        );
        novo.insert("provas", "");
        aceito_por(&mut novo, quem, &acusado, &form.motivo, agora);
        for k in ["channelId", "messageId", "threadId"] {
            novo.insert(k, achada.get_str(k).unwrap_or_default());
        }
        let Some(id) = gravar(dados, novo.clone()).await else {
            return "❌ Erro ao registrar. Tente novamente.".into();
        };
        novo.insert("_id", id);
        denuncia = como_denuncia(&novo);
        aceite = crate::ponte::punicao::registrar_aceite(
            ctx,
            dados,
            &denuncia,
            "canal_staff",
            quem,
            None,
        )
        .await;
        titulo = "Punição nova da denúncia (a anterior já tinha sido aplicada)";
    } else {
        let _ = dados
            .banco
            .denuncias()
            .update_one(
                doc! { "_id": did },
                doc! { "$set": { "acusadoId": &acusado, "motivoAceite": &form.motivo } },
            )
            .await;
    }
    let envio = match (&aceite, denuncia.get_object_id("_id")) {
        (Some(_), Ok(id)) => {
            crate::ponte::punicao::enviar_no_aceite(ctx, dados, &guild_txt, id, quem).await
        }
        _ => None,
    };
    if let Some(Err(erro)) = &envio {
        tracing::warn!(
            "[PonteGm] /tempban pelo link da denúncia {did} não foi para a gamemode: {erro}"
        );
    }
    format!(
        "✅ {titulo}: {acusado} por ({}).\n{}",
        cortar(&form.motivo, 200),
        resultado_no_jogo(aceite.as_ref(), envio.as_ref())
    )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn formulario_e_textos() {
        let f = ler_formulario(" 123+456 ", " DM ", "").expect("ok");
        assert_eq!(f.contas, ["123", "456"]);
        assert_eq!(f.motivo, "DM");
        assert_eq!(
            ler_formulario("", "DM", "").expect_err("vazio"),
            "❌ Nenhum ID informado."
        );
        assert!(
            ler_formulario("1234567890", "DM", "")
                .expect_err("longo")
                .starts_with("❌ ID inválido: `1234567890`")
        );
        assert_eq!(
            ler_formulario("1+2+3+4+5+6+7+8+9+10+11", "DM", "").expect_err("muitos"),
            "❌ No máximo 10 IDs por registro."
        );
        assert_eq!(
            ler_formulario("1", "a", "").expect_err("motivo"),
            "❌ Preencha o motivo."
        );
        assert_eq!(rotulo_ids(&["1".into(), "2".into()]), "1, 2");
        assert_eq!(
            rotulo_ids(&["1".into(), "2".into(), "3".into(), "4".into(), "5".into()]),
            "1, 2, 3 +2"
        );
        let mut de = std::collections::HashMap::new();
        de.insert("123".to_owned(), "99".to_owned());
        let t = texto_do_registro(
            7,
            &f.contas,
            &de,
            "DM",
            "Ban de 5 dias + 1 aviso",
            "",
            2,
            "`Pendente`",
        );
        assert_eq!(
            t,
            "➥ Staff: ||<@7>||\n➥ ID(s):\n  • 123 — (<@99>)\n  • 456\n➥ Motivo: DM\n➥ Punição: Ban de 5 dias + 1 aviso\n➥ Provas: 2 arquivo(s) no tópico\n➥ Status: `Pendente`"
        );
        assert_eq!(
            trocar_status(&t, "Aceita", 5).lines().last(),
            Some("➥ Status: `Aceita` por <@5>")
        );
    }

    #[test]
    fn papeis_da_staff() {
        let mut c = ConfigServidor::do_documento(&doc! {});
        c.cargos.responsavel_admin = Some(1);
        c.cargos.suporte = Some(2);
        assert_eq!(papeis(Some(&c), &[1]), (true, true));
        assert_eq!(papeis(Some(&c), &[2]), (false, true));
        assert_eq!(papeis(Some(&c), &[3]), (false, false));
        assert_eq!(papeis(None, &[1]), (false, false));
    }

    #[test]
    fn resultado_e_formulario_do_tempban() {
        use crate::ponte::punicao::{Aceite, Envio};
        let ban0 = doc! { "alvos": [{ "cmd": "ban", "tempo": 0 }] };
        let ban3 = doc! { "alvos": [{ "cmd": "ban", "tempo": 3 }] };
        assert_eq!(
            resultado_no_jogo(Some(&Aceite::SoRegistro), None),
            "📝 Motivo neutro: só visual, não vai para o jogo."
        );
        assert_eq!(
            resultado_no_jogo(Some(&Aceite::Criado(ban0.clone())), None),
            "🔨 Ban permanente: a conta já está sendo banida no jogo."
        );
        let erro: Result<Envio, String> = Err("Sem conexão.".into());
        assert!(
            resultado_no_jogo(Some(&Aceite::Criado(ban0)), Some(&erro))
                .starts_with("⚠️ Não foi para a gamemode: Sem conexão. Use")
        );
        let ok: Result<Envio, String> = Ok(Envio {
            pedidos: 2,
            teste: true,
        });
        assert_eq!(
            resultado_no_jogo(Some(&Aceite::Criado(ban3.clone())), Some(&ok)),
            "📤 Enviada à gamemode (2 pedido(s)). 🧪 Modo teste: só simula."
        );
        assert_eq!(
            resultado_no_jogo(Some(&Aceite::Atualizada(ban3)), None),
            "⏳ Esperando envio ao jogo no Relatório de punições."
        );
        let ja = Aceite::JaExistia {
            aceito_por: String::new(),
            status: "aceita".into(),
        };
        assert_eq!(
            resultado_no_jogo(Some(&ja), None),
            "ℹ️ Esta punição já estava na fila do jogo."
        );
        assert_eq!(resultado_no_jogo(None, None), SEM_PONTE);
        let m = modal_do_tempban();
        assert_eq!(m["data"]["custom_id"], MODAL_TEMPBAN);
        let campos = m["data"]["components"].as_array().expect("campos");
        assert_eq!(campos.len(), 5);
        assert_eq!(campos[3]["components"][0]["custom_id"], "link");
        assert_eq!(campos[4]["type"], 18);
    }

    #[test]
    fn troca_so_a_linha_da_punicao() {
        let t = "➥ Motivo: Fora da tabela\n➥ Punição: Fora da tabela";
        assert_eq!(
            trocar_fora(t, "Ban de 3 dias"),
            "➥ Motivo: Fora da tabela\n➥ Punição: Ban de 3 dias"
        );
        assert_eq!(
            trocar_fora("> **Punição:** Fora da tabela", "Neutro"),
            "> **Punição:** Neutro"
        );
        assert_eq!(trocar_fora("x", "y"), "x");
    }
}
