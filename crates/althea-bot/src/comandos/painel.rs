//! Porta de `commands/painel.js` e do tratamento do painel em
//! `Handlers/interactionHandler.js`: `/painel` e `!painel` abrem o painel de
//! configuração (canais, cargos, isentos, manutenção e opções). O menu edita a
//! própria mensagem do painel, que some depois de 5 minutos. Cada mudança vai para o
//! histórico do painel (`painelhistoricos`).

use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{
    ActionRowComponent, ComponentInteraction, ComponentInteractionDataKind, Context,
    CreateActionRow, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, EditMessage, GuildId, Message, MessageId,
    ModalInteraction, Permissions, Timestamp,
};

use super::status_denuncia::tag;
use crate::estado::{Contexto, Dados, Erro};
use crate::servidor::ConfigServidor;

pub const MENU: &str = "panel_menu";
pub const MODAIS: [&str; 7] = [
    "channels_modal_1",
    "channels_modal_2",
    "channels_modal_3",
    "roles_modal_1",
    "roles_modal_2",
    "auto_analysis_modal",
    "global_exempt_users_modal",
];
const DURACAO: Duration = Duration::from_secs(5 * 60);
const ANALISE_MIN: u64 = 5;
const ANALISE_MAX: u64 = 240;
const SEM_PERMISSAO: &str = "❌ Sem permissão.";

pub fn e_modal(id: &str) -> bool {
    MODAIS.contains(&id)
}

// ---------- leitura da configuração crua ----------

fn texto_de(d: &Document, grupo: &str, chave: &str) -> String {
    match d.get_document(grupo).ok().and_then(|g| g.get(chave)) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Null) | None => String::new(),
        Some(b) => b.to_string(),
    }
}

fn canal(d: &Document, k: &str) -> String {
    texto_de(d, "channels", k)
}

fn cargo(d: &Document, k: &str) -> String {
    texto_de(d, "roles", k)
}

/// Campo booleano que só desliga com `false` (padrão ligado).
fn ligado(d: Option<&Document>, k: &str) -> bool {
    d.and_then(|d| d.get_bool(k).ok()) != Some(false)
}

fn manutencao(d: Option<&Document>) -> bool {
    d.and_then(|d| d.get_bool("manutencaoDenuncia").ok()) == Some(true)
}

fn minutos_analise(d: Option<&Document>) -> u64 {
    d.map(ConfigServidor::do_documento)
        .map_or(30, |c| c.minutos_analise_automatica())
}

fn texto_analise(d: Option<&Document>) -> String {
    if ligado(d, "analiseAutomatica") {
        format!("🟢 **Após {} min** reivindicada", minutos_analise(d))
    } else {
        "⚪ **Desligada**".into()
    }
}

fn texto_topicos(d: Option<&Document>) -> &'static str {
    if ligado(d, "topicosPrivados") {
        "🔒 **Privados** (todos os acusados no banco)"
    } else {
        "🌐 **Sempre públicos**"
    }
}

fn texto_alerta(d: Option<&Document>) -> &'static str {
    if ligado(d, "alertaMotivoCritico") {
        "🟢 **Marcação do responsável ativada**"
    } else {
        "⚪ **Marcação do responsável desativada**"
    }
}

fn texto_pendencias(d: Option<&Document>, longo: bool) -> &'static str {
    match (ligado(d, "bloquearReivindicacaoComPendentes"), longo) {
        (true, true) => "🟢 **Bloqueio ativado neste servidor**",
        (false, true) => "⚪ **Bloqueio desativado neste servidor**",
        (true, false) => "🟢 **Bloqueio ativado**",
        (false, false) => "⚪ **Bloqueio desativado**",
    }
}

fn texto_estado(d: Option<&Document>) -> &'static str {
    if manutencao(d) {
        "🔴 **Denúncias em manutenção**"
    } else {
        "🟢 **Denúncias disponíveis**"
    }
}

/// Nomes para a tela: canal deste servidor, canal externo e cargo.
struct Nomes<'a> {
    ctx: &'a Context,
    guild: GuildId,
}

impl Nomes<'_> {
    /// `getChannelName`.
    fn canal(&self, id: &str) -> String {
        if id.is_empty() {
            return "`Não configurado`".into();
        }
        let existe = id.parse::<u64>().ok().filter(|&n| n != 0).is_some_and(|n| {
            self.ctx.cache.guild(self.guild).is_some_and(|g| {
                g.channels.contains_key(&serenity::ChannelId::new(n))
                    || g.threads.iter().any(|t| t.id.get() == n)
            })
        });
        if existe {
            format!("<#{id}> `{id}`")
        } else {
            "`Canal não encontrado`".into()
        }
    }

    /// `getExternalChannelName`.
    fn externo(id: &str) -> String {
        if id.is_empty() {
            "`Não configurado`".into()
        } else {
            format!("<#{id}> `{id}`")
        }
    }

    /// `getRoleName`.
    fn cargo(id: &str) -> String {
        if id.is_empty() {
            "`Não configurado`".into()
        } else {
            format!("<@&{id}> `{id}`")
        }
    }
}

// ---------- permissão ----------

/// `hasPermission`: administrador do servidor, o bot de suporte, ou o cargo de
/// fundador (com fundador escolhido) ou de responsável.
fn pode(
    user: u64,
    permissoes: Option<Permissions>,
    cargos: &[u64],
    config: Option<&Document>,
) -> bool {
    if permissoes.is_some_and(Permissions::administrator) {
        return true;
    }
    if std::env::var("SUPORTE_BOT_ID")
        .ok()
        .is_some_and(|s| !s.is_empty() && s == user.to_string())
    {
        return true;
    }
    let Some(d) = config else { return false };
    let fundador = cargo(d, "fundador");
    let escolhido = if fundador.is_empty() {
        cargo(d, "responsavel_admin")
    } else {
        fundador
    };
    escolhido.parse::<u64>().is_ok_and(|c| cargos.contains(&c))
}

async fn config_crua(dados: &Dados, guild: GuildId) -> Option<Document> {
    dados
        .banco
        .principal("configs")
        .find_one(doc! { "guildId": guild.to_string() })
        .await
        .ok()
        .flatten()
}

// ---------- telas ----------

fn menu(config: Option<&Document>) -> CreateActionRow {
    let opcao = |rotulo: &str, valor: &str, descricao: String, emoji: char| {
        CreateSelectMenuOption::new(rotulo, valor)
            .description(descricao)
            .emoji(emoji)
    };
    let analise = if ligado(config, "analiseAutomatica") {
        format!(
            "Ligada: após {} min. Mudar tempo ou desligar",
            minutos_analise(config)
        )
    } else {
        "Desligada. Ligar e escolher o tempo".into()
    };
    let opcoes = vec![
        opcao(
            "Ver configurações",
            "view_config",
            "Visualizar o estado atual do servidor".into(),
            '📋',
        ),
        opcao(
            "Usuários isentos",
            "edit_exempt_users",
            "Lista global de usuários sem bloqueios".into(),
            '🛡',
        ),
        opcao(
            "Canais principais",
            "edit_channels_1",
            "PC, Mobile, Cadeia Staff e Relatório de punições".into(),
            '📌',
        ),
        opcao(
            "Canais administrativos",
            "edit_channels_2",
            "Log, backup, armazém, análise e top diário".into(),
            '🛠',
        ),
        opcao(
            "Canais externos",
            "edit_channels_3",
            "Registro, cloud e canal fixo de denúncias".into(),
            '🌐',
        ),
        opcao(
            "Manutenção de denúncias",
            "toggle_maintenance",
            if manutencao(config) {
                "Desativar manutenção"
            } else {
                "Ativar manutenção"
            }
            .into(),
            '🛠',
        ),
        opcao(
            "Bloqueio de pendências anteriores",
            "toggle_pending_claim_block",
            if ligado(config, "bloquearReivindicacaoComPendentes") {
                "Desativar neste servidor"
            } else {
                "Ativar neste servidor"
            }
            .into(),
            '⏳',
        ),
        opcao(
            "Alerta de motivo crítico",
            "toggle_critical_alert",
            if ligado(config, "alertaMotivoCritico") {
                "Parar de marcar o responsável (zaralho, hack...)"
            } else {
                "Voltar a marcar o responsável (zaralho, hack...)"
            }
            .into(),
            '🚨',
        ),
        opcao(
            "Tópicos privados",
            "toggle_private_threads",
            if ligado(config, "topicosPrivados") {
                "Desligar: toda denúncia abre em tópico público"
            } else {
                "Ligar: denúncia com acusado no banco abre privada"
            }
            .into(),
            '🔒',
        ),
        opcao("Análise automática", "edit_auto_analysis", analise, '🔎'),
        opcao(
            "Cargos principais",
            "edit_roles_1",
            "Cargos Mobile, PC e Suporte".into(),
            '👥',
        ),
        opcao(
            "Cargos administrativos",
            "edit_roles_2",
            "Administrador e responsável".into(),
            '🧑',
        ),
    ];
    CreateActionRow::SelectMenu(
        CreateSelectMenu::new(MENU, CreateSelectMenuKind::String { options: opcoes })
            .placeholder("⚙️ Escolha uma categoria..."),
    )
}

/// Embed da abertura do painel (`abrirPainel`).
fn embed_abertura(
    n: &Nomes<'_>,
    nome_servidor: &str,
    icone: Option<String>,
    d: Option<&Document>,
    isentos: usize,
) -> CreateEmbed {
    let vazio = Document::new();
    let c = d.unwrap_or(&vazio);
    let mut autor = CreateEmbedAuthor::new(format!("{nome_servidor} • Central de Configuração"));
    if let Some(i) = icone {
        autor = autor.icon_url(i);
    }
    CreateEmbed::new()
        .color(0x2b_2d_31)
        .author(autor)
        .title("⚙️ Painel de Configurações")
        .description("Gerencie os canais e cargos usados pelo sistema de denúncias.\nUse o menu abaixo para consultar ou editar os registros salvos.")
        .field("📌 Canais principais", canais_principais(n, c), false)
        .field("🛠️ Canais administrativos", canais_admin(n, c), false)
        .field("👥 Cargos", cargos_texto(c), false)
        .field(
            "🛡️ Isenções globais",
            format!("**{isentos}** usuário(s) isento(s) de filtros e restrições em todos os servidores."),
            false,
        )
        .field("🛠️ Estado do sistema", texto_estado(d), false)
        .field("⏳ Pendências anteriores", texto_pendencias(d, true), false)
        .field("🚨 Alerta de motivo crítico", texto_alerta(d), false)
        .field("🧵 Tópicos das denúncias", texto_topicos(d), false)
        .timestamp(Timestamp::now())
        .footer(CreateEmbedFooter::new("Painel temporário • expira em 5 minutos"))
}

fn canais_principais(n: &Nomes<'_>, c: &Document) -> String {
    [
        format!("🖥️ **PC** {}", n.canal(&canal(c, "pc"))),
        format!("📱 **Mobile** {}", n.canal(&canal(c, "mobile"))),
        format!("🧾 **Cadeia Staff** {}", n.canal(&canal(c, "logs"))),
    ]
    .join("\n")
}

fn canais_admin(n: &Nomes<'_>, c: &Document) -> String {
    [
        format!("📋 **Log Admin** {}", n.canal(&canal(c, "log"))),
        format!("💾 **Backup** {}", n.canal(&canal(c, "backup"))),
        format!("🗄️ **Armazem** {}", n.canal(&canal(c, "armazem"))),
        format!(
            "🌐 **Registro externo** {}",
            Nomes::externo(&canal(c, "registro"))
        ),
        format!(
            "☁️ **Cloud externo** {}",
            Nomes::externo(&canal(c, "cloud"))
        ),
        format!(
            "📣 **Canal de denúncias** {}",
            Nomes::externo(&canal(c, "canalDenuncia"))
        ),
        format!("🔎 **Análise** {}", n.canal(&canal(c, "analysis"))),
        format!("🏆 **Top Diário** {}", n.canal(&canal(c, "topDaily"))),
        format!(
            "📑 **Relatório de punições** {}",
            n.canal(&canal(c, "relatorioPunicoes"))
        ),
    ]
    .join("\n")
}

fn cargos_texto(c: &Document) -> String {
    [
        format!("📱 **Mobile** {}", Nomes::cargo(&cargo(c, "permitido"))),
        format!("🖥️ **PC** {}", Nomes::cargo(&cargo(c, "pc"))),
        format!(
            "🧑‍💼 **Administrador** {}",
            Nomes::cargo(&cargo(c, "administrador"))
        ),
        format!(
            "🧑‍🔧 **Responsável** {}",
            Nomes::cargo(&cargo(c, "responsavel_admin"))
        ),
    ]
    .join("\n")
}

/// `buildPanelEmbed`: a tela depois de cada mudança.
fn embed_painel(n: &Nomes<'_>, d: Option<&Document>, isentos: usize) -> CreateEmbed {
    let vazio = Document::new();
    let c = d.unwrap_or(&vazio);
    let m = manutencao(d);
    CreateEmbed::new()
        .color(if m { 0xf0_a5_00 } else { 0x2b_2d_31 })
        .title("⚙️ Painel de Configurações")
        .description(format!(
            "Gerencie os canais e cargos do sistema de denúncias.\n\n{}",
            if m {
                "🛠️ **Status:** denúncias em manutenção"
            } else {
                "🟢 **Status:** denúncias disponíveis"
            }
        ))
        .field(
            "📌 Canais de entrada",
            [
                format!("🖥️ PC {}", n.canal(&canal(c, "pc"))),
                format!("📱 Mobile {}", n.canal(&canal(c, "mobile"))),
                format!("🧾 Cadeia Staff {}", n.canal(&canal(c, "logs"))),
            ]
            .join("\n"),
            true,
        )
        .field(
            "📦 Armazenamento e logs",
            [
                format!("💾 Backup {}", n.canal(&canal(c, "backup"))),
                format!("🗄️ Armazem {}", n.canal(&canal(c, "armazem"))),
                format!("📋 Log Admin {}", n.canal(&canal(c, "log"))),
            ]
            .join("\n"),
            true,
        )
        .field(
            "🌐 Canais externos",
            [
                format!("Registro {}", Nomes::externo(&canal(c, "registro"))),
                format!("Cloud {}", Nomes::externo(&canal(c, "cloud"))),
                format!(
                    "Canal de denúncias {}",
                    Nomes::externo(&canal(c, "canalDenuncia"))
                ),
            ]
            .join("\n"),
            false,
        )
        .field(
            "👥 Cargos",
            [
                format!("📱 Mobile {}", Nomes::cargo(&cargo(c, "permitido"))),
                format!("🖥️ PC {}", Nomes::cargo(&cargo(c, "pc"))),
                format!(
                    "🧑‍💼 Administrador {}",
                    Nomes::cargo(&cargo(c, "administrador"))
                ),
                format!(
                    "🧑‍🔧 Responsável {}",
                    Nomes::cargo(&cargo(c, "responsavel_admin"))
                ),
            ]
            .join("\n"),
            true,
        )
        .field(
            "🛡️ Isenções",
            format!("**{isentos}** usuário(s) isento(s)"),
            true,
        )
        .field("⏳ Pendências anteriores", texto_pendencias(d, false), true)
        .field("🚨 Alerta de motivo crítico", texto_alerta(d), true)
        .field("🧵 Tópicos das denúncias", texto_topicos(d), true)
        .field("🔎 Análise automática", texto_analise(d), true)
        .footer(CreateEmbedFooter::new(
            "Selecione uma categoria abaixo para editar",
        ))
        .timestamp(Timestamp::now())
}

/// `atualizarPainelCategoria`: a tela da categoria escolhida.
fn embed_categoria(
    n: &Nomes<'_>,
    categoria: &str,
    d: Option<&Document>,
    isentos: usize,
) -> CreateEmbed {
    let vazio = Document::new();
    let c = d.unwrap_or(&vazio);
    let (titulo, corpo, dica): (&str, String, &str) = match categoria {
        "edit_exempt_users" => (
            "🛡️ Usuários isentos",
            format!("**{isentos}** usuário(s) configurado(s)"),
            "IDs salvos na lista global de isenções.",
        ),
        "edit_channels_1" => (
            "📌 Canais principais",
            [
                format!("🖥️ PC: {}", n.canal(&canal(c, "pc"))),
                format!("📱 Mobile: {}", n.canal(&canal(c, "mobile"))),
                format!("🧾 Cadeia Staff: {}", n.canal(&canal(c, "logs"))),
                format!(
                    "📑 Relatório de punições: {}",
                    n.canal(&canal(c, "relatorioPunicoes"))
                ),
            ]
            .join("\n"),
            "Canais usados para receber as denúncias.",
        ),
        "edit_channels_2" => (
            "📦 Canais administrativos",
            [
                format!("📋 Log Admin: {}", n.canal(&canal(c, "log"))),
                format!("💾 Backup: {}", n.canal(&canal(c, "backup"))),
                format!("🗄️ Armazem: {}", n.canal(&canal(c, "armazem"))),
                format!("🔎 Análise: {}", n.canal(&canal(c, "analysis"))),
                format!("🏆 Top Diário: {}", n.canal(&canal(c, "topDaily"))),
            ]
            .join("\n"),
            "Canais locais de log, backup e análise.",
        ),
        "edit_channels_3" => (
            "🌐 Canais externos",
            [
                format!("Registro: {}", Nomes::externo(&canal(c, "registro"))),
                format!("Cloud: {}", Nomes::externo(&canal(c, "cloud"))),
                format!(
                    "Canal de denúncias: {}",
                    Nomes::externo(&canal(c, "canalDenuncia"))
                ),
            ]
            .join("\n"),
            "Canais externos usados para espelhamento e arquivamento.",
        ),
        "edit_roles_1" => (
            "👥 Cargos principais",
            [
                format!("📱 Mobile: {}", Nomes::cargo(&cargo(c, "permitido"))),
                format!("🖥️ PC: {}", Nomes::cargo(&cargo(c, "pc"))),
                format!("🛟 Suporte: {}", Nomes::cargo(&cargo(c, "suporte"))),
            ]
            .join("\n"),
            "Cargos para abrir denúncias e o de suporte (Upar provas do /provastaff).",
        ),
        "edit_roles_2" => (
            "🧑‍💼 Cargos administrativos",
            [
                format!(
                    "🧑‍💼 Administrador: {}",
                    Nomes::cargo(&cargo(c, "administrador"))
                ),
                format!(
                    "🧑‍🔧 Responsável: {}",
                    Nomes::cargo(&cargo(c, "responsavel_admin"))
                ),
            ]
            .join("\n"),
            "Cargos usados nas ações administrativas.",
        ),
        "edit_auto_analysis" => (
            "🔎 Análise automática",
            texto_analise(d),
            "Denúncia reivindicada e parada vai sozinha para análise depois desse tempo. Escreva 0 para desligar.",
        ),
        _ => (
            "⚙️ Configuração",
            "Nenhuma categoria selecionada.".into(),
            "",
        ),
    };
    CreateEmbed::new()
        .color(0x58_65_f2)
        .title(titulo)
        .description(format!(
            "{corpo}\n\n{dica}\n\nEdite os dados no formulário que será aberto."
        ))
        .footer(CreateEmbedFooter::new(
            "Sistema Althea • Painel de configurações",
        ))
        .timestamp(Timestamp::now())
}

// ---------- formulários ----------

fn campo(id: &str, rotulo: &str, dica: &str, obrigatorio: bool, valor: &str) -> Value {
    let mut c = json!({
        "type": 4, "custom_id": id, "label": rotulo, "placeholder": dica,
        "style": 1, "required": obrigatorio, "max_length": 25
    });
    if !valor.is_empty() {
        c["value"] = json!(valor);
    }
    json!({ "type": 1, "components": [c] })
}

/// Os formulários de cada categoria (`createChannelsModal1` e os outros).
pub fn formulario(categoria: &str, d: Option<&Document>, isentos: &[String]) -> Option<Value> {
    let vazio = Document::new();
    let c = d.unwrap_or(&vazio);
    let (id, titulo, campos) = match categoria {
        "edit_channels_1" => (
            "channels_modal_1",
            "Canais principais | Parte 1",
            vec![
                campo(
                    "pc_channel",
                    "ID do canal de denúncias PC",
                    "Cole aqui o ID numérico do canal PC",
                    true,
                    &canal(c, "pc"),
                ),
                campo(
                    "mobile_channel",
                    "ID do canal de denúncias Mobile",
                    "Cole aqui o ID numérico do canal Mobile",
                    true,
                    &canal(c, "mobile"),
                ),
                campo(
                    "logs_channel",
                    "ID da Cadeia Staff",
                    "Canal onde a equipe acompanha as denúncias",
                    true,
                    &canal(c, "logs"),
                ),
                campo(
                    "relatorio_punicoes_channel",
                    "ID do Relatório de punições (opcional)",
                    "Histórico das punições aplicadas no jogo",
                    false,
                    &canal(c, "relatorioPunicoes"),
                ),
                campo(
                    "provas_staff_channel",
                    "ID do canal de provas da staff (opcional)",
                    "Canal fixo do /provastaff",
                    false,
                    &canal(c, "provasStaff"),
                ),
            ],
        ),
        "edit_channels_2" => (
            "channels_modal_2",
            "Canais administrativos | Parte 2",
            vec![
                campo(
                    "log_admin_channel",
                    "ID do log administrativo",
                    "Registros de ações e decisões da moderação",
                    false,
                    &canal(c, "log"),
                ),
                campo(
                    "backup_channel",
                    "ID do canal de backup",
                    "Destino adicional para os arquivos arquivados",
                    false,
                    &canal(c, "backup"),
                ),
                campo(
                    "armazem_channel",
                    "ID do armazém de denúncias",
                    "Canal usado para armazenar cópias",
                    false,
                    &canal(c, "armazem"),
                ),
                campo(
                    "analysis_channel",
                    "ID do canal de análise",
                    "Canal onde denúncias em análise são publicadas",
                    false,
                    &canal(c, "analysis"),
                ),
                campo(
                    "top_daily_channel",
                    "ID do canal Top Diário",
                    "Canal onde o ranking diário será enviado",
                    false,
                    &canal(c, "topDaily"),
                ),
            ],
        ),
        "edit_channels_3" => (
            "channels_modal_3",
            "Canais externos e espelhos",
            vec![
                campo(
                    "registro_channel",
                    "ID do canal externo de registro",
                    "Canal de registro em outro servidor",
                    false,
                    &canal(c, "registro"),
                ),
                campo(
                    "cloud_channel",
                    "ID do canal Cloud externo",
                    "Canal principal para arquivamento Cloud",
                    false,
                    &canal(c, "cloud"),
                ),
                campo(
                    "canal_denuncia_channel",
                    "ID do canal fixo de denúncias",
                    "Canal central para abrir novas denúncias",
                    false,
                    &canal(c, "canalDenuncia"),
                ),
            ],
        ),
        "edit_roles_1" => (
            "roles_modal_1",
            "Cargos de acesso | Parte 1",
            vec![
                campo(
                    "permitido_role",
                    "ID do cargo permitido Mobile",
                    "Cargo que pode abrir denúncias Mobile",
                    true,
                    &cargo(c, "permitido"),
                ),
                campo(
                    "pc_role",
                    "ID do cargo permitido PC",
                    "Cargo que pode abrir denúncias PC",
                    true,
                    &cargo(c, "pc"),
                ),
                campo(
                    "suporte_role",
                    "ID do cargo Suporte (opcional)",
                    "Pode usar o botão Upar provas do /provastaff",
                    false,
                    &cargo(c, "suporte"),
                ),
            ],
        ),
        "edit_roles_2" => (
            "roles_modal_2",
            "Cargos administrativos | Parte 2",
            vec![
                campo(
                    "admin_role",
                    "ID do cargo Administrador",
                    "Cargo para ações gerais de moderação",
                    false,
                    &cargo(c, "administrador"),
                ),
                campo(
                    "resp_admin_role",
                    "ID do cargo Responsável Admin",
                    "Cargo com permissão para finalizar denúncias",
                    false,
                    &cargo(c, "responsavel_admin"),
                ),
                campo(
                    "fundador_role",
                    "ID do cargo Fundador (opcional)",
                    "Só ele entra no painel do bot e nas configurações do site",
                    false,
                    &cargo(c, "fundador"),
                ),
            ],
        ),
        "edit_auto_analysis" => {
            let valor = if ligado(d, "analiseAutomatica") {
                minutos_analise(d).to_string()
            } else {
                "0".into()
            };
            let mut f = campo(
                "auto_analysis_minutes",
                &format!("Minutos ({ANALISE_MIN} a {ANALISE_MAX}) ou 0 para desligar"),
                "Ex.: 30",
                true,
                &valor,
            );
            f["components"][0]["max_length"] = json!(3);
            ("auto_analysis_modal", "Análise automática", vec![f])
        }
        "edit_exempt_users" => {
            let mut f = campo(
                "exempt_user_ids",
                "IDs Discord isentos, separados por vírgula",
                "Ex.: 123456789012345678, 987654321098765432",
                false,
                &isentos.join(", "),
            );
            f["components"][0]["style"] = json!(2);
            f["components"][0]["max_length"] = json!(4000);
            (
                "global_exempt_users_modal",
                "Usuários isentos globalmente",
                vec![f],
            )
        }
        _ => return None,
    };
    Some(json!({ "custom_id": id, "title": titulo, "components": campos }))
}

/// Campos de configuração gravados por cada formulário: (campo do formulário,
/// caminho no documento).
fn campos_do_formulario(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "channels_modal_1" => &[
            ("pc_channel", "channels.pc"),
            ("mobile_channel", "channels.mobile"),
            ("logs_channel", "channels.logs"),
            ("relatorio_punicoes_channel", "channels.relatorioPunicoes"),
            ("provas_staff_channel", "channels.provasStaff"),
        ],
        "channels_modal_2" => &[
            ("log_admin_channel", "channels.log"),
            ("backup_channel", "channels.backup"),
            ("armazem_channel", "channels.armazem"),
            ("analysis_channel", "channels.analysis"),
            ("top_daily_channel", "channels.topDaily"),
        ],
        "channels_modal_3" => &[
            ("registro_channel", "channels.registro"),
            ("cloud_channel", "channels.cloud"),
            ("canal_denuncia_channel", "channels.canalDenuncia"),
        ],
        "roles_modal_1" => &[
            ("permitido_role", "roles.permitido"),
            ("pc_role", "roles.pc"),
            ("suporte_role", "roles.suporte"),
        ],
        "roles_modal_2" => &[
            ("admin_role", "roles.administrador"),
            ("resp_admin_role", "roles.responsavel_admin"),
            ("fundador_role", "roles.fundador"),
        ],
        _ => &[],
    }
}

/// O que o formulário grava, ou o erro para mostrar (`handlePanelModalSubmit`).
pub fn mudancas_do_formulario(
    id: &str,
    valor: &dyn Fn(&str) -> String,
    tem_cargo: &dyn Fn(&str) -> bool,
) -> Result<Document, String> {
    let mut set = Document::new();
    if id == "auto_analysis_modal" {
        let texto = valor("auto_analysis_minutes");
        let n: Option<f64> = texto
            .trim()
            .parse()
            .ok()
            .or(texto.trim().is_empty().then_some(0.0));
        match n {
            Some(0.0) => {
                set.insert("analiseAutomatica", false);
            }
            Some(m)
                if m.fract() == 0.0 && (ANALISE_MIN as f64..=ANALISE_MAX as f64).contains(&m) =>
            {
                set.insert("analiseAutomatica", true);
                set.insert("minutosAnaliseAutomatica", m as i32);
            }
            _ => {
                return Err(format!(
                    "❌ Use um número inteiro de {ANALISE_MIN} a {ANALISE_MAX}, ou 0 para desligar."
                ));
            }
        }
        return Ok(set);
    }
    for (campo, caminho) in campos_do_formulario(id) {
        set.insert(*caminho, valor(campo).trim().to_owned());
    }
    if id == "roles_modal_2"
        && let Ok(f) = set.get_str("roles.fundador")
        && !f.is_empty()
        && !tem_cargo(f)
    {
        return Err("❌ Você não tem o cargo de fundador escolhido e ficaria sem acesso ao /painel. Pegue o cargo antes.".into());
    }
    Ok(set)
}

// ---------- histórico ----------

const OPCOES: [(&str, &str); 17] = [
    ("manutencaoDenuncia", "Manutenção das denúncias"),
    (
        "bloquearReivindicacaoComPendentes",
        "Bloqueio de pendências anteriores",
    ),
    ("siteSomenteLeitura", "Site somente leitura"),
    ("alertaMotivoCritico", "Alerta de motivo crítico"),
    ("esperaEntreDenuncias", "Espera entre denúncias"),
    ("minutosEntreDenuncias", "Minutos entre denúncias"),
    ("esperaEntreReivindicacoes", "Espera para reivindicar"),
    ("minutosEntreReivindicacoes", "Minutos para reivindicar"),
    ("avisoReivindicacao", "Aviso de reivindicação parada"),
    (
        "minutosAvisoReivindicacao",
        "Minutos do aviso de reivindicação",
    ),
    ("analiseAutomatica", "Análise automática"),
    ("minutosAnaliseAutomatica", "Minutos da análise automática"),
    ("minutosArquivarTopico", "Arquivar tópicos após (minutos)"),
    ("topicosPrivados", "Tópicos privados"),
    ("senhaCadeiaStaff", "Senha na Cadeia Staff"),
    ("provasExigirMotivo", "Provas só com motivo da tabela"),
    ("botaoTicketRevisao", "Botão de ticket de revisão"),
];
const CANAIS: [(&str, &str); 14] = [
    ("pc", "Canal Denúncias PC"),
    ("mobile", "Canal Denúncias Mobile"),
    ("logs", "Canal Cadeia Staff"),
    ("log", "Canal Log administrativo"),
    ("analysis", "Canal Em análise"),
    ("topDaily", "Canal Top diário"),
    ("relatorioPunicoes", "Canal Relatório de punições"),
    ("provasStaff", "Canal Provas da staff"),
    ("backup", "Canal Backup"),
    ("armazem", "Canal Armazém"),
    ("registro", "Canal Registro"),
    ("cloud", "Canal Cloud"),
    ("canalDenuncia", "Canal fixo de denúncias"),
    ("ponteTickets", "Canal ponte com o bot de tickets"),
];
const CARGOS: [(&str, &str); 6] = [
    ("pc", "Cargo PC"),
    ("permitido", "Cargo Mobile"),
    ("administrador", "Cargo Staff"),
    ("responsavel_admin", "Cargo Responsável"),
    ("fundador", "Cargo Fundador"),
    ("suporte", "Cargo Suporte"),
];

/// `texto` do histórico.
fn texto_hist(v: Option<&Bson>) -> String {
    match v {
        Some(Bson::Boolean(true)) => "ligado".into(),
        Some(Bson::Boolean(false)) => "desligado".into(),
        None | Some(Bson::Null) => "(vazio)".into(),
        Some(Bson::String(s)) if s.is_empty() => "(vazio)".into(),
        Some(Bson::String(s)) => crate::motivos::cortar(s, 300),
        Some(Bson::Int32(n)) => n.to_string(),
        Some(Bson::Int64(n)) => n.to_string(),
        Some(Bson::Double(n)) if n.fract() == 0.0 => format!("{n:.0}"),
        Some(Bson::Double(n)) => n.to_string(),
        Some(b) => crate::motivos::cortar(&b.to_string(), 300),
    }
}

/// `diferencas`: só registra o que foi gravado e mudou.
pub fn diferencas(antes: &Document, depois: &Document) -> Vec<(String, String, String)> {
    let mut lista = Vec::new();
    let sub =
        |d: &Document, g: &str, k: &str| d.get_document(g).ok().and_then(|x| x.get(k)).cloned();
    let mut comparar = |nome: &str, a: Option<Bson>, d: Option<Bson>| {
        let Some(d) = d else { return };
        let (ta, td) = (texto_hist(a.as_ref()), texto_hist(Some(&d)));
        if ta != td {
            lista.push((nome.to_owned(), ta, td));
        }
    };
    for (k, nome) in OPCOES {
        comparar(nome, antes.get(k).cloned(), depois.get(k).cloned());
    }
    for (k, nome) in CANAIS {
        comparar(nome, sub(antes, "channels", k), sub(depois, "channels", k));
    }
    for (k, nome) in CARGOS {
        comparar(nome, sub(antes, "roles", k), sub(depois, "roles", k));
    }
    lista
}

/// `registrarAlteracao`.
async fn registrar_alteracao(
    dados: &Dados,
    guild: GuildId,
    por: &str,
    antes: &Document,
    depois: &Document,
) {
    registrar_alteracao_via(dados, guild, por, "discord", antes, depois).await;
}

/// `registrarAlteracao` com a origem (Discord ou site).
pub(crate) async fn registrar_alteracao_via(
    dados: &Dados,
    guild: GuildId,
    por: &str,
    via: &str,
    antes: &Document,
    depois: &Document,
) {
    let mudancas = diferencas(antes, depois);
    if mudancas.is_empty() {
        return;
    }
    let Some(col) = dados.banco.secundaria("painelhistoricos") else {
        return;
    };
    let agora = DateTime::now();
    let lista: Vec<Document> = mudancas
        .into_iter()
        .map(|(campo, antes, depois)| doc! { "campo": campo, "antes": antes, "depois": depois })
        .collect();
    let validade = crate::util::adicionar_meses_ms(agora.timestamp_millis(), 6);
    if let Err(erro) = col
        .insert_one(doc! {
            "guildId": guild.to_string(),
            "por": crate::motivos::cortar(por, 100),
            "via": via,
            "em": agora,
            "mudancas": lista,
            "dataRetencaoAte": DateTime::from_millis(validade),
            "__v": 0,
        })
        .await
    {
        tracing::warn!(%erro, "histórico do painel não gravado");
    }
}

/// Grava as mudanças e devolve a configuração (antes, depois).
async fn gravar(
    dados: &Dados,
    guild: GuildId,
    por: &str,
    mut set: Document,
) -> Result<(Option<Document>, Document), Erro> {
    let col = dados.banco.principal("configs");
    let antes = config_crua(dados, guild).await;
    set.insert("lastUpdated", DateTime::now());
    set.insert("updatedBy", por);
    let depois = col
        .find_one_and_update(doc! { "guildId": guild.to_string() }, doc! { "$set": set })
        .upsert(true)
        .return_document(mongodb::options::ReturnDocument::After)
        .await?
        .unwrap_or_default();
    dados.banco.invalidar_config(guild.get());
    registrar_alteracao(
        dados,
        guild,
        por,
        antes.as_ref().unwrap_or(&Document::new()),
        &depois,
    )
    .await;
    Ok((antes, depois))
}

async fn editar_painel(
    ctx: &Context,
    canal: serenity::ChannelId,
    mensagem: MessageId,
    embed: CreateEmbed,
    config: Option<&Document>,
) {
    let _ = canal
        .edit_message(
            &ctx.http,
            mensagem,
            EditMessage::new()
                .embed(embed)
                .components(vec![menu(config)]),
        )
        .await;
}

// ---------- comando ----------

/// `abrirPainel`.
async fn abrir(ctx: Contexto<'_>) -> Result<(), Erro> {
    let Some(guild) = ctx.guild_id() else {
        return Ok(());
    };
    let dados = ctx.data();
    let config = config_crua(dados, guild).await;
    let membro = ctx.author_member().await;
    let cargos: Vec<u64> = membro
        .as_ref()
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default();
    let permissoes = match membro.as_deref() {
        Some(m) => m
            .permissions
            .or_else(|| ctx.guild().map(|g| g.member_permissions(m))),
        None => None,
    };
    if !pode(ctx.author().id.get(), permissoes, &cargos, config.as_ref()) {
        let r = poise::CreateReply::default().content(SEM_PERMISSAO);
        ctx.send(match ctx {
            poise::Context::Application(_) => r.ephemeral(true),
            poise::Context::Prefix(_) => r.reply(true),
        })
        .await?;
        return Ok(());
    }
    let isentos = crate::isentos::listar(&dados.banco).await.len();
    let (nome, icone) = ctx
        .guild()
        .map(|g| (g.name.clone(), g.icon_url()))
        .unwrap_or_default();
    let nomes = Nomes {
        ctx: ctx.serenity_context(),
        guild,
    };
    let embed = embed_abertura(&nomes, &nome, icone, config.as_ref(), isentos);
    // O painel não é efêmero: o menu edita a própria mensagem.
    let resposta = ctx
        .send(
            poise::CreateReply::default()
                .embed(embed)
                .components(vec![menu(config.as_ref())])
                .reply(true),
        )
        .await;
    let msg = match resposta {
        Ok(r) => r.into_message().await.ok(),
        Err(erro) => {
            tracing::error!(%erro, "[Painel] Falha ao montar/enviar painel");
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("❌ Não foi possível abrir o painel. Verifique os logs do bot.")
                        .ephemeral(true),
                )
                .await;
            None
        }
    };
    if let Some(m) = msg {
        apagar_depois(ctx.serenity_context(), m);
    }
    Ok(())
}

fn apagar_depois(ctx: &Context, m: Message) {
    let http = ctx.http.clone();
    tokio::spawn(async move {
        tokio::time::sleep(DURACAO).await;
        let _ = m.delete(&http).await;
    });
}

/// Abre o painel de configuração de canais e cargos.
#[poise::command(slash_command, guild_only, rename = "painel")]
pub async fn painel(ctx: Contexto<'_>) -> Result<(), Erro> {
    abrir(ctx).await
}

/// `!painel`.
#[poise::command(prefix_command, guild_only, rename = "painel")]
pub async fn painel_prefixo(ctx: Contexto<'_>) -> Result<(), Erro> {
    abrir(ctx).await
}

// ---------- menu ----------

async fn responder_efemero(ctx: &Context, c: &ComponentInteraction, texto: &str) {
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

async fn seguir(ctx: &Context, c: &ComponentInteraction, texto: &str) {
    let _ = c
        .create_followup(
            &ctx.http,
            CreateInteractionResponseFollowup::new()
                .content(texto)
                .ephemeral(true),
        )
        .await;
}

/// `handlePanelMenu`.
pub async fn menu_escolhido(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
) -> Result<(), Erro> {
    let Some(guild) = c.guild_id else {
        return Ok(());
    };
    let config = config_crua(dados, guild).await;
    let cargos: Vec<u64> = c
        .member
        .as_ref()
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default();
    let permissoes = c.member.as_ref().and_then(|m| m.permissions);
    if !pode(c.user.id.get(), permissoes, &cargos, config.as_ref()) {
        responder_efemero(ctx, c, SEM_PERMISSAO).await;
        return Ok(());
    }
    let escolha = match &c.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => values
            .first()
            .map(|v| v.split('|').next().unwrap_or_default().to_owned())
            .unwrap_or_default(),
        _ => String::new(),
    };
    let nomes = Nomes { ctx, guild };
    let por = tag(&c.user);
    let alternar = |chave: &'static str, atual: bool| (chave, !atual);
    let troca = match escolha.as_str() {
        "toggle_maintenance" => Some(alternar("manutencaoDenuncia", manutencao(config.as_ref()))),
        "toggle_pending_claim_block" => Some(alternar(
            "bloquearReivindicacaoComPendentes",
            ligado(config.as_ref(), "bloquearReivindicacaoComPendentes"),
        )),
        "toggle_private_threads" => Some(alternar(
            "topicosPrivados",
            ligado(config.as_ref(), "topicosPrivados"),
        )),
        "toggle_critical_alert" => Some(alternar(
            "alertaMotivoCritico",
            ligado(config.as_ref(), "alertaMotivoCritico"),
        )),
        _ => None,
    };
    if let Some((chave, valor)) = troca {
        c.create_response(&ctx.http, CreateInteractionResponse::Acknowledge)
            .await?;
        let (_, depois) = gravar(dados, guild, &por, doc! { chave: valor }).await?;
        if chave == "manutencaoDenuncia" {
            let nome = ctx
                .cache
                .guild(guild)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let cfg = ConfigServidor::do_documento(&depois);
            if let Err(erro) =
                super::denuncia::atualizar_mensagem_denuncia(ctx, dados, &nome, &cfg).await
            {
                tracing::warn!(%erro, "mensagem de denúncia não atualizada");
            }
        }
        let isentos = crate::isentos::listar(&dados.banco).await.len();
        editar_painel(
            ctx,
            c.channel_id,
            c.message.id,
            embed_painel(&nomes, Some(&depois), isentos),
            Some(&depois),
        )
        .await;
        let aviso = match (chave, valor) {
            ("manutencaoDenuncia", true) => {
                "🛠️ Modo manutenção ativado. Novos envios foram bloqueados."
            }
            ("manutencaoDenuncia", false) => {
                "✅ Modo manutenção desativado. Os botões foram restaurados."
            }
            ("bloquearReivindicacaoComPendentes", true) => {
                "✅ O bloqueio de reivindicação por pendências anteriores foi ativado neste servidor."
            }
            ("bloquearReivindicacaoComPendentes", false) => {
                "⚪ O bloqueio de reivindicação por pendências anteriores foi desativado neste servidor."
            }
            ("topicosPrivados", true) => {
                "🔒 Tópicos privados ligados: denúncia com todos os acusados no banco abre em tópico privado."
            }
            ("topicosPrivados", false) => {
                "🌐 Tópicos privados desligados: toda denúncia nova abre em tópico público. As que já estão abertas continuam como estão."
            }
            ("alertaMotivoCritico", true) => {
                "🚨 O alerta de motivo crítico foi ativado: o responsável volta a ser marcado no tópico (zaralho, dark RP, hack, mods proibidos)."
            }
            _ => {
                "⚪ O alerta de motivo crítico foi desativado: o responsável não é mais marcado nesses motivos."
            }
        };
        seguir(ctx, c, aviso).await;
        return Ok(());
    }
    if escolha == "view_config" {
        c.create_response(&ctx.http, CreateInteractionResponse::Acknowledge)
            .await?;
        let isentos = crate::isentos::listar(&dados.banco).await.len();
        editar_painel(
            ctx,
            c.channel_id,
            c.message.id,
            embed_painel(&nomes, config.as_ref(), isentos),
            config.as_ref(),
        )
        .await;
        return Ok(());
    }
    let isentos = crate::isentos::listar(&dados.banco).await;
    let Some(f) = formulario(&escolha, config.as_ref(), &isentos) else {
        responder_efemero(ctx, c, "❌ Opção do painel inválida.").await;
        return Ok(());
    };
    ctx.http
        .create_interaction_response(c.id, &c.token, &json!({ "type": 9, "data": f }), vec![])
        .await?;
    editar_painel(
        ctx,
        c.channel_id,
        c.message.id,
        embed_categoria(&nomes, &escolha, config.as_ref(), isentos.len()),
        config.as_ref(),
    )
    .await;
    Ok(())
}

// ---------- formulários enviados ----------

fn valor_do_modal(m: &ModalInteraction, nome: &str) -> String {
    m.data
        .components
        .iter()
        .flat_map(|r| r.components.iter())
        .find_map(|c| match c {
            ActionRowComponent::InputText(t) if t.custom_id == nome => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default()
}

/// `handlePanelModalSubmit` e `handleGlobalExemptUsersSubmit`.
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) -> Result<(), Erro> {
    let Some(guild) = m.guild_id else {
        return Ok(());
    };
    let membro = m.member.as_ref();
    let cargos: Vec<u64> = membro
        .map(|x| x.roles.iter().map(|r| r.get()).collect())
        .unwrap_or_default();
    let admin = membro
        .and_then(|x| x.permissions)
        .is_some_and(Permissions::administrator);
    let por = tag(&m.user);
    let nomes = Nomes { ctx, guild };
    let responder = |texto: String| {
        m.edit_response(
            &ctx.http,
            serenity::EditInteractionResponse::new().content(texto),
        )
    };
    if m.data.custom_id == "global_exempt_users_modal" {
        let config = config_crua(dados, guild).await;
        if !pode(
            m.user.id.get(),
            membro.and_then(|x| x.permissions),
            &cargos,
            config.as_ref(),
        ) {
            m.create_response(
                &ctx.http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content(SEM_PERMISSAO)
                        .ephemeral(true),
                ),
            )
            .await?;
            return Ok(());
        }
        m.defer_ephemeral(&ctx.http).await?;
        let bruto = valor_do_modal(m, "exempt_user_ids");
        let ids = crate::isentos::normalizar_ids(&bruto);
        if !bruto.trim().is_empty() && ids.is_empty() {
            responder("nenhum ID Discord válido foi informado".into()).await?;
            return Ok(());
        }
        let salvos = match crate::isentos::salvar(&dados.banco, ids, &por).await {
            Ok(s) => s,
            Err(erro) => {
                tracing::error!(%erro, "Erro ao salvar usuários isentos");
                responder(
                    "❌ Erro ao salvar usuários isentos. Verifique a conexão com o banco de dados."
                        .into(),
                )
                .await?;
                return Ok(());
            }
        };
        if let Some(msg) = &m.message {
            editar_painel(
                ctx,
                msg.channel_id,
                msg.id,
                embed_painel(&nomes, config.as_ref(), salvos.len()),
                config.as_ref(),
            )
            .await;
        }
        responder(if salvos.is_empty() {
            "✅ Lista global de usuários isentos foi esvaziada.".into()
        } else {
            format!(
                "✅ Lista global atualizada com **{}** usuário(s) isento(s).",
                salvos.len()
            )
        })
        .await?;
        return Ok(());
    }
    m.defer_ephemeral(&ctx.http).await?;
    let valor = |nome: &str| valor_do_modal(m, nome);
    let tem_cargo = |id: &str| admin || id.parse::<u64>().is_ok_and(|c| cargos.contains(&c));
    let set = match mudancas_do_formulario(&m.data.custom_id, &valor, &tem_cargo) {
        Ok(s) => s,
        Err(texto) => {
            responder(texto).await?;
            return Ok(());
        }
    };
    let depois = match gravar(dados, guild, &por, set).await {
        Ok((_, d)) => d,
        Err(erro) => {
            tracing::error!(%erro, "Erro ao processar modal do painel");
            responder("❌ Erro ao salvar configurações.".into()).await?;
            return Ok(());
        }
    };
    // `liberarTopicosPrivadosNoServidor`: o responsável vê os tópicos privados.
    let cfg = ConfigServidor::do_documento(&depois);
    if let Some(resp) = cfg.cargos.responsavel_admin {
        let mut canais = vec![cfg.canais.pc, cfg.canais.mobile];
        canais.dedup();
        for id in canais.into_iter().flatten() {
            super::denuncia_envio::liberar_topicos_privados(
                ctx,
                serenity::ChannelId::new(id),
                resp,
            )
            .await;
        }
    }
    if let Some(msg) = &m.message {
        let isentos = crate::isentos::listar(&dados.banco).await.len();
        editar_painel(
            ctx,
            msg.channel_id,
            msg.id,
            embed_painel(&nomes, Some(&depois), isentos),
            Some(&depois),
        )
        .await;
    }
    responder("✅ Configuração salva com sucesso!".into()).await?;
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn formularios_e_mudancas() {
        let cfg = doc! { "channels": { "pc": "1", "provasStaff": "9" }, "roles": {}, "analiseAutomatica": false };
        let f = formulario("edit_channels_1", Some(&cfg), &[]).expect("form");
        assert_eq!(f["custom_id"], "channels_modal_1");
        assert_eq!(f["components"][0]["components"][0]["value"], "1");
        assert!(f["components"][1]["components"][0].get("value").is_none());
        assert_eq!(f["components"][4]["components"][0]["value"], "9");
        let a = formulario("edit_auto_analysis", Some(&cfg), &[]).expect("form");
        assert_eq!(a["components"][0]["components"][0]["value"], "0");
        assert_eq!(a["components"][0]["components"][0]["max_length"], 3);
        assert!(formulario("x", None, &[]).is_none());

        let nada = |_: &str| false;
        let v = |m: &'static str| move |_: &str| m.to_owned();
        assert_eq!(
            mudancas_do_formulario("auto_analysis_modal", &v("0"), &nada),
            Ok(doc! { "analiseAutomatica": false })
        );
        assert_eq!(
            mudancas_do_formulario("auto_analysis_modal", &v("45"), &nada),
            Ok(doc! { "analiseAutomatica": true, "minutosAnaliseAutomatica": 45 })
        );
        assert!(mudancas_do_formulario("auto_analysis_modal", &v("4"), &nada).is_err());
        assert!(mudancas_do_formulario("auto_analysis_modal", &v("7.5"), &nada).is_err());
        let r = mudancas_do_formulario("roles_modal_2", &v(" 55 "), &nada);
        assert!(r.is_err());
        let r = mudancas_do_formulario("roles_modal_2", &v(" 55 "), &|_| true).expect("ok");
        assert_eq!(r.get_str("roles.fundador"), Ok("55"));
        assert_eq!(r.get_str("roles.administrador"), Ok("55"));
    }

    #[test]
    fn historico_e_permissao() {
        let antes = doc! { "manutencaoDenuncia": false, "channels": { "pc": "1" }, "roles": {} };
        let depois = doc! { "manutencaoDenuncia": true, "minutosAnaliseAutomatica": 30.0, "channels": { "pc": "1", "log": "" }, "roles": { "pc": "7" } };
        assert_eq!(
            diferencas(&antes, &depois),
            vec![
                (
                    "Manutenção das denúncias".to_owned(),
                    "desligado".to_owned(),
                    "ligado".to_owned()
                ),
                (
                    "Minutos da análise automática".to_owned(),
                    "(vazio)".to_owned(),
                    "30".to_owned()
                ),
                ("Cargo PC".to_owned(), "(vazio)".to_owned(), "7".to_owned()),
            ]
        );
        let cfg = doc! { "roles": { "responsavel_admin": "5", "fundador": "" } };
        assert!(pode(1, None, &[5], Some(&cfg)));
        assert!(!pode(1, None, &[6], Some(&cfg)));
        assert!(pode(1, Some(Permissions::ADMINISTRATOR), &[], None));
        let cfg = doc! { "roles": { "responsavel_admin": "5", "fundador": "8" } };
        assert!(!pode(1, None, &[5], Some(&cfg)));
        assert!(pode(1, None, &[8], Some(&cfg)));
    }
}
