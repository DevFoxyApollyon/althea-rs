//! `/owner`: comandos só do dono do bot (`OWNER_DISCORD_ID`), em qualquer servidor, sem
//! precisar de cargo nele.
//!
//! - `/owner brps [id] [pagina]`: todos os servidores (BRPs) do bot, com a ponte, as
//!   credenciais da gamemode (sem segredo), os pedidos parados e os erros do dia.
//! - `/owner site [acao] [usuario]`: estado do site, papéis de alguém em cada servidor,
//!   administradores globais (liberar e remover, com confirmação) e a auditoria.
//!
//! Tudo que o dono faz (e cada tentativa de outra pessoa) vai para a auditoria
//! (`auditoriadono`). As respostas são efêmeras: só quem usou vê.

use std::collections::HashMap;
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteractionCollector, CreateActionRow, CreateButton, CreateEmbed,
    CreateInteractionResponse, CreateInteractionResponseMessage,
};

use crate::bloqueio::eh_dono;
use crate::dono::{self, Registro};
use crate::estado::{Contexto, Dados, Erro};
use crate::motivos::cortar;

const POR_PAGINA: usize = 10;
const DIA_MS: i64 = 24 * 60 * 60 * 1000;
/// Credencial com contato nos últimos 2 minutos conta como online (o mesmo da ponte).
const ONLINE_MS: i64 = 2 * 60 * 1000;
const PENDENTES: [&str; 4] = ["aprovado", "aguardando", "entregue", "incerto"];

#[poise::command(slash_command, rename = "owner", subcommands("brps", "site"))]
pub async fn owner(_ctx: Contexto<'_>) -> Result<(), Erro> {
    Ok(())
}

async fn efemera(ctx: Contexto<'_>, texto: &str) -> Result<(), Erro> {
    ctx.send(poise::CreateReply::default().content(texto).ephemeral(true))
        .await?;
    Ok(())
}

fn registro(ctx: Contexto<'_>, operacao: &str, recurso: &str, resultado: &str) -> Registro {
    Registro {
        usuario: ctx.author().id.get(),
        origem: "discord",
        operacao: operacao.to_owned(),
        recurso: recurso.to_owned(),
        guild_id: ctx.guild_id().map(|g| g.to_string()),
        resultado: resultado.to_owned(),
        detalhes: doc! {},
    }
}

/// Confere o dono pelo ID da interação. Quem não é dono recebe a recusa e fica na auditoria.
async fn so_dono(ctx: Contexto<'_>, operacao: &str) -> Result<bool, Erro> {
    if eh_dono(ctx.author().id.get()) {
        return Ok(true);
    }
    tracing::warn!(
        "Tentativa de /owner {operacao} sem permissão: {} ({})",
        ctx.author().tag(),
        ctx.author().id
    );
    dono::auditar(ctx.data(), registro(ctx, operacao, "/owner", "negado")).await;
    efemera(ctx, "⛔ Só o dono do bot usa este comando.").await?;
    Ok(false)
}

// ---------- /owner brps ----------

/// O que o comando mostra de um servidor. Nada de segredo: só nomes, estados e contagens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Brp {
    pub id: String,
    pub nome: String,
    pub configurado: bool,
    pub ponte_ativa: bool,
    pub pausada: bool,
    pub modo_teste: bool,
    pub credenciais: usize,
    pub online: usize,
    pub pendentes: i64,
    pub erros_24h: i64,
}

impl Brp {
    fn estado(&self) -> &'static str {
        if !self.configurado {
            "⚪ sem configuração"
        } else if !self.ponte_ativa {
            "🔵 sem ponte"
        } else if self.pausada {
            "⏸️ ponte pausada"
        } else if self.credenciais > 0 && self.online == 0 {
            "🔴 gamemode offline"
        } else if self.erros_24h > 0 {
            "🟠 com erros hoje"
        } else {
            "🟢 ok"
        }
    }

    pub fn linha(&self) -> String {
        let mut partes = vec![self.estado().to_owned()];
        if self.ponte_ativa {
            partes.push(format!("gm {}/{} online", self.online, self.credenciais));
            if self.modo_teste {
                partes.push("🧪 teste".into());
            }
            if self.pendentes > 0 {
                partes.push(format!("{} parado(s)", self.pendentes));
            }
            if self.erros_24h > 0 {
                partes.push(format!("{} erro(s) 24h", self.erros_24h));
            }
        }
        format!("**{}** `{}`\n{}", self.nome, self.id, partes.join(" • "))
    }
}

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

async fn todos(
    col: Option<mongodb::Collection<Document>>,
    filtro: Document,
    projecao: Document,
) -> Vec<Document> {
    let Some(col) = col else { return Vec::new() };
    match col.find(filtro).projection(projecao).await {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Contagem por servidor (`$group` por `guildId`).
async fn contar_por_servidor(dados: &Dados, filtro: Document) -> HashMap<String, i64> {
    let Some(col) = dados.banco.secundaria("pontepedidosgm") else {
        return HashMap::new();
    };
    let etapas = [
        doc! { "$match": filtro },
        doc! { "$group": { "_id": "$guildId", "n": { "$sum": 1 } } },
    ];
    let Ok(cursor) = col.aggregate(etapas).await else {
        return HashMap::new();
    };
    let linhas: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    linhas
        .iter()
        .map(|d| (txt(d, "_id"), crate::ponte::troca::numero(d, "n")))
        .collect()
}

/// Todos os servidores em que o bot está, mais os que têm ponte mas o bot saiu.
pub async fn levantar(ctx: &serenity::Context, dados: &Dados) -> Vec<Brp> {
    let agora = DateTime::now().timestamp_millis();
    let mut por_id: HashMap<String, Brp> = HashMap::new();
    for g in ctx.cache.guilds() {
        let nome = ctx
            .cache
            .guild(g)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        let configurado = dados
            .banco
            .config_do_servidor(g.get())
            .await
            .ok()
            .flatten()
            .is_some();
        por_id.insert(
            g.to_string(),
            Brp {
                id: g.to_string(),
                nome,
                configurado,
                ..Brp::default()
            },
        );
    }
    let servidores = todos(
        dados.banco.secundaria("ponteservidores"),
        doc! {},
        doc! { "guildId": 1, "ativo": 1, "gm.pausado": 1, "gm.modoTeste": 1 },
    )
    .await;
    for s in servidores {
        let id = txt(&s, "guildId");
        let gm = s.get_document("gm").ok();
        let b = por_id.entry(id.clone()).or_insert_with(|| Brp {
            id: id.clone(),
            nome: "(o bot não está mais neste servidor)".into(),
            ..Brp::default()
        });
        b.ponte_ativa = s.get_bool("ativo").unwrap_or(false);
        b.pausada = gm.and_then(|g| g.get_bool("pausado").ok()).unwrap_or(false);
        b.modo_teste = gm
            .and_then(|g| g.get_bool("modoTeste").ok())
            .unwrap_or(true);
    }
    let conexoes = todos(
        dados.banco.secundaria("ponteconexoesgm"),
        doc! { "status": "ativa" },
        doc! { "guildId": 1, "ultimoContatoEm": 1 },
    )
    .await;
    for c in conexoes {
        if let Some(b) = por_id.get_mut(&txt(&c, "guildId")) {
            b.credenciais += 1;
            if matches!(c.get("ultimoContatoEm"), Some(Bson::DateTime(t)) if agora - t.timestamp_millis() < ONLINE_MS)
            {
                b.online += 1;
            }
        }
    }
    let pendentes = contar_por_servidor(
        dados,
        doc! { "status": { "$in": PENDENTES.to_vec() }, "teste": { "$ne": true } },
    )
    .await;
    let erros = contar_por_servidor(
        dados,
        doc! { "status": { "$in": ["erro", "recusada"] }, "respondidoEm": { "$gte": DateTime::from_millis(agora - DIA_MS) } },
    )
    .await;
    let mut lista: Vec<Brp> = por_id
        .into_values()
        .map(|mut b| {
            b.pendentes = pendentes.get(&b.id).copied().unwrap_or(0);
            b.erros_24h = erros.get(&b.id).copied().unwrap_or(0);
            b
        })
        .collect();
    ordenar(&mut lista);
    lista
}

/// Problemas primeiro, depois por nome.
pub fn ordenar(lista: &mut [Brp]) {
    let peso = |b: &Brp| match b.estado() {
        "🔴 gamemode offline" => 0,
        "🟠 com erros hoje" => 1,
        "⏸️ ponte pausada" => 2,
        "🟢 ok" => 3,
        "🔵 sem ponte" => 4,
        _ => 5,
    };
    lista.sort_by(|a, b| {
        peso(a)
            .cmp(&peso(b))
            .then_with(|| a.nome.to_lowercase().cmp(&b.nome.to_lowercase()))
    });
}

/// Todos os BRPs do bot, ou um só pelo ID.
#[poise::command(slash_command, rename = "brps")]
pub async fn brps(
    ctx: Contexto<'_>,
    #[description = "ID do servidor para ver os detalhes"] id: Option<String>,
    #[description = "Página da lista"]
    #[min = 1]
    pagina: Option<u32>,
) -> Result<(), Erro> {
    if !so_dono(ctx, "brps").await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let lista = levantar(ctx.serenity_context(), ctx.data()).await;
    let embed = match id.as_deref().map(str::trim) {
        Some(id) => {
            let Some(b) = lista.iter().find(|b| b.id == id) else {
                efemera(ctx, "❌ Nenhum servidor com este ID no bot nem na ponte.").await?;
                dono::auditar(
                    ctx.data(),
                    registro(ctx, "brps", &format!("brp:{id}"), "nao_encontrado"),
                )
                .await;
                return Ok(());
            };
            detalhe(ctx.data(), b).await
        }
        None => {
            let (itens, atual, total) =
                dono::pagina(&lista, pagina.unwrap_or(1) as usize, POR_PAGINA);
            let problemas = lista
                .iter()
                .filter(|b| b.estado().starts_with('🔴') || b.estado().starts_with('🟠'))
                .count();
            CreateEmbed::new()
                .title(format!("BRPs do ALTHEA ({})", lista.len()))
                .description(cortar(&itens.iter().map(Brp::linha).collect::<Vec<_>>().join("\n\n"), 4000))
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Página {atual} de {total} • {problemas} com problema • /owner brps id:<ID> para detalhes"
                )))
        }
    };
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    dono::auditar(
        ctx.data(),
        registro(
            ctx,
            "brps",
            id.as_deref()
                .map_or("brps".into(), |i| format!("brp:{i}"))
                .as_str(),
            "ok",
        ),
    )
    .await;
    Ok(())
}

async fn detalhe(dados: &Dados, b: &Brp) -> CreateEmbed {
    let agora = DateTime::now().timestamp_millis();
    // Só campos que não são segredo (nunca `segredoCifrado`).
    let conexoes = todos(
        dados.banco.secundaria("ponteconexoesgm"),
        doc! { "guildId": &b.id },
        doc! { "nome": 1, "status": 1, "pausada": 1, "ultimoContatoEm": 1, "ipsPermitidos": 1, "versaoInclude": 1, "modoTesteInformado": 1, "ultimoIp": 1, "ultimos4": 1 },
    )
    .await;
    let linhas: Vec<String> = conexoes
        .iter()
        .map(|c| crate::ponte::gestao::linha_da_conexao(c, agora))
        .collect();
    let recentes = todos(
        dados.banco.secundaria("pontepedidosgm"),
        doc! { "guildId": &b.id, "status": { "$in": ["erro", "recusada"] }, "respondidoEm": { "$gte": DateTime::from_millis(agora - DIA_MS) } },
        doc! { "codigo": 1, "tipo": 1, "conta": 1 },
    )
    .await;
    let mut codigos: HashMap<String, i64> = HashMap::new();
    for r in &recentes {
        *codigos.entry(txt(r, "codigo")).or_default() += 1;
    }
    let mut codigos: Vec<(String, i64)> = codigos.into_iter().collect();
    codigos.sort_by_key(|c| std::cmp::Reverse(c.1));
    let erros = if codigos.is_empty() {
        "Nenhum nas últimas 24 h.".to_owned()
    } else {
        codigos
            .iter()
            .map(|(c, n)| format!("`{}` × {n}", if c.is_empty() { "sem código" } else { c }))
            .collect::<Vec<_>>()
            .join(", ")
    };
    CreateEmbed::new()
        .title(cortar(&b.nome, 250))
        .description(b.linha())
        .field(
            "Configuração do bot",
            if b.configurado {
                "Configurado"
            } else {
                "Sem configuração"
            },
            true,
        )
        .field(
            "Ponte",
            if !b.ponte_ativa {
                "Desligada"
            } else if b.pausada {
                "Pausada"
            } else if b.modo_teste {
                "Ligada (modo teste)"
            } else {
                "Ligada"
            },
            true,
        )
        .field("Pedidos parados", b.pendentes.to_string(), true)
        .field(
            "Credenciais da gamemode",
            cortar(
                &if linhas.is_empty() {
                    "Nenhuma.".to_owned()
                } else {
                    linhas.join("\n")
                },
                1024,
            ),
            false,
        )
        .field("Erros e recusas (24 h)", cortar(&erros, 1024), false)
}

// ---------- /owner site ----------

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum AcaoSite {
    #[name = "Estado do site"]
    Estado,
    #[name = "Papéis de um usuário"]
    Usuario,
    #[name = "Administradores globais"]
    Admins,
    #[name = "Liberar administrador global"]
    Liberar,
    #[name = "Remover administrador global"]
    Remover,
    #[name = "Auditoria"]
    Auditoria,
}

/// Estado, permissões e auditoria do site, em todos os servidores.
#[poise::command(slash_command, rename = "site")]
pub async fn site(
    ctx: Contexto<'_>,
    #[description = "O que fazer (padrão: estado do site)"] acao: Option<AcaoSite>,
    #[description = "Usuário (para papéis, liberar ou remover)"] usuario: Option<serenity::User>,
) -> Result<(), Erro> {
    if !so_dono(ctx, "site").await? {
        return Ok(());
    }
    let acao = acao.unwrap_or(AcaoSite::Estado);
    let dados = ctx.data();
    match acao {
        AcaoSite::Estado => {
            ctx.defer_ephemeral().await?;
            let embed = estado_do_site(ctx.serenity_context(), dados).await;
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
            dono::auditar(dados, registro(ctx, "site_estado", "site", "ok")).await;
        }
        AcaoSite::Admins => {
            let lista = crate::site::acesso_admin::listar(dados).await;
            let texto = if lista.is_empty() {
                "Nenhum administrador global. Use a ação **Liberar administrador global**."
                    .to_owned()
            } else {
                lista
                    .iter()
                    .map(|d| {
                        format!(
                            "<@{}> `{}` • por {}",
                            txt(d, "userId"),
                            txt(d, "userId"),
                            txt(d, "adicionadoPor")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            efemera(
                ctx,
                &cortar(
                    &format!("**Administradores globais (GLOBAL_ADMIN)**\n{texto}"),
                    1900,
                ),
            )
            .await?;
            dono::auditar(
                dados,
                registro(ctx, "site_admins", "ponteacessosadmin", "ok"),
            )
            .await;
        }
        AcaoSite::Usuario => {
            let Some(u) = usuario else {
                return efemera(ctx, "❌ Escolha o usuário.").await;
            };
            ctx.defer_ephemeral().await?;
            let texto = papeis_do_usuario(ctx.serenity_context(), dados, &u).await;
            efemera(ctx, &cortar(&texto, 1900)).await?;
            dono::auditar(
                dados,
                registro(ctx, "site_usuario", &format!("usuario:{}", u.id), "ok"),
            )
            .await;
        }
        AcaoSite::Auditoria => {
            let ultimos = dono::ultimos(dados, 15).await;
            let texto = if ultimos.is_empty() {
                "Nada registrado ainda.".to_owned()
            } else {
                ultimos
                    .iter()
                    .map(linha_da_auditoria)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            efemera(
                ctx,
                &cortar(
                    &format!("**Auditoria (mais novo primeiro)**\n{texto}"),
                    1900,
                ),
            )
            .await?;
        }
        AcaoSite::Liberar | AcaoSite::Remover => {
            let Some(u) = usuario else {
                return efemera(ctx, "❌ Escolha o usuário.").await;
            };
            alterar_admin(ctx, acao, &u).await?;
        }
    }
    Ok(())
}

fn linha_da_auditoria(d: &Document) -> String {
    let em = d
        .get_datetime("em")
        .map(|t| t.timestamp_millis() / 1000)
        .unwrap_or(0);
    let guild = txt(d, "guildId");
    format!(
        "<t:{em}:f> • {} • `{}` {} {}{} → {}",
        txt(d, "origem"),
        txt(d, "usuarioId"),
        txt(d, "operacao"),
        txt(d, "recurso"),
        if guild.is_empty() {
            String::new()
        } else {
            format!(" ({guild})")
        },
        txt(d, "resultado")
    )
}

async fn estado_do_site(ctx: &serenity::Context, dados: &Dados) -> CreateEmbed {
    let agora = DateTime::now().timestamp_millis();
    let logins = match dados.banco.secundaria("loginsites") {
        Some(c) => c
            .count_documents(doc! { "em": { "$gte": DateTime::from_millis(agora - DIA_MS) } })
            .await
            .unwrap_or(0),
        None => 0,
    };
    let admins = crate::site::acesso_admin::listar(dados).await.len();
    let servidores = ctx.cache.guilds().len();
    let ligado = std::env::var("SITE_PORT")
        .or_else(|_| std::env::var("PORT"))
        .map(|p| format!("Ligado na porta {p}"))
        .unwrap_or_else(|_| "Porta padrão".into());
    let falhas: Vec<String> = crate::registro_erros::ultimos_registros(5)
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|r| {
            format!(
                "{} {}",
                r["nivel"].as_str().unwrap_or(""),
                cortar(r["texto"].as_str().unwrap_or(""), 150)
            )
        })
        .collect();
    let auditoria: Vec<String> = dono::ultimos(dados, 5)
        .await
        .iter()
        .map(linha_da_auditoria)
        .collect();
    CreateEmbed::new()
        .title("ALTHEA • administração global do site")
        .field("Site", ligado, true)
        .field("Servidores do bot", servidores.to_string(), true)
        .field("Logins nas últimas 24 h", logins.to_string(), true)
        .field("Administradores globais", admins.to_string(), true)
        .field(
            "Falhas recentes do bot",
            cortar(
                &if falhas.is_empty() {
                    "Nenhuma.".into()
                } else {
                    falhas.join("\n")
                },
                1024,
            ),
            false,
        )
        .field(
            "Auditoria recente",
            cortar(
                &if auditoria.is_empty() {
                    "Nada registrado.".into()
                } else {
                    auditoria.join("\n")
                },
                1024,
            ),
            false,
        )
}

async fn papeis_do_usuario(ctx: &serenity::Context, dados: &Dados, u: &serenity::User) -> String {
    let id = u.id.get();
    let global = crate::site::acesso_admin::pode_abrir_painel(dados, id).await;
    let mut linhas = vec![format!("**Papéis de {} (`{}`)**", u.tag(), u.id)];
    if eh_dono(id) {
        linhas.push("Nível global: **OWNER** (todos os papéis em todos os servidores).".into());
        return linhas.join("\n");
    }
    if global {
        linhas.push("Nível global: **GLOBAL_ADMIN** (painel da ponte).".into());
    }
    let mut guilds = ctx.cache.guilds();
    guilds.sort();
    for g in guilds {
        let Ok(Some(config)) = dados.banco.config_do_servidor(g.get()).await else {
            continue;
        };
        let membro = match ctx
            .cache
            .guild(g)
            .and_then(|x| x.members.get(&u.id).cloned())
        {
            Some(m) => Some(m),
            None => ctx.http.get_member(g, u.id).await.ok(),
        };
        let Some(m) = membro else { continue };
        let papeis = crate::site::acesso::papeis_do_membro(&m.roles, id, &config);
        let nivel = dono::nivel(false, global, &papeis);
        let nome = ctx
            .cache
            .guild(g)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        linhas.push(format!("• **{nome}** `{g}`: {}", nivel.nome()));
    }
    if linhas.len() == 1 {
        linhas.push("Não está em nenhum servidor configurado do bot.".into());
    }
    linhas.join("\n")
}

/// Liberar ou remover administrador global: pede confirmação com botões antes.
async fn alterar_admin(ctx: Contexto<'_>, acao: AcaoSite, u: &serenity::User) -> Result<(), Erro> {
    let liberar = matches!(acao, AcaoSite::Liberar);
    let base = format!("owner_admin_{}", ctx.id());
    let (sim, nao) = (format!("{base}_sim"), format!("{base}_nao"));
    let pergunta = if liberar {
        format!(
            "Liberar **{}** (`{}`) como administrador global? Ele passa a abrir o painel da ponte de todos os servidores.",
            u.tag(),
            u.id
        )
    } else {
        format!(
            "Remover **{}** (`{}`) dos administradores globais?",
            u.tag(),
            u.id
        )
    };
    let msg = ctx
        .send(
            poise::CreateReply::default()
                .content(pergunta)
                .ephemeral(true)
                .components(vec![CreateActionRow::Buttons(vec![
                    CreateButton::new(&sim)
                        .label(if liberar { "Liberar" } else { "Remover" })
                        .style(if liberar {
                            ButtonStyle::Success
                        } else {
                            ButtonStyle::Danger
                        }),
                    CreateButton::new(&nao)
                        .label("Cancelar")
                        .style(ButtonStyle::Secondary),
                ])]),
        )
        .await?
        .into_message()
        .await?;
    let sctx = ctx.serenity_context();
    let autor = ctx.author().id;
    let resposta = ComponentInteractionCollector::new(sctx)
        .message_id(msg.id)
        .author_id(autor)
        .timeout(Duration::from_secs(60))
        .next()
        .await;
    let Some(i) = resposta else {
        ctx.send(
            poise::CreateReply::default()
                .content("⌛ Sem resposta: nada mudou.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let recurso = format!("ponteacessosadmin:{}", u.id);
    let (texto, resultado) = if i.data.custom_id != sim {
        ("Cancelado: nada mudou.".to_owned(), "cancelado")
    } else if liberar {
        match crate::site::acesso_admin::adicionar(
            ctx.data(),
            &u.id.to_string(),
            &u.tag(),
            &ctx.author().id.to_string(),
        )
        .await
        {
            Ok(_) => (
                format!("✅ {} agora é administrador global.", u.tag()),
                "ok",
            ),
            Err(e) => (format!("❌ {e}"), "erro"),
        }
    } else if crate::site::acesso_admin::remover(ctx.data(), &u.id.to_string()).await {
        (
            format!("✅ {} não é mais administrador global.", u.tag()),
            "ok",
        )
    } else {
        (
            "❌ Esta pessoa não era administrador global.".to_owned(),
            "erro",
        )
    };
    i.create_response(
        sctx,
        CreateInteractionResponse::UpdateMessage(
            CreateInteractionResponseMessage::new()
                .content(texto)
                .components(vec![]),
        ),
    )
    .await?;
    if resultado != "cancelado" {
        let mut r = registro(
            ctx,
            if liberar {
                "admin_liberar"
            } else {
                "admin_remover"
            },
            &recurso,
            resultado,
        );
        r.detalhes = doc! { "alvo": u.id.to_string(), "alvoNome": u.tag() };
        dono::auditar(ctx.data(), r).await;
    }
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    fn brp(nome: &str) -> Brp {
        Brp {
            id: "1".into(),
            nome: nome.into(),
            configurado: true,
            ponte_ativa: true,
            modo_teste: false,
            credenciais: 1,
            online: 1,
            ..Brp::default()
        }
    }

    #[test]
    fn estado_de_cada_brp() {
        assert_eq!(brp("A").estado(), "🟢 ok");
        assert_eq!(
            Brp {
                online: 0,
                ..brp("A")
            }
            .estado(),
            "🔴 gamemode offline"
        );
        assert_eq!(
            Brp {
                erros_24h: 2,
                ..brp("A")
            }
            .estado(),
            "🟠 com erros hoje"
        );
        assert_eq!(
            Brp {
                pausada: true,
                ..brp("A")
            }
            .estado(),
            "⏸️ ponte pausada"
        );
        assert_eq!(
            Brp {
                ponte_ativa: false,
                ..brp("A")
            }
            .estado(),
            "🔵 sem ponte"
        );
        assert_eq!(Brp::default().estado(), "⚪ sem configuração");
    }

    #[test]
    fn problemas_primeiro() {
        let mut lista = vec![
            brp("Zeta"),
            Brp {
                ponte_ativa: false,
                ..brp("Alfa")
            },
            Brp {
                online: 0,
                ..brp("Beta")
            },
            Brp {
                erros_24h: 1,
                ..brp("Gama")
            },
        ];
        ordenar(&mut lista);
        let nomes: Vec<&str> = lista.iter().map(|b| b.nome.as_str()).collect();
        assert_eq!(nomes, ["Beta", "Gama", "Zeta", "Alfa"]);
    }

    #[test]
    fn linha_sem_segredo() {
        let l = Brp {
            pendentes: 3,
            erros_24h: 1,
            modo_teste: true,
            ..brp("Servidor")
        }
        .linha();
        assert!(
            l.contains("gm 1/1 online")
                && l.contains("3 parado(s)")
                && l.contains("1 erro(s) 24h")
                && l.contains("🧪 teste")
        );
        assert!(!l.to_lowercase().contains("segredo"));
    }
}
