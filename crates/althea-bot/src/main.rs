//! ALTHEA 2.0: app único em Rust. Bot no Discord, site e API da gamemode no mesmo processo,
//! como o `index.js` do bot em Node. Ainda em migração: o que já foi portado está em
//! MIGRACAO.md, na raiz do projeto.

// O documento da denúncia tem muitos campos para o `doc!`.
#![recursion_limit = "256"]

/// mimalloc no lugar do alocador do sistema: o do musl (binário de produção) trava as tarefas
/// umas nas outras quando muitas pedem memória ao mesmo tempo.
#[global_allocator]
static ALOCADOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod agendador;
mod apagadas;
mod auto_finalizador;
mod aviso_reivindicacao;
mod backup;
mod banco;
mod batimento;
mod bloqueio;
mod comandos;
mod comandos_barra;
mod config;
mod dm;
mod dono;
mod espelhos;
mod estado;
mod formulario;
mod indices;
mod isentos;
mod log_bonito;
mod membros;
mod memoria;
mod mensagens;
mod motivos;
#[allow(
    dead_code,
    reason = "etapa 7 em andamento: usado pelo aceite e pelo envio ao jogo"
)]
mod ponte;
mod ranking_diario;
mod registro_erros;
mod reivindicacao;
mod retencao;
mod saude;
mod saude_banco;
#[allow(
    dead_code,
    reason = "etapa 7 em andamento: /desbanir, /tempban e /ponte usam o resto"
)]
mod senha;
mod servidor;
mod site;
mod strikes;
mod util;
mod validacao;
mod vigia;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use althea_api::VERSAO;
use poise::serenity_prelude as serenity;

use crate::banco::Banco;
use crate::config::ConfigBot;
use crate::estado::{Dados, Erro};

#[tokio::main]
async fn main() -> ExitCode {
    // O mesmo .env do bot em Node; variável já definida no ambiente vale mais.
    let _ = dotenvy::dotenv();
    let api = match althea_api::config::Config::do_ambiente() {
        Ok(c) => c,
        Err(erro) => {
            eprintln!("althea: configuração inválida: {erro}");
            return ExitCode::FAILURE;
        }
    };
    registro_erros::iniciar_logs(api.formato_log);
    vigia::iniciar();
    let bot = match ConfigBot::do_ambiente() {
        Ok(c) => c,
        Err(erro) => {
            tracing::error!(%erro, "configuração do bot inválida");
            return ExitCode::FAILURE;
        }
    };
    config::avisar_opcionais(|nome| std::env::var(nome).ok());

    let banco = match Banco::conectar(&bot.uri_principal, bot.uri_secundaria.as_deref()).await {
        Ok(b) => b,
        Err(erro) => {
            tracing::error!(%erro, "banco fora do ar");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(secundario = bot.uri_secundaria.is_some(), "banco conectado");

    // `althea restaurar-backup [nome] [--confirmar]` (scripts/restaurar-backup.js).
    let argumentos: Vec<String> = std::env::args().skip(1).collect();
    if argumentos.first().map(String::as_str) == Some("restaurar-backup") {
        return restaurar_backup(&banco, &argumentos[1..]).await;
    }
    // `althea ver-bancos` (scripts/ver-bancos.js): só lê.
    if argumentos.first().map(String::as_str) == Some("ver-bancos") {
        let mut ok = true;
        for (rotulo, db) in [
            ("PRINCIPAL", Some(banco.db_principal())),
            ("SECUNDÁRIO", banco.db_secundario()),
        ] {
            let Some(db) = db else { continue };
            match retencao::descrever(rotulo, db).await {
                Ok(t) => print!("{t}"),
                Err(erro) => {
                    eprintln!("Não foi possível ler os bancos: {erro}");
                    ok = false;
                }
            }
        }
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    // `althea fazer-backup`: uma cópia do banco principal agora, no mesmo lugar e formato do
    // backup diário (GridFS `backups` do banco secundário). Para antes da troca do Node.
    if argumentos.first().map(String::as_str) == Some("fazer-backup") {
        let dados = Dados::new(banco, None, None);
        return match backup::fazer_backup(&dados).await {
            Some(backup::Ultimo {
                nome: Some(nome),
                tamanho,
                ..
            }) => {
                println!("Backup salvo: {nome} ({} KB).", tamanho.unwrap_or(0) / 1024);
                ExitCode::SUCCESS
            }
            Some(u) => {
                eprintln!(
                    "Backup falhou: {}",
                    u.erro.unwrap_or_else(|| "erro desconhecido".into())
                );
                ExitCode::FAILURE
            }
            None => {
                eprintln!("Backup não feito: SECONDARY_DB_URI não definido.");
                ExitCode::FAILURE
            }
        };
    }

    // Os prazos de cada coleção (retencao.rs) em segundo plano, como o Node ao ligar.
    {
        let principal = banco.db_principal().clone();
        let secundario = banco.db_secundario().cloned();
        tokio::spawn(async move {
            let mut r = retencao::preparar_no_banco(&principal).await;
            if r.is_ok()
                && let Some(s) = &secundario
            {
                r = retencao::preparar_no_banco(s).await;
            }
            match r {
                Ok(()) => tracing::info!(
                    "Prazos de cada coleção aplicados; configurações e cadastros são permanentes."
                ),
                Err(erro) => tracing::error!("Não foi possível aplicar os prazos do banco: {erro}"),
            }
            // Depois dos prazos: os índices que o Node criava pelos schemas (indices.rs).
            let mut bancos = vec![&principal];
            if let Some(s) = &secundario {
                bancos.push(s);
            }
            let (criados, existiam, recusados) = indices::garantir(&bancos).await;
            tracing::info!(criados, existiam, recusados, "Índices do banco conferidos");
        });
    }
    let gm = match althea_api::montar_gm_direto(&api.ponte).await {
        Ok(g) => g,
        Err(erro) => {
            tracing::error!(%erro, "banco secundário fora do ar: API da gamemode desligada");
            None
        }
    };
    let pasta = pasta_do_site();
    match &pasta {
        Some(p) => tracing::info!(pasta = %p.display(), "site servido pelo Rust"),
        None => tracing::warn!("pasta do site não encontrada (web/public): só a API responde"),
    }
    let ouvinte = match tokio::net::TcpListener::bind(api.endereco).await {
        Ok(o) => o,
        Err(erro) => {
            tracing::error!(%erro, endereco = %api.endereco, "não foi possível abrir a porta");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(endereco = %api.endereco, "site e API no ar");

    let dados: &'static Dados = Box::leak(Box::new(Dados::new(
        banco,
        bot.site_url.clone(),
        bot.suporte_bot_id,
    )));
    let registrar = bot.registrar_comandos;
    comandos_barra::REGISTRAR.store(registrar, std::sync::atomic::Ordering::Relaxed);
    let guild = bot.guild_id;
    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: comandos::todos(),
            // Os comandos com "!" do Node (utils/commands.js).
            prefix_options: poise::PrefixFrameworkOptions {
                prefix: Some("!".into()),
                ..Default::default()
            },
            // Bloqueado pelo dono do bot: nenhum comando (barra ou "!").
            command_check: Some(|ctx| {
                Box::pin(async move {
                    if !bloqueio::esta_bloqueado(&ctx.data().banco, ctx.author().id.get()).await {
                        return Ok(true);
                    }
                    if let poise::Context::Application(_) = ctx {
                        let _ = ctx
                            .send(
                                poise::CreateReply::default()
                                    .content(bloqueio::AVISO_BLOQUEADO)
                                    .ephemeral(true),
                            )
                            .await;
                    }
                    Ok(false)
                })
            }),
            pre_command: |ctx| {
                Box::pin(async move {
                    ctx.data().contar_comando();
                })
            },
            on_error: |erro| Box::pin(ao_errar(erro)),
            event_handler: |framework, evento| Box::pin(eventos(framework, evento)),
            ..Default::default()
        })
        .setup(move |ctx, pronto, _framework| {
            Box::pin(async move {
                registrar_comandos(ctx, pronto, registrar, guild);
                Ok(dados)
            })
        })
        .build();

    // As mesmas permissões de evento do bot em Node.
    let intents = serenity::GatewayIntents::GUILDS
        | serenity::GatewayIntents::GUILD_MESSAGES
        | serenity::GatewayIntents::MESSAGE_CONTENT
        | serenity::GatewayIntents::GUILD_MESSAGE_REACTIONS
        | serenity::GatewayIntents::GUILD_MEMBERS
        | serenity::GatewayIntents::GUILD_MODERATION;
    let http_discord = serenity::HttpBuilder::new(&bot.token)
        .client(util::cliente_http())
        .build();
    let mut cliente = match serenity::ClientBuilder::new_with_http(http_discord, intents)
        .framework(framework)
        .raw_event_handler(EventosCrus { dados })
        .await
    {
        Ok(c) => c,
        Err(erro) => {
            tracing::error!(%erro, "não foi possível criar o cliente do Discord");
            return ExitCode::FAILURE;
        }
    };
    let fragmentos = cliente.shard_manager.clone();
    let _ = estado::FRAGMENTOS.set(fragmentos.clone());

    let config_site = match site::ler_config(|n| std::env::var(n).ok()) {
        Ok(Some(c)) => {
            tracing::info!(origem = %c.origem, "site ligado (login pelo Discord)");
            Some(c)
        }
        Ok(None) => {
            tracing::info!(
                "Site desligado (defina SITE_URL, CLIENT_SECRET e SESSION_SECRET para ligar)."
            );
            None
        }
        Err(faltando) => {
            tracing::warn!("Site desligado. Faltam no .env: {}.", faltando.join(", "));
            None
        }
    };
    let estado_site = std::sync::Arc::new(site::Site::new(
        config_site,
        dados,
        cliente.cache.clone(),
        cliente.http.clone(),
        pasta,
    ));
    site::iniciar(&estado_site);
    let app = althea_api::com_rastreio(site::app(
        estado_site,
        althea_api::rotas_api_com_saude(gm, saude::rota(dados)),
    ));
    let servidor = axum::serve(
        ouvinte,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    );

    // Como no Node: se o login no Discord falha, o site e a API continuam no ar.
    let bot_rodando = async move {
        if let Err(erro) = cliente.start().await {
            tracing::error!(%erro, "o bot saiu do Discord (login falhou ou caiu); o site continua no ar");
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = bot_rodando => {}
        r = servidor.into_future() => {
            if let Err(erro) = r {
                tracing::error!(%erro, "o servidor do site parou");
                return ExitCode::FAILURE;
            }
        }
        () = sinal_de_parada() => {
            // A marca vai para o arquivo na hora: se a hospedagem encerrar logo
            // depois do sinal, o reinício não conta como queda.
            batimento::marcar_saida_local("SIGTERM");
            tracing::warn!("Sinal recebido. Encerrando bot com segurança...");
            batimento::registrar_saida(dados, "SIGTERM").await;
            agendador::parar_todos();
            fragmentos.shutdown_all().await;
        }
        () = memoria::pedido_de_saida() => {
            batimento::registrar_saida(dados, "memória alta").await;
            agendador::parar_todos();
            fragmentos.shutdown_all().await;
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

async fn restaurar_backup(banco: &Banco, argumentos: &[String]) -> ExitCode {
    let Some(secundario) = banco.db_secundario() else {
        eprintln!("Não foi possível restaurar: SECONDARY_DB_URI não definido.");
        return ExitCode::FAILURE;
    };
    let nome = argumentos
        .first()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str);
    let confirmar = argumentos.iter().any(|a| a == "--confirmar");
    let principal = confirmar.then(|| banco.db_principal());
    match backup::restaurar(principal, secundario, nome).await {
        Ok(texto) => {
            println!("{texto}");
            ExitCode::SUCCESS
        }
        Err(erro) => {
            eprintln!("Não foi possível restaurar: {erro}");
            ExitCode::FAILURE
        }
    }
}

/// `ALTHEA_SITE_DIR`, ou `web/public` ao lado de onde o app roda.
fn pasta_do_site() -> Option<PathBuf> {
    let pasta = std::env::var("ALTHEA_SITE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("web/public"));
    pasta.join("index.html").is_file().then_some(pasta)
}

/// Liga só com `ALTHEA_REGISTRAR_COMANDOS=1`. Com `GUILD_ID`, só naquele servidor;
/// sem, em todos (por trás, como no Node). Nunca apaga comando nenhum.
fn registrar_comandos(
    ctx: &serenity::Context,
    pronto: &serenity::Ready,
    registrar: bool,
    guild: Option<u64>,
) {
    if !registrar {
        tracing::info!(
            "Comandos de barra: valem os já registrados no Discord (ALTHEA_REGISTRAR_COMANDOS=1 registra de novo ao ligar)"
        );
        return;
    }
    let guilds: Vec<serenity::GuildId> = match guild {
        Some(id) => vec![serenity::GuildId::new(id)],
        None => pronto.guilds.iter().map(|g| g.id).collect(),
    };
    let ctx = ctx.clone();
    let comandos = comandos::todos();
    tokio::spawn(async move {
        comandos_barra::registrar_em_todos(&ctx, &guilds, &comandos).await;
    });
}

async fn ao_errar(erro: poise::FrameworkError<'_, &'static Dados, Erro>) {
    // Bloqueado: o aviso já foi respondido na checagem.
    if let poise::FrameworkError::CommandCheckFailed { error: None, .. } = erro {
        return;
    }
    // `!algo` que não é deste bot (ex.: `!forcar_ticket`, `!logdia` do bot de ticket): o Node
    // ignorava calado, então aqui também.
    if let poise::FrameworkError::UnknownCommand { .. } = erro {
        return;
    }
    if let Some(ctx) = erro.ctx() {
        ctx.data().metricas().erro(Instant::now());
    }
    if let Err(e) = poise::builtins::on_error(erro).await {
        tracing::error!(erro = %e, "falha ao tratar um erro de comando");
    }
}

async fn eventos(
    framework: poise::FrameworkContext<'_, &'static Dados, Erro>,
    evento: &serenity::FullEvent,
) -> Result<(), Erro> {
    let ctx = framework.serenity_context;
    let dados: &'static Dados = framework.user_data;
    match evento {
        // Servidor novo: registra os comandos nele (como o guildCreate do Node).
        serenity::FullEvent::GuildCreate {
            guild,
            is_new: Some(true),
        } if comandos_barra::REGISTRAR.load(std::sync::atomic::Ordering::Relaxed) => {
            let (ctx, id, nome) = (ctx.clone(), guild.id, guild.name.clone());
            tokio::spawn(async move {
                if let Err(erro) =
                    comandos_barra::registrar_no_servidor(&ctx, id, &comandos::todos()).await
                {
                    tracing::warn!(
                        "Não foi possível registrar os comandos de barra em {nome}: {erro}"
                    );
                }
            });
        }
        serenity::FullEvent::Ready { data_about_bot } => {
            let _ = site::denuncias::CONTEXTO.set(ctx.clone());
            auto_finalizador::iniciar(ctx.clone(), dados);
            ranking_diario::iniciar(ctx.clone(), dados);
            membros::iniciar(ctx.clone(), dados);
            espelhos::iniciar(ctx.clone(), dados);
            ponte::eventos::iniciar(ctx.clone(), dados);
            ponte::incertos::iniciar(ctx.clone(), dados);
            ponte::alertas::iniciar(ctx.clone(), dados);
            ponte::punicao::arrumar_ao_ligar(ctx.clone(), dados);
            backup::iniciar(ctx.clone(), dados);
            aviso_reivindicacao::iniciar(ctx.clone(), dados);
            saude_banco::iniciar(ctx.clone(), dados);
            memoria::iniciar(dados);
            batimento::iniciar(ctx.clone(), dados);
            // Os nomes dos servidores chegam logo depois do Ready (no cache): o resumo espera um
            // pouco para listar cada um pelo nome.
            let ids: Vec<serenity::GuildId> = data_about_bot.guilds.iter().map(|g| g.id).collect();
            let comandos: Vec<(String, String)> = framework
                .options
                .commands
                .iter()
                .map(|c| {
                    (
                        c.name.to_string(),
                        c.description.as_deref().unwrap_or_default().to_owned(),
                    )
                })
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_iter()
                .collect();
            let nome_bot = data_about_bot.user.name.clone();
            let cache = std::sync::Arc::clone(&ctx.cache);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let servidores: Vec<(String, u64)> = ids
                    .iter()
                    .map(|id| {
                        let nome = cache
                            .guild(*id)
                            .map_or_else(|| "(sem nome no cache)".to_owned(), |g| g.name.clone());
                        (nome, id.get())
                    })
                    .collect();
                tracing::info!(
                    "{}",
                    resumo_online(&nome_bot, VERSAO, &servidores, &comandos)
                );
            });
        }
        serenity::FullEvent::GuildMemberUpdate {
            old_if_available,
            event,
            ..
        } => {
            if site::acesso::mudou_para_o_site(
                old_if_available.as_ref(),
                event.nick.as_deref(),
                &event.roles,
            ) {
                site::acesso::renovar(event.user.id.get());
            }
            membros::atualizado(ctx, dados, old_if_available.as_ref(), event).await;
        }
        serenity::FullEvent::GuildMemberAddition { new_member } => {
            site::acesso::renovar(new_member.user.id.get());
            membros::entrou(ctx, dados, new_member).await;
        }
        serenity::FullEvent::GuildBanAddition {
            guild_id,
            banned_user,
        } => {
            membros::saiu(ctx, dados, *guild_id, banned_user.id, true).await;
        }
        serenity::FullEvent::GuildMemberRemoval { guild_id, user, .. } => {
            site::acesso::renovar(user.id.get());
            membros::saiu(ctx, dados, *guild_id, user.id, false).await;
        }
        // Tópico apagado: a denúncia sai da fila (`registrarEventoDeTopicoApagado`).
        serenity::FullEvent::ThreadDelete { thread, .. } => {
            site::painel_bot::marcar_topico_apagado(
                dados,
                &thread.guild_id.to_string(),
                &thread.id.to_string(),
                "Discord",
            )
            .await;
        }
        serenity::FullEvent::Message { new_message } => {
            mensagens::criada(ctx, dados, new_message).await;
        }
        serenity::FullEvent::MessageUpdate {
            old_if_available,
            new,
            event,
        } => {
            mensagens::editada(ctx, dados, old_if_available.as_ref(), new.as_ref(), event).await;
        }
        serenity::FullEvent::MessageDelete {
            channel_id,
            deleted_message_id,
            guild_id,
        } => {
            mensagens::apagada(ctx, dados, *channel_id, *deleted_message_id, *guild_id).await;
        }
        serenity::FullEvent::InteractionCreate { interaction } => {
            dados.contar_interacao();
            // Bloqueado pelo dono do bot: nenhum botão ou formulário (comando já barrado
            // na checagem do poise).
            let barrar = match interaction {
                serenity::Interaction::Component(c) => Some((c.user.id, c.id, c.token.as_str())),
                serenity::Interaction::Modal(m) => Some((m.user.id, m.id, m.token.as_str())),
                _ => None,
            };
            if let Some((user, id, token)) = barrar
                && bloqueio::esta_bloqueado(&dados.banco, user.get()).await
            {
                bloqueio::avisar_bloqueado(ctx, id.get(), token).await;
                return Ok(());
            }
            if let serenity::Interaction::Component(c) = interaction
                && comandos::denuncia::e_botao(&c.data.custom_id)
                && let Err(erro) = comandos::denuncia::botao(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, botao = %c.data.custom_id, "botão da denúncia falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && comandos::status_denuncia::e_botao(&c.data.custom_id)
                && let Err(erro) = comandos::status_denuncia::botao(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, botao = %c.data.custom_id, "botão de status da denúncia falhou");
            }
            // Rede de segurança: os formulários lidos à mão (denúncia, provas da staff) deviam
            // chegar como evento cru (ver formulario.rs). Se o serenity ler, trata igual
            // (sem os anexos, que só o JSON cru tem) em vez de deixar sem resposta.
            if let serenity::Interaction::Modal(m) = interaction
                && formulario::lido_a_mao(&m.data.custom_id)
            {
                tracing::warn!(modal = %m.data.custom_id, "formulário chegou lido pelo serenity; tratando sem anexos");
                match formulario::EnvioFormulario::do_modal(interaction) {
                    Some(envio) => tratar_formulario(ctx, dados, envio).await,
                    None => tracing::error!(modal = %m.data.custom_id, "formulário sem leitura"),
                }
                return Ok(());
            }
            if let serenity::Interaction::Modal(m) = interaction
                && comandos::status_denuncia::e_modal(&m.data.custom_id)
                && let Err(erro) = comandos::status_denuncia::modal(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, modal = %m.data.custom_id, "formulário de status da denúncia falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && comandos::denuncia_extras::e_botao(&c.data.custom_id)
                && let Err(erro) = comandos::denuncia_extras::botao(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, botao = %c.data.custom_id, "botão da denúncia falhou");
            }
            if let serenity::Interaction::Modal(m) = interaction
                && comandos::denuncia_extras::e_modal(&m.data.custom_id)
                && let Err(erro) = comandos::denuncia_extras::modal(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, modal = %m.data.custom_id, "formulário da denúncia falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && comandos::provastaff::e_botao(&c.data.custom_id)
                && let Err(erro) = comandos::provastaff::botao(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, botao = %c.data.custom_id, "botão das provas da staff falhou");
            }
            if let serenity::Interaction::Modal(m) = interaction
                && comandos::provastaff::e_modal(&m.data.custom_id)
                && let Err(erro) = comandos::provastaff::modal(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, modal = %m.data.custom_id, "formulário das provas da staff falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && c.data.custom_id == comandos::painel::MENU
                && let Err(erro) = comandos::painel::menu_escolhido(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, "menu do painel falhou");
            }
            if let serenity::Interaction::Modal(m) = interaction
                && comandos::painel::e_modal(&m.data.custom_id)
                && let Err(erro) = comandos::painel::modal(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, modal = %m.data.custom_id, "formulário do painel falhou");
            }
            if let serenity::Interaction::Modal(m) = interaction
                && m.data.custom_id == comandos::link::MODAL_LINK
                && let Err(erro) = comandos::link::modal(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, "formulário do /link falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && ponte::editar::e_componente(&c.data.custom_id)
            {
                ponte::editar::componente(ctx, dados, c).await;
            }
            if let serenity::Interaction::Modal(m) = interaction
                && ponte::desbanir::e_modal(&m.data.custom_id)
            {
                ponte::desbanir::modal(ctx, dados, m).await;
            }
            if let serenity::Interaction::Component(c) = interaction
                && ponte::desbanir::e_componente(&c.data.custom_id)
            {
                ponte::desbanir::componente(ctx, dados, c).await;
            }
            if let serenity::Interaction::Modal(m) = interaction
                && ponte::gestao::e_modal(&m.data.custom_id)
            {
                ponte::gestao::modal(ctx, dados, m).await;
            }
            if let serenity::Interaction::Modal(m) = interaction
                && senha::e_modal(&m.data.custom_id)
            {
                senha::modal(ctx, dados, m).await;
            }
            if let serenity::Interaction::Modal(m) = interaction
                && ponte::editar::e_modal(&m.data.custom_id)
            {
                ponte::editar::modal(ctx, dados, m).await;
            }
            if let serenity::Interaction::Component(c) = interaction
                && ponte::incertos::e_botao(&c.data.custom_id)
            {
                ponte::incertos::botao(ctx, dados, c).await;
            }
            if let serenity::Interaction::Component(c) = interaction
                && ponte::botoes::e_botao(&c.data.custom_id)
            {
                ponte::botoes::botao(ctx, dados, c).await;
            }
            if let serenity::Interaction::Component(c) = interaction
                && c.data.custom_id == comandos::finalizar::BOTAO
                && let Err(erro) = comandos::finalizar::botao(ctx, dados, c).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, "botão Finalizar falhou");
            }
            // Se um dia o serenity ler o formulário de denúncia, ele chega aqui: mesmo caminho.
            if let serenity::Interaction::Modal(m) = interaction
                && comandos::denuncia_envio::plataforma_do_formulario(&m.data.custom_id).is_some()
                && let Ok(json) = serde_json::to_value(m)
                && let Some(envio) = formulario::EnvioFormulario::do_json(&json)
            {
                comandos::denuncia_envio::tratar(ctx, dados, envio).await;
            }
            if let serenity::Interaction::Modal(m) = interaction
                && m.data.custom_id == comandos::denuncia::MODAL_CONSULTA
                && let Err(erro) = comandos::denuncia::consulta(ctx, dados, m).await
            {
                dados.metricas().erro(Instant::now());
                tracing::warn!(%erro, "consulta de denúncias falhou");
            }
            if let serenity::Interaction::Component(c) = interaction
                && comandos::status::BOTOES.contains(&c.data.custom_id.as_str())
            {
                let ws = framework
                    .shard_manager
                    .runners
                    .lock()
                    .await
                    .get(&ctx.shard_id)
                    .and_then(|r| r.latency);
                if let Err(erro) = comandos::status::botao(ctx, dados, c, ws).await {
                    dados.metricas().erro(Instant::now());
                    tracing::warn!(%erro, botao = %c.data.custom_id, "botão do /status falhou");
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// O resumo do BOT ONLINE: um item por linha, alinhado com a coluna da mensagem do log.
fn resumo_online(
    bot: &str,
    versao: &str,
    servidores: &[(String, u64)],
    comandos: &[(String, String)],
) -> String {
    const RECUO: &str = "             ";
    let mut texto = format!("BOT ONLINE: {bot} (versão {versao})");
    texto.push_str(&format!("\n{RECUO}Servidores ({}):", servidores.len()));
    for (nome, id) in servidores {
        texto.push_str(&format!("\n{RECUO}  • {nome} ({id})"));
    }
    texto.push_str(&format!("\n{RECUO}Comandos ({}):", comandos.len()));
    for (nome, descricao) in comandos {
        if descricao.is_empty() {
            texto.push_str(&format!("\n{RECUO}  • /{nome}"));
        } else {
            texto.push_str(&format!("\n{RECUO}  • /{nome} — {descricao}"));
        }
    }
    texto
}

/// Eventos que o serenity não consegue ler (o formulário de denúncia com o campo de
/// arquivos chega assim; ver `formulario.rs`).
struct EventosCrus {
    dados: &'static Dados,
}

#[serenity::async_trait]
impl serenity::RawEventHandler for EventosCrus {
    async fn raw_event(&self, ctx: serenity::Context, evento: serenity::Event) {
        let serenity::Event::Unknown(desconhecido) = evento else {
            return;
        };
        if desconhecido.kind != "INTERACTION_CREATE" {
            return;
        }
        match formulario::EnvioFormulario::do_json(&desconhecido.value) {
            Some(envio) => tratar_formulario(&ctx, self.dados, envio).await,
            None if desconhecido
                .value
                .get("type")
                .and_then(serde_json::Value::as_u64)
                == Some(5) =>
            {
                tracing::error!("formulário cru que não consegui ler");
            }
            None => {}
        }
    }
}

async fn tratar_formulario(
    ctx: &serenity::Context,
    dados: &'static Dados,
    envio: formulario::EnvioFormulario,
) {
    dados.contar_interacao();
    if bloqueio::esta_bloqueado(&dados.banco, envio.usuario_id).await {
        bloqueio::avisar_bloqueado(ctx, envio.interacao_id, &envio.token).await;
        return;
    }
    if comandos::denuncia_envio::plataforma_do_formulario(&envio.custom_id).is_some() {
        comandos::denuncia_envio::tratar(ctx, dados, envio).await;
    } else if envio.custom_id == comandos::provastaff::MODAL_REGISTRO {
        comandos::provastaff::modal_registro(ctx, dados, envio).await;
    } else if envio.custom_id == comandos::provastaff::MODAL_TEMPBAN {
        comandos::provastaff::modal_tempban(ctx, dados, envio).await;
    } else {
        tracing::warn!(formulario = %envio.custom_id, "formulário cru sem tratamento");
    }
}

/// Ctrl+C ou SIGTERM (reinício da hospedagem).
async fn sinal_de_parada() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
}

#[cfg(test)]
mod testes_resumo {
    #[test]
    fn resumo_um_por_linha() {
        let t = super::resumo_online(
            "althea Junior",
            "0.1.0",
            &[("Brasil Roleplay".into(), 1), ("BR2".into(), 2)],
            &[
                ("denuncia".into(), "Abre o painel".into()),
                ("link".into(), String::new()),
            ],
        );
        let linhas: Vec<&str> = t.lines().map(str::trim).collect();
        assert_eq!(
            linhas,
            [
                "BOT ONLINE: althea Junior (versão 0.1.0)",
                "Servidores (2):",
                "• Brasil Roleplay (1)",
                "• BR2 (2)",
                "Comandos (2):",
                "• /denuncia — Abre o painel",
                "• /link",
            ]
        );
    }
}
