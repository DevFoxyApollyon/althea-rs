//! `/status`: diagnóstico do bot (rede, memória, banco). Porta de `commands/status.js`.
//!
//! Diferenças do Node, todas por não existirem em Rust: no lugar de Node.js e discord.js
//! aparecem a versão do Althea e do serenity; a RAM não tem heap/externo (não há coletor de
//! lixo); o bot em Rust ainda não tem cache, então a seção Cache mostra N/A.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, ComponentInteraction, Context, CreateActionRow, CreateButton,
    CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage, CreateMessage,
    EditInteractionResponse, EditMessage, Permissions, Timestamp,
};

use crate::estado::{Contexto, Dados, Erro, Maquina};

const MAX_RAM_MB: f64 = 4096.0;
const AUTO_ATUALIZAR: Duration = Duration::from_secs(60);
const ALERTA_PING_MS: u64 = 300;
const ALERTA_RAM_PCT: f64 = 80.0;
const ALERTA_BANCO_MS: u64 = 500;

pub const BOTOES: [&str; 4] = [
    "refresh_status",
    "status_ping_test",
    "status_cache_clear",
    "status_toggle_autorefresh",
];

// ---------- texto ----------

pub fn tempo_ligado(segundos: u64) -> String {
    let (d, h, m, s) = (
        segundos / 86400,
        (segundos % 86400) / 3600,
        (segundos % 3600) / 60,
        segundos % 60,
    );
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m {s}s")
    } else {
        format!("{m}m {s}s")
    }
}

pub fn barra(atual: f64, maximo: f64) -> String {
    const TAMANHO: usize = 12;
    let pct = (atual / maximo * 100.0).min(100.0);
    let cheio = ((pct / 100.0) * TAMANHO as f64).round() as usize;
    let cor = if pct >= 85.0 {
        "🔴"
    } else if pct >= 60.0 {
        "🟠"
    } else {
        "🟢"
    };
    format!(
        "{cor} `{}{}` **{pct:.1}%**",
        "█".repeat(cheio),
        "░".repeat(TAMANHO - cheio)
    )
}

/// Selo e cor do embed, com os mesmos limites do Node.
pub fn selo(ping: u64, banco: u64, ram_pct: f64) -> (&'static str, u32) {
    if ping > 300 || banco > 500 || ram_pct > 90.0 {
        ("🔴 CRÍTICO", 0xe7_4c_3c)
    } else if ping > 150 || banco > 250 || ram_pct > 70.0 {
        ("🟠 DEGRADADO", 0xf3_9c_12)
    } else {
        ("🟢 OPERACIONAL", 0x2e_cc_71)
    }
}

pub fn grafico(historico: &[u64]) -> String {
    let (Some(&maximo), Some(&ultimo)) = (historico.iter().max(), historico.last()) else {
        return "`Sem dados suficientes`".to_owned();
    };
    const BARRAS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let linha: String = historico
        .iter()
        .map(|&v| {
            let i = if maximo == 0 {
                0
            } else {
                ((v as f64 / maximo as f64) * 7.0).floor() as usize
            };
            BARRAS[i.min(7)]
        })
        .collect();
    format!("`{linha}`  _último: **{ultimo}ms**_")
}

/// Número com ponto de milhar, como `toLocaleString('pt-BR')`.
pub fn milhar(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// Hora em Brasília (UTC−3, sem horário de verão desde 2019), `HH:MM:SS`.
pub fn hora_brasilia(t: SystemTime) -> String {
    let s = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        - 3 * 3600;
    let dia = s.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", dia / 3600, (dia % 3600) / 60, dia % 60)
}

// ---------- painel ----------

pub struct Painel {
    pub nome: String,
    pub avatar: String,
    pub ws_ms: u64,
    pub banco_ms: u64,
    pub servidores: usize,
    pub membros: u64,
    pub canais: usize,
    pub ligado_s: u64,
    pub maquina: Maquina,
    pub pings: Vec<u64>,
    pub pico_ram: Option<(f64, SystemTime)>,
    pub pico_ping: Option<(u64, SystemTime)>,
    pub comandos: u64,
    pub interacoes: u64,
    pub erros: usize,
}

pub fn embed(p: &Painel) -> CreateEmbed {
    let ram_pct = p.maquina.ram_mb / MAX_RAM_MB * 100.0;
    let (rotulo, cor) = selo(p.ws_ms, p.banco_ms, ram_pct);
    let pico_ram = p.pico_ram.map_or("`Sem dados`".to_owned(), |(v, t)| {
        format!("`{v:.1} MB` às {}", hora_brasilia(t))
    });
    let pico_ping = p.pico_ping.map_or("`Sem dados`".to_owned(), |(v, t)| {
        format!("`{v}ms` às {}", hora_brasilia(t))
    });
    let m = &p.maquina;
    CreateEmbed::new()
        .author(
            CreateEmbedAuthor::new(format!("{} — Painel Administrativo", p.nome))
                .icon_url(&p.avatar),
        )
        .colour(cor)
        .thumbnail(&p.avatar)
        .description(format!(
            "## {rotulo}\n> Diagnóstico completo em tempo real.\n\u{200B}"
        ))
        .field(
            "🌐 Rede & API",
            format!(
                "**WebSocket:** `{}ms`\n**Database:** `{}ms`\n**Servidores:** `{}`\n**Membros:** `{}`\n**Canais:** `{}`",
                p.ws_ms,
                p.banco_ms,
                p.servidores,
                milhar(p.membros),
                p.canais
            ),
            true,
        )
        .field(
            "⚙️ Runtime",
            format!(
                "**Althea (Rust):** `v{}`\n**Serenity:** `v0.12`\n**PID:** `{}`\n**Plataforma:** `{} {}`\n**Uptime:** `{}`",
                env!("CARGO_PKG_VERSION"),
                m.pid,
                std::env::consts::OS,
                std::env::consts::ARCH,
                tempo_ligado(p.ligado_s)
            ),
            true,
        )
        .field("\u{200B}", "\u{200B}", false)
        .field(
            "🧠 Memória RAM",
            format!(
                "{}\n**Usada:** `{:.2} MB` / `{} MB`\n**Pico da sessão:** {pico_ram}",
                barra(m.ram_mb, MAX_RAM_MB),
                m.ram_mb,
                MAX_RAM_MB as u64
            ),
            false,
        )
        .field(
            "🔥 CPU",
            format!(
                "{}\n**Load:** `{:.2} | {:.2} | {:.2}` (1m / 5m / 15m)\n**Cores:** `{}x` {}",
                barra(m.cpu_pct, 100.0),
                m.carga[0],
                m.carga[1],
                m.carga[2],
                m.nucleos,
                m.modelo_cpu
            ),
            false,
        )
        .field(
            "📈 Histórico de Latência (WebSocket)",
            format!("{}\n**Pico da sessão:** {pico_ping}", grafico(&p.pings)),
            false,
        )
        .field(
            "🗃️ Cache",
            "**Objetos:** `N/A`\n**Hit Rate:** `N/A`\n**Tamanho:** `N/A KB`",
            true,
        )
        .field(
            "⚡ Performance",
            format!(
                "**Cmds/Sessão:** `{}`\n**Interações:** `{}`\n**Erros (última hora):** `{}`",
                p.comandos, p.interacoes, p.erros
            ),
            true,
        )
        .footer(CreateEmbedFooter::new("Atualizado automaticamente a cada 60s •"))
        .timestamp(Timestamp::now())
}

pub fn botoes() -> Vec<CreateActionRow> {
    vec![
        CreateActionRow::Buttons(vec![
            CreateButton::new("refresh_status")
                .label("Atualizar")
                .emoji('🔄')
                .style(ButtonStyle::Primary),
            CreateButton::new("status_ping_test")
                .label("Teste de Ping")
                .emoji('📶')
                .style(ButtonStyle::Secondary),
            CreateButton::new("status_cache_clear")
                .label("Limpar Cache")
                .emoji('🧹')
                .style(ButtonStyle::Danger),
        ]),
        CreateActionRow::Buttons(vec![
            CreateButton::new("status_toggle_autorefresh")
                .label("Auto-Refresh")
                .emoji('⏱')
                .style(ButtonStyle::Success),
        ]),
    ]
}

/// Mede tudo agora e guarda no histórico.
async fn montar_painel(ctx: &Context, dados: &Dados, ws_ms: u64) -> Painel {
    let banco_ms = dados
        .banco
        .latencia()
        .await
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let maquina = dados.maquina();
    let agora = SystemTime::now();
    let (pings, pico_ram, pico_ping, erros) = {
        let mut m = dados.metricas();
        m.registrar(ws_ms, maquina.ram_mb, agora);
        (
            m.pings.iter().copied().collect(),
            m.pico_ram,
            m.pico_ping,
            m.erros_na_ultima_hora(Instant::now()),
        )
    };
    let (mut membros, mut canais) = (0u64, 0usize);
    let guilds = ctx.cache.guilds();
    for id in &guilds {
        if let Some(g) = ctx.cache.guild(*id) {
            membros += g.member_count;
            canais += g.channels.len();
        }
    }
    let eu = ctx.cache.current_user().clone();
    Painel {
        nome: eu.name.to_string(),
        avatar: eu.face(),
        ws_ms,
        banco_ms,
        servidores: guilds.len(),
        membros,
        canais,
        ligado_s: dados.inicio.elapsed().as_secs(),
        maquina,
        pings,
        pico_ram,
        pico_ping,
        comandos: dados.comandos.load(Ordering::Relaxed),
        interacoes: dados.interacoes.load(Ordering::Relaxed),
        erros,
    }
}

/// Alertas no Log Admin quando passa dos limites (igual ao `checkAndSendAlerts` do Node).
async fn alertar(ctx: &Context, dados: &Dados, guild_id: u64, p: &Painel) {
    let Ok(Some(config)) = dados.banco.config_do_servidor(guild_id).await else {
        return;
    };
    let Some(canal) = config.canais.log else {
        return;
    };
    let ram_pct = p.maquina.ram_mb / MAX_RAM_MB * 100.0;
    let mut alertas = Vec::new();
    if p.ws_ms > ALERTA_PING_MS {
        alertas.push(format!(
            "🔴 **Ping alto:** `{}ms` (limite: {ALERTA_PING_MS}ms)",
            p.ws_ms
        ));
    }
    if ram_pct > ALERTA_RAM_PCT {
        alertas.push(format!(
            "🔴 **RAM crítica:** `{ram_pct:.1}%` de {}MB",
            MAX_RAM_MB as u64
        ));
    }
    if p.banco_ms > ALERTA_BANCO_MS {
        alertas.push(format!(
            "🔴 **Database lenta:** `{}ms` (limite: {ALERTA_BANCO_MS}ms)",
            p.banco_ms
        ));
    }
    if alertas.is_empty() {
        return;
    }
    let mut msg = CreateMessage::new().embed(
        CreateEmbed::new()
            .colour(0xe7_4c_3c)
            .title("🚨 Alerta de Sistema")
            .description(alertas.join("\n"))
            .timestamp(Timestamp::now()),
    );
    if let Some(cargo) = config.cargos.responsavel_admin {
        msg = msg.content(format!("<@&{cargo}>"));
    }
    let _ = ChannelId::new(canal).send_message(ctx, msg).await;
}

fn latencia_ms(d: Option<Duration>) -> u64 {
    d.map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Mostra o diagnóstico do bot (rede, memória, banco).
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn status(ctx: Contexto<'_>) -> Result<(), Erro> {
    let admin = match ctx {
        poise::Context::Application(a) => a
            .interaction
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .is_some_and(|p| p.contains(Permissions::ADMINISTRATOR)),
        poise::Context::Prefix(_) => false,
    };
    if !admin {
        ctx.send(
            poise::CreateReply::default()
                .content("❌ Acesso negado.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let ws = latencia_ms(Some(ctx.ping().await));
    let painel = montar_painel(ctx.serenity_context(), ctx.data(), ws).await;
    ctx.send(
        poise::CreateReply::default()
            .embed(embed(&painel))
            .components(botoes()),
    )
    .await?;
    if let Some(g) = ctx.guild_id() {
        alertar(ctx.serenity_context(), ctx.data(), g.get(), &painel).await;
    }
    Ok(())
}

/// `!status`: só administrador; os outros não recebem resposta.
#[poise::command(prefix_command, guild_only, rename = "status")]
pub async fn status_prefixo(ctx: Contexto<'_>) -> Result<(), Erro> {
    let admin = match ctx.author_member().await {
        Some(m) => m
            .permissions
            .or_else(|| ctx.guild().map(|g| g.member_permissions(&m)))
            .is_some_and(|p| p.contains(Permissions::ADMINISTRATOR)),
        None => false,
    };
    if !admin {
        return Ok(());
    }
    let ws = latencia_ms(Some(ctx.ping().await));
    let painel = montar_painel(ctx.serenity_context(), ctx.data(), ws).await;
    ctx.send(
        poise::CreateReply::default()
            .embed(embed(&painel))
            .components(botoes())
            .reply(true),
    )
    .await?;
    if let Some(g) = ctx.guild_id() {
        alertar(ctx.serenity_context(), ctx.data(), g.get(), &painel).await;
    }
    Ok(())
}

/// Botões do /status. `ws` é a latência do gateway agora.
pub async fn botao(
    ctx: &Context,
    dados: &'static Dados,
    c: &ComponentInteraction,
    ws: Option<Duration>,
) -> Result<(), Erro> {
    let admin = c
        .member
        .as_ref()
        .and_then(|m| m.permissions)
        .is_some_and(|p| p.contains(Permissions::ADMINISTRATOR));
    if !admin {
        c.create_response(
            ctx,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content("❌ Acesso negado.")
                    .ephemeral(true),
            ),
        )
        .await?;
        return Ok(());
    }
    let ws = latencia_ms(ws);
    let efemera = |texto: &str| {
        CreateInteractionResponseFollowup::new()
            .content(texto)
            .ephemeral(true)
    };
    match c.data.custom_id.as_str() {
        "refresh_status" | "status_cache_clear" => {
            c.defer(ctx).await?;
            let painel = montar_painel(ctx, dados, ws).await;
            c.edit_response(
                ctx,
                EditInteractionResponse::new()
                    .embed(embed(&painel))
                    .components(botoes()),
            )
            .await?;
            if c.data.custom_id == "status_cache_clear" {
                // Ainda não há cache no bot em Rust: nada a limpar, e a resposta é a mesma do Node.
                c.create_followup(ctx, efemera("✅ Cache limpo com sucesso."))
                    .await?;
            }
        }
        "status_ping_test" => {
            let inicio = Instant::now();
            c.defer_ephemeral(ctx).await?;
            let ida_e_volta = inicio.elapsed().as_millis();
            let qualidade = if ws < 100 {
                "🟢 Excelente"
            } else if ws < 200 {
                "🟠 Boa"
            } else {
                "🔴 Alta latência"
            };
            c.edit_response(
                ctx,
                EditInteractionResponse::new().embed(
                    CreateEmbed::new()
                        .colour(0x34_98_db)
                        .title("📶 Teste de Ping")
                        .field("WebSocket", format!("`{ws}ms`"), true)
                        .field("Roundtrip API", format!("`{ida_e_volta}ms`"), true)
                        .field("Qualidade", qualidade, true)
                        .timestamp(Timestamp::now()),
                ),
            )
            .await?;
        }
        "status_toggle_autorefresh" => {
            c.defer(ctx).await?;
            let id = c.message.id.get();
            let parado = {
                let mut mapa = dados
                    .auto_atualizar
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                mapa.remove(&id).map(|t| t.abort()).is_some()
            };
            if parado {
                c.create_followup(ctx, efemera("⏹️ Auto-refresh **desativado**."))
                    .await?;
            } else {
                let tarefa = tokio::spawn(atualizar_sempre(
                    ctx.clone(),
                    dados,
                    c.channel_id,
                    c.message.id,
                    c.guild_id.map(|g| g.get()),
                ));
                dados
                    .auto_atualizar
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, tarefa.abort_handle());
                c.create_followup(
                    ctx,
                    efemera(&format!(
                        "⏱️ Auto-refresh **ativado** — atualiza a cada {}s.",
                        AUTO_ATUALIZAR.as_secs()
                    )),
                )
                .await?;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn atualizar_sempre(
    ctx: Context,
    dados: &'static Dados,
    canal: ChannelId,
    mensagem: serenity::MessageId,
    guild_id: Option<u64>,
) {
    let mut intervalo = tokio::time::interval(AUTO_ATUALIZAR);
    intervalo.tick().await;
    loop {
        intervalo.tick().await;
        let painel = montar_painel(&ctx, dados, 0).await;
        let editado = canal
            .edit_message(
                &ctx,
                mensagem,
                EditMessage::new()
                    .embed(embed(&painel))
                    .components(botoes()),
            )
            .await;
        if editado.is_err() {
            break;
        }
        if let Some(g) = guild_id {
            alertar(&ctx, dados, g, &painel).await;
        }
    }
    dados
        .auto_atualizar
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&mensagem.get());
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn tempo_ligado_igual_ao_node() {
        assert_eq!(tempo_ligado(59), "0m 59s");
        assert_eq!(tempo_ligado(3725), "1h 2m 5s");
        assert_eq!(tempo_ligado(2 * 86400 + 3 * 3600 + 4 * 60), "2d 3h 4m");
    }

    #[test]
    fn barra_cor_e_tamanho() {
        assert_eq!(barra(0.0, 100.0), "🟢 `░░░░░░░░░░░░` **0.0%**");
        assert_eq!(barra(50.0, 100.0), "🟢 `██████░░░░░░` **50.0%**");
        assert!(barra(70.0, 100.0).starts_with("🟠"));
        assert_eq!(barra(200.0, 100.0), "🔴 `████████████` **100.0%**");
    }

    #[test]
    fn selo_limites() {
        assert_eq!(selo(10, 10, 10.0).0, "🟢 OPERACIONAL");
        assert_eq!(selo(151, 10, 10.0).0, "🟠 DEGRADADO");
        assert_eq!(selo(10, 501, 10.0).0, "🔴 CRÍTICO");
        assert_eq!(selo(10, 10, 91.0).0, "🔴 CRÍTICO");
    }

    #[test]
    fn grafico_e_milhar_e_hora() {
        assert_eq!(grafico(&[]), "`Sem dados suficientes`");
        assert_eq!(grafico(&[0, 50, 100]), "`▁▄█`  _último: **100ms**_");
        assert_eq!(milhar(0), "0");
        assert_eq!(milhar(1234567), "1.234.567");
        assert_eq!(milhar(100), "100");
        // 2026-12-16 21:56:05 em Brasília = 2026-12-17 00:56:05 UTC.
        assert_eq!(
            hora_brasilia(UNIX_EPOCH + Duration::from_secs(1_797_468_965)),
            "21:56:05"
        );
    }
}
