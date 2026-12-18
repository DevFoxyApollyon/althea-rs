//! Porta de `site/rotas/teste.js`: testes da staff. A resposta certa nunca vai para o
//! navegador de quem faz o teste; a correção é feita aqui.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};

use super::comum::{self, campo, id_de, texto, texto_js};
use super::denuncias::user_id;
use super::protecao::Limitador;
use super::{CorpoJson, ErroHttp, SiteEstado, Usuario, acesso, push};
use crate::reivindicacao::{esquecer_pendencias, pendencias_de_teste, situacao_no_teste};

type Res<T> = Result<T, ErroHttp>;

const MAX_PERGUNTAS: usize = 40;
const MAX_OPCOES: usize = 6;
const MAX_TESTES: u64 = 30;

static PODE_ENVIAR: LazyLock<Limitador> = LazyLock::new(|| Limitador::new(8, 10 * 60 * 1000));

/// `analisarMusica` (`chatSala.js`): (tipo, referência) de um link do YouTube ou Spotify.
pub fn analisar_musica(link: &str) -> Option<(&'static str, String)> {
    let url = url::Url::parse(link.trim()).ok()?;
    let host = url.host_str()?;
    let host = ["www.", "m.", "music."]
        .iter()
        .find_map(|p| host.strip_prefix(p))
        .unwrap_or(host);
    let id_valido = |s: &str| {
        s.len() == 11
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if host == "youtu.be" || host == "youtube.com" {
        let id = if host == "youtu.be" {
            url.path().get(1..).unwrap_or_default().to_owned()
        } else if let Some(v) = url
            .query_pairs()
            .find(|(k, _)| k == "v")
            .map(|(_, v)| v.into_owned())
        {
            v
        } else {
            let mut partes = url.path().split('/').skip(1);
            match (partes.next(), partes.next()) {
                (Some("shorts" | "live" | "embed"), Some(id)) => id.to_owned(),
                _ => String::new(),
            }
        };
        return id_valido(&id).then_some(("youtube", id));
    }
    if host == "open.spotify.com" {
        let mut partes: Vec<&str> = url.path().split('/').skip(1).collect();
        if partes.first().is_some_and(|p| {
            p.len() == 7 && p.starts_with("intl-") && p[5..].bytes().all(|b| b.is_ascii_lowercase())
        }) {
            partes.remove(0);
        }
        if let [tipo, id, ..] = partes.as_slice()
            && ["track", "album", "playlist", "episode", "show"].contains(tipo)
            && id.len() >= 22
            && id[..22].bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Some(("spotify", format!("{tipo}/{}", &id[..22])));
        }
    }
    None
}

fn cortar(v: Option<&Value>, n: usize) -> String {
    let t = match v {
        None | Some(Value::Null) => String::new(),
        Some(x) => texto_js(x),
    };
    let unidades: Vec<u16> = t.trim().encode_utf16().take(n).collect();
    String::from_utf16_lossy(&unidades)
}

/// `lerVideo`: o link do YouTube ou o identificador já guardado.
fn ler_video(v: Option<&Value>, onde: &str) -> Result<String, String> {
    let link = cortar(v, 300);
    if link.is_empty() {
        return Ok(String::new());
    }
    if link.len() == 11
        && link
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Ok(link);
    }
    match analisar_musica(&link) {
        Some(("youtube", r)) => Ok(r),
        _ => Err(format!("{onde} precisa ser um link do YouTube.")),
    }
}

fn numero(v: Option<&Value>) -> f64 {
    super::interacao::numero_js(v).unwrap_or(f64::NAN)
}

/// `validarTeste`: o teste limpo, como fica gravado.
pub fn validar_teste(e: &Value) -> Result<Document, String> {
    let video = ler_video(e.get("video"), "O vídeo")?;
    let nota = numero(e.get("notaMinima")).round();
    if !nota.is_finite() || !(1.0..=100.0).contains(&nota) {
        return Err("A nota mínima deve ficar entre 1 e 100.".into());
    }
    let mut perguntas = Vec::new();
    let mut ids = HashSet::new();
    let brutas = e
        .get("perguntas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (i, p) in brutas.iter().take(MAX_PERGUNTAS).enumerate() {
        let n = i + 1;
        let enunciado = cortar(p.get("texto"), 300);
        if enunciado.is_empty() {
            return Err(format!("A pergunta {n} está sem texto."));
        }
        let opcoes_brutas: Vec<String> = p
            .get("opcoes")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .take(MAX_OPCOES)
                    .map(|o| cortar(Some(o), 200))
                    .collect()
            })
            .unwrap_or_default();
        let certa = numero(p.get("correta"));
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "índice pequeno"
        )]
        let certa = (certa.fract() == 0.0 && certa >= 0.0)
            .then(|| opcoes_brutas.get(certa as usize).cloned())
            .flatten()
            .filter(|c| !c.is_empty());
        let opcoes: Vec<String> = opcoes_brutas
            .into_iter()
            .filter(|o| !o.is_empty())
            .collect();
        if opcoes.len() < 2 {
            return Err(format!(
                "A pergunta {n} precisa de pelo menos duas alternativas."
            ));
        }
        let Some(certa) = certa else {
            return Err(format!("Marque a alternativa certa da pergunta {n}."));
        };
        if opcoes.iter().collect::<HashSet<_>>().len() != opcoes.len() {
            return Err(format!("A pergunta {n} tem alternativas repetidas."));
        }
        let id_dado = match p.get("id") {
            Some(v) => texto_js(v),
            None => String::new(),
        };
        let id = if id_dado.len() == 8
            && id_dado
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            id_dado
        } else {
            let b: [u8; 4] = rand::random();
            b.iter().map(|x| format!("{x:02x}")).collect()
        };
        ids.insert(id.clone());
        let correta =
            i64::try_from(opcoes.iter().position(|o| *o == certa).unwrap_or(0)).unwrap_or(0);
        perguntas.push(doc! {
            "id": id, "texto": enunciado, "video": ler_video(p.get("video"), &format!("O vídeo da pergunta {n}"))?,
            "opcoes": opcoes, "correta": correta,
        });
    }
    if perguntas.is_empty() {
        return Err("Adicione pelo menos uma pergunta.".into());
    }
    if ids.len() != perguntas.len() {
        return Err(
            "Há perguntas com o mesmo identificador; recarregue a página e tente de novo.".into(),
        );
    }
    let titulo = cortar(e.get("titulo"), 80);
    if titulo.is_empty() {
        return Err("Dê um título ao teste.".into());
    }
    let validade = numero(e.get("validadeDias"));
    let validade = if validade.is_nan() {
        0.0
    } else {
        validade.round()
    };
    if !(0.0..=730.0).contains(&validade) {
        return Err("A validade deve ficar entre 0 (não vence) e 730 dias.".into());
    }
    #[allow(clippy::cast_possible_truncation, reason = "conferido acima")]
    Ok(doc! {
        "titulo": titulo, "instrucoes": cortar(e.get("instrucoes"), 600), "video": video, "notaMinima": nota as i64,
        "ativo": e.get("ativo") != Some(&Value::Bool(false)), "obrigatorio": e.get("obrigatorio") == Some(&Value::Bool(true)),
        "validadeDias": validade as i64, "perguntas": perguntas,
    })
}

fn num(d: &Document, c: &str) -> i64 {
    match d.get(c) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(clippy::cast_possible_truncation, reason = "números do teste")]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

fn perguntas(t: &Document) -> Vec<Document> {
    t.get_array("perguntas")
        .map(|l| l.iter().filter_map(|b| b.as_document().cloned()).collect())
        .unwrap_or_default()
}

/// `corrigir`: (acertos, total, erradas, aprovado).
pub fn corrigir(t: &Document, respostas: &Value) -> (i64, i64, Vec<String>, bool) {
    let ps = perguntas(t);
    let erradas: Vec<String> = ps
        .iter()
        .filter(|p| {
            #[allow(clippy::cast_precision_loss, reason = "índice pequeno")]
            let certa = num(p, "correta") as f64;
            super::interacao::numero_js(respostas.get(texto(p, "id"))) != Some(certa)
        })
        .map(|p| texto(p, "id"))
        .collect();
    let total = i64::try_from(ps.len()).unwrap_or(0);
    let acertos = total - i64::try_from(erradas.len()).unwrap_or(0);
    #[allow(clippy::cast_precision_loss, reason = "contagens pequenas")]
    let aprovado =
        total > 0 && (acertos as f64 / total as f64) * 100.0 >= num(t, "notaMinima") as f64;
    (acertos, total, erradas, aprovado)
}

fn em(d: &Document) -> i64 {
    d.get_datetime("em")
        .map(|x| x.timestamp_millis())
        .unwrap_or(0)
}

fn resumo(r: Option<&Document>) -> Value {
    r.map_or(Value::Null, |r| {
        json!({ "acertos": campo(r, "acertos"), "total": campo(r, "total"), "aprovado": campo(r, "aprovado"), "erradas": campo(r, "erradas"), "em": campo(r, "em") })
    })
}

fn situacao(t: &Document, r: Option<&Document>) -> (String, Value) {
    let (s, vence) = situacao_no_teste(
        num(t, "validadeDias"),
        r.map(|r| (r.get_bool("aprovado").unwrap_or(false), em(r))),
        comum::agora_ms(),
    );
    (
        s.to_owned(),
        vence.map_or(Value::Null, |v| json!(super::data_iso(v))),
    )
}

fn com_situacao(mut v: Value, t: &Document, r: Option<&Document>) -> Value {
    let (s, vence) = situacao(t, r);
    v["situacao"] = json!(s);
    v["venceEm"] = vence;
    v
}

/// `ultimasPorPessoa`: última tentativa de cada pessoa (respostas mais novas primeiro).
fn ultimas_por_pessoa(respostas: &[&Document]) -> Vec<(Document, u64)> {
    let mut lista: Vec<(Document, u64)> = Vec::new();
    for r in respostas {
        let u = texto(r, "usuarioId");
        match lista.iter_mut().find(|(d, _)| texto(d, "usuarioId") == u) {
            Some(x) => x.1 += 1,
            None => lista.push(((*r).clone(), 1)),
        }
    }
    lista
}

fn teste_da_resposta(r: &Document, mais_antigo: Option<&str>) -> String {
    let t = texto(r, "testeId");
    if t.is_empty() {
        mais_antigo.unwrap_or_default().to_owned()
    } else {
        t
    }
}

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Vec<Document> {
    let Ok(mut c) = c else { return Vec::new() };
    let mut v = Vec::new();
    while let Some(Ok(d)) = c.next().await {
        v.push(d);
    }
    v
}

struct Cols {
    testes: mongodb::Collection<Document>,
    respostas: mongodb::Collection<Document>,
}

fn cols(site: &SiteEstado) -> Res<Cols> {
    Ok(Cols {
        testes: site
            .dados
            .banco
            .secundaria("testestaffs")
            .ok_or_else(ErroHttp::interno)?,
        respostas: site
            .dados
            .banco
            .secundaria("testerespostas")
            .ok_or_else(ErroHttp::interno)?,
    })
}

static INDICE_ANTIGO: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

/// `removerIndiceAntigo`: o índice único antigo de `guildId` (um teste por servidor).
async fn remover_indice_antigo(c: &Cols) {
    let _ = INDICE_ANTIGO
        .get_or_try_init(|| async {
            let indices = coletar_indices(&c.testes).await.ok_or(())?;
            if indices
                .iter()
                .any(|i| texto(i, "name") == "guildId_1" && i.get_bool("unique") == Ok(true))
            {
                c.testes.drop_index("guildId_1").await.map_err(|_| ())?;
                c.testes
                    .create_index(
                        mongodb::IndexModel::builder()
                            .keys(doc! { "guildId": 1 })
                            .build(),
                    )
                    .await
                    .map_err(|_| ())?;
            }
            Ok::<_, ()>(())
        })
        .await;
}

async fn coletar_indices(col: &mongodb::Collection<Document>) -> Option<Vec<Document>> {
    let mut c = col.list_indexes().await.ok()?;
    let mut v = Vec::new();
    while let Some(Ok(i)) = c.next().await {
        let mut d =
            doc! { "name": i.options.as_ref().and_then(|o| o.name.clone()).unwrap_or_default() };
        d.insert(
            "unique",
            i.options.as_ref().and_then(|o| o.unique).unwrap_or(false),
        );
        v.push(d);
    }
    Some(v)
}

async fn exigir(
    site: &SiteEstado,
    u: &Usuario,
    guild: &str,
    responsavel: bool,
) -> Res<(acesso::Acesso, Cols)> {
    let a = acesso::acesso_ao_servidor(site, user_id(u), guild)
        .await?
        .filter(|a| {
            if responsavel {
                a.papeis.responsavel
            } else {
                a.papeis.staff
            }
        })
        .ok_or_else(|| {
            ErroHttp::novo(
                403,
                if responsavel {
                    "Só o responsável pode editar os testes."
                } else {
                    "Os testes são só para a staff."
                },
            )
        })?;
    let c = cols(site)?;
    remover_indice_antigo(&c).await;
    Ok((a, c))
}

async fn testes_do_servidor(c: &Cols, guild: &str) -> Vec<Document> {
    coletar(
        c.testes
            .find(doc! { "guildId": guild })
            .sort(doc! { "criadoEm": 1, "_id": 1 })
            .await,
    )
    .await
}

async fn teste_do_servidor(c: &Cols, guild: &str, id: &str) -> Res<Document> {
    let nao = || ErroHttp::novo(404, "Teste não encontrado.");
    let oid = comum::objeto_id(id).ok_or_else(nao)?;
    c.testes
        .find_one(doc! { "_id": oid, "guildId": guild })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)
}

async fn mais_antigo(c: &Cols, guild: &str) -> Option<String> {
    c.testes
        .find_one(doc! { "guildId": guild })
        .sort(doc! { "criadoEm": 1, "_id": 1 })
        .projection(doc! { "_id": 1 })
        .await
        .ok()
        .flatten()
        .map(|d| id_de(&d))
}

/// `avisarTesteNovo`: notificação do navegador para a staff.
fn avisar_teste_novo(
    site: &SiteEstado,
    a: &acesso::Acesso,
    id: String,
    titulo: String,
    obrigatorio: bool,
) {
    let cargos: Vec<u64> = [
        a.config.cargos.administrador,
        a.config.cargos.responsavel_admin,
    ]
    .into_iter()
    .flatten()
    .filter(|c| *c != 0)
    .collect();
    let Some(g) = site
        .cache
        .guild(serenity::GuildId::new(a.guild_id))
        .map(|g| (g.name.clone(), g.members.clone()))
    else {
        return;
    };
    let staff: Vec<String> =
        g.1.values()
            .filter(|m| m.roles.iter().any(|r| cargos.contains(&r.get())))
            .map(|m| m.user.id.to_string())
            .collect();
    let dados = site.dados;
    tokio::spawn(async move {
        push::enviar_push(
            dados,
            &staff,
            if obrigatorio {
                "Teste obrigatório para a staff"
            } else {
                "Teste novo para a staff"
            },
            &format!("{titulo} ({})", g.0),
            &format!("/#/teste/{id}"),
            &format!("teste-{id}"),
        )
        .await;
    });
}

fn guild_q(q: &HashMap<String, String>) -> &str {
    q.get("guildId").map_or("", String::as_str)
}

async fn admin_lista(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, c) = exigir(&site, &u, guild_q(&q), true).await?;
    let g = a.guild_id.to_string();
    let testes = testes_do_servidor(&c, &g).await;
    let respostas = coletar(
        c.respostas
            .find(doc! { "guildId": &g })
            .sort(doc! { "em": -1 })
            .limit(2000)
            .projection(doc! { "testeId": 1, "usuarioId": 1, "aprovado": 1, "em": 1, "acertos": 1, "total": 1, "erradas": 1 })
            .await,
    )
    .await;
    let antigo = testes.first().map(id_de);
    Ok(Json(json!({
        "limite": MAX_TESTES,
        "testes": testes.iter().map(|t| {
            let id = id_de(t);
            let dele: Vec<&Document> = respostas.iter().filter(|r| teste_da_resposta(r, antigo.as_deref()) == id).collect();
            let ultimas = ultimas_por_pessoa(&dele);
            let ps = perguntas(t);
            let conta = |s: &str| ultimas.iter().filter(|(r, _)| situacao(t, Some(r)).0 == s).count();
            json!({
                "id": id, "titulo": campo(t, "titulo"), "ativo": t.get_bool("ativo") != Ok(false),
                "obrigatorio": t.get_bool("obrigatorio").unwrap_or(false), "validadeDias": num(t, "validadeDias"),
                "perguntas": ps.len(),
                "comVideo": ps.iter().filter(|p| !texto(p, "video").is_empty()).count() + usize::from(!texto(t, "video").is_empty()),
                "notaMinima": campo(t, "notaMinima"), "responderam": ultimas.len(),
                "aprovados": conta("aprovado"), "vencidos": conta("vencido"), "atualizadoEm": campo(t, "atualizadoEm")
            })
        }).collect::<Vec<_>>()
    })))
}

fn filtro_respostas(g: &str, id: &str, antigo: bool, usuario: Option<&str>) -> Document {
    let mut ou = vec![doc! { "testeId": id }];
    if antigo {
        ou.push(doc! { "testeId": Bson::Null });
    }
    let mut f = doc! { "guildId": g, "$or": ou };
    if let Some(u) = usuario {
        f.insert("usuarioId", u);
    }
    f
}

async fn admin_um(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, c) = exigir(&site, &u, guild_q(&q), true).await?;
    let g = a.guild_id.to_string();
    let t = teste_do_servidor(&c, &g, &id).await?;
    let tid = id_de(&t);
    let antigo = mais_antigo(&c, &g).await.as_deref() == Some(tid.as_str());
    let respostas = coletar(
        c.respostas
            .find(filtro_respostas(&g, &tid, antigo, None))
            .sort(doc! { "em": -1 })
            .limit(500)
            .await,
    )
    .await;
    let refs: Vec<&Document> = respostas.iter().collect();
    let ultimas = ultimas_por_pessoa(&refs);
    let ids: Vec<String> = ultimas.iter().map(|(r, _)| texto(r, "usuarioId")).collect();
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    Ok(Json(json!({
        "teste": {
            "id": tid, "titulo": campo(&t, "titulo"), "instrucoes": campo(&t, "instrucoes"), "video": campo(&t, "video"),
            "notaMinima": campo(&t, "notaMinima"), "ativo": t.get_bool("ativo") != Ok(false),
            "obrigatorio": t.get_bool("obrigatorio").unwrap_or(false), "validadeDias": num(&t, "validadeDias"),
            "perguntas": campo(&t, "perguntas")
        },
        "resultados": ultimas.iter().map(|(r, n)| {
            let mut v = resumo(Some(r));
            v["usuarioId"] = campo(r, "usuarioId");
            v["tentativas"] = json!(n);
            com_situacao(v, &t, Some(r))
        }).collect::<Vec<_>>(),
        "pessoas": pessoas
    })))
}

async fn admin_salvar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let (a, c) = exigir(
        &site,
        &u,
        &texto_js(corpo.get("guildId").unwrap_or(&Value::Null)),
        true,
    )
    .await?;
    let g = a.guild_id.to_string();
    let mut t = validar_teste(corpo.get("teste").unwrap_or(&Value::Null))
        .map_err(|e| ErroHttp::novo(400, e))?;
    let ativo = t.get_bool("ativo").unwrap_or(true);
    let (titulo, obrigatorio) = (
        texto(&t, "titulo"),
        t.get_bool("obrigatorio").unwrap_or(false),
    );
    t.insert("atualizadoPor", &u.id);
    t.insert("atualizadoEm", DateTime::now());
    esquecer_pendencias(&g, None);
    let id = match corpo.get("id") {
        None | Some(Value::Null) => String::new(),
        Some(v) => texto_js(v),
    };
    if !id.is_empty() && id != "0" && id != "false" {
        let anterior = teste_do_servidor(&c, &g, &id).await?;
        c.testes
            .update_one(
                doc! { "_id": anterior.get("_id").cloned().unwrap_or(Bson::Null), "guildId": &g },
                doc! { "$set": t },
            )
            .await
            .map_err(ErroHttp::de)?;
        if ativo && anterior.get_bool("ativo") == Ok(false) {
            avisar_teste_novo(&site, &a, id.clone(), titulo, obrigatorio);
        }
        return Ok((
            StatusCode::OK,
            Json(
                json!({ "ok": true, "id": id, "mensagem": if ativo { "Teste salvo. A staff já pode responder." } else { "Teste salvo como rascunho. A staff ainda não vê." } }),
            ),
        ));
    }
    if c.testes
        .count_documents(doc! { "guildId": &g })
        .await
        .map_err(ErroHttp::de)?
        >= MAX_TESTES
    {
        return Err(ErroHttp::novo(
            400,
            format!("Cada servidor pode ter até {MAX_TESTES} testes. Apague um para criar outro."),
        ));
    }
    let novo_id = ObjectId::new();
    t.insert("_id", novo_id);
    t.insert("guildId", &g);
    t.insert("criadoEm", DateTime::now());
    t.insert("__v", 0);
    c.testes
        .insert_one(crate::retencao::marcado(t, "testestaffs"))
        .await
        .map_err(ErroHttp::de)?;
    if ativo {
        avisar_teste_novo(&site, &a, novo_id.to_hex(), titulo, obrigatorio);
    }
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "ok": true, "id": novo_id.to_hex(), "mensagem": if ativo { "Teste criado. A staff já pode responder." } else { "Teste criado como rascunho. A staff ainda não vê." } }),
        ),
    ))
}

async fn admin_apagar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, c) = exigir(&site, &u, guild_q(&q), true).await?;
    let g = a.guild_id.to_string();
    let t = teste_do_servidor(&c, &g, &id).await?;
    c.testes
        .delete_one(doc! { "_id": t.get("_id").cloned().unwrap_or(Bson::Null) })
        .await
        .map_err(ErroHttp::de)?;
    esquecer_pendencias(&g, None);
    c.respostas
        .delete_many(doc! { "guildId": &g, "testeId": id_de(&t) })
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(
        json!({ "ok": true, "mensagem": format!("Teste \"{}\" apagado, com os resultados dele.", texto(&t, "titulo")) }),
    ))
}

async fn lista(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, c) = exigir(&site, &u, guild_q(&q), false).await?;
    let g = a.guild_id.to_string();
    let todos = testes_do_servidor(&c, &g).await;
    let antigo = todos.first().map(id_de);
    let minhas = coletar(
        c.respostas
            .find(doc! { "guildId": &g, "usuarioId": &u.id })
            .sort(doc! { "em": -1 })
            .limit(300)
            .await,
    )
    .await;
    Ok(Json(json!({
        "testes": todos.iter().filter(|t| t.get_bool("ativo") != Ok(false) && !perguntas(t).is_empty()).map(|t| {
            let id = id_de(t);
            let ultima = minhas.iter().find(|r| teste_da_resposta(r, antigo.as_deref()) == id);
            let ps = perguntas(t);
            com_situacao(json!({
                "id": id, "titulo": campo(t, "titulo"), "instrucoes": campo(t, "instrucoes"), "perguntas": ps.len(),
                "comVideo": !texto(t, "video").is_empty() || ps.iter().any(|p| !texto(p, "video").is_empty()),
                "notaMinima": campo(t, "notaMinima"), "obrigatorio": t.get_bool("obrigatorio").unwrap_or(false),
                "validadeDias": num(t, "validadeDias"), "ultima": resumo(ultima)
            }), t, ultima)
        }).collect::<Vec<_>>()
    })))
}

async fn pendentes(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, _) = exigir(&site, &u, guild_q(&q), false).await?;
    let (total, obrigatorios) = pendencias_de_teste(site.dados, &a.guild_id.to_string(), &u.id)
        .await
        .map_err(ErroHttp::de)?;
    Ok(Json(
        json!({ "total": total, "obrigatorios": obrigatorios.len() }),
    ))
}

async fn um(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (a, c) = exigir(&site, &u, guild_q(&q), false).await?;
    let g = a.guild_id.to_string();
    let t = teste_do_servidor(&c, &g, &id).await?;
    if t.get_bool("ativo") == Ok(false) && !a.papeis.responsavel {
        return Err(ErroHttp::novo(404, "Teste não encontrado."));
    }
    let tid = id_de(&t);
    let antigo = mais_antigo(&c, &g).await.as_deref() == Some(tid.as_str());
    let ultima = c
        .respostas
        .find_one(filtro_respostas(&g, &tid, antigo, Some(&u.id)))
        .sort(doc! { "em": -1 })
        .await
        .ok()
        .flatten();
    Ok(Json(com_situacao(
        json!({
            "id": tid, "titulo": campo(&t, "titulo"), "instrucoes": campo(&t, "instrucoes"), "video": campo(&t, "video"),
            "notaMinima": campo(&t, "notaMinima"), "obrigatorio": t.get_bool("obrigatorio").unwrap_or(false),
            "validadeDias": num(&t, "validadeDias"),
            "perguntas": perguntas(&t).iter().map(|p| json!({ "id": campo(p, "id"), "texto": campo(p, "texto"), "video": texto(p, "video"), "opcoes": campo(p, "opcoes") })).collect::<Vec<_>>(),
            "ultima": resumo(ultima.as_ref())
        }),
        &t,
        ultima.as_ref(),
    )))
}

async fn responder(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let (a, c) = exigir(
        &site,
        &u,
        &texto_js(corpo.get("guildId").unwrap_or(&Value::Null)),
        false,
    )
    .await?;
    let g = a.guild_id.to_string();
    let t = teste_do_servidor(&c, &g, &id).await?;
    if t.get_bool("ativo") == Ok(false) && !a.papeis.responsavel {
        return Err(ErroHttp::novo(404, "Teste não encontrado."));
    }
    let respostas = corpo
        .get("respostas")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let sem = perguntas(&t)
        .iter()
        .filter(|p| respostas.get(texto(p, "id")).is_none_or(Value::is_null))
        .count();
    if sem > 0 {
        return Err(ErroHttp::novo(
            400,
            format!(
                "Responda todas as perguntas. {}",
                if sem == 1 {
                    "Falta 1.".to_owned()
                } else {
                    format!("Faltam {sem}.")
                }
            ),
        ));
    }
    if !PODE_ENVIAR.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas tentativas em pouco tempo. Aguarde alguns minutos.",
        ));
    }
    let (acertos, total, erradas, aprovado) = corrigir(&t, &respostas);
    let salva = doc! {
        "guildId": &g, "testeId": id_de(&t), "usuarioId": &u.id, "acertos": acertos, "total": total,
        "aprovado": aprovado, "erradas": erradas, "em": DateTime::now(), "__v": 0,
    };
    c.respostas
        .insert_one(crate::retencao::marcado(salva.clone(), "testerespostas"))
        .await
        .map_err(ErroHttp::de)?;
    esquecer_pendencias(&g, Some(&u.id));
    Ok((
        StatusCode::CREATED,
        Json(com_situacao(
            json!({ "ok": true, "resultado": resumo(Some(&salva)) }),
            &t,
            Some(&salva),
        )),
    ))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route(
            "/teste/admin",
            get(admin_lista)
                .post(admin_salvar)
                .layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/teste/admin/{id}", get(admin_um).delete(admin_apagar))
        .route("/teste", get(lista))
        .route("/teste/pendentes", get(pendentes))
        .route("/teste/{id}", get(um))
        .route(
            "/teste/{id}/respostas",
            post(responder).layer(DefaultBodyLimit::max(16 * 1024)),
        )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn musica_validacao_e_correcao() {
        assert_eq!(
            analisar_musica("https://youtu.be/dQw4w9WgXcQ"),
            Some(("youtube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            analisar_musica("https://m.youtube.com/watch?v=dQw4w9WgXcQ&t=1"),
            Some(("youtube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            analisar_musica("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            Some(("youtube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            analisar_musica("https://open.spotify.com/intl-pt/track/4uLU6hMCjMI75M1A2tKUQC?si=x"),
            Some(("spotify", "track/4uLU6hMCjMI75M1A2tKUQC".into()))
        );
        assert_eq!(
            analisar_musica("https://evil.com/watch?v=dQw4w9WgXcQ"),
            None
        );

        let e = json!({ "titulo": "T", "notaMinima": "70", "perguntas": [
            { "id": "abcd1234", "texto": "P1", "opcoes": ["a", "", "b"], "correta": 2 },
            { "texto": "P2", "opcoes": ["x", "y"], "correta": 0, "video": "dQw4w9WgXcQ" }
        ]});
        let t = validar_teste(&e).expect("válido");
        let ps = perguntas(&t);
        assert_eq!(num(&ps[0], "correta"), 1);
        assert_eq!(texto(&ps[1], "id").len(), 8);
        assert_eq!(texto(&ps[1], "video"), "dQw4w9WgXcQ");
        assert!(t.get_bool("ativo").unwrap_or(false));
        assert_eq!(
            validar_teste(&json!({ "titulo": "T", "notaMinima": 0 })),
            Err("A nota mínima deve ficar entre 1 e 100.".into())
        );
        assert_eq!(
            validar_teste(
                &json!({ "titulo": "T", "notaMinima": 50, "perguntas": [{ "texto": "a", "opcoes": ["x", "x"], "correta": 0 }] })
            ),
            Err("A pergunta 1 tem alternativas repetidas.".into())
        );
        let id2 = texto(&ps[1], "id");
        let r = corrigir(&t, &json!({ "abcd1234": 1, id2.clone(): "1" }));
        assert_eq!((r.0, r.1, r.3), (1, 2, false));
        assert_eq!(r.2, vec![id2]);
    }
}
