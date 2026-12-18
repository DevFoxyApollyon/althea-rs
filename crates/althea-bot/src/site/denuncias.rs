//! Porta de `site/rotas.js` (contexto), `site/rotas/denuncias.js` e
//! `site/rotas/identificacao.js`: listas, caso, anexos, mensagens, arquivos, abertura,
//! avaliação, Ao vivo e o tempo real (SSE).

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use althea_mongo::bson::{Bson, Document, Regex as BsonRegex, doc};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization as _;

use super::acesso::{self, Acesso};
use super::comum::{self, campo, id_de, texto};
use super::eventos::{self, Evento};
use super::protecao::Limitador;
use super::{CorpoJson, ErroHttp, SERVIDOR_OCULTO, SiteEstado, Usuario, categorias};

type Res<T> = Result<T, ErroHttp>;

// ---------- contexto das rotas (site/rotas.js) ----------

/// O Discord do bot, para as rotas que publicam ou consultam (guardado no Ready).
pub static CONTEXTO: OnceLock<serenity::Context> = OnceLock::new();

pub fn discord() -> Res<&'static serenity::Context> {
    CONTEXTO
        .get()
        .ok_or_else(|| ErroHttp::novo(503, "O bot ainda está ligando. Tente de novo em instantes."))
}

pub struct Limites {
    pub escrever: Limitador,
    pub arquivo: Limitador,
    pub abrir: Limitador,
    pub finalizar: Limitador,
}

pub static LIMITES: LazyLock<Limites> = LazyLock::new(|| Limites {
    escrever: Limitador::new(20, 60 * 1000),
    arquivo: Limitador::new(10, 5 * 60 * 1000),
    abrir: Limitador::new(5, 10 * 60 * 1000),
    finalizar: Limitador::new(3, 60 * 1000),
});

pub fn pode_escrever(user: &str) -> bool {
    LIMITES.escrever.pode(user, comum::agora_ms())
}

pub fn user_id(u: &Usuario) -> u64 {
    u.id.parse().unwrap_or(0)
}

const STATUS_EM_ANDAMENTO: [&str; 3] = ["pendente", "reivindicacao", "analise"];
const STATUS_VISIVEIS: [&str; 5] = ["pendente", "reivindicacao", "analise", "aceita", "recusada"];
const JANELA_MS: i64 = 45 * 24 * 60 * 60 * 1000;

fn ids_do_acusado(acusado: &str) -> Vec<String> {
    acusado
        .split('+')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn lista_de(d: &Document, nome: &str) -> Vec<String> {
    d.get_array(nome)
        .map(|l| {
            l.iter()
                .filter_map(|b| b.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `faltaIdentificar`: ainda há acusado sem conta do Discord ligada?
pub fn falta_identificar(d: &Document) -> bool {
    let identificados: HashSet<String> = lista_de(d, "acusadoUserIds").into_iter().collect();
    identificados.len() < ids_do_acusado(&texto(d, "acusado")).len()
}

/// `carregarDenuncia`: a denúncia e se quem pediu pode vê-la (404 também sem acesso).
pub async fn carregar_denuncia(
    site: &SiteEstado,
    usuario: &Usuario,
    id: &str,
) -> Res<(Document, Acesso, &'static str)> {
    let nao = || ErroHttp::novo(404, "Denúncia não encontrada.");
    let oid = comum::objeto_id(id).ok_or_else(nao)?;
    let d = site
        .dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": oid })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let a = acesso::acesso_ao_servidor(site, user_id(usuario), &texto(&d, "guildId"))
        .await?
        .ok_or_else(nao)?;
    let relacao = acesso::relacao_com_denuncia(&d, &usuario.id, &a.papeis).or_else(|| {
        let restrito = d.get_bool("restritoParticipacao").unwrap_or(false);
        (!restrito || falta_identificar(&d)).then_some("participante")
    });
    let relacao = relacao.ok_or_else(nao)?;
    Ok((d, a, relacao))
}

/// `buscarTopico`.
pub async fn buscar_topico(d: &Document) -> Res<serenity::GuildChannel> {
    let ctx = discord()?;
    let some = texto(d, "threadId").parse::<u64>().ok();
    let canal = match some {
        Some(t) => serenity::ChannelId::new(t).to_channel(ctx).await.ok(),
        None => None,
    };
    match canal {
        Some(serenity::Channel::Guild(g)) => Ok(g),
        _ => Err(ErroHttp::novo(
            410,
            "O tópico desta denúncia não está mais disponível no Discord.",
        )),
    }
}

// ---------- filtros ----------

const STATUS_DO_FILTRO: &[(&str, &[&str])] = &[
    ("andamento", &["pendente", "reivindicacao", "analise"]),
    ("pendente", &["pendente"]),
    ("reivindicacao", &["reivindicacao"]),
    ("analise", &["analise"]),
    ("aceita", &["aceita"]),
    ("recusada", &["recusada"]),
    ("finalizada", &["finalizada"]),
];

/// `filtroDaListaAdmin`.
pub fn filtro_da_lista_admin(guild: &str, q: &HashMap<String, String>) -> Document {
    let mut f = doc! { "guildId": guild };
    if let Some((_, s)) = STATUS_DO_FILTRO
        .iter()
        .find(|(n, _)| Some(*n) == q.get("status").map(String::as_str))
    {
        f.insert("status", doc! { "$in": s.to_vec() });
    }
    if let Some(p) = q.get("plataforma").filter(|p| *p == "PC" || *p == "Mobile") {
        f.insert("platform", p.as_str());
    }
    f
}

fn sem_acento(t: &str) -> String {
    t.to_lowercase()
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

/// `bateComABusca`: cada palavra precisa aparecer em algum lugar da denúncia.
pub fn bate_com_a_busca(d: &Document, categoria: &str, termo: &str) -> bool {
    let palavras: Vec<String> = sem_acento(termo)
        .replace('#', " ")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if palavras.is_empty() {
        return true;
    }
    let id = id_de(d);
    let fim_id: String = id
        .chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut partes = vec![
        texto(d, "acusado"),
        texto(d, "denunciante"),
        texto(d, "motivo"),
        categoria.to_owned(),
        fim_id,
        texto(d, "criadoPor"),
        texto(d, "claimedBy"),
    ];
    partes.extend(lista_de(d, "acusadoUserIds"));
    let texto_busca = sem_acento(
        &partes
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" \n "),
    );
    let compacto: String = texto_busca
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '\n')
        .collect();
    palavras.iter().all(|p| {
        let limpa: String = p
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            .collect();
        texto_busca.contains(p.as_str()) || (limpa.len() > 1 && compacto.contains(&limpa))
    })
}

/// `ehResumoDaDenuncia`.
pub fn eh_resumo_da_denuncia(t: &str) -> bool {
    [
        "**Denunciante**:",
        "**Acusado**:",
        "**Motivo**:",
        "**Prova(s)**:",
    ]
    .iter()
    .filter(|c| t.contains(*c))
    .count()
        >= 2
}

static RENOMEOU_TOPICO: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(?:(?:📌|❌|✅|🔎)\s*[│|]\s*)?Denúncia: [^\n]*$").expect("regex")
});

// ---------- /eu ----------

fn icone_da_guild(site: &SiteEstado, g: u64, tamanho: u32) -> Value {
    site.cache
        .guild(serenity::GuildId::new(g))
        .and_then(|gu| gu.icon_url())
        .map_or(Value::Null, |u| json!(format!("{u}?size={tamanho}")))
}

fn nome_da_guild(site: &SiteEstado, g: u64) -> String {
    site.cache
        .guild(serenity::GuildId::new(g))
        .map(|gu| gu.name.clone())
        .unwrap_or_else(|| "Servidor".into())
}

async fn eu(State(site): State<SiteEstado>, Extension(u): Extension<Usuario>) -> Res<Json<Value>> {
    let servidores = acesso::servidores_do_usuario(&site, user_id(&u)).await;
    let painel_ponte = super::acesso_admin::pode_abrir_painel(site.dados, user_id(&u)).await;
    let visao_admin = servidores
        .iter()
        .any(|a| a.papeis.responsavel && a.guild_id != SERVIDOR_OCULTO);
    let lista: Vec<Value> = servidores
        .iter()
        .map(|a| {
            let g = a.guild_id.to_string();
            let avatar = comum::avatar_no_servidor(&a.membro).replace("size=64", "size=128");
            json!({
                "id": g,
                "manutencao": a.config.manutencao_denuncia,
                "somenteLeitura": a.config.site_somente_leitura,
                "categorias": categorias::config_visivel(&g)["categorias"],
                "nome": nome_da_guild(&site, a.guild_id),
                "icone": icone_da_guild(&site, a.guild_id, 64),
                "limiteUploadMb": comum::limite_de_upload_bytes(&site, a.guild_id) / 1024 / 1024,
                "apelido": comum::nome_no_servidor(&a.membro),
                "avatar": avatar,
                "papeis": a.papeis,
            })
        })
        .collect();
    Ok(Json(json!({
        "usuario": { "id": u.id, "nome": u.nome, "avatar": u.avatar },
        "painelPonte": painel_ponte,
        "visaoAdmin": visao_admin,
        "servidores": lista,
    })))
}

// ---------- /denuncias ----------

async fn coletar(c: mongodb::error::Result<mongodb::Cursor<Document>>) -> Res<Vec<Document>> {
    let mut c = c.map_err(ErroHttp::de)?;
    let mut v = Vec::new();
    while let Some(d) = c.next().await {
        v.push(d.map_err(ErroHttp::de)?);
    }
    Ok(v)
}

#[allow(clippy::too_many_lines, reason = "a rota do Node em ordem")]
async fn listar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let escopo = q.get("escopo").map(String::as_str).unwrap_or_default();
    let busca_da_staff = escopo == "busca";
    let admin = escopo == "admin" || busca_da_staff;
    let guild_q = q.get("guildId").cloned().unwrap_or_default();
    let col = site.dados.banco.denuncias();
    let mut fila = false;
    let mut nomes: HashMap<String, String> = HashMap::new();
    let (mut pagina, mut total, mut total_paginas, mut antigas_primeiro) =
        (1_i64, 0_u64, 1_i64, false);
    let filtro;
    if admin {
        let servidores = acesso::servidores_do_usuario(&site, user_id(&u)).await;
        let autorizados: Vec<&Acesso> = servidores
            .iter()
            .filter(|a| {
                (if busca_da_staff {
                    a.papeis.staff
                } else {
                    a.papeis.responsavel
                }) && a.guild_id != SERVIDOR_OCULTO
            })
            .collect();
        if autorizados.is_empty() {
            return Err(ErroHttp::novo(
                403,
                if busca_da_staff {
                    "A busca no servidor é restrita à staff."
                } else {
                    "A visão administrativa exige o cargo responsável em pelo menos um servidor."
                },
            ));
        }
        let escolhido = autorizados
            .iter()
            .find(|a| a.guild_id.to_string() == guild_q)
            .ok_or_else(|| {
                ErroHttp::novo(
                    403,
                    if busca_da_staff {
                        "Você não é da staff deste servidor."
                    } else {
                        "Você não tem o cargo responsável neste servidor."
                    },
                )
            })?;
        let g = escolhido.guild_id.to_string();
        nomes.insert(g.clone(), nome_da_guild(&site, escolhido.guild_id));
        let mut f = filtro_da_lista_admin(&g, &q);
        let categoria: String = q
            .get("categoria")
            .cloned()
            .unwrap_or_default()
            .chars()
            .take(40)
            .collect();
        let filtra_categoria = !categoria.is_empty() && categoria != "todas";
        let termo: String = q
            .get("busca")
            .cloned()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(80)
            .collect();
        if filtra_categoria || !termo.is_empty() {
            let candidatas = coletar(
                col.find(f.clone())
                    .projection(doc! { "acusado": 1, "denunciante": 1, "motivo": 1, "guildId": 1, "criadoPor": 1, "claimedBy": 1, "acusadoUserIds": 1 })
                    .await,
            )
            .await?;
            let achadas: Vec<Bson> = candidatas
                .iter()
                .filter(|d| {
                    let cat =
                        categorias::categoria_do_motivo(&texto(d, "motivo"), &texto(d, "guildId"));
                    (!filtra_categoria || cat == categoria) && bate_com_a_busca(d, &cat, &termo)
                })
                .filter_map(|d| d.get("_id").cloned())
                .collect();
            f = doc! { "_id": { "$in": achadas } };
        }
        antigas_primeiro = q.get("ordem").is_some_and(|o| o == "antigas");
        pagina = q
            .get("pagina")
            .and_then(|p| p.parse::<i64>().ok())
            .filter(|p| *p > 0)
            .unwrap_or(1);
        total = col.count_documents(f.clone()).await.map_err(ErroHttp::de)?;
        #[allow(clippy::cast_possible_wrap, reason = "contagem pequena")]
        let t = total as i64;
        total_paginas = ((t + comum::LIMITE_LISTA - 1) / comum::LIMITE_LISTA).max(1);
        pagina = pagina.min(total_paginas);
        filtro = f;
    } else {
        let a = acesso::acesso_ao_servidor(&site, user_id(&u), &guild_q)
            .await?
            .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
        fila = escopo == "fila";
        if fila && !a.papeis.staff {
            return Err(ErroHttp::novo(
                403,
                "A fila de denúncias é restrita à staff.",
            ));
        }
        let g = a.guild_id.to_string();
        filtro = if fila {
            doc! { "guildId": &g, "status": "pendente" }
        } else {
            let mut ou = vec![
                doc! { "criadoPor": &u.id },
                doc! { "acusadoUserIds": &u.id },
            ];
            if a.papeis.staff {
                ou.push(doc! { "claimedBy": &u.id });
            }
            doc! { "guildId": &g, "$or": ou }
        };
        nomes.insert(g, nome_da_guild(&site, a.guild_id));
    }
    let ordem = if fila || antigas_primeiro { 1 } else { -1 };
    let mut busca = col
        .find(filtro)
        .sort(doc! { "dataCriacao": ordem })
        .projection(doc! { "guildId": 1, "acusado": 1, "denunciante": 1, "motivo": 1, "platform": 1, "status": 1, "dataCriacao": 1, "updatedAt": 1, "claimedBy": 1, "claimedAt": 1, "criadoPor": 1, "acusadoUserIds": 1 });
    busca = if admin {
        #[allow(clippy::cast_sign_loss, reason = "página positiva")]
        let pular = ((pagina - 1) * comum::LIMITE_LISTA) as u64;
        busca.skip(pular).limit(comum::LIMITE_LISTA)
    } else {
        busca.limit(if fila {
            comum::LIMITE_LISTA * 3
        } else {
            comum::LIMITE_LISTA
        })
    };
    let mut denuncias = coletar(busca.await).await?;
    let data = |d: &Document, c: &str| d.get_datetime(c).map(|x| x.timestamp_millis()).unwrap_or(0);
    if fila {
        let peso = |d: &Document| {
            i32::from(
                categorias::prioridade_do_motivo(&texto(d, "motivo"), &texto(d, "guildId"))
                    != "alta",
            )
        };
        denuncias.sort_by_key(|d| (peso(d), data(d, "dataCriacao")));
        #[allow(
            clippy::cast_sign_loss,
            clippy::cast_possible_truncation,
            reason = "constante pequena"
        )]
        denuncias.truncate(comum::LIMITE_LISTA as usize);
    }
    // Data da última mensagem de cada caso.
    let mut ultimas: HashMap<String, i64> = HashMap::new();
    if let Some(msgs) = site.dados.banco.mensagens_das_denuncias() {
        let ids: Vec<Bson> = denuncias
            .iter()
            .filter_map(|d| d.get("_id").cloned())
            .collect();
        let etapas = vec![
            doc! { "$match": { "denunciaId": { "$in": ids } } },
            doc! { "$group": { "_id": "$denunciaId", "ultima": { "$max": "$dataCriacao" } } },
        ];
        if let Ok(mut c) = msgs.aggregate(etapas).await {
            while let Some(Ok(x)) = c.next().await {
                ultimas.insert(id_de(&x), data(&x, "ultima"));
            }
        }
    }
    let staff_falso = acesso::Papeis {
        staff: true,
        ..Default::default()
    };
    let itens: Vec<Value> = denuncias
        .iter()
        .map(|d| {
            let ultima = data(d, "dataCriacao")
                .max(data(d, "updatedAt"))
                .max(ultimas.get(&id_de(d)).copied().unwrap_or(0));
            let papeis = if fila || admin {
                staff_falso
            } else {
                acesso::Papeis::default()
            };
            let relacao = acesso::relacao_com_denuncia(d, &u.id, &papeis).unwrap_or("staff");
            let mut r = comum::resumo_da_denuncia(d, Some(relacao));
            r["ultimaAtividade"] = json!(super::data_iso(ultima));
            r["guildNome"] = json!(
                nomes
                    .get(&texto(d, "guildId"))
                    .cloned()
                    .unwrap_or_else(|| "Servidor".into())
            );
            r
        })
        .collect();
    let mut resposta = json!({ "denuncias": itens });
    if admin {
        resposta["pagina"] = json!(pagina);
        resposta["totalPaginas"] = json!(total_paginas);
        resposta["total"] = json!(total);
    }
    Ok(Json(resposta))
}

// ---------- /denuncias/:id ----------

#[allow(clippy::too_many_lines, reason = "a rota do Node em ordem")]
async fn caso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let (d, a, relacao) = carregar_denuncia(&site, &u, &id).await?;
    let escopo = q.get("escopo").map(String::as_str).unwrap_or_default();
    let guild = texto(&d, "guildId");
    if escopo == "admin" && (!a.papeis.responsavel || guild == SERVIDOR_OCULTO.to_string()) {
        return Err(ErroHttp::novo(404, "Denúncia não encontrada."));
    }
    comum::registrar_acesso(site.dados, &d, &u.id, relacao);
    let fila =
        escopo == "fila" || escopo == "admin" || (texto(&d, "claimedBy") == u.id && a.papeis.staff);
    if fila && !a.papeis.staff {
        return Err(ErroHttp::novo(
            403,
            "A fila de denúncias é restrita à staff.",
        ));
    }
    let did = d.get("_id").cloned().unwrap_or(Bson::Null);
    let novas = match site.dados.banco.mensagens_das_denuncias() {
        Some(c) => {
            coletar(
                c.find(doc! { "denunciaId": did.clone() })
                    .sort(doc! { "dataCriacao": 1 })
                    .await,
            )
            .await?
        }
        None => Vec::new(),
    };
    let ids_novas: HashSet<String> = novas.iter().map(|m| texto(m, "mensagemId")).collect();
    let mut todas: Vec<Document> = d
        .get_array("mensagens")
        .map(|l| l.iter().filter_map(Bson::as_document).cloned().collect())
        .unwrap_or_default();
    todas.retain(|m| !ids_novas.contains(&texto(m, "mensagemId")));
    todas.extend(novas);
    let data = |m: &Document, c: &str| m.get_datetime(c).map(|x| x.timestamp_millis()).unwrap_or(0);
    todas.sort_by_key(|m| data(m, "dataCriacao"));
    let bot_id = discord()
        .ok()
        .map(|c| c.cache.current_user().id.to_string())
        .unwrap_or_default();
    let mensagens: Vec<serde_json::Map<String, Value>> = todas
        .iter()
        .filter(|m| fila || m.get("apagadaEm").is_none_or(|v| matches!(v, Bson::Null)))
        .map(|m| {
            let mut s = comum::serializar_mensagem(m, &id, &bot_id);
            comum::atribuir_autoria_do_site(&mut s);
            s
        })
        .filter(|m| {
            let bot = m["doBot"] == true;
            let c = m["conteudo"].as_str().unwrap_or_default();
            !(bot
                && (c.starts_with(comum::ATALHO_DO_SITE)
                    || eh_resumo_da_denuncia(c)
                    || RENOMEOU_TOPICO.is_match(c)
                    || c.starts_with("🔒 **Denúncia de ")))
        })
        .filter(|m| {
            !m["conteudo"].as_str().unwrap_or_default().is_empty()
                || m["anexos"].as_array().is_some_and(|l| !l.is_empty())
                || m["embeds"].as_array().is_some_and(|l| !l.is_empty())
        })
        .collect();
    let mut citar = vec![texto(&d, "provas")];
    for m in &mensagens {
        citar.push(m["conteudo"].as_str().unwrap_or_default().to_owned());
        for e in m["embeds"].as_array().into_iter().flatten() {
            citar.push(format!(
                "{} {}",
                e["titulo"].as_str().unwrap_or_default(),
                e["descricao"].as_str().unwrap_or_default()
            ));
        }
    }
    let citados = comum::extrair_mencoes(&citar.join(" "));
    let acoes = coletar(
        site.dados
            .banco
            .principal("moderationactions")
            .find(doc! { "denunciaId": &id })
            .sort(doc! { "timestamp": 1 })
            .projection(doc! { "moderatorId": 1, "action": 1, "timestamp": 1 })
            .await,
    )
    .await?;
    let ultima_acao = |tipos: &[&str]| {
        acoes
            .iter()
            .rev()
            .find(|x| tipos.contains(&x.get_str("action").unwrap_or_default()))
            .cloned()
    };
    let analise = ultima_acao(&["analise"]);
    let decisao = comum::STATUS_DECIDIDOS
        .contains(&d.get_str("status").unwrap_or_default())
        .then(|| ultima_acao(&["aceita", "recusada"]))
        .flatten();
    let etapa = |x: &Option<Document>| {
        x.as_ref().map_or(
            Value::Null,
            |x| json!({ "em": campo(x, "timestamp"), "por": campo(x, "moderatorId") }),
        )
    };
    let reivindicada = if d.get("claimedAt").is_some_and(|v| !matches!(v, Bson::Null)) {
        let por = texto(&d, "claimedBy");
        json!({ "em": campo(&d, "claimedAt"), "por": if por.is_empty() { Value::Null } else { json!(por) } })
    } else {
        Value::Null
    };
    let etapas = json!({
        "aberta": { "em": campo(&d, "dataCriacao") },
        "reivindicada": reivindicada,
        "analise": etapa(&analise),
        "decisao": etapa(&decisao),
    });
    let (notas, historico_acusado, historico_jogo) = if fila {
        let notas = match site.dados.banco.secundaria("notainternas") {
            Some(c) => coletar(
                c.find(doc! { "denunciaId": did.clone() })
                    .sort(doc! { "criadaEm": 1 })
                    .await,
            )
            .await
            .unwrap_or_default(),
            None => Vec::new(),
        };
        (
            notas,
            comum::historico_do_acusado(site.dados, &d).await,
            comum::historico_no_jogo(site.dados, &d).await,
        )
    } else {
        (Vec::new(), Value::Null, Value::Null)
    };
    let acessos = if fila && a.papeis.responsavel {
        match site.dados.banco.secundaria("acessocasos") {
            Some(c) => coletar(
                c.find(doc! { "denunciaId": did.clone() })
                    .sort(doc! { "em": -1 })
                    .limit(15)
                    .projection(doc! { "usuarioId": 1, "relacao": 1, "em": 1 })
                    .await,
            )
            .await
            .unwrap_or_default(),
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let mut ids: Vec<String> = acessos.iter().map(|x| texto(x, "usuarioId")).collect();
    ids.extend(notas.iter().map(|n| texto(n, "autorId")));
    if fila {
        ids.extend(acoes.iter().map(|x| texto(x, "moderatorId")));
    } else {
        ids.extend(
            [&analise, &decisao]
                .into_iter()
                .flatten()
                .map(|x| texto(x, "moderatorId")),
        );
    }
    ids.push(texto(&d, "claimedBy"));
    ids.push(texto(&d, "criadoPor"));
    ids.extend(
        mensagens
            .iter()
            .map(|m| m["autorId"].as_str().unwrap_or_default().to_owned()),
    );
    ids.extend(citados.usuarios.iter().cloned());
    let pessoas = comum::resolver_pessoas(&site, a.guild_id, &ids).await;
    let responsavel = pessoas
        .get(&texto(&d, "claimedBy"))
        .map_or(Value::Null, |p| p["nome"].clone());
    let thread = texto(&d, "threadId");
    let link = if thread.is_empty() {
        format!(
            "https://discord.com/channels/{guild}/{}/{}",
            texto(&d, "channelId"),
            texto(&d, "messageId")
        )
    } else {
        format!("https://discord.com/channels/{guild}/{thread}")
    };
    let criado_por = texto(&d, "criadoPor");
    let parte = if criado_por == u.id {
        json!("denunciante")
    } else if lista_de(&d, "acusadoUserIds").contains(&u.id) {
        json!("acusado")
    } else {
        Value::Null
    };
    let opcional = |c: &str| {
        let v = campo(&d, c);
        if v.as_str() == Some("") {
            Value::Null
        } else {
            v
        }
    };
    let mut denuncia = comum::resumo_da_denuncia(&d, Some(relacao));
    denuncia["provas"] = campo(&d, "provas");
    denuncia["punicao"] = opcional("punicao");
    denuncia["motivoAceite"] = opcional("motivoAceite");
    denuncia["dataPunicao"] = opcional("dataPunicao");
    denuncia["responsavel"] = responsavel;
    denuncia["etapas"] = etapas;
    denuncia["linkDiscord"] = json!(link);
    denuncia["parte"] = parte;
    let enviada = d.get_bool("feedbackEnviado").unwrap_or(false);
    let decidida = comum::STATUS_DECIDIDOS.contains(&d.get_str("status").unwrap_or_default());
    let mut avaliacao = json!({
        "enviada": enviada,
        "podeAvaliar": criado_por == u.id && !enviada && decidida,
    });
    if enviada && (fila || criado_por == u.id) {
        avaliacao["nota"] = campo(&d, "feedbackNota");
        avaliacao["comentario"] = json!(texto(&d, "feedbackComentario"));
    }
    let gid = serenity::GuildId::new(a.guild_id);
    let (cargos, canais) = match site.cache.guild(gid) {
        Some(g) => {
            let cargos: serde_json::Map<String, Value> = citados
                .cargos
                .iter()
                .filter_map(|c| {
                    c.parse::<u64>()
                        .ok()
                        .and_then(|n| g.roles.get(&serenity::RoleId::new(n)))
                        .map(|r| (c.clone(), json!(r.name)))
                })
                .collect();
            let canais: serde_json::Map<String, Value> = citados
                .canais
                .iter()
                .filter_map(|c| {
                    let n = c.parse::<u64>().ok()?;
                    let ch = serenity::ChannelId::new(n);
                    g.channels
                        .get(&ch)
                        .map(|x| x.name.clone())
                        .or_else(|| {
                            g.threads
                                .iter()
                                .find(|t| t.id == ch)
                                .map(|t| t.name.clone())
                        })
                        .map(|nome| (c.clone(), json!(nome)))
                })
                .collect();
            (cargos, canais)
        }
        None => (serde_json::Map::new(), serde_json::Map::new()),
    };
    let mut r = json!({
        "denuncia": denuncia,
        "mensagens": mensagens,
        "pessoas": pessoas,
        "avaliacao": avaliacao,
        "cargos": cargos,
        "canais": canais,
        "papeis": a.papeis,
        "limiteUploadMb": comum::limite_de_upload_bytes(&site, a.guild_id) / 1024 / 1024,
    });
    if fila {
        r["notas"] = json!(notas
            .iter()
            .map(|n| json!({ "id": id_de(n), "autorId": campo(n, "autorId"), "texto": campo(n, "texto"), "criadaEm": campo(n, "criadaEm") }))
            .collect::<Vec<_>>());
        r["auditoria"] = json!(acoes
            .iter()
            .map(|x| json!({ "acao": campo(x, "action"), "autorId": campo(x, "moderatorId"), "data": campo(x, "timestamp") }))
            .collect::<Vec<_>>());
        r["historicoAcusado"] = historico_acusado;
        r["historicoJogo"] = historico_jogo;
        if a.papeis.responsavel {
            r["acessos"] = json!(acessos
                .iter()
                .map(|x| json!({ "usuarioId": campo(x, "usuarioId"), "relacao": campo(x, "relacao"), "em": campo(x, "em") }))
                .collect::<Vec<_>>());
        }
    }
    Ok(Json(r))
}

fn id_discord(s: &str) -> bool {
    (15..=21).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// Os links de anexo do Discord expiram: busca a mensagem na hora e redireciona.
async fn anexo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path((id, mensagem, anexo)): Path<(String, String, String)>,
) -> Res<Response> {
    let sumiu = || ErroHttp::novo(404, "Este arquivo não está mais disponível no Discord.");
    if !id_discord(&mensagem) || !id_discord(&anexo) {
        return Err(sumiu());
    }
    let (d, _, _) = carregar_denuncia(&site, &u, &id).await?;
    let topico = buscar_topico(&d).await?;
    let ctx = discord()?;
    let m = topico
        .id
        .message(ctx, serenity::MessageId::new(mensagem.parse().unwrap_or(1)))
        .await
        .map_err(|_| sumiu())?;
    let a = m
        .attachments
        .iter()
        .find(|x| x.id.to_string() == anexo)
        .ok_or_else(sumiu)?;
    Ok(Redirect::to(&a.url).into_response()).map(|mut r| {
        *r.status_mut() = StatusCode::FOUND;
        r
    })
}

/// `publicarNoTopico`: a mensagem vai pelo bot, com o cabeçalho de quem enviou.
async fn publicar_no_topico(
    site: &SiteEstado,
    u: &Usuario,
    id: &str,
    texto_enviado: &str,
    arquivo: Option<(Vec<u8>, String)>,
) -> Res<Value> {
    let (d, a, relacao) = carregar_denuncia(site, u, id).await?;
    comum::exigir_denuncia_aberta(&d)?;
    if !pode_escrever(&u.id) {
        return Err(ErroHttp::novo(
            429,
            "Muitas mensagens em pouco tempo. Aguarde um minuto.",
        ));
    }
    let conteudo = texto_enviado.trim();
    if conteudo.is_empty() && arquivo.is_none() {
        return Err(ErroHttp::novo(
            400,
            "Escreva uma mensagem ou escolha um arquivo.",
        ));
    }
    if conteudo.encode_utf16().count() > comum::TAMANHO_MAX_MENSAGEM {
        return Err(ErroHttp::novo(
            400,
            format!(
                "A mensagem pode ter no máximo {} caracteres.",
                comum::TAMANHO_MAX_MENSAGEM
            ),
        ));
    }
    if relacao != "staff" {
        if crate::strikes::contem_link_proibido(conteudo) {
            return Err(ErroHttp::novo(
                400,
                "A mensagem contém um link que não é permitido.",
            ));
        }
        if crate::strikes::contem_palavra_proibida(conteudo) {
            return Err(ErroHttp::novo(
                400,
                "A mensagem contém palavras que não são permitidas.",
            ));
        }
    }
    let topico = buscar_topico(&d).await?;
    if topico.thread_metadata.is_some_and(|t| t.locked) {
        return Err(ErroHttp::novo(
            409,
            "Esta denúncia já foi finalizada e o tópico está trancado.",
        ));
    }
    let ctx = discord()?;
    let cabecalho = format!("Enviado por <@{}>", u.id);
    let mut msg = serenity::CreateMessage::new()
        .content(if conteudo.is_empty() {
            cabecalho
        } else {
            format!("{cabecalho}\n{conteudo}")
        })
        .allowed_mentions(serenity::CreateAllowedMentions::new());
    if let Some((bytes, nome)) = arquivo {
        msg = msg.add_file(serenity::CreateAttachment::bytes(bytes, nome));
    }
    let enviada = topico.id.send_message(ctx, msg).await.map_err(|e| {
        if crate::comandos::status_denuncia::codigo(&e) == Some(40005) {
            ErroHttp::novo(
                413,
                "O arquivo é maior do que o servidor do Discord aceita.",
            )
        } else {
            ErroHttp::novo(
                502,
                "O Discord não aceitou a mensagem. Tente novamente em instantes.",
            )
        }
    })?;
    // Quem escreveu foi a pessoa, não o bot: registra a autoria real.
    if let (Ok(did), Ok(t)) = (d.get_object_id("_id"), texto(&d, "threadId").parse::<u64>()) {
        let expira = d
            .get_datetime("dataExpiracao")
            .copied()
            .unwrap_or_else(|_| althea_mongo::bson::DateTime::now());
        let _ = site
            .dados
            .banco
            .registrar_mensagens(
                did,
                a.guild_id,
                t,
                expira,
                vec![crate::comandos::denuncia_envio::serializar_mensagem(
                    &enviada,
                )],
            )
            .await;
        if let Some(col) = site.dados.banco.mensagens_das_denuncias() {
            let _ = col
                .update_one(
                    doc! { "threadId": texto(&d, "threadId"), "mensagemId": enviada.id.to_string() },
                    doc! { "$set": { "autorId": &u.id, "autorNome": comum::nome_no_servidor(&a.membro), "conteudo": conteudo, "viaSite": true } },
                )
                .await;
        }
    }
    Ok(json!({ "ok": true, "mensagemId": enviada.id.to_string() }))
}

async fn enviar_mensagem(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let t = comum::texto_js(corpo.get("conteudo").unwrap_or(&Value::Null));
    Ok((
        StatusCode::CREATED,
        Json(publicar_no_topico(&site, &u, &id, &t, None).await?),
    ))
}

fn decodificar(v: Option<&axum::http::HeaderValue>) -> String {
    let bruto = v.and_then(|v| v.to_str().ok()).unwrap_or_default();
    percent_decode(bruto).unwrap_or_default()
}

/// `decodeURIComponent` (falha devolve `None`).
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `path.basename` do nome, sem barras, até 100 caracteres.
pub fn nome_do_arquivo(bruto: &str) -> String {
    let limpo = bruto.replace(['\\', '/'], "_");
    limpo.chars().take(100).collect()
}

async fn enviar_arquivo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    cabecalhos: HeaderMap,
    corpo: axum::body::Bytes,
) -> Res<(StatusCode, Json<Value>)> {
    if !LIMITES.arquivo.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitos arquivos em pouco tempo. Aguarde alguns minutos.",
        ));
    }
    let (_, a, _) = carregar_denuncia(&site, &u, &id).await?;
    if corpo.is_empty() {
        return Err(ErroHttp::novo(400, "Nenhum arquivo recebido."));
    }
    let limite = comum::limite_de_upload_bytes(&site, a.guild_id);
    if corpo.len() > limite {
        return Err(ErroHttp::novo(
            413,
            format!(
                "O arquivo passa do limite de {} MB deste servidor. Para vídeos grandes, envie o link do YouTube.",
                limite / 1024 / 1024
            ),
        ));
    }
    let nome = nome_do_arquivo(&decodificar(cabecalhos.get("x-arquivo-nome")));
    let extensao = if nome.contains('.') {
        nome.rsplit('.').next().unwrap_or_default().to_lowercase()
    } else {
        String::new()
    };
    if nome.is_empty() || !comum::EXTENSOES_PERMITIDAS.contains(&extensao.as_str()) {
        return Err(ErroHttp::novo(
            415,
            format!(
                "Tipo de arquivo não aceito. Use: {}.",
                comum::EXTENSOES_PERMITIDAS.join(", ")
            ),
        ));
    }
    if !comum::conteudo_combina_com_extensao(&corpo, &extensao) {
        return Err(ErroHttp::novo(
            415,
            format!("O conteúdo do arquivo não corresponde a um .{extensao} válido."),
        ));
    }
    let t = decodificar(cabecalhos.get("x-mensagem"));
    Ok((
        StatusCode::CREATED,
        Json(publicar_no_topico(&site, &u, &id, &t, Some((corpo.to_vec(), nome))).await?),
    ))
}

// ---------- abrir denúncia ----------

async fn abrir(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let get = |c: &str| comum::texto_js(corpo.get(c).unwrap_or(&Value::Null));
    let plataforma = corpo
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some((lim_acusado, lim_provas)) = comum::limites_formulario(&plataforma) else {
        return Err(ErroHttp::novo(400, "Escolha a plataforma: PC ou Mobile."));
    };
    let a = acesso::acesso_ao_servidor(&site, user_id(&u), &get("guildId"))
        .await?
        .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
    let pc = plataforma == "PC";
    if !(if pc {
        a.papeis.pode_denunciar_pc
    } else {
        a.papeis.pode_denunciar_mobile
    }) {
        return Err(ErroHttp::novo(
            403,
            format!("Você não tem o cargo necessário para abrir denúncia {plataforma}."),
        ));
    }
    let acusado = get("acusado").trim().to_owned();
    let motivo = get("motivo").trim().to_owned();
    let provas = get("provas").trim().to_owned();
    let tam = |s: &str| s.encode_utf16().count();
    if acusado.is_empty() || motivo.is_empty() {
        return Err(ErroHttp::novo(400, "Preencha o acusado e o motivo."));
    }
    if tam(&acusado) > lim_acusado {
        return Err(ErroHttp::novo(
            400,
            format!("O campo Acusado aceita até {lim_acusado} caracteres."),
        ));
    }
    if tam(&motivo) > comum::LIMITE_MOTIVO {
        return Err(ErroHttp::novo(
            400,
            format!("O motivo aceita até {} caracteres.", comum::LIMITE_MOTIVO),
        ));
    }
    if tam(&provas) > lim_provas {
        return Err(ErroHttp::novo(
            400,
            format!("O campo Provas aceita até {lim_provas} caracteres."),
        ));
    }
    if !LIMITES.abrir.pode(&u.id, comum::agora_ms()) {
        return Err(ErroHttp::novo(
            429,
            "Muitas tentativas em pouco tempo. Aguarde alguns minutos.",
        ));
    }
    let canal_id = if pc {
        a.config.canais.pc
    } else {
        a.config.canais.mobile
    };
    let ctx = discord()?;
    let canal_ok = match canal_id {
        Some(c) => serenity::ChannelId::new(c).to_channel(ctx).await.is_ok(),
        None => false,
    };
    let Some(canal) = canal_id.filter(|_| canal_ok) else {
        return Err(ErroHttp::novo(
            503,
            format!("O canal de denúncias {plataforma} não está configurado neste servidor."),
        ));
    };
    let antes = althea_mongo::bson::DateTime::now();
    let mut campos = HashMap::new();
    campos.insert("acusado_input".to_owned(), acusado);
    campos.insert("motivo_input".to_owned(), motivo);
    campos.insert("provas_input".to_owned(), provas);
    let envio = crate::formulario::EnvioFormulario {
        interacao_id: 0,
        token: String::new(),
        guild_id: Some(a.guild_id),
        canal_id: Some(a.config.canais.canal_denuncia.unwrap_or(canal)),
        usuario_id: user_id(&u),
        usuario_nome: a.membro.user.name.clone(),
        apelido: a.membro.nick.clone(),
        nome_exibido: comum::nome_no_servidor(&a.membro),
        cargos: a.membro.roles.iter().map(|r| r.get()).collect(),
        custom_id: if pc {
            "denuncia_pc_modal"
        } else {
            "denuncia_mobile_modal"
        }
        .to_owned(),
        campos,
        anexos: Vec::new(),
        site: crate::formulario::Coleta::nova(),
    };
    let respostas = crate::comandos::denuncia_envio::tratar_pelo_site(ctx, site.dados, envio).await;
    let criada = site
        .dados
        .banco
        .denuncias()
        .find_one(doc! { "guildId": a.guild_id.to_string(), "criadoPor": &u.id, "dataCriacao": { "$gte": antes } })
        .sort(doc! { "dataCriacao": -1 })
        .projection(doc! { "_id": 1 })
        .await
        .map_err(ErroHttp::de)?;
    let resultado = super::interacao::resultado(&respostas, "Denúncia criada.");
    let Some(criada) = criada else {
        return Err(ErroHttp::novo(
            400,
            if resultado.0 {
                "Não foi possível criar a denúncia.".to_owned()
            } else {
                resultado.1
            },
        ));
    };
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "ok": true, "id": id_de(&criada), "mensagem": "Denúncia criada. As provas podem ser enviadas aqui ou no tópico." }),
        ),
    ))
}

async fn avaliar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    CorpoJson(corpo): CorpoJson,
) -> Res<(StatusCode, Json<Value>)> {
    let (d, _, _) = carregar_denuncia(&site, &u, &id).await?;
    if texto(&d, "criadoPor") != u.id {
        return Err(ErroHttp::novo(
            403,
            "Apenas o denunciante pode avaliar o atendimento.",
        ));
    }
    if !comum::STATUS_DECIDIDOS.contains(&d.get_str("status").unwrap_or_default()) {
        return Err(ErroHttp::novo(
            409,
            "A avaliação abre depois que a denúncia recebe uma decisão.",
        ));
    }
    if !pode_escrever(&u.id) {
        return Err(ErroHttp::novo(
            429,
            "Muitas ações em pouco tempo. Aguarde um minuto.",
        ));
    }
    let nota = super::interacao::numero_js(corpo.get("nota"));
    let nota = match nota {
        Some(n) if n.fract() == 0.0 && (1.0..=10.0).contains(&n) => {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "1 a 10"
            )]
            let n = n as u8;
            n
        }
        _ => return Err(ErroHttp::novo(400, "Escolha uma nota de 1 a 10.")),
    };
    let comentario = comum::texto_js(corpo.get("comentario").unwrap_or(&Value::Null))
        .trim()
        .to_owned();
    if comentario.encode_utf16().count() > 500 {
        return Err(ErroHttp::novo(
            400,
            "O comentário aceita até 500 caracteres.",
        ));
    }
    let ctx = discord()?;
    crate::comandos::denuncia_extras::avaliar_pelo_site(
        ctx,
        site.dados,
        user_id(&u),
        &id,
        nota,
        comentario,
    )
    .await
    .map_err(|_| ErroHttp::novo(409, "Você já avaliou esta denúncia."))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "mensagem": "Avaliação enviada. Obrigado!" })),
    ))
}

async fn ao_vivo(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?
    .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
    if !a.papeis.staff {
        return Err(ErroHttp::novo(403, "Só a staff vê as punições ao vivo."));
    }
    Ok(Json(
        json!({ "punicoes": eventos::ultimas_aplicadas(site.dados, &a.guild_id.to_string()).await }),
    ))
}

// ---------- tempo real (SSE) ----------

static CONEXOES: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);
type Presenca = HashMap<u64, (String, String)>;
static PRESENCA: LazyLock<Mutex<HashMap<String, Presenca>>> = LazyLock::new(Mutex::default);
static PROXIMA: AtomicU64 = AtomicU64::new(1);

/// Uma aba aberta com o site (no máximo 6 por pessoa). Solta ao fechar.
pub struct Conexao {
    usuario: String,
    presenca: Option<(String, u64)>,
}

impl Conexao {
    pub fn abrir(usuario: &str) -> Res<Self> {
        let mut t = CONEXOES.lock().unwrap_or_else(|e| e.into_inner());
        let n = t.entry(usuario.to_owned()).or_insert(0);
        if *n >= 6 {
            return Err(ErroHttp::novo(
                429,
                "Muitas abas abertas com o site. Feche algumas e tente de novo.",
            ));
        }
        *n += 1;
        Ok(Self {
            usuario: usuario.to_owned(),
            presenca: None,
        })
    }
}

impl Drop for Conexao {
    fn drop(&mut self) {
        {
            let mut t = CONEXOES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = t.get_mut(&self.usuario) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    t.remove(&self.usuario);
                }
            }
        }
        if let Some((topico, conexao)) = self.presenca.take() {
            let mut p = PRESENCA.lock().unwrap_or_else(|e| e.into_inner());
            let tirou = p
                .get_mut(&topico)
                .is_some_and(|m| m.remove(&conexao).is_some());
            if p.get(&topico).is_some_and(HashMap::is_empty) {
                p.remove(&topico);
            }
            drop(p);
            if tirou {
                eventos::avisar_mudanca(&format!("presenca:{topico}"));
            }
        }
    }
}

/// `quemEstaVendo`: staff com o caso aberto agora, menos quem pergunta.
pub fn quem_esta_vendo(topico: &str, exceto: &str) -> Vec<String> {
    let p = PRESENCA.lock().unwrap_or_else(|e| e.into_inner());
    let mut vistos: Vec<(String, String)> = Vec::new();
    for (id, nome) in p
        .get(topico)
        .map(|m| m.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
    {
        if id != exceto && !vistos.iter().any(|(i, _)| *i == id) {
            vistos.push((id, nome));
        }
    }
    vistos.into_iter().map(|(_, n)| n).collect()
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
pub fn evento_sse(nome: &str, dados: &Value) -> Result<Event, Infallible> {
    Ok(Event::default().event(nome).data(dados.to_string()))
}

pub fn com_cabecalhos<S>(sse: Sse<S>) -> Response
where
    S: futures_util::Stream<Item = Result<Event, Infallible>> + Send + 'static,
{
    let mut r = sse
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(25))
                .text("ok"),
        )
        .into_response();
    let h = r.headers_mut();
    h.insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    h.insert(
        "x-accel-buffering",
        axum::http::HeaderValue::from_static("no"),
    );
    r
}

struct EstadoLista {
    rx: tokio::sync::broadcast::Receiver<Evento>,
    guild: String,
    usuario: String,
    staff: bool,
    fila: VecDeque<Event>,
    _conexao: Conexao,
}

/// Tempo real das listas: avisa quando qualquer denúncia do servidor muda.
async fn eventos_do_servidor(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Response> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?
    .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
    let estado = EstadoLista {
        rx: eventos::ouvir(),
        guild: a.guild_id.to_string(),
        usuario: u.id.clone(),
        staff: a.papeis.staff,
        fila: VecDeque::new(),
        _conexao: Conexao::abrir(&u.id)?,
    };
    let fluxo = futures_util::stream::unfold(estado, |mut e| async move {
        loop {
            if let Some(ev) = e.fila.pop_front() {
                return Some((Ok(ev), e));
            }
            let ev = match e.rx.recv().await {
                Ok(ev) => ev,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            };
            match ev {
                Evento::Servidor(g) if g == e.guild => {
                    // Várias mudanças seguidas viram um aviso só.
                    let ate = tokio::time::Instant::now() + Duration::from_millis(800);
                    while let Ok(Ok(outro)) = tokio::time::timeout_at(ate, e.rx.recv()).await {
                        match outro {
                            Evento::Acesso(x) if x == e.usuario => e
                                .fila
                                .push_back(Event::default().event("acesso").data("{}")),
                            Evento::Punicao(g, item) if e.staff && g == e.guild => {
                                e.fila.push_back(
                                    Event::default().event("punicao").data(item.to_string()),
                                );
                            }
                            _ => {}
                        }
                    }
                    e.fila.push_back(Event::default().event("lista").data("{}"));
                }
                Evento::Acesso(x) if x == e.usuario => {
                    return Some((Ok(Event::default().event("acesso").data("{}")), e));
                }
                Evento::Punicao(g, item) if e.staff && g == e.guild => {
                    return Some((
                        Ok(Event::default().event("punicao").data(item.to_string())),
                        e,
                    ));
                }
                _ => {}
            }
        }
    });
    Ok(com_cabecalhos(Sse::new(fluxo)))
}

struct EstadoCaso {
    rx: tokio::sync::broadcast::Receiver<Evento>,
    topico: String,
    usuario: String,
    staff: bool,
    primeiro: Option<Event>,
    _conexao: Conexao,
}

/// Tempo real do caso: "mudou" recarrega; "presenca" lista a staff com o caso aberto.
async fn eventos_do_caso(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Response> {
    let (d, a, _) = carregar_denuncia(&site, &u, &id).await?;
    let mut conexao = Conexao::abrir(&u.id)?;
    let staff = a.papeis.staff && q.get("escopo").is_none_or(|e| e != "minhas");
    let topico = texto(&d, "threadId");
    if staff {
        let n = PROXIMA.fetch_add(1, Ordering::Relaxed);
        PRESENCA
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(topico.clone())
            .or_default()
            .insert(n, (u.id.clone(), comum::nome_no_servidor(&a.membro)));
        conexao.presenca = Some((topico.clone(), n));
        eventos::avisar_mudanca(&format!("presenca:{topico}"));
    }
    let primeiro = staff.then(|| {
        Event::default()
            .event("presenca")
            .data(json!({ "nomes": quem_esta_vendo(&topico, &u.id) }).to_string())
    });
    let estado = EstadoCaso {
        rx: eventos::ouvir(),
        topico,
        usuario: u.id.clone(),
        staff,
        primeiro,
        _conexao: conexao,
    };
    let fluxo = futures_util::stream::unfold(estado, |mut e| async move {
        if let Some(ev) = e.primeiro.take() {
            return Some((Ok(ev), e));
        }
        loop {
            let ev = match e.rx.recv().await {
                Ok(ev) => ev,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            };
            if let Evento::Topico(t) = ev {
                if t == e.topico {
                    return Some((Ok(Event::default().event("mudou").data("{}")), e));
                }
                if e.staff && t.strip_prefix("presenca:") == Some(e.topico.as_str()) {
                    let nomes = quem_esta_vendo(&e.topico, &e.usuario);
                    return Some((
                        Ok(Event::default()
                            .event("presenca")
                            .data(json!({ "nomes": nomes }).to_string())),
                        e,
                    ));
                }
            }
        }
    });
    Ok(com_cabecalhos(Sse::new(fluxo)))
}

// ---------- identificação ----------

async fn nao_identificadas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?
    .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
    let minha = crate::util::extrair_conta_do_nickname(a.membro.nick.as_deref());
    let desde = althea_mongo::bson::DateTime::from_millis(comum::agora_ms() - JANELA_MS);
    let lista = coletar(
        site.dados
            .banco
            .denuncias()
            .find(doc! {
                "guildId": a.guild_id.to_string(), "status": { "$in": STATUS_VISIVEIS.to_vec() },
                "dataCriacao": { "$gte": desde }, "criadoPor": { "$ne": &u.id }, "acusadoUserIds": { "$ne": &u.id }
            })
            .sort(doc! { "dataCriacao": -1 })
            .limit(400)
            .projection(doc! { "acusado": 1, "acusadoUserIds": 1, "restritoParticipacao": 1, "motivo": 1, "platform": 1, "status": 1, "dataCriacao": 1, "guildId": 1 })
            .await,
    )
    .await?;
    let itens: Vec<Value> = lista
        .iter()
        .filter(|d| falta_identificar(d))
        .take(150)
        .map(|d| {
            let ids = ids_do_acusado(&texto(d, "acusado"));
            json!({
                "id": id_de(d), "acusado": campo(d, "acusado"), "motivo": campo(d, "motivo"),
                "categoria": categorias::categoria_do_motivo(&texto(d, "motivo"), &texto(d, "guildId")),
                "platform": campo(d, "platform"), "status": campo(d, "status"), "dataCriacao": campo(d, "dataCriacao"),
                "acusados": ids.len(), "identificados": lista_de(d, "acusadoUserIds").len(),
                "ehVoce": minha.as_ref().is_some_and(|m| ids.contains(&m.to_lowercase())),
            })
        })
        .collect();
    Ok(Json(json!({ "minhaConta": minha, "denuncias": itens })))
}

async fn duplicadas(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Json<Value>> {
    let a = acesso::acesso_ao_servidor(
        &site,
        user_id(&u),
        q.get("guildId").map_or("", String::as_str),
    )
    .await?
    .ok_or_else(|| ErroHttp::novo(403, "Você não faz parte deste servidor."))?;
    let bruto: String = q
        .get("acusado")
        .cloned()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect();
    let mut ids = ids_do_acusado(&bruto);
    ids.truncate(6);
    if ids.is_empty() {
        return Ok(Json(json!({ "total": 0, "suas": 0, "categorias": [] })));
    }
    let ou: Vec<Document> = ids
        .iter()
        .map(|id| {
            doc! { "acusado": BsonRegex { pattern: format!(r"(^|\+)\s*{}\s*(\+|$)", crate::banco::escapar_regex(id)), options: "i".into() } }
        })
        .collect();
    let g = a.guild_id.to_string();
    let casos = coletar(
        site.dados
            .banco
            .denuncias()
            .find(doc! { "guildId": &g, "status": { "$in": STATUS_EM_ANDAMENTO.to_vec() }, "$or": ou })
            .limit(20)
            .projection(doc! { "motivo": 1, "criadoPor": 1 })
            .await,
    )
    .await?;
    let mut cats: Vec<String> = Vec::new();
    for c in &casos {
        let cat = categorias::categoria_do_motivo(&texto(c, "motivo"), &g);
        if !cats.contains(&cat) {
            cats.push(cat);
        }
    }
    Ok(Json(json!({
        "total": casos.len(),
        "suas": casos.iter().filter(|c| texto(c, "criadoPor") == u.id).count(),
        "categorias": cats,
    })))
}

async fn identificar(
    State(site): State<SiteEstado>,
    Extension(u): Extension<Usuario>,
    Path(id): Path<String>,
) -> Res<Json<Value>> {
    let nao = || ErroHttp::novo(404, "Denúncia não encontrada.");
    let oid = comum::objeto_id(&id).ok_or_else(nao)?;
    let col = site.dados.banco.denuncias();
    let d = col
        .find_one(doc! { "_id": oid })
        .await
        .map_err(ErroHttp::de)?
        .ok_or_else(nao)?;
    let a = acesso::acesso_ao_servidor(&site, user_id(&u), &texto(&d, "guildId")).await?;
    let Some(a) = a.filter(|_| STATUS_VISIVEIS.contains(&d.get_str("status").unwrap_or_default()))
    else {
        return Err(nao());
    };
    if !pode_escrever(&u.id) {
        return Err(ErroHttp::novo(
            429,
            "Muitas ações em pouco tempo. Aguarde um minuto.",
        ));
    }
    if texto(&d, "criadoPor") == u.id {
        return Err(ErroHttp::novo(400, "Você é o denunciante deste caso."));
    }
    let conta = crate::util::extrair_conta_do_nickname(a.membro.nick.as_deref()).ok_or_else(|| {
        ErroHttp::novo(
            400,
            "Seu apelido no servidor não tem o ID da sua conta. Use /menu dentro do jogo para corrigir e tente de novo.",
        )
    })?;
    let ids = ids_do_acusado(&texto(&d, "acusado"));
    if !ids.contains(&conta.to_lowercase()) {
        return Err(ErroHttp::novo(
            403,
            format!("O ID do seu apelido ({conta}) não está entre os acusados desta denúncia."),
        ));
    }
    let mut identificados: HashSet<String> = lista_de(&d, "acusadoUserIds").into_iter().collect();
    identificados.insert(u.id.clone());
    let todos = identificados.len() >= ids.len();
    let atualizada = col
        .find_one_and_update(
            doc! { "_id": oid },
            doc! { "$addToSet": { "acusadoUserIds": &u.id }, "$set": { "restritoParticipacao": todos, "updatedAt": althea_mongo::bson::DateTime::now() } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .map_err(ErroHttp::de)?;
    let thread = texto(&d, "threadId");
    if let (Some(at), Ok(t)) = (&atualizada, thread.parse::<u64>()) {
        crate::mensagens::registrar_topico_restrito(
            t,
            &texto(&d, "criadoPor"),
            &lista_de(at, "acusadoUserIds"),
            todos,
        );
        if let Ok(ctx) = discord() {
            let _ = serenity::ChannelId::new(t)
                .send_message(
                    ctx,
                    serenity::CreateMessage::new()
                        .content(format!(
                            "✅ **Acusado identificado**: <@{}> (conta `{conta}`) se identificou pelo site como acusado.",
                            u.id
                        ))
                        .allowed_mentions(serenity::CreateAllowedMentions::new()),
                )
                .await;
        }
    }
    eventos::avisar_mudanca(&thread);
    Ok(Json(json!({
        "ok": true, "id": id,
        "mensagem": "Identificação confirmada. Você já pode ver o caso e enviar sua contraprova."
    })))
}

pub fn rotas() -> Router<SiteEstado> {
    Router::new()
        .route("/eu", get(eu))
        .route(
            "/denuncias",
            get(listar)
                .post(abrir)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route("/denuncias/{id}", get(caso))
        .route("/denuncias/{id}/anexos/{mensagem}/{anexo}", get(anexo))
        .route(
            "/denuncias/{id}/mensagens",
            post(enviar_mensagem).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/denuncias/{id}/arquivos",
            post(enviar_arquivo).layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route(
            "/denuncias/{id}/avaliacao",
            post(avaliar).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/denuncias/{id}/eventos", get(eventos_do_caso))
        .route(
            "/denuncias/{id}/identificar",
            post(identificar).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/ao-vivo", get(ao_vivo))
        .route("/eventos", get(eventos_do_servidor))
        .route("/nao-identificadas", get(nao_identificadas))
        .route("/duplicadas", get(duplicadas))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn busca_e_filtros() {
        let d = doc! { "_id": "64b7f0c2a1b2c3d4e5757fa7", "acusado": "1039", "motivo": "Anti-RP na praça", "criadoPor": "9" };
        assert!(bate_com_a_busca(&d, "Anti-RP", "anti rp"));
        assert!(bate_com_a_busca(&d, "Anti-RP", "antirp 1039"));
        assert!(bate_com_a_busca(&d, "Anti-RP", "#757FA7"));
        assert!(bate_com_a_busca(&d, "Anti-RP", "praca"));
        assert!(!bate_com_a_busca(&d, "Anti-RP", "slide"));
        let mut q = HashMap::new();
        q.insert("status".to_owned(), "andamento".to_owned());
        q.insert("plataforma".to_owned(), "PC".to_owned());
        let f = filtro_da_lista_admin("1", &q);
        assert_eq!(f.get_str("platform"), Ok("PC"));
        assert!(eh_resumo_da_denuncia("**Denunciante**: a\n**Acusado**: b"));
        assert!(RENOMEOU_TOPICO.is_match("📌│Denúncia: 1039"));
        assert!(falta_identificar(
            &doc! { "acusado": "1+2", "acusadoUserIds": ["9"] }
        ));
        assert!(!falta_identificar(
            &doc! { "acusado": "1", "acusadoUserIds": ["9"] }
        ));
        assert_eq!(percent_decode("a%C3%A9.png").as_deref(), Some("aé.png"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(nome_do_arquivo("../x/y.png"), ".._x_y.png");
    }
}
