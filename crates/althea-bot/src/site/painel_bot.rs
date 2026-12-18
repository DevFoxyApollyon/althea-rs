//! Porta de `site/rotas/painelBot.js`, `utils/denunciasTravadas.js` e
//! `utils/permissoesDoBot.js`: o /painel do bot pelo site.

use std::collections::{HashMap, HashSet};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use axum::extract::{DefaultBodyLimit, Extension, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude::{self as serenity, Permissions as P};
use serde_json::{Value, json};

use super::comum::{self, campo, id_de, texto, texto_js};
use super::denuncias::{discord, user_id};
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso};
use crate::servidor::ConfigServidor;

type Res<T> = Result<T, ErroHttp>;

const CANAIS_LOCAIS: [&str; 10] = [
    "pc",
    "mobile",
    "logs",
    "log",
    "backup",
    "armazem",
    "analysis",
    "topDaily",
    "relatorioPunicoes",
    "provasStaff",
];
const CANAIS_EXTERNOS: [&str; 4] = ["registro", "cloud", "canalDenuncia", "ponteTickets"];
const CANAIS_OBRIGATORIOS: [&str; 3] = ["pc", "mobile", "logs"];
const CARGOS: [&str; 6] = [
    "permitido",
    "pc",
    "administrador",
    "suporte",
    "responsavel_admin",
    "fundador",
];
const CARGOS_OBRIGATORIOS: [&str; 3] = ["permitido", "pc", "responsavel_admin"];
const MAX_ISENTOS: usize = 200;
const OPCOES_ARQUIVAR_TOPICO: [i64; 4] = [60, 1440, 4320, 10080];
const PROCURAR_NO_MAXIMO: i64 = 30;

fn eh_id(v: &str) -> bool {
    (15..=21).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
}

fn sub(d: &Document, g: &str, k: &str) -> String {
    d.get_document(g)
        .ok()
        .map(|x| texto(x, k))
        .unwrap_or_default()
}

/// O que `validarPainel` confere fora da entrada.
pub struct Contexto<'a> {
    pub atual: &'a Document,
    pub canais: &'a HashSet<String>,
    pub cargos: &'a HashSet<String>,
    pub canais_visiveis: &'a HashSet<String>,
    pub cargos_de_quem_salva: &'a HashSet<String>,
    pub dono_do_bot: bool,
}

fn vazio(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Null)) || v.and_then(Value::as_str) == Some("")
}

/// Minutos dentro de um limite: vazio vale o padrão; fora do limite é erro.
fn minutos_no_limite(
    v: Option<&Value>,
    padrao: i64,
    minimo: i64,
    maximo: i64,
    erro: impl FnOnce() -> String,
) -> Result<i64, String> {
    if vazio(v) {
        return Ok(padrao);
    }
    let n = super::interacao::numero_js(v).unwrap_or(f64::NAN);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "minutos pequenos"
    )]
    if n.fract() != 0.0 || n < minimo as f64 || n > maximo as f64 {
        return Err(erro());
    }
    #[allow(clippy::cast_possible_truncation, reason = "conferido acima")]
    Ok(n as i64)
}

/// `validarPainel`: o `$set` da configuração e a lista de isentos.
pub fn validar_painel(e: &Value, c: &Contexto<'_>) -> Result<(Document, Vec<String>), String> {
    let txt = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(x) => texto_js(x).trim().to_owned(),
    };
    let mut set = Document::new();
    for chave in CANAIS_LOCAIS.iter().chain(CANAIS_EXTERNOS.iter()) {
        let valor = txt(e.pointer(&format!("/channels/{chave}")));
        let salvo = sub(c.atual, "channels", chave);
        if valor.is_empty() && CANAIS_OBRIGATORIOS.contains(chave) {
            return Err("Escolha os três canais principais: PC, Mobile e Cadeia Staff.".into());
        }
        if !valor.is_empty() && valor != salvo {
            if !eh_id(&valor) {
                return Err("ID de canal inválido. Use só os números do ID.".into());
            }
            if CANAIS_LOCAIS.contains(chave) && !c.canais.contains(&valor) {
                return Err("Um dos canais escolhidos não existe mais neste servidor.".into());
            }
            if CANAIS_EXTERNOS.contains(chave) && !c.canais_visiveis.contains(&valor) {
                return Err(format!(
                    "O bot não enxerga o canal {valor}. Confira o ID e se o bot está nesse servidor."
                ));
            }
        }
        set.insert(format!("channels.{chave}"), valor);
    }
    let mut cargos: HashMap<&str, String> = HashMap::new();
    for chave in CARGOS {
        let valor = txt(e.pointer(&format!("/roles/{chave}")));
        let salvo = sub(c.atual, "roles", chave);
        if valor.is_empty() && CARGOS_OBRIGATORIOS.contains(&chave) {
            return Err(
                "Escolha os cargos de denúncia PC, de denúncia Mobile e de responsável.".into(),
            );
        }
        if !valor.is_empty() && valor != salvo && !c.cargos.contains(&valor) {
            return Err("Um dos cargos escolhidos não existe mais neste servidor.".into());
        }
        set.insert(format!("roles.{chave}"), &valor);
        cargos.insert(chave, valor);
    }
    let fundador = &cargos["fundador"];
    if !fundador.is_empty() && !c.dono_do_bot && !c.cargos_de_quem_salva.contains(fundador) {
        return Err("Você não tem o cargo escolhido como fundador e ficaria sem acesso a esta tela. Pegue o cargo no Discord antes de trocar.".into());
    }
    if fundador.is_empty()
        && !c.dono_do_bot
        && !c
            .cargos_de_quem_salva
            .contains(&cargos["responsavel_admin"])
    {
        return Err("Você não tem o cargo escolhido como responsável e ficaria sem acesso a esta tela. Pegue o cargo no Discord antes de trocar.".into());
    }
    let bruto = match e.get("isentos") {
        Some(Value::Array(l)) => l.iter().map(texto_js).collect::<Vec<_>>().join(" "),
        v => txt(v),
    };
    let isentos = crate::isentos::normalizar_ids(&bruto);
    if !bruto.trim().is_empty() && isentos.is_empty() {
        return Err("Nenhum ID de usuário válido na lista de isentos.".into());
    }
    if isentos.len() > MAX_ISENTOS {
        return Err(format!(
            "A lista de isentos aceita até {MAX_ISENTOS} usuários."
        ));
    }
    let sim = |k: &str| e.get(k) == Some(&Value::Bool(true));
    let nao_desligado = |k: &str| e.get(k) != Some(&Value::Bool(false));
    let arquivar = if vazio(e.get("arquivarTopico")) {
        1440
    } else {
        let n = super::interacao::numero_js(e.get("arquivarTopico")).unwrap_or(f64::NAN);
        #[allow(clippy::cast_possible_truncation, reason = "conferido na lista")]
        let ni = n as i64;
        if n.fract() != 0.0 || !OPCOES_ARQUIVAR_TOPICO.contains(&ni) {
            return Err(
                "Tempo de arquivamento inválido: escolha 1 hora, 1 dia, 3 dias ou 1 semana.".into(),
            );
        }
        ni
    };
    set.insert("manutencaoDenuncia", sim("manutencao"));
    set.insert(
        "bloquearReivindicacaoComPendentes",
        nao_desligado("bloqueio"),
    );
    set.insert("siteSomenteLeitura", sim("somenteLeitura"));
    set.insert("alertaMotivoCritico", nao_desligado("alertaCritico"));
    set.insert("esperaEntreDenuncias", nao_desligado("esperaDenuncia"));
    set.insert(
        "minutosEntreDenuncias",
        minutos_no_limite(e.get("minutosDenuncia"), 1, 1, 60, || {
            "O tempo entre denúncias deve ser um número inteiro de 1 a 60 minutos.".into()
        })?,
    );
    set.insert("avisoReivindicacao", nao_desligado("avisoReivindicar"));
    set.insert(
        "minutosAvisoReivindicacao",
        minutos_no_limite(e.get("minutosAviso"), 15, 5, 120, || {
            "O tempo do aviso de reivindicação deve ser um número inteiro de 5 a 120 minutos."
                .into()
        })?,
    );
    set.insert("minutosArquivarTopico", arquivar);
    set.insert("esperaEntreReivindicacoes", sim("esperaReivindicar"));
    set.insert(
        "minutosEntreReivindicacoes",
        minutos_no_limite(e.get("minutosReivindicar"), 1, 1, 60, || {
            "O tempo para reivindicar deve ser um número inteiro de 1 a 60 minutos.".into()
        })?,
    );
    set.insert("analiseAutomatica", nao_desligado("analiseAutomatica"));
    set.insert(
        "minutosAnaliseAutomatica",
        minutos_no_limite(e.get("minutosAnalise"), 30, 5, 240, || {
            "O tempo da análise automática deve ser um número inteiro de 5 a 240 minutos.".into()
        })?,
    );
    set.insert("topicosPrivados", nao_desligado("topicosPrivados"));
    set.insert("senhaCadeiaStaff", sim("senhaCadeia"));
    set.insert("provasExigirMotivo", nao_desligado("provasExigirMotivo"));
    set.insert("botaoTicketRevisao", nao_desligado("botaoTicket"));
    Ok((set, isentos))
}

/// O canal em qualquer servidor que o bot enxerga (`client.channels.cache.get`).
fn canal_no_cache(
    cache: &serenity::Cache,
    id: serenity::ChannelId,
) -> Option<serenity::GuildChannel> {
    cache
        .guilds()
        .into_iter()
        .find_map(|g| cache.guild(g).and_then(|g| g.channels.get(&id).cloned()))
}

/// `canal.permissionsFor(cargo)`: o cargo com @everyone e as sobreposições do canal.
fn permissoes_do_cargo(
    g: &serenity::Guild,
    canal: &serenity::GuildChannel,
    cargo: &serenity::Role,
) -> P {
    let everyone = g
        .roles
        .get(&serenity::RoleId::new(g.id.get()))
        .map_or(P::empty(), |r| r.permissions);
    let mut p = everyone | cargo.permissions;
    if p.administrator() {
        return P::all();
    }
    for alvo in [serenity::RoleId::new(g.id.get()), cargo.id] {
        if let Some(o) = canal
            .permission_overwrites
            .iter()
            .find(|o| o.kind == serenity::PermissionOverwriteType::Role(alvo))
        {
            p = (p - o.deny) | o.allow;
        }
    }
    p
}

// ---------- permissões ----------

const NOMES: [(P, &str); 11] = [
    (P::VIEW_CHANNEL, "Ver canal"),
    (P::SEND_MESSAGES, "Enviar mensagens"),
    (P::EMBED_LINKS, "Inserir links"),
    (P::ATTACH_FILES, "Anexar arquivos"),
    (P::READ_MESSAGE_HISTORY, "Ver histórico de mensagens"),
    (P::MANAGE_MESSAGES, "Gerenciar mensagens"),
    (P::CREATE_PUBLIC_THREADS, "Criar tópicos públicos"),
    (P::CREATE_PRIVATE_THREADS, "Criar tópicos privados"),
    (P::SEND_MESSAGES_IN_THREADS, "Enviar mensagens em tópicos"),
    (P::MANAGE_THREADS, "Gerenciar tópicos"),
    (P::MANAGE_ROLES, "Gerenciar permissões"),
];

fn base() -> P {
    P::VIEW_CHANNEL | P::SEND_MESSAGES | P::EMBED_LINKS | P::READ_MESSAGE_HISTORY
}

fn topicos() -> P {
    P::CREATE_PUBLIC_THREADS | P::SEND_MESSAGES_IN_THREADS | P::MANAGE_THREADS
}

/// `NECESSARIAS`: o que o bot precisa em cada canal e por quê.
fn necessarias() -> Vec<(&'static str, P, &'static str)> {
    let denuncia = base()
        | P::ATTACH_FILES
        | P::MANAGE_MESSAGES
        | topicos()
        | P::CREATE_PRIVATE_THREADS
        | P::MANAGE_ROLES;
    let para_denuncia = "Abrir os tópicos (públicos e privados), apagar mensagens proibidas e liberar os tópicos privados para o responsável.";
    vec![
        ("pc", denuncia, para_denuncia),
        ("mobile", denuncia, para_denuncia),
        ("logs", base(), "Publicar cada denúncia que entra."),
        ("log", base(), "Registrar as ações da staff."),
        ("analysis", base(), "Listar as denúncias em análise."),
        ("topDaily", base(), "Enviar o ranking diário."),
        (
            "relatorioPunicoes",
            base(),
            "Publicar as punições para o jogo.",
        ),
        (
            "provasStaff",
            base()
                | P::ATTACH_FILES
                | P::MANAGE_MESSAGES
                | P::CREATE_PUBLIC_THREADS
                | P::SEND_MESSAGES_IN_THREADS,
            "Painel do /provastaff, registros e tópicos com as provas.",
        ),
        (
            "backup",
            base() | P::ATTACH_FILES,
            "Enviar o arquivo da denúncia finalizada.",
        ),
        (
            "armazem",
            base() | P::ATTACH_FILES | topicos(),
            "Criar a cópia (tópico espelho) de cada denúncia.",
        ),
        (
            "registro",
            base() | P::ATTACH_FILES | topicos(),
            "Criar a cópia (tópico espelho) de cada denúncia.",
        ),
        (
            "cloud",
            base() | P::ATTACH_FILES,
            "Enviar o arquivo da denúncia finalizada.",
        ),
        (
            "canalDenuncia",
            base() | P::MANAGE_MESSAGES,
            "Manter a mensagem do /denuncia com os botões.",
        ),
        (
            "ponteTickets",
            base(),
            "Pedir tickets ao bot de tickets e ler a resposta.",
        ),
    ]
}

/// `verificarPermissoes`.
pub fn verificar_permissoes(
    cache: &serenity::Cache,
    guild: serenity::GuildId,
    config: &Document,
) -> Value {
    let eu = cache.current_user().id;
    let mut canais = Vec::new();
    for (chave, perms, para) in necessarias() {
        let canal_id = sub(config, "channels", chave);
        let Ok(n) = canal_id.parse::<u64>() else {
            continue;
        };
        let canal = canal_no_cache(cache, serenity::ChannelId::new(n));
        let resolvido = canal.and_then(|c| {
            let g = cache.guild(c.guild_id)?;
            let membro = g.members.get(&eu)?;
            Some((
                g.user_permissions_in(&c, membro),
                c.name.clone(),
                c.guild_id,
                g.name.clone(),
            ))
        });
        let Some((tem, nome, gid, nome_guild)) = resolvido else {
            canais.push(json!({ "chave": chave, "canalId": canal_id, "nome": null, "situacao": "sumiu", "faltando": [], "para": para }));
            continue;
        };
        let faltando: Vec<&str> = if tem.administrator() {
            Vec::new()
        } else {
            NOMES
                .iter()
                .filter(|(f, _)| perms.contains(*f) && !tem.contains(*f))
                .map(|(_, n)| *n)
                .collect()
        };
        canais.push(json!({
            "chave": chave, "canalId": canal_id, "para": para,
            "nome": if gid == guild { format!("#{nome}") } else { format!("#{nome} em {nome_guild}") },
            "situacao": if faltando.is_empty() { "ok" } else { "falta" },
            "faltando": faltando,
        }));
    }
    let cargo_id = sub(config, "roles", "responsavel_admin")
        .parse::<u64>()
        .ok();
    let (nome_cargo, responsavel) = match (cargo_id, cache.guild(guild)) {
        (Some(c), Some(g)) => match g.roles.get(&serenity::RoleId::new(c)) {
            Some(cargo) => {
                let lista: Vec<Value> = ["pc", "mobile"]
                    .iter()
                    .filter_map(|k| sub(config, "channels", k).parse::<u64>().ok())
                    .filter_map(|id| g.channels.get(&serenity::ChannelId::new(id)))
                    .map(|canal| {
                        let t = permissoes_do_cargo(&g, canal, cargo);
                        let ok = t.administrator() || (t.view_channel() && t.manage_threads());
                        json!({ "canalId": canal.id.to_string(), "nome": format!("#{}", canal.name), "situacao": if ok { "ok" } else { "falta" } })
                    })
                    .collect();
                (json!(cargo.name), lista)
            }
            None => (Value::Null, Vec::new()),
        },
        _ => (Value::Null, Vec::new()),
    };
    json!({ "canais": canais, "responsavel": { "cargo": nome_cargo, "canais": responsavel } })
}

// ---------- tópicos travados ----------

/// `topicoSumiu`: o Discord diz que o canal não existe mais (10003).
pub async fn topico_sumiu(ctx: &serenity::Context, topico: &str) -> bool {
    let Ok(n) = topico.parse::<u64>() else {
        return false;
    };
    let id = serenity::ChannelId::new(n);
    if canal_no_cache(&ctx.cache, id).is_some() {
        return false;
    }
    match ctx.http.get_channel(id).await {
        Ok(_) => false,
        Err(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))) => {
            r.error.code == 10003
        }
        Err(_) => false,
    }
}

/// `marcarTopicoApagado`: só marca uma vez.
pub async fn marcar_topico_apagado(
    dados: &crate::estado::Dados,
    guild: &str,
    topico: &str,
    por: &str,
) -> bool {
    if guild.is_empty() || topico.is_empty() {
        return false;
    }
    dados
        .banco
        .denuncias()
        .update_one(
            doc! { "guildId": guild, "threadId": topico, "topicoApagadoEm": Bson::Null },
            doc! { "$set": { "topicoApagadoEm": DateTime::now(), "topicoApagadoPor": crate::motivos::cortar(por, 100) } },
        )
        .await
        .is_ok_and(|r| r.modified_count > 0)
}

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

// ---------- rotas ----------

fn guild_q(q: &HashMap<String, String>) -> &str {
    q.get("guildId").map_or("", String::as_str)
}

async fn acesso_do_responsavel(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    let a = acesso::acesso_ao_servidor(site, user_id(u), guild).await?;
    match a {
        Some(a) if a.papeis.pode_configurar => Ok(a),
        a => Err(ErroHttp::novo(
            403,
            if a.is_some_and(|a| a.config.cargos.fundador.is_some()) {
                "O painel do bot é restrito ao fundador."
            } else {
                "O painel do bot é restrito ao responsável."
            },
        )),
    }
}

pub(super) async fn config_crua(site: &SiteEstado, guild: u64) -> Option<Document> {
    site.dados
        .banco
        .principal("configs")
        .find_one(doc! { "guildId": guild.to_string() })
        .await
        .ok()
        .flatten()
}

fn hex(c: serenity::Colour) -> Value {
    if c.0 == 0 {
        Value::Null
    } else {
        json!(format!("#{:06x}", c.0))
    }
}

async fn montar(site: &SiteEstado, guild: u64) -> Res<Value> {
    let gid = serenity::GuildId::new(guild);
    let bruto = config_crua(site, guild).await;
    let d = bruto.clone().unwrap_or_default();
    let config = ConfigServidor::do_documento(&d);
    let isentos = crate::isentos::listar(&site.dados.banco).await;
    let (tabela, propria) = crate::motivos::obter_tabela_e_propria(&site.dados.banco)
        .await
        .unwrap_or_default();
    let pessoas = comum::resolver_pessoas(site, guild, &isentos).await;
    let mut canais_json = serde_json::Map::new();
    for k in CANAIS_LOCAIS.iter().chain(CANAIS_EXTERNOS.iter()) {
        canais_json.insert((*k).into(), json!(sub(&d, "channels", k)));
    }
    let mut cargos_json = serde_json::Map::new();
    for k in CARGOS {
        cargos_json.insert(k.into(), json!(sub(&d, "roles", k)));
    }
    let ligado = |k: &str| d.get_bool(k) != Ok(false);
    let valores = json!({
        "channels": canais_json,
        "roles": cargos_json,
        "manutencao": d.get_bool("manutencaoDenuncia").unwrap_or(false),
        "bloqueio": ligado("bloquearReivindicacaoComPendentes"),
        "somenteLeitura": d.get_bool("siteSomenteLeitura").unwrap_or(false),
        "alertaCritico": ligado("alertaMotivoCritico"),
        "esperaDenuncia": ligado("esperaEntreDenuncias"),
        "minutosDenuncia": config.minutos_entre_denuncias(),
        "avisoReivindicar": ligado("avisoReivindicacao"),
        "minutosAviso": config.minutos_aviso_reivindicacao(),
        "arquivarTopico": config.minutos_arquivar_topico(),
        "esperaReivindicar": config.espera_entre_reivindicacoes_ativa(guild),
        "minutosReivindicar": config.minutos_entre_reivindicacoes(),
        "analiseAutomatica": ligado("analiseAutomatica"),
        "minutosAnalise": config.minutos_analise_automatica(),
        "topicosPrivados": ligado("topicosPrivados"),
        "senhaCadeia": d.get_bool("senhaCadeiaStaff") == Ok(true),
        "provasExigirMotivo": ligado("provasExigirMotivo"),
        "botaoTicket": ligado("botaoTicketRevisao"),
        "isentos": isentos.iter().map(|i| json!({ "id": i, "nome": pessoas.get(i).map_or(Value::Null, |p| p["nome"].clone()) })).collect::<Vec<_>>(),
    });
    let (canais, cargos) = match site.cache.guild(gid) {
        Some(g) => {
            let pos = |id: Option<serenity::ChannelId>| {
                id.and_then(|p| g.channels.get(&p))
                    .map_or(-1, |c| i64::from(c.position))
            };
            let mut lista: Vec<&serenity::GuildChannel> = g
                .channels
                .values()
                .filter(|c| matches!(u8::from(c.kind), 0 | 5 | 15 | 16))
                .collect();
            lista.sort_by_key(|c| (pos(c.parent_id), i64::from(c.position)));
            let canais: Vec<Value> = lista
                .iter()
                .map(|c| {
                    let cat = c
                        .parent_id
                        .and_then(|p| g.channels.get(&p))
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    json!({ "id": c.id.to_string(), "nome": c.name, "categoria": cat })
                })
                .collect();
            let mut rs: Vec<&serenity::Role> = g
                .roles
                .values()
                .filter(|r| r.id.get() != guild && !r.managed)
                .collect();
            rs.sort_by_key(|r| std::cmp::Reverse(r.position));
            let cargos: Vec<Value> = rs
                .iter()
                .map(|r| json!({ "id": r.id.to_string(), "nome": r.name, "cor": hex(r.colour) }))
                .collect();
            (canais, cargos)
        }
        None => (Vec::new(), Vec::new()),
    };
    let mut externos = serde_json::Map::new();
    for k in CANAIS_EXTERNOS {
        let nome = sub(&d, "channels", k).parse::<u64>().ok().and_then(|id| {
            let c = canal_no_cache(&site.cache, serenity::ChannelId::new(id))?;
            let g = site
                .cache
                .guild(c.guild_id)
                .map_or_else(|| "outro servidor".to_owned(), |g| g.name.clone());
            Some(format!("#{} em {g}", c.name))
        });
        externos.insert(k.into(), nome.map_or(Value::Null, Value::String));
    }
    let historico = match site.dados.banco.secundaria("painelhistoricos") {
        Some(c) => {
            coletar(
                c.find(doc! { "guildId": guild.to_string() })
                    .sort(doc! { "em": -1 })
                    .limit(20)
                    .await,
            )
            .await
        }
        None => Vec::new(),
    };
    Ok(json!({
        "valores": valores,
        "canais": canais,
        "cargos": cargos,
        "externos": externos,
        "atualizado": bruto.as_ref().map_or(Value::Null, |c| json!({ "em": campo(c, "lastUpdated"), "por": campo(c, "updatedBy") })),
        "permissoes": verificar_permissoes(&site.cache, gid, &d),
        "historico": historico.iter().map(|h| json!({ "em": campo(h, "em"), "por": campo(h, "por"), "via": campo(h, "via"), "mudancas": campo(h, "mudancas") })).collect::<Vec<_>>(),
        "motivosPonte": {
            "propria": propria,
            "itens": tabela.iter().map(|t| json!({ "nome": t.nome, "sinonimos": t.sinonimos.iter().filter(|s| **s != t.nome).collect::<Vec<_>>(), "grupo": t.grupo })).collect::<Vec<_>>()
        }
    }))
}

async fn ver(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, guild_q(&q)).await?;
    Ok(Json(montar(&site, a.guild_id).await?))
}

async fn travadas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, guild_q(&q)).await?;
    let ctx = discord()?;
    let pendentes = coletar(
        site.dados
            .banco
            .denuncias()
            .find(doc! {
                "guildId": a.guild_id.to_string(), "status": "pendente", "topicoApagadoEm": Bson::Null,
                "claimedBy": { "$in": [Bson::Null, ""] }, "reivindicadoPor": { "$in": [Bson::Null, ""] }, "threadId": { "$nin": [Bson::Null, ""] }
            })
            .sort(doc! { "dataCriacao": 1 })
            .limit(PROCURAR_NO_MAXIMO)
            .projection(doc! { "threadId": 1, "acusado": 1, "denunciante": 1, "motivo": 1, "dataCriacao": 1 })
            .await,
    )
    .await;
    let mut lista = Vec::new();
    for d in &pendentes {
        if topico_sumiu(ctx, &texto(d, "threadId")).await {
            lista.push(json!({ "id": id_de(d), "acusado": texto(d, "acusado"), "denunciante": texto(d, "denunciante"), "motivo": texto(d, "motivo"), "em": campo(d, "dataCriacao") }));
        }
    }
    Ok(Json(
        json!({ "conferidas": pendentes.len(), "travadas": lista }),
    ))
}

async fn tirar_travadas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(
        &site,
        &u,
        &texto_js(c.get("guildId").unwrap_or(&Value::Null)),
    )
    .await?;
    let ids: Vec<Bson> = c
        .get("ids")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .map(texto_js)
                .filter(|i| {
                    i.len() == 24
                        && i.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                .take(50)
                .filter_map(|i| comum::objeto_id(&i).map(Bson::ObjectId))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Err(ErroHttp::novo(400, "Escolha ao menos uma denúncia."));
    }
    let ctx = discord()?;
    let g = a.guild_id.to_string();
    let quem = format!("{} (site)", a.membro.user.tag());
    let lista = coletar(
        site.dados
            .banco
            .denuncias()
            .find(doc! { "_id": { "$in": ids }, "guildId": &g, "topicoApagadoEm": Bson::Null })
            .projection(doc! { "threadId": 1 })
            .await,
    )
    .await;
    let mut tiradas = 0;
    for d in &lista {
        let t = texto(d, "threadId");
        if topico_sumiu(ctx, &t).await && marcar_topico_apagado(site.dados, &g, &t, &quem).await {
            tiradas += 1;
        }
    }
    Ok(Json(json!({
        "ok": true, "tiradas": tiradas,
        "mensagem": if tiradas == 1 { "1 denúncia saiu da fila.".to_owned() } else { format!("{tiradas} denúncias saíram da fila.") }
    })))
}

fn ativo_ate(d: &Document, c: &str) -> bool {
    d.get_datetime(c)
        .is_ok_and(|t| t.timestamp_millis() > comum::agora_ms())
}

async fn senhas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, guild_q(&q)).await?;
    let todas = coletar(
        site.dados
            .banco
            .principal("senhastaffs")
            .find(doc! {})
            .projection(doc! { "userId": 1, "criadaEm": 1, "liberadoAte": 1, "bloqueadoAte": 1 })
            .limit(100)
            .await,
    )
    .await;
    let gid = serenity::GuildId::new(a.guild_id);
    let mut da_guild = Vec::new();
    for s in todas {
        let Ok(uid) = texto(&s, "userId").parse::<u64>() else {
            continue;
        };
        let no_cache = site
            .cache
            .guild(gid)
            .is_some_and(|g| g.members.contains_key(&serenity::UserId::new(uid)));
        if no_cache
            || site
                .http
                .get_member(gid, serenity::UserId::new(uid))
                .await
                .is_ok()
        {
            da_guild.push(s);
        }
    }
    let ids: Vec<String> = da_guild.iter().map(|s| texto(s, "userId")).collect();
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    let mut lista: Vec<(String, Value)> = da_guild
        .iter()
        .map(|s| {
            let id = texto(s, "userId");
            let nome = pessoas.get(&id).and_then(|p| p["nome"].as_str()).map_or_else(|| id.clone(), str::to_owned);
            (
                nome.clone(),
                json!({ "userId": id, "nome": nome, "criadaEm": campo(s, "criadaEm"), "liberado": ativo_ate(s, "liberadoAte"), "bloqueado": ativo_ate(s, "bloqueadoAte") }),
            )
        })
        .collect();
    lista.sort_by_key(|a| a.0.to_lowercase());
    Ok(Json(
        json!({ "senhas": lista.into_iter().map(|(_, v)| v).collect::<Vec<_>>() }),
    ))
}

async fn apagar_senha(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(
        &site,
        &u,
        &texto_js(c.get("guildId").unwrap_or(&Value::Null)),
    )
    .await?;
    let alvo = texto_js(c.get("userId").unwrap_or(&Value::Null));
    if !eh_id(&alvo) {
        return Err(ErroHttp::novo(400, "Pessoa inválida."));
    }
    let uid = alvo.parse::<u64>().unwrap_or(0);
    if comum::membro(&site, a.guild_id, uid).await.is_none() {
        return Err(ErroHttp::novo(404, "Essa pessoa não está neste servidor."));
    }
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, std::slice::from_ref(&alvo)).await;
    let nome = pessoas
        .get(&alvo)
        .and_then(|p| p["nome"].as_str())
        .map_or_else(|| alvo.clone(), str::to_owned);
    if !crate::senha::apagar_senha(site.dados, uid).await {
        return Err(ErroHttp::novo(404, "Essa pessoa não tem senha."));
    }
    if let Some(col) = site.dados.banco.secundaria("painelhistoricos") {
        let agora = DateTime::now();
        let _ = col
            .insert_one(doc! {
                "guildId": a.guild_id.to_string(), "por": a.membro.user.tag(), "via": "site", "em": agora,
                "mudancas": [{ "campo": "Senha da Cadeia Staff", "antes": &nome, "depois": "apagada (cria outra no próximo uso)" }],
                "dataRetencaoAte": DateTime::from_millis(crate::util::adicionar_meses_ms(agora.timestamp_millis(), 6)), "__v": 0,
            })
            .await;
    }
    Ok(Json(json!({
        "ok": true,
        "mensagem": format!("Senha de {nome} apagada. Na próxima vez que clicar em Aceitar ou Recusar, a pessoa cria outra.")
    })))
}

/// `salvarPainel`: confere e grava. Usado pela tela e pela restauração de backup.
pub async fn salvar_painel(
    site: &SiteEstado,
    a: &acesso::Acesso,
    entrada: &Value,
    usuario: &str,
    manter_isentos: bool,
) -> Res<(String, Document)> {
    let gid = serenity::GuildId::new(a.guild_id);
    let atual = config_crua(site, a.guild_id).await;
    let isentos_antes = crate::isentos::listar(&site.dados.banco).await;
    let mut entrada = entrada.clone();
    if manter_isentos && let Some(o) = entrada.as_object_mut() {
        o.insert("isentos".into(), json!(isentos_antes));
    }
    let (canais, cargos) = site.cache.guild(gid).map_or_else(Default::default, |g| {
        (
            g.channels
                .keys()
                .map(ToString::to_string)
                .collect::<HashSet<_>>(),
            g.roles
                .keys()
                .map(ToString::to_string)
                .collect::<HashSet<_>>(),
        )
    });
    let visiveis: HashSet<String> = site
        .cache
        .guilds()
        .into_iter()
        .filter_map(|g| {
            site.cache.guild(g).map(|g| {
                g.channels
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
        })
        .flatten()
        .collect();
    let meus: HashSet<String> = a.membro.roles.iter().map(ToString::to_string).collect();
    let vazio = Document::new();
    let ctx_validar = Contexto {
        atual: atual.as_ref().unwrap_or(&vazio),
        canais: &canais,
        cargos: &cargos,
        canais_visiveis: &visiveis,
        cargos_de_quem_salva: &meus,
        dono_do_bot: crate::bloqueio::eh_dono(usuario.parse().unwrap_or(0)),
    };
    let (mut set, isentos) =
        validar_painel(&entrada, &ctx_validar).map_err(|e| ErroHttp::novo(400, e))?;
    let quem = a.membro.user.tag();
    set.insert("lastUpdated", DateTime::now());
    set.insert("updatedBy", format!("{quem} (site)"));
    let salvo = site
        .dados
        .banco
        .principal("configs")
        .find_one_and_update(
            doc! { "guildId": a.guild_id.to_string() },
            doc! { "$set": set },
        )
        .upsert(true)
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .map_err(ErroHttp::de)?
        .unwrap_or_default();
    site.dados.banco.invalidar_config(a.guild_id);
    crate::comandos::painel::registrar_alteracao_via(
        site.dados,
        gid,
        &quem,
        "site",
        atual.as_ref().unwrap_or(&vazio),
        &salvo,
    )
    .await;
    let config = ConfigServidor::do_documento(&salvo);
    if let (Ok(ctx), Some(cargo)) = (
        discord(),
        config.cargos.responsavel_admin.filter(|c| *c != 0),
    ) {
        let ctx = ctx.clone();
        let canais: Vec<u64> = [config.canais.pc, config.canais.mobile]
            .into_iter()
            .flatten()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        tokio::spawn(async move {
            for c in canais {
                let ch = serenity::ChannelId::new(c);
                if matches!(ch.to_channel(&ctx).await, Ok(serenity::Channel::Guild(g)) if g.guild_id == gid)
                {
                    crate::comandos::denuncia_envio::liberar_topicos_privados(&ctx, ch, cargo)
                        .await;
                }
            }
        });
    }
    acesso::limpar_cache(None);
    if !manter_isentos
        && (isentos_antes.len() != isentos.len()
            || isentos.iter().any(|i| !isentos_antes.contains(i)))
    {
        crate::isentos::salvar(&site.dados.banco, isentos, &format!("{quem} (site)"))
            .await
            .map_err(ErroHttp::de)?;
    }
    let mut aviso = String::new();
    let mudou_manutencao = atual
        .as_ref()
        .and_then(|d| d.get_bool("manutencaoDenuncia").ok())
        .unwrap_or(false)
        != config.manutencao_denuncia;
    let mudou_canal = atual
        .as_ref()
        .map(|d| sub(d, "channels", "canalDenuncia"))
        .unwrap_or_default()
        != sub(&salvo, "channels", "canalDenuncia");
    if (mudou_manutencao || mudou_canal)
        && let Ok(ctx) = discord()
    {
        let nome = site
            .cache
            .guild(gid)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        if let Err(erro) =
            crate::comandos::denuncia::atualizar_mensagem_denuncia(ctx, site.dados, &nome, &config)
                .await
        {
            tracing::error!("[PainelBot] Falha ao atualizar a mensagem do /denuncia: {erro}");
            aviso = " A mensagem do /denuncia no Discord não pôde ser atualizada agora; use /denuncia para refazer.".into();
        }
    }
    Ok((aviso, salvo))
}

async fn salvar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(
        &site,
        &u,
        &texto_js(c.get("guildId").unwrap_or(&Value::Null)),
    )
    .await?;
    let (aviso, _) = salvar_painel(&site, &a, &c, &u.id, false).await?;
    let mut r = montar(&site, a.guild_id).await?;
    r["ok"] = json!(true);
    r["mensagem"] = json!(format!("Painel do bot salvo.{aviso}"));
    Ok(Json(r))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route(
            "/painel-bot",
            get(ver)
                .post(salvar)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/painel-bot/travadas",
            get(travadas)
                .post(tirar_travadas)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/painel-bot/senhas", get(senhas))
        .route(
            "/painel-bot/senhas/apagar",
            post(apagar_senha).layer(DefaultBodyLimit::max(4 * 1024)),
        )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn validacao_do_painel() {
        let ids = |l: &[&str]| {
            l.iter()
                .map(|s| (*s).to_owned())
                .collect::<HashSet<String>>()
        };
        let canais = ids(&[
            "111111111111111111",
            "222222222222222222",
            "333333333333333333",
        ]);
        let cargos = ids(&[
            "444444444444444444",
            "555555555555555555",
            "666666666666666666",
        ]);
        let visiveis = ids(&[]);
        let meus = ids(&["666666666666666666"]);
        let atual = doc! {};
        let c = Contexto {
            atual: &atual,
            canais: &canais,
            cargos: &cargos,
            canais_visiveis: &visiveis,
            cargos_de_quem_salva: &meus,
            dono_do_bot: false,
        };
        let mut e = json!({
            "channels": { "pc": "111111111111111111", "mobile": "222222222222222222", "logs": "333333333333333333" },
            "roles": { "permitido": "444444444444444444", "pc": "555555555555555555", "responsavel_admin": "666666666666666666" },
            "minutosAnalise": "45", "isentos": "123456789012345678 x"
        });
        let (set, isentos) = validar_painel(&e, &c).expect("válido");
        assert_eq!(set.get_i64("minutosAnaliseAutomatica"), Ok(45));
        assert_eq!(set.get_bool("bloquearReivindicacaoComPendentes"), Ok(true));
        assert_eq!(set.get_bool("manutencaoDenuncia"), Ok(false));
        assert_eq!(isentos, vec!["123456789012345678".to_owned()]);
        e["channels"]["registro"] = json!("999999999999999999");
        assert!(validar_painel(&e, &c).is_err_and(|m| m.contains("não enxerga")));
        e["channels"]["registro"] = json!("");
        e["roles"]["fundador"] = json!("555555555555555555");
        assert!(validar_painel(&e, &c).is_err_and(|m| m.contains("fundador")));
        e["roles"]["fundador"] = json!("");
        e["arquivarTopico"] = json!(30);
        assert!(validar_painel(&e, &c).is_err_and(|m| m.contains("arquivamento")));
    }
}
