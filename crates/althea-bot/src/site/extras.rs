//! Porta de `site/rotas/sugestoes.js`, `avisos.js`, `rascunho.js`, `motivosPonte.js` e
//! `jogadores.js` (perfil do jogador, notificações do navegador e perfil do Discord).

use std::collections::HashMap;

use althea_mongo::bson::{Bson, DateTime, Document, Regex as BsonRegex, doc};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use std::sync::LazyLock;

use super::comum::{self, campo, id_de, texto, texto_js};
use super::denuncias::{discord, user_id};
use super::protecao::Limitador;
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso, categorias, push};

type Res<T> = Result<T, ErroHttp>;

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

fn guild_q(q: &HashMap<String, String>) -> &str {
    q.get("guildId").map_or("", String::as_str)
}

fn guild_corpo(c: &Value) -> String {
    texto_js(c.get("guildId").unwrap_or(&Value::Null))
}

async fn membro_de(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    acesso::acesso_ao_servidor(site, user_id(u), guild)
        .await?
        .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))
}

fn colecao(site: &SiteEstado, nome: &str) -> Res<mongodb::Collection<Document>> {
    site.dados
        .banco
        .secundaria(nome)
        .ok_or_else(ErroHttp::interno)
}

fn tam(s: &str) -> usize {
    s.encode_utf16().count()
}

// ---------- sugestões ----------

static PODE_SUGERIR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(3, 24 * 60 * 60 * 1000));

async fn sugestoes(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    let g = a.guild_id.to_string();
    let todas = a.papeis.responsavel && q.get("escopo").is_some_and(|e| e == "staff");
    let filtro = if todas {
        doc! { "guildId": &g }
    } else {
        doc! { "guildId": &g, "autorId": &u.id }
    };
    let lista = coletar(
        colecao(&site, "sugestaos")?
            .find(filtro)
            .sort(doc! { "criadaEm": -1 })
            .limit(100)
            .await,
    )
    .await;
    let ids: Vec<String> = lista
        .iter()
        .flat_map(|s| [texto(s, "autorId"), texto(s, "respondidaPor")])
        .collect();
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    Ok(Json(json!({
        "pessoas": pessoas,
        "sugestoes": lista.iter().map(|s| json!({
            "id": id_de(s), "autorId": campo(s, "autorId"), "texto": campo(s, "texto"), "status": campo(s, "status"),
            "resposta": texto(s, "resposta"), "respondidaPor": campo(s, "respondidaPor"),
            "respondidaEm": campo(s, "respondidaEm"), "criadaEm": campo(s, "criadaEm")
        })).collect::<Vec<_>>()
    })))
}

async fn sugerir(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = membro_de(&site, &u, &guild_corpo(&c)).await?;
    let t = texto_js(c.get("texto").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if tam(&t) < 10 {
        return Err(ErroHttp::novo(
            400,
            "Descreva a sugestão com pelo menos 10 caracteres.",
        ));
    }
    if tam(&t) > 1000 {
        return Err(ErroHttp::novo(
            400,
            "A sugestão aceita até 1000 caracteres.",
        ));
    }
    if crate::strikes::contem_link_proibido(&t) {
        return Err(ErroHttp::novo(
            400,
            "A sugestão contém um link que não é permitido.",
        ));
    }
    if crate::strikes::contem_palavra_proibida(&t) {
        return Err(ErroHttp::novo(
            400,
            "A sugestão contém palavras que não são permitidas.",
        ));
    }
    if !PODE_SUGERIR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Você já enviou 3 sugestões nas últimas 24 horas.",
        ));
    }
    let id = althea_mongo::bson::oid::ObjectId::new();
    let nova = crate::retencao::marcado(
        doc! {
            "_id": id, "guildId": a.guild_id.to_string(), "autorId": &u.id, "texto": &t, "status": "nova",
            "resposta": "", "respondidaPor": Bson::Null, "respondidaEm": Bson::Null, "criadaEm": DateTime::now(), "__v": 0
        },
        "sugestaos",
    );
    colecao(&site, "sugestaos")?
        .insert_one(nova)
        .await
        .map_err(ErroHttp::de)?;
    // Opcional: também publica num canal do Discord (SUGESTOES_CHANNEL_ID).
    if let Some(canal) = std::env::var("SUGESTOES_CHANNEL_ID")
        .ok()
        .and_then(|c| c.trim().parse::<u64>().ok())
        && let Ok(ctx) = discord()
        && let Ok(serenity::Channel::Guild(ch)) =
            serenity::ChannelId::new(canal).to_channel(ctx).await
        && ch.guild_id.get() == a.guild_id
    {
        let _ = ch
            .send_message(
                ctx,
                serenity::CreateMessage::new()
                    .content(format!("💡 **Nova sugestão** de <@{}>\n{t}", u.id))
                    .allowed_mentions(serenity::CreateAllowedMentions::new()),
            )
            .await;
    }
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "ok": true, "id": id.to_hex(), "mensagem": "Sugestão enviada. A administração vai avaliar." }),
        ),
    ))
}

async fn responder_sugestao(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let nao = || ErroHttp::novo(404, "Sugestão não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let col = colecao(&site, "sugestaos")?;
    let s = col
        .find_one(doc! { "_id": oid })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let a = acesso::acesso_ao_servidor(&site, user_id(&u), &texto(&s, "guildId"))
        .await?
        .ok_or_else(nao)?;
    if !a.papeis.responsavel {
        return Err(ErroHttp::novo(403, "Só o responsável responde sugestões."));
    }
    let status = texto_js(c.get("status").unwrap_or(&Value::Null));
    if !["nova", "analise", "aceita", "recusada"].contains(&status.as_str()) {
        return Err(ErroHttp::novo(400, "Status inválido."));
    }
    let resposta = texto_js(c.get("resposta").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if tam(&resposta) > 1000 {
        return Err(ErroHttp::novo(
            400,
            "A resposta aceita até 1000 caracteres.",
        ));
    }
    col.update_one(
        doc! { "_id": oid },
        doc! { "$set": { "status": status, "resposta": resposta, "respondidaPor": &u.id, "respondidaEm": DateTime::now() } },
    )
    .await
    .map_err(ErroHttp::de)?;
    Ok(Json(
        json!({ "ok": true, "mensagem": "Sugestão atualizada." }),
    ))
}

// ---------- avisos ----------

const MAX_AVISOS_ATIVOS: usize = 5;
const DURACOES_EM_HORAS: [i64; 6] = [0, 1, 6, 24, 72, 168];

fn ativo(d: &Document, agora: i64) -> bool {
    d.get_datetime("expiraEm")
        .map_or(true, |e| e.timestamp_millis() > agora)
}

/// `validarAviso`: (texto, tipo, expira em ms).
pub fn validar_aviso(c: &Value, agora: i64) -> Result<(String, String, Option<i64>), String> {
    let t = texto_js(c.get("texto").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if tam(&t) < 3 {
        return Err("Escreva o aviso.".into());
    }
    if tam(&t) > 400 {
        return Err("O aviso aceita até 400 caracteres.".into());
    }
    let horas = match c.get("horas") {
        None | Some(Value::Null) => Some(0.0),
        v => super::interacao::numero_js(v),
    };
    let horas = horas
        .filter(|h| h.fract() == 0.0)
        .map(|h| {
            #[allow(clippy::cast_possible_truncation, reason = "conferido na lista")]
            let h = h as i64;
            h
        })
        .filter(|h| DURACOES_EM_HORAS.contains(h))
        .ok_or("Duração inválida.")?;
    let tipo = c
        .get("tipo")
        .and_then(Value::as_str)
        .filter(|t| ["info", "atencao", "urgente"].contains(t))
        .unwrap_or("info");
    Ok((
        t,
        tipo.to_owned(),
        (horas > 0).then_some(agora + horas * 3_600_000),
    ))
}

async fn avisos(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    let agora = comum::agora_ms();
    let lista: Vec<Document> = coletar(
        colecao(&site, "avisosites")?
            .find(doc! { "guildId": a.guild_id.to_string() })
            .sort(doc! { "criadoEm": -1 })
            .limit(20)
            .await,
    )
    .await
    .into_iter()
    .filter(|d| ativo(d, agora))
    .collect();
    let pessoas = if a.papeis.responsavel {
        comum::resolver_pessoas(
            &site,
            a.guild_id,
            &lista
                .iter()
                .map(|d| texto(d, "criadoPor"))
                .collect::<Vec<_>>(),
        )
        .await
    } else {
        serde_json::Map::new()
    };
    Ok(Json(json!({
        "avisos": lista.iter().map(|d| {
            let mut v = json!({ "id": id_de(d), "texto": campo(d, "texto"), "tipo": campo(d, "tipo"), "criadoEm": campo(d, "criadoEm"), "expiraEm": campo(d, "expiraEm") });
            if a.papeis.responsavel {
                v["por"] = pessoas.get(&texto(d, "criadoPor")).map_or_else(|| json!("Responsável"), |p| p["nome"].clone());
            }
            v
        }).collect::<Vec<_>>()
    })))
}

async fn publicar_aviso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let a = membro_de(&site, &u, &guild_corpo(&c)).await?;
    if !a.papeis.responsavel {
        return Err(ErroHttp::novo(
            403,
            "Só o responsável pode publicar avisos.",
        ));
    }
    let agora = comum::agora_ms();
    let (t, tipo, expira) = validar_aviso(&c, agora).map_err(|e| ErroHttp::novo(400, e))?;
    let col = colecao(&site, "avisosites")?;
    let g = a.guild_id.to_string();
    let ativos = coletar(
        col.find(doc! { "guildId": &g })
            .projection(doc! { "expiraEm": 1 })
            .await,
    )
    .await
    .iter()
    .filter(|d| ativo(d, agora))
    .count();
    if ativos >= MAX_AVISOS_ATIVOS {
        return Err(ErroHttp::novo(
            409,
            format!(
                "Já existem {MAX_AVISOS_ATIVOS} avisos no ar. Remova um antes de publicar outro."
            ),
        ));
    }
    let novo = crate::retencao::marcado(
        doc! {
            "guildId": &g, "texto": t, "tipo": tipo, "criadoPor": &u.id, "criadoEm": DateTime::now(),
            "expiraEm": expira.map_or(Bson::Null, |e| Bson::DateTime(DateTime::from_millis(e))), "__v": 0
        },
        "avisosites",
    );
    col.insert_one(novo).await.map_err(ErroHttp::de)?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "ok": true, "mensagem": "Aviso publicado para todos os membros do servidor." }),
        ),
    ))
}

async fn remover_aviso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    if !a.papeis.responsavel {
        return Err(ErroHttp::novo(403, "Só o responsável pode remover avisos."));
    }
    let oid = comum::objeto_id(&id).ok_or_else(|| ErroHttp::novo(404, "Aviso não encontrado."))?;
    colecao(&site, "avisosites")?
        .delete_one(doc! { "_id": oid, "guildId": a.guild_id.to_string() })
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(json!({ "ok": true, "mensagem": "Aviso removido." })))
}

// ---------- rascunho ----------

const CAMPOS_RASCUNHO: [(&str, usize); 5] = [
    ("platform", 10),
    ("acusado", 100),
    ("categoria", 40),
    ("detalhes", 75),
    ("provas", 1000),
];
static PODE_SALVAR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(60, 60 * 1000));

/// `slice(0, n)` do JavaScript (unidades UTF-16).
fn cortar_js(s: &str, n: usize) -> String {
    let unidades: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&unidades)
}

/// `limparRascunho`.
pub fn limpar_rascunho(v: &Value) -> serde_json::Map<String, Value> {
    CAMPOS_RASCUNHO
        .iter()
        .map(|(c, l)| {
            (
                (*c).to_owned(),
                json!(cortar_js(&texto_js(v.get(*c).unwrap_or(&Value::Null)), *l)),
            )
        })
        .collect()
}

fn tem_conteudo(r: &serde_json::Map<String, Value>) -> bool {
    ["acusado", "detalhes", "provas"]
        .iter()
        .any(|c| !r[*c].as_str().unwrap_or_default().trim().is_empty())
}

async fn ver_rascunho(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    let r = colecao(&site, "rascunhodenuncias")?
        .find_one(doc! { "usuarioId": &u.id, "guildId": a.guild_id.to_string() })
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(json!({
        "rascunho": r.map(|d| {
            let mut m = limpar_rascunho(&comum::json_de_doc(&d));
            m.insert("atualizadoEm".into(), campo(&d, "atualizadoEm"));
            Value::Object(m)
        })
    })))
}

async fn salvar_rascunho(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, &guild_corpo(&c)).await?;
    if !PODE_SALVAR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(429, "Muitas gravações em pouco tempo."));
    }
    let r = limpar_rascunho(c.get("rascunho").unwrap_or(&Value::Null));
    let col = colecao(&site, "rascunhodenuncias")?;
    let filtro = doc! { "usuarioId": &u.id, "guildId": a.guild_id.to_string() };
    if !tem_conteudo(&r) {
        col.delete_one(filtro).await.map_err(ErroHttp::de)?;
        return Ok(Json(json!({ "ok": true, "atualizadoEm": null })));
    }
    let agora = DateTime::now();
    let mut set = Document::new();
    for (k, v) in &r {
        set.insert(k, v.as_str().unwrap_or_default());
    }
    set.insert("atualizadoEm", agora);
    let mut na_insercao = doc! { "__v": 0 };
    if let Some(validade) =
        crate::retencao::marcado(doc! {}, "rascunhodenuncias").get(crate::retencao::CAMPO)
    {
        na_insercao.insert(crate::retencao::CAMPO, validade.clone());
    }
    col.update_one(filtro, doc! { "$set": set, "$setOnInsert": na_insercao })
        .upsert(true)
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(
        json!({ "ok": true, "atualizadoEm": super::data_iso(agora.timestamp_millis()) }),
    ))
}

async fn apagar_rascunho(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    colecao(&site, "rascunhodenuncias")?
        .delete_one(doc! { "usuarioId": &u.id, "guildId": a.guild_id.to_string() })
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- motivos da ponte ----------

fn para_tela(
    tabela: &[crate::motivos::Item],
    propria: bool,
    pode_apagar: bool,
    pode_editar: bool,
) -> Value {
    json!({
        "propria": propria, "podeEditar": pode_editar, "podeApagar": pode_apagar,
        "tabela": tabela.iter().map(|t| json!({
            "nome": t.nome, "sinonimos": t.sinonimos.iter().filter(|s| **s != t.nome).collect::<Vec<_>>(),
            "cmd": t.cmd, "tempo": t.tempo, "avisos": t.avisos, "texto": t.texto, "grupo": t.grupo
        })).collect::<Vec<_>>()
    })
}

async fn acesso_da_staff(site: &SiteEstado, u: &Usuario, guild: &str) -> Res<acesso::Acesso> {
    acesso::acesso_ao_servidor(site, user_id(u), guild)
        .await?
        .filter(|a| a.papeis.staff)
        .ok_or_else(|| {
            ErroHttp::novo(
                403,
                "Os motivos de punição são da staff (administrador ou responsável).",
            )
        })
}

async fn ver_motivos(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso_da_staff(&site, &u, guild_q(&q)).await?;
    let dono = crate::bloqueio::eh_dono(user_id(&u));
    let (tabela, propria) = crate::motivos::obter_tabela_e_propria(&site.dados.banco)
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(para_tela(
        &tabela,
        propria,
        dono,
        a.papeis.responsavel || dono,
    )))
}

fn entrada_de(v: &Value) -> crate::motivos::Entrada {
    let num = |c: &str, padrao: Option<f64>| match v.get(c) {
        None | Some(Value::Null) if padrao.is_some() => padrao.unwrap_or(0.0),
        x => super::interacao::numero_js(x).unwrap_or(f64::NAN),
    };
    crate::motivos::Entrada {
        nome: texto_js(v.get("nome").unwrap_or(&Value::Null)),
        sinonimos: v
            .get("sinonimos")
            .and_then(Value::as_array)
            .map(|l| l.iter().map(texto_js).collect())
            .unwrap_or_default(),
        cmd: match v.get("cmd") {
            None | Some(Value::Null) => String::new(),
            Some(x) => texto_js(x),
        },
        tempo: num("tempo", None),
        avisos: num("avisos", Some(0.0)),
        texto: texto_js(v.get("texto").unwrap_or(&Value::Null)),
    }
}

async fn salvar_motivos(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<Json<Value>> {
    let a = acesso_da_staff(&site, &u, &guild_corpo(&c)).await?;
    let dono = crate::bloqueio::eh_dono(user_id(&u));
    if !(a.papeis.responsavel || dono) {
        return Err(ErroHttp::novo(
            403,
            "Só o responsável adiciona e muda os motivos de punição.",
        ));
    }
    let Some(lista) = c.get("tabela").and_then(Value::as_array) else {
        return Err(ErroHttp::novo(400, "Tabela inválida (até 150 motivos)."));
    };
    let entradas: Vec<crate::motivos::Entrada> = lista.iter().map(entrada_de).collect();
    let nome_guild = site
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let tabela = crate::motivos::salvar_tabela(
        &site.dados.banco,
        &entradas,
        &format!("{} (site, {nome_guild})", u.nome),
        dono,
    )
    .await
    .map_err(|e| ErroHttp::novo(400, e))?;
    let propria = !entradas.is_empty();
    if let Ok(ctx) = discord() {
        let (ctx, dados, t, quem) = (
            ctx.clone(),
            site.dados,
            tabela.clone(),
            crate::ponte::punicao::Quem {
                id: u.id.clone(),
                nome: format!("{} (motivos)", u.nome),
            },
        );
        tokio::spawn(async move {
            crate::ponte::punicao::reclassificar_fila(&ctx, dados, &t, Some(&quem)).await;
            crate::comandos::provastaff::atualizar_provas_fora_da_tabela(&ctx, dados, &t).await;
        });
    }
    if let Some(col) = site.dados.banco.secundaria("ponteusos") {
        let _ = col
            .insert_one(crate::retencao::marcado(
                doc! {
                    "guildId": a.guild_id.to_string(), "acao": "regras",
                    "detalhes": { "por": &u.id, "nome": &u.nome, "motivos": i64::try_from(tabela.len()).unwrap_or(0), "propria": propria },
                    "em": DateTime::now(), "punicaoId": Bson::Null, "contaId": "", "nick": "", "comando": "", "ip": "", "__v": 0
                },
                "ponteusos",
            ))
            .await;
    }
    let mut r = para_tela(&tabela, propria, dono, true);
    r["ok"] = json!(true);
    r["mensagem"] = json!(if propria {
        "Motivos salvos para todos os servidores."
    } else {
        "Tabela padrão restaurada."
    });
    Ok(Json(r))
}

// ---------- jogadores ----------

const EM_ANDAMENTO: [&str; 3] = ["pendente", "reivindicacao", "analise"];

/// `resultadoDoCaso`: finalizada com punição continua contando como aceita.
pub fn resultado_do_caso(d: &Document) -> &'static str {
    let st = d.get_str("status").unwrap_or_default();
    if st == "aceita"
        || (st == "finalizada"
            && (!texto(d, "motivoAceite").is_empty() || !texto(d, "punicao").is_empty()))
    {
        "aceita"
    } else if st == "recusada" {
        "recusada"
    } else if EM_ANDAMENTO.contains(&st) {
        "andamento"
    } else {
        "finalizada"
    }
}

/// `resumir`.
pub fn resumir(casos: &[Document], guild: &str) -> Value {
    let mut contagem: HashMap<&str, u64> = HashMap::new();
    let mut por_cat: Vec<(String, u64)> = Vec::new();
    for c in casos {
        *contagem.entry(resultado_do_caso(c)).or_default() += 1;
        let cat = categorias::categoria_do_motivo(&texto(c, "motivo"), guild);
        match por_cat.iter_mut().find(|(n, _)| *n == cat) {
            Some(x) => x.1 += 1,
            None => por_cat.push((cat, 1)),
        }
    }
    por_cat.sort_by_key(|x| std::cmp::Reverse(x.1));
    let n = |k: &str| contagem.get(k).copied().unwrap_or(0);
    let decididas = n("aceita") + n("recusada");
    #[allow(clippy::cast_precision_loss, reason = "contagens pequenas")]
    let taxa = if decididas > 0 {
        json!(n("aceita") as f64 / decididas as f64)
    } else {
        Value::Null
    };
    json!({
        "total": casos.len(), "aceitas": n("aceita"), "recusadas": n("recusada"), "andamento": n("andamento"),
        "finalizadas": n("finalizada"), "taxaDeAceitas": taxa,
        "porCategoria": por_cat.iter().map(|(nome, total)| json!({ "nome": nome, "total": total })).collect::<Vec<_>>(),
        "casos": casos.iter().take(30).map(|c| json!({
            "id": id_de(c), "acusado": campo(c, "acusado"), "denunciante": campo(c, "denunciante"), "motivo": campo(c, "motivo"),
            "categoria": categorias::categoria_do_motivo(&texto(c, "motivo"), guild), "platform": campo(c, "platform"),
            "status": campo(c, "status"), "resultado": resultado_do_caso(c), "dataCriacao": campo(c, "dataCriacao")
        })).collect::<Vec<_>>()
    })
}

fn num(d: &Document, c: &str) -> i64 {
    match d.get(c) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(clippy::cast_possible_truncation, reason = "tempo e avisos")]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// `noJogo`: o que o bot aplicou no jogo nesta conta.
async fn no_jogo(site: &SiteEstado, guild: &str, conta: &str) -> Value {
    let Ok(numero) = conta.parse::<i64>() else {
        return Value::Null;
    };
    if numero == 0 || conta.len() > 9 || !conta.bytes().all(|b| b.is_ascii_digit()) {
        return Value::Null;
    }
    let Some(col) = site.dados.banco.secundaria("pontepedidosgm") else {
        return Value::Null;
    };
    let aplicados = coletar(
        col.find(doc! { "guildId": guild, "conta": numero, "status": "aplicada", "tipo": { "$in": ["ban", "cadeia", "desbanir"] } })
            .sort(doc! { "respondidoEm": -1 })
            .limit(100)
            .projection(doc! { "tipo": 1, "tempo": 1, "avisos": 1, "motivo": 1, "respondidoEm": 1, "criadoEm": 1 })
            .await,
    )
    .await;
    let consulta = col
        .find_one(doc! { "guildId": guild, "conta": numero, "tipo": "consultar", "status": "aplicada", "resultado.banido": { "$ne": Bson::Null } })
        .sort(doc! { "respondidoEm": -1 })
        .projection(doc! { "resultado": 1, "respondidoEm": 1 })
        .await
        .ok()
        .flatten();
    let tipo = |p: &Document| texto(p, "tipo");
    let permanente = |p: &Document| tipo(p) == "ban" && num(p, "tempo") == 0;
    let avisos_de = |p: &Document| if permanente(p) { 0 } else { num(p, "avisos") };
    let punicoes: Vec<&Document> = aplicados.iter().filter(|p| tipo(p) != "desbanir").collect();
    let situacao = consulta.as_ref().map_or(Value::Null, |c| {
        let r = c.get_document("resultado").cloned().unwrap_or_default();
        json!({ "banido": campo(&r, "banido"), "preso": campo(&r, "preso"), "avisos": campo(&r, "avisos"), "em": campo(c, "respondidoEm") })
    });
    json!({
        "avisos": punicoes.iter().map(|p| avisos_de(p)).sum::<i64>(),
        "tirados": aplicados.iter().filter(|p| tipo(p) == "desbanir").map(|p| num(p, "avisos")).sum::<i64>(),
        "bans": punicoes.iter().filter(|p| tipo(p) == "ban").count(),
        "permanentes": punicoes.iter().filter(|p| permanente(p)).count(),
        "cadeias": punicoes.iter().filter(|p| tipo(p) == "cadeia").count(),
        "situacao": situacao,
        "itens": aplicados.iter().take(30).map(|p| json!({
            "tipo": tipo(p), "tempo": campo(p, "tempo"), "avisos": avisos_de(p), "motivo": campo(p, "motivo"),
            "em": if p.get("respondidoEm").is_some_and(|v| !matches!(v, Bson::Null)) { campo(p, "respondidoEm") } else { campo(p, "criadoEm") }
        })).collect::<Vec<_>>()
    })
}

async fn jogador(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(conta): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(&site, user_id(&u), guild_q(&q))
        .await?
        .filter(|a| a.papeis.staff)
        .ok_or_else(|| ErroHttp::novo(403, "O perfil do jogador é restrito à staff."))?;
    let conta = conta.trim().to_owned();
    let valida = (1..=20).contains(&conta.chars().count())
        && conta
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-');
    if !valida {
        return Err(ErroHttp::novo(
            400,
            "Informe o ID da conta do jogador (só letras e números).",
        ));
    }
    let g = a.guild_id.to_string();
    let id = crate::banco::escapar_regex(&conta);
    let campos = doc! { "acusado": 1, "denunciante": 1, "motivo": 1, "platform": 1, "status": 1, "dataCriacao": 1, "punicao": 1, "motivoAceite": 1, "dataPunicao": 1 };
    let col = site.dados.banco.denuncias();
    let recebidas = coletar(
        col.find(doc! { "guildId": &g, "acusado": BsonRegex { pattern: format!(r"(^|\+)\s*{id}\s*(\+|$)"), options: "i".into() } })
            .sort(doc! { "dataCriacao": -1 })
            .limit(200)
            .projection(campos.clone())
            .await,
    )
    .await;
    let feitas = coletar(
        col.find(doc! { "guildId": &g, "denunciante": BsonRegex { pattern: format!(r"^\s*{id}\s*$"), options: "i".into() } })
            .sort(doc! { "dataCriacao": -1 })
            .limit(200)
            .projection(campos)
            .await,
    )
    .await;
    let contas = match site.dados.banco.usuarios() {
        Some(c) => {
            coletar(
                c.find(doc! { "guildId": &g, "conta": &conta })
                    .sort(doc! { "updatedAt": -1 })
                    .limit(5)
                    .projection(doc! { "userId": 1 })
                    .await,
            )
            .await
        }
        None => Vec::new(),
    };
    let jogo = no_jogo(&site, &g, &conta).await;
    let ids_contas: Vec<String> = contas.iter().map(|c| texto(c, "userId")).collect();
    let no_chat = if ids_contas.is_empty() {
        Vec::new()
    } else {
        match site.dados.banco.secundaria("chatmoderacaos") {
            Some(c) => coletar(
                c.find(doc! { "guildId": &g, "alvoId": { "$in": &ids_contas }, "acao": { "$in": ["castigo", "banimento"] } })
                    .sort(doc! { "em": -1 })
                    .limit(30)
                    .await,
            )
            .await,
            None => Vec::new(),
        }
    };
    let mut ids = ids_contas.clone();
    ids.extend(no_chat.iter().map(|x| texto(x, "staffId")));
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    Ok(Json(json!({
        "conta": conta,
        "contasDiscord": ids_contas.iter().filter_map(|i| pessoas.get(i).map(|p| {
            let mut v = p.clone();
            v["id"] = json!(i);
            v
        })).collect::<Vec<_>>(),
        "chat": {
            "castigos": no_chat.iter().filter(|x| texto(x, "acao") == "castigo").count(),
            "banimentos": no_chat.iter().filter(|x| texto(x, "acao") == "banimento").count(),
            "itens": no_chat.iter().map(|x| json!({
                "acao": campo(x, "acao"), "motivo": campo(x, "motivo"), "minutos": campo(x, "minutos"), "em": campo(x, "em"),
                "por": pessoas.get(&texto(x, "staffId")).map_or_else(|| json!("Staff"), |p| p["nome"].clone())
            })).collect::<Vec<_>>()
        },
        "jogo": jogo,
        "recebidas": resumir(&recebidas, &g),
        "feitas": resumir(&feitas, &g),
        "punicoes": recebidas.iter().filter(|c| resultado_do_caso(c) == "aceita").take(30).map(|c| {
            let p = Some(texto(c, "motivoAceite")).filter(|s| !s.is_empty()).unwrap_or_else(|| texto(c, "punicao"));
            let dp = campo(c, "dataPunicao");
            json!({
                "id": id_de(c), "motivo": campo(c, "motivo"), "categoria": categorias::categoria_do_motivo(&texto(c, "motivo"), &g),
                "punicao": p, "dataPunicao": if dp.as_str() == Some("") { Value::Null } else { dp }, "dataCriacao": campo(c, "dataCriacao")
            })
        }).collect::<Vec<_>>()
    })))
}

// ---------- push ----------

async fn push_chave(State(site): State<SiteEstado>) -> Res<Json<Value>> {
    let (publica, _) = push::chaves_do_site(site.dados)
        .await
        .ok_or_else(ErroHttp::interno)?;
    Ok(Json(json!({ "chave": publica })))
}

async fn push_inscrever(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    if !push::salvar_inscricao(site.dados, &u.id, &c).await {
        return Err(ErroHttp::novo(
            400,
            "Este navegador não enviou uma inscrição válida.",
        ));
    }
    Ok((StatusCode::CREATED, Json(json!({ "ok": true }))))
}

async fn push_remover(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(c): CorpoJson,
) -> Json<Value> {
    push::remover_inscricao(
        site.dados,
        &u.id,
        &texto_js(c.get("endpoint").unwrap_or(&Value::Null)),
    )
    .await;
    Json(json!({ "ok": true }))
}

// ---------- perfil do Discord ----------

fn bandeiras(f: serenity::UserPublicFlags) -> Vec<&'static str> {
    use serenity::UserPublicFlags as F;
    [
        (F::DISCORD_EMPLOYEE, "Staff"),
        (F::PARTNERED_SERVER_OWNER, "Partner"),
        (F::HYPESQUAD_EVENTS, "Hypesquad"),
        (F::BUG_HUNTER_LEVEL_1, "BugHunterLevel1"),
        (F::HOUSE_BRAVERY, "HypeSquadOnlineHouse1"),
        (F::HOUSE_BRILLIANCE, "HypeSquadOnlineHouse2"),
        (F::HOUSE_BALANCE, "HypeSquadOnlineHouse3"),
        (F::EARLY_SUPPORTER, "PremiumEarlySupporter"),
        (F::TEAM_USER, "TeamPseudoUser"),
        (F::SYSTEM, "System"),
        (F::BUG_HUNTER_LEVEL_2, "BugHunterLevel2"),
        (F::VERIFIED_BOT, "VerifiedBot"),
        (F::EARLY_VERIFIED_BOT_DEVELOPER, "VerifiedDeveloper"),
        (F::DISCORD_CERTIFIED_MODERATOR, "CertifiedModerator"),
        (F::BOT_HTTP_INTERACTIONS, "BotHTTPInteractions"),
        (F::ACTIVE_DEVELOPER, "ActiveDeveloper"),
    ]
    .into_iter()
    .filter(|(b, _)| f.contains(*b))
    .map(|(_, n)| n)
    .collect()
}

async fn membro(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(alvo): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = membro_de(&site, &u, guild_q(&q)).await?;
    let valido = (15..=21).contains(&alvo.len()) && alvo.bytes().all(|b| b.is_ascii_digit());
    if !valido {
        return Err(ErroHttp::novo(400, "ID do Discord inválido."));
    }
    let uid = serenity::UserId::new(alvo.parse().unwrap_or(1));
    let gid = serenity::GuildId::new(a.guild_id);
    let m = site.http.get_member(gid, uid).await.ok();
    let usuario = match site.http.get_user(uid).await {
        Ok(x) => x,
        Err(_) => m
            .as_ref()
            .map(|m| m.user.clone())
            .ok_or_else(|| ErroHttp::novo(404, "Membro não encontrado."))?,
    };
    let avatar = m
        .as_ref()
        .map_or_else(
            || comum::avatar_do_usuario(&usuario),
            comum::avatar_no_servidor,
        )
        .replace("size=64", "size=256");
    let banner = usuario.banner.as_ref().map(|b| {
        let ext = if b.is_animated() { "gif" } else { "webp" };
        format!(
            "https://cdn.discordapp.com/banners/{}/{b}.{ext}?size=600",
            usuario.id
        )
    });
    let cor_destaque = usuario.accent_colour.map(|c| format!("#{:06x}", c.0));
    let cor = m
        .as_ref()
        .and_then(|m| comum::cor_do_membro(&site.cache, m));
    let cargos: Vec<Value> = match (&m, site.cache.guild(gid)) {
        (Some(m), Some(g)) => {
            let mut lista: Vec<&serenity::Role> = m
                .roles
                .iter()
                .filter(|r| r.get() != a.guild_id)
                .filter_map(|r| g.roles.get(r))
                .collect();
            lista.sort_by_key(|r| std::cmp::Reverse(r.position));
            lista
                .iter()
                .map(|r| json!({ "id": r.id.to_string(), "nome": r.name, "cor": (r.colour.0 != 0).then(|| format!("#{:06x}", r.colour.0)) }))
                .collect()
        }
        _ => Vec::new(),
    };
    let data_iso = |t: serenity::Timestamp| super::data_iso(t.unix_timestamp() * 1000);
    Ok(Json(json!({
        "id": usuario.id.to_string(),
        "nome": m.as_ref().map_or_else(|| comum::nome_do_usuario(&usuario), comum::nome_no_servidor),
        "usuario": usuario.name,
        "nomeGlobal": usuario.global_name,
        "avatar": avatar,
        "banner": banner,
        "corDestaque": cor_destaque,
        "cor": cor,
        "bot": usuario.bot,
        "tag": Value::Null,
        "insignias": usuario.public_flags.map(bandeiras).unwrap_or_default(),
        "contaCriadaEm": data_iso(usuario.id.created_at()),
        "noServidor": m.is_some(),
        "entrouEm": m.as_ref().and_then(|m| m.joined_at).map(data_iso),
        "impulsionaDesde": m.as_ref().and_then(|m| m.premium_since).map(data_iso),
        "cargos": cargos,
    })))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route(
            "/sugestoes",
            get(sugestoes)
                .post(sugerir)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/sugestoes/{id}/resposta",
            post(responder_sugestao).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/avisos",
            get(avisos)
                .post(publicar_aviso)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/avisos/{id}", delete(remover_aviso))
        .route(
            "/rascunho",
            get(ver_rascunho)
                .put(salvar_rascunho)
                .delete(apagar_rascunho)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/motivos-ponte",
            get(ver_motivos)
                .post(salvar_motivos)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/jogadores/{conta}", get(jogador))
        .route("/push/chave", get(push_chave))
        .route(
            "/push/inscricao",
            post(push_inscrever)
                .delete(push_remover)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/membros/{id}", get(membro))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn validacoes() {
        assert_eq!(
            validar_aviso(&json!({ "texto": "oi" }), 0),
            Err("Escreva o aviso.".into())
        );
        assert_eq!(
            validar_aviso(&json!({ "texto": "olá todos", "horas": 2 }), 0),
            Err("Duração inválida.".into())
        );
        assert_eq!(
            validar_aviso(
                &json!({ "texto": "olá todos", "horas": "6", "tipo": "x" }),
                0
            ),
            Ok(("olá todos".into(), "info".into(), Some(6 * 3_600_000)))
        );
        let r = limpar_rascunho(&json!({ "acusado": "a".repeat(150), "platform": 5 }));
        assert_eq!(r["acusado"].as_str().map(str::len), Some(100));
        assert_eq!(r["platform"], "5");
        assert!(tem_conteudo(&r));
        assert_eq!(
            resultado_do_caso(&doc! { "status": "finalizada", "punicao": "ban" }),
            "aceita"
        );
        assert_eq!(
            resultado_do_caso(&doc! { "status": "finalizada" }),
            "finalizada"
        );
        let e = entrada_de(&json!({ "nome": "x", "tempo": "abc" }));
        assert!(e.tempo.is_nan() && e.avisos == 0.0);
    }
}
