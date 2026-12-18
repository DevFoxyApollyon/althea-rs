//! Porta de `site/rotas/gestao.js`: ferramentas do responsável — saúde do bot,
//! painel de erros, tópicos do Discord, registro de logins, backup das
//! configurações e metas da staff.

use std::collections::{HashMap, HashSet};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use axum::extract::{DefaultBodyLimit, Extension, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Map, Value, json};

use super::comum::{self, texto};
use super::denuncias::{discord, user_id};
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso, categorias};

type Res<T> = Result<T, ErroHttp>;

const DIA_MS: i64 = 24 * 60 * 60 * 1000;
const VERSAO_DO_BACKUP: i64 = 1;
/// Mesmo critério do finalizador automático: denúncia aberta há 7 dias ou mais.
const STATUS_FINALIZAVEIS: [&str; 5] =
    ["pendente", "analise", "reivindicacao", "aceita", "recusada"];

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

fn secundaria(site: &SiteEstado, nome: &str) -> Res<mongodb::Collection<Document>> {
    site.dados
        .banco
        .secundaria(nome)
        .ok_or_else(|| ErroHttp::novo(503, "Banco secundário indisponível."))
}

async fn acesso_do_responsavel(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    match acesso::acesso_ao_servidor(site, user_id(u), guild).await? {
        Some(a) if a.papeis.responsavel => Ok(a),
        _ => Err(ErroHttp::novo(403, "Esta área é restrita ao responsável.")),
    }
}

fn guild_q(q: &HashMap<String, String>) -> String {
    q.get("guildId").cloned().unwrap_or_default()
}

fn guild_c(c: &Value) -> String {
    comum::texto_js(c.get("guildId").unwrap_or(&Value::Null))
}

/// Uma linha das metas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinhaDeMeta {
    pub id: String,
    pub atendimentos: i64,
    pub faltam: i64,
    pub na_equipe: bool,
}

/// `montarMetas`: cada pessoa da staff e quantas denúncias diferentes atendeu
/// nos últimos 7 dias. Devolve as linhas e quantos estão abaixo da meta.
pub fn montar_metas(
    minimo: i64,
    staff: &[String],
    por_pessoa: &HashMap<String, i64>,
) -> (Vec<LinhaDeMeta>, usize) {
    let mut ids: Vec<String> = Vec::new();
    for id in staff.iter().chain(por_pessoa.keys()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut linhas: Vec<LinhaDeMeta> = ids
        .into_iter()
        .map(|id| {
            let atendimentos = por_pessoa.get(&id).copied().unwrap_or(0);
            LinhaDeMeta {
                faltam: (minimo - atendimentos).max(0),
                na_equipe: staff.contains(&id),
                id,
                atendimentos,
            }
        })
        // Quem saiu da equipe só aparece se atendeu algo na semana.
        .filter(|l| l.na_equipe || l.atendimentos > 0)
        .collect();
    linhas.sort_by(|a, b| {
        a.atendimentos
            .cmp(&b.atendimentos)
            .then_with(|| a.id.cmp(&b.id))
    });
    let abaixo = if minimo > 0 {
        linhas
            .iter()
            .filter(|l| l.na_equipe && l.faltam > 0)
            .count()
    } else {
        0
    };
    (linhas, abaixo)
}

/// `contarRevertidas`: uma decisão (aceita ou recusada) conta como revertida
/// quando depois dela a mesma denúncia recebeu a decisão contrária.
/// Entrada em ordem de data: `(moderador, ação, denúncia)`.
pub fn contar_revertidas(acoes: &[(String, String, String)]) -> Vec<(String, u64, u64)> {
    let mut ordem: Vec<String> = Vec::new();
    let mut por_pessoa: HashMap<String, (u64, u64)> = HashMap::new();
    let mut ultima: HashMap<String, (String, String)> = HashMap::new();
    fn linha<'a>(
        por_pessoa: &'a mut HashMap<String, (u64, u64)>,
        ordem: &mut Vec<String>,
        id: &str,
    ) -> &'a mut (u64, u64) {
        if !por_pessoa.contains_key(id) {
            ordem.push(id.to_owned());
        }
        por_pessoa.entry(id.to_owned()).or_default()
    }
    for (quem, acao, caso) in acoes {
        if !["aceita", "recusada"].contains(&acao.as_str()) || caso.is_empty() {
            continue;
        }
        let anterior = ultima.get(caso).cloned();
        if let Some((mod_ant, acao_ant)) = &anterior
            && acao_ant != acao
        {
            linha(&mut por_pessoa, &mut ordem, mod_ant).1 += 1;
        }
        // Repetir a mesma decisão no mesmo caso não conta duas vezes.
        if anterior.as_ref().is_none_or(|(_, a)| a != acao) {
            linha(&mut por_pessoa, &mut ordem, quem).0 += 1;
        }
        ultima.insert(caso.clone(), (quem.clone(), acao.clone()));
    }
    ordem
        .into_iter()
        .map(|id| {
            let (d, r) = por_pessoa.get(&id).copied().unwrap_or_default();
            (id, d, r)
        })
        .collect()
}

/// Backup lido: painel do bot, configurações do site (ou `None` = padrão) e meta.
pub struct Backup {
    pub painel_bot: Value,
    pub config_site: Option<Value>,
    pub minimo_semanal: i64,
}

fn numero_js(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => f64::NAN,
    }
}

/// `lerBackup`: confere o arquivo antes de restaurar.
pub fn ler_backup(entrada: &Value) -> Result<Backup, &'static str> {
    if !entrada.is_object() || entrada.get("tipo").and_then(Value::as_str) != Some("althea-backup")
    {
        return Err("Este arquivo não é um backup do Althea.");
    }
    #[allow(clippy::cast_precision_loss, reason = "versão pequena")]
    if numero_js(entrada.get("versao")) != VERSAO_DO_BACKUP as f64 {
        return Err("Este backup é de uma versão que o site não sabe ler.");
    }
    let painel = entrada
        .get("painelBot")
        .filter(|v| v.is_object())
        .ok_or("O backup está sem as configurações do painel do bot.")?;
    let n = numero_js(entrada.get("minimoSemanal"));
    let n = if n.is_finite() {
        n.round().clamp(0.0, 1000.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, reason = "0 a 1000")]
    let minimo = n as i64;
    Ok(Backup {
        painel_bot: painel.clone(),
        config_site: entrada.get("configSite").filter(|v| v.is_object()).cloned(),
        minimo_semanal: minimo,
    })
}

// ---------------------------------------------------------------- saúde do bot

async fn saude(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    let dados = site.dados;
    let limite = DateTime::from_millis(agora_ms() - 7 * DIA_MS);
    let denuncias = dados.banco.denuncias();
    let fila = denuncias.count_documents(doc! { "status": { "$in": STATUS_FINALIZAVEIS.to_vec() }, "dataCriacao": { "$lte": limite } });
    let abertas = denuncias
        .count_documents(doc! { "status": { "$in": ["pendente", "reivindicacao", "analise"] } });
    let ping_s = async {
        match dados.banco.db_secundario() {
            Some(db) => crate::saude_banco::ping(db).await,
            None => None,
        }
    };
    let (fila, abertas, backups, ping_p, ping_s, batimento) = tokio::join!(
        fila,
        abertas,
        crate::backup::resumo_dos_backups(dados),
        crate::saude_banco::ping(dados.banco.db_principal()),
        ping_s,
        crate::batimento::resumo_do_batimento(dados),
    );
    let rss = crate::memoria::rss_mb(dados);
    let latencia = match crate::estado::FRAGMENTOS.get() {
        Some(f) => f
            .runners
            .lock()
            .await
            .values()
            .find_map(|r| r.latency)
            .map_or(-1, |l| i64::try_from(l.as_millis()).unwrap_or(-1)),
        None => -1,
    };
    let estado = |p: Option<u64>, existe: bool| {
        if !existe {
            "desconectado"
        } else if p.is_some() {
            "conectado"
        } else {
            "conectando"
        }
    };
    Ok(Json(json!({
        "versao": althea_api::VERSAO,
        "node": format!("Rust (althea {})", althea_api::VERSAO),
        "ligadoHaMs": u64::try_from(dados.inicio.elapsed().as_millis()).unwrap_or(0),
        // Em Rust não há heap de coletor de lixo: a memória em uso é a do processo.
        "memoria": { "usadaMb": rss, "heapMb": rss },
        "discord": {
            "conectado": discord().is_ok() && latencia >= 0,
            "latenciaMs": latencia,
            "servidores": site.cache.guilds().len(),
        },
        "bancos": [
            { "nome": "Principal", "estado": estado(ping_p, true), "pingMs": ping_p },
            { "nome": "Secundário", "estado": estado(ping_s, dados.banco.db_secundario().is_some()), "pingMs": ping_s },
        ],
        "finalizador": { "naFila": fila.ok(), "abertas": abertas.ok() },
        "dms": {
            "pausadaAte": dados.dms.pausada_ate().map(super::data_iso),
            "avisosExtras": crate::comandos::status_denuncia::avisos_extras(),
        },
        "backups": backups,
        "jobs": crate::agendador::estado_dos_jobs(),
        // Quedas sem aviso (a hospedagem encerrou o processo), vistas pelo batimento.
        "quedas": batimento["quedas"],
        "agora": super::data_iso(agora_ms()),
    })))
}

// ---------------------------------------------------------------- painel de erros

async fn erros(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    Ok(Json(json!({
        "registros": crate::registro_erros::ultimos_registros(150),
        "ligadoHaMs": u64::try_from(site.dados.inicio.elapsed().as_millis()).unwrap_or(0),
    })))
}

// ---------------------------------------------------------------- tópicos do Discord

async fn topicos(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    let ctx = discord()?;
    let forcar = q.get("atualizar").is_some_and(|v| v == "1");
    Ok(Json(
        crate::espelhos::resumo_dos_topicos(ctx, site.dados, forcar).await,
    ))
}

/// Fecha os tópicos abertos há 7 dias ou mais, por trás (um por segundo).
async fn limpar_topicos(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    acesso_do_responsavel(&site, &u, &guild_c(&c)).await?;
    let ctx = discord()?.clone();
    if crate::espelhos::limpeza_rodando() {
        return Err(ErroHttp::novo(409, "Já existe uma limpeza em andamento."));
    }
    let dados = site.dados;
    let quem = u.id.clone();
    tokio::spawn(async move {
        if let Some((_, fechados)) = crate::espelhos::limpar(&ctx, dados, true).await {
            tracing::info!(
                "[Espelhos] Limpeza pedida pelo site por {quem}: {fechados} tópico(s) com 7 dias ou mais fechado(s)."
            );
        }
    });
    Ok(Json(json!({
        "ok": true,
        "mensagem": "Limpeza iniciada. Só os tópicos abertos há 7 dias ou mais são fechados (nos outros canais, só arquivados).",
    })))
}

// ---------------------------------------------------------------- registro de logins

fn data_ou_nulo(d: &Document, k: &str) -> Value {
    match d.get(k) {
        Some(Bson::DateTime(t)) => json!(super::data_iso(t.timestamp_millis())),
        _ => Value::Null,
    }
}

async fn logins(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    let recentes = coletar(
        secundaria(&site, "loginsites")?
            .find(doc! {})
            .sort(doc! { "em": -1 })
            .limit(400)
            .await,
    )
    .await;

    // O registro é do site inteiro; o responsável só vê quem é membro do servidor dele.
    let mut ids: Vec<String> = Vec::new();
    for r in &recentes {
        let id = texto(r, "usuarioId");
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let gid = serenity::GuildId::new(a.guild_id);
    let no_cache = |id: &str| -> Option<serenity::Member> {
        let n: u64 = id.parse().ok()?;
        site.cache
            .guild(gid)?
            .members
            .get(&serenity::UserId::new(n))
            .cloned()
    };
    let mut membros: HashMap<String, Option<serenity::Member>> = HashMap::new();
    let mut buscados = 0;
    for id in &ids {
        let m = match no_cache(id) {
            Some(m) => Some(m),
            None if buscados < 100 => {
                buscados += 1;
                match id.parse::<u64>() {
                    Ok(n) => comum::membro(&site, a.guild_id, n).await,
                    Err(_) => None,
                }
            }
            None => None,
        };
        membros.insert(id.clone(), m);
    }
    let lista: Vec<&Document> = recentes
        .iter()
        .filter(|r| {
            membros
                .get(&texto(r, "usuarioId"))
                .is_some_and(Option::is_some)
        })
        .take(150)
        .collect();
    let pessoas = comum::resolver_pessoas(
        &site,
        a.guild_id,
        &lista
            .iter()
            .map(|r| texto(r, "usuarioId"))
            .collect::<Vec<_>>(),
    )
    .await;
    let saida: Vec<Value> = lista
        .iter()
        .map(|r| {
            let id = texto(r, "usuarioId");
            let staff = membros
                .get(&id)
                .and_then(Option::as_ref)
                .is_some_and(|m| acesso::papeis_do_membro(&m.roles, m.user.id.get(), &a.config).staff);
            json!({
                "usuarioId": id,
                "nome": pessoas.get(&id).and_then(|p| p.get("nome")).cloned().unwrap_or_else(|| json!(texto(r, "nome"))),
                "ip": texto(r, "ip"), "agente": texto(r, "agente"), "em": data_ou_nulo(r, "em"),
                "ipNovo": r.get_bool("ipNovo").unwrap_or(false),
                "staff": staff,
            })
        })
        .collect();
    Ok(Json(json!({ "logins": saida, "pessoas": pessoas })))
}

// ---------------------------------------------------------------- backup

fn sub(d: Option<&Document>, k: &str) -> Value {
    d.and_then(|d| d.get_document(k).ok()).map_or_else(
        || json!({}),
        |s| Bson::Document(s.clone()).into_relaxed_extjson(),
    )
}

async fn ver_backup(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    let g = a.guild_id.to_string();
    let config = super::painel_bot::config_crua(&site, a.guild_id).await;
    let meta = secundaria(&site, "metastaffs")?
        .find_one(doc! { "guildId": &g })
        .await
        .ok()
        .flatten();
    let visivel = categorias::config_visivel(&g);
    let nome = site
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|x| x.name.clone())
        .unwrap_or_default();
    let c = config.as_ref();
    let bool_de = |k: &str| c.and_then(|d| d.get_bool(k).ok());
    Ok(Json(json!({
        "tipo": "althea-backup",
        "versao": VERSAO_DO_BACKUP,
        "geradoEm": super::data_iso(agora_ms()),
        "servidor": { "id": g, "nome": nome },
        "painelBot": {
            "channels": sub(c, "channels"),
            "roles": sub(c, "roles"),
            "manutencao": bool_de("manutencaoDenuncia").unwrap_or(false),
            "bloqueio": bool_de("bloquearReivindicacaoComPendentes") != Some(false),
            "somenteLeitura": bool_de("siteSomenteLeitura").unwrap_or(false),
        },
        // null = o servidor usa o padrão do site.
        "configSite": if visivel["personalizada"] == true { json!({ "categorias": visivel["categorias"] }) } else { Value::Null },
        "minimoSemanal": meta.as_ref().and_then(|m| m.get("minimoSemanal")).and_then(|b| b.as_i64().or_else(|| b.as_i32().map(i64::from)).or_else(|| b.as_f64().map(|f| f as i64))).unwrap_or(0),
    })))
}

async fn salvar_meta(site: &SiteEstado, guild: &str, minimo: i64, por: &str) -> Res<()> {
    let agora = DateTime::now();
    secundaria(site, "metastaffs")?
        .update_one(
            doc! { "guildId": guild },
            doc! {
                "$set": { "minimoSemanal": minimo, "atualizadoPor": por, "updatedAt": agora },
                "$setOnInsert": { "createdAt": agora },
            },
        )
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    Ok(())
}

async fn restaurar_backup(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, &guild_c(&c)).await?;
    let backup =
        ler_backup(c.get("backup").unwrap_or(&Value::Null)).map_err(|e| ErroHttp::novo(400, e))?;
    let g = a.guild_id.to_string();
    // Passa pelas mesmas conferências de quem salva pela tela.
    let (aviso, _) =
        super::painel_bot::salvar_painel(&site, &a, &backup.painel_bot, &u.id, true).await?;
    let site_ok = match &backup.config_site {
        Some(cfg) => categorias::salvar(site.dados, &g, cfg, &u.id)
            .await
            .map(|_| ()),
        None => categorias::restaurar(site.dados, &g).await,
    };
    if let Err(erro) = site_ok {
        return Err(ErroHttp::novo(
            400,
            format!(
                "Painel do bot restaurado, mas as configurações do site não: {}",
                erro.mensagem
            ),
        ));
    }
    salvar_meta(&site, &g, backup.minimo_semanal, &u.id).await?;
    Ok(Json(
        json!({ "ok": true, "mensagem": format!("Backup restaurado.{aviso}") }),
    ))
}

// ---------------------------------------------------------------- metas da staff

fn numero(d: &Document, k: &str) -> i64 {
    match d.get(k) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(clippy::cast_possible_truncation, reason = "contagem")]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

async fn metas_do_servidor(site: &SiteEstado, a: &acesso::Acesso) -> Res<Value> {
    let g = a.guild_id.to_string();
    let meta = secundaria(site, "metastaffs")?
        .find_one(doc! { "guildId": &g })
        .await
        .ok()
        .flatten();
    let desde = agora_ms() - 7 * DIA_MS;
    let acoes = site.dados.banco.principal("moderationactions");

    // Atendimento = denúncia diferente em que a pessoa agiu.
    let grupos = coletar(
        acoes
            .aggregate(vec![
                doc! { "$match": { "guildId": &g, "timestamp": { "$gte": DateTime::from_millis(desde) } } },
                doc! { "$group": { "_id": { "quem": "$moderatorId", "caso": "$denunciaId" } } },
                doc! { "$group": { "_id": "$_id.quem", "atendimentos": { "$sum": 1 } } },
            ])
            .await,
    )
    .await;
    let por_pessoa: HashMap<String, i64> = grupos
        .iter()
        .filter_map(|d| Some((d.get_str("_id").ok()?.to_owned(), numero(d, "atendimentos"))))
        .collect();

    let cargos: HashSet<u64> = [
        a.config.cargos.administrador,
        a.config.cargos.responsavel_admin,
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut staff: Vec<String> = site
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|guild| {
            guild
                .members
                .values()
                .filter(|m| m.roles.iter().any(|r| cargos.contains(&r.get())))
                .map(|m| m.user.id.to_string())
                .collect()
        })
        .unwrap_or_default();
    staff.sort();
    staff.dedup();

    let minimo = meta.as_ref().map_or(0, |m| numero(m, "minimoSemanal"));
    let (linhas, abaixo) = montar_metas(minimo, &staff, &por_pessoa);

    // Qualidade: decisões dos últimos 30 dias, revertidas e nota das avaliações.
    let decisoes = coletar(
        acoes
            .find(doc! { "guildId": &g, "action": { "$in": ["aceita", "recusada"] }, "timestamp": { "$gte": DateTime::from_millis(agora_ms() - 30 * DIA_MS) } })
            .sort(doc! { "timestamp": 1 })
            .limit(20_000)
            .projection(doc! { "moderatorId": 1, "action": 1, "denunciaId": 1 })
            .await,
    )
    .await;
    let entrada: Vec<(String, String, String)> = decisoes
        .iter()
        .map(|d| {
            (
                texto(d, "moderatorId"),
                texto(d, "action"),
                texto(d, "denunciaId"),
            )
        })
        .collect();
    let revertidas = contar_revertidas(&entrada);
    let ids_q: Vec<String> = revertidas.iter().map(|r| r.0.clone()).collect();
    let perfis = match site.dados.banco.secundaria("staffprofiles") {
        Some(c) => {
            coletar(
                c.find(doc! { "guildId": &g, "userId": { "$in": &ids_q } })
                    .await,
            )
            .await
        }
        None => Vec::new(),
    };
    let nota_de: HashMap<String, &Document> =
        perfis.iter().map(|p| (texto(p, "userId"), p)).collect();
    let todos: Vec<String> = linhas
        .iter()
        .map(|l| l.id.clone())
        .chain(ids_q.iter().cloned())
        .take(60)
        .collect();
    let pessoas: Map<String, Value> = comum::resolver_pessoas(site, a.guild_id, &todos).await;
    let nome = |id: &str| {
        pessoas
            .get(id)
            .and_then(|p| p.get("nome"))
            .cloned()
            .unwrap_or_else(|| json!("Staff"))
    };

    let mut qualidade: Vec<(f64, u64, u64, Value)> = revertidas
        .iter()
        .map(|(id, total, quantas)| {
            let feedback = nota_de.get(id).and_then(|p| p.get_document("feedback").ok());
            let avaliacoes = feedback.map_or(0, |f| numero(f, "count"));
            #[allow(clippy::cast_precision_loss, reason = "somas pequenas")]
            let media = (avaliacoes > 0).then(|| feedback.map_or(0, |f| numero(f, "soma")) as f64 / avaliacoes as f64);
            #[allow(clippy::cast_precision_loss, reason = "contagens pequenas")]
            let taxa = if *total > 0 { *quantas as f64 / *total as f64 } else { 0.0 };
            (
                taxa,
                *quantas,
                *total,
                json!({ "id": id, "nome": nome(id), "decisoes": total, "revertidas": quantas, "taxa": taxa, "nota": media, "avaliacoes": avaliacoes }),
            )
        })
        .collect();
    qualidade.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.cmp(&a.1))
            .then(b.2.cmp(&a.2))
    });

    Ok(json!({
        "minimoSemanal": minimo,
        "abaixo": abaixo,
        "desde": super::data_iso(desde),
        "qualidade": qualidade.into_iter().map(|q| q.3).collect::<Vec<_>>(),
        "linhas": linhas.iter().map(|l| json!({
            "id": l.id, "atendimentos": l.atendimentos, "faltam": l.faltam, "naEquipe": l.na_equipe,
            "nome": nome(&l.id),
            "avatar": pessoas.get(&l.id).and_then(|p| p.get("avatar")).cloned().unwrap_or(Value::Null),
        })).collect::<Vec<_>>(),
    }))
}

async fn metas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, &guild_q(&q)).await?;
    Ok(Json(metas_do_servidor(&site, &a).await?))
}

async fn salvar_metas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_do_responsavel(&site, &u, &guild_c(&c)).await?;
    let n = numero_js(c.get("minimoSemanal"));
    if !(n.is_finite() && n.fract() == 0.0 && (0.0..=1000.0).contains(&n)) {
        return Err(ErroHttp::novo(
            400,
            "A meta precisa ser um número inteiro entre 0 e 1000.",
        ));
    }
    #[allow(clippy::cast_possible_truncation, reason = "0 a 1000")]
    let minimo = n as i64;
    salvar_meta(&site, &a.guild_id.to_string(), minimo, &u.id).await?;
    let mut v = metas_do_servidor(&site, &a).await?;
    v["ok"] = json!(true);
    v["mensagem"] = json!(if minimo > 0 {
        format!("Meta salva: {minimo} atendimento(s) por semana.")
    } else {
        "Meta desligada.".to_owned()
    });
    Ok(Json(v))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route("/saude", get(saude))
        .route("/erros", get(erros))
        .route("/topicos", get(topicos))
        .route(
            "/topicos/limpar",
            post(limpar_topicos).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/logins", get(logins))
        .route(
            "/backup",
            get(ver_backup)
                .post(restaurar_backup)
                .layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/metas",
            get(metas)
                .post(salvar_metas)
                .layer(DefaultBodyLimit::max(4 * 1024)),
        )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn metas() {
        let staff = vec!["a".to_owned(), "b".to_owned()];
        let por: HashMap<String, i64> = [("b".to_owned(), 5), ("c".to_owned(), 2)].into();
        let (linhas, abaixo) = montar_metas(3, &staff, &por);
        let ids: Vec<&str> = linhas.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
        assert_eq!(linhas[0].faltam, 3);
        assert!(!linhas[1].na_equipe);
        assert_eq!(abaixo, 1);
        assert_eq!(montar_metas(0, &staff, &por).1, 0);
        // Quem saiu e não atendeu não aparece.
        let (l, _) = montar_metas(3, &staff, &[("d".to_owned(), 0)].into());
        assert!(l.iter().all(|x| x.id != "d"));
    }

    #[test]
    fn revertidas() {
        let s = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        let r = contar_revertidas(&[
            s("x", "aceita", "1"),
            s("x", "aceita", "1"),
            s("y", "recusada", "1"),
            s("y", "analise", "2"),
            s("y", "aceita", "2"),
        ]);
        assert_eq!(r, vec![("x".to_owned(), 1, 1), ("y".to_owned(), 2, 0)]);
    }

    #[test]
    fn backup() {
        assert!(ler_backup(&json!({ "tipo": "outro" })).is_err());
        assert_eq!(
            ler_backup(&json!({ "tipo": "althea-backup", "versao": 2, "painelBot": {} })).err(),
            Some("Este backup é de uma versão que o site não sabe ler.")
        );
        assert!(ler_backup(&json!({ "tipo": "althea-backup", "versao": "1" })).is_err());
        let b = ler_backup(
            &json!({ "tipo": "althea-backup", "versao": 1, "painelBot": { "x": 1 }, "configSite": [], "minimoSemanal": 2000.4 }),
        );
        let b = b.ok();
        assert!(
            b.as_ref()
                .is_some_and(|b| b.config_site.is_none() && b.minimo_semanal == 1000)
        );
        let b = ler_backup(
            &json!({ "tipo": "althea-backup", "versao": 1, "painelBot": {}, "minimoSemanal": "x" }),
        )
        .ok();
        assert_eq!(b.map(|b| b.minimo_semanal), Some(0));
    }
}
