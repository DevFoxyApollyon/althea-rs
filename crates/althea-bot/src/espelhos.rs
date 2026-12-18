//! Porta da limpeza de `utils/espelhos.js` (`classificarTopicos`,
//! `limparEspelhosAbertos`, `iniciarLimpezaDeEspelhos`). O Discord aceita até 1000
//! tópicos ativos por servidor: de hora em hora, os espelhos e tópicos de denúncia que
//! ficaram abertos são fechados. `fecharEspelhos` está em `comandos/finalizar.rs`; o
//! resumo para o site vem com o site (etapa 8).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use althea_mongo::bson::{Document, doc};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{AutoArchiveDuration, Context, EditThread, GuildChannel};

use crate::estado::Dados;

const PAUSA_ENTRE_TOPICOS: Duration = Duration::from_millis(1200);
const IDADE_MINIMA_MS: i64 = 15 * 60 * 1000;
const INTERVALO: Duration = Duration::from_secs(60 * 60);
const ESPERA_INICIAL: Duration = Duration::from_secs(60);
pub const IDADE_MAXIMA_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const STATUS_FECHADOS: [&str; 1] = ["finalizada"];

static RODANDO: AtomicBool = AtomicBool::new(false);

/// O que fazer com um tópico.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destino {
    Trancar,
    Arquivar,
}

/// De que é o tópico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tipo {
    Denuncia,
    Armazem,
    Registro,
    Antigo,
    Outro,
}

/// `destinoDoEspelho`.
pub fn destino_do_espelho(status: Option<&str>, criado_ms: i64, agora: i64) -> Option<Destino> {
    if agora - criado_ms < IDADE_MINIMA_MS {
        return None;
    }
    Some(match status {
        None => Destino::Trancar,
        Some(s) if STATUS_FECHADOS.contains(&s) => Destino::Trancar,
        Some(_) => Destino::Arquivar,
    })
}

/// "Denúncia <id da mensagem>".
pub fn nome_de_espelho(nome: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^Denúncia \d{15,21}$").expect("regex"));
    RE.is_match(nome)
}

/// Um tópico ativo como a classificação vê.
pub struct Topico {
    pub id: String,
    pub pai: String,
    pub nome: String,
    /// `createdTimestamp` (sem data, conta como agora).
    pub criado_ms: Option<i64>,
}

/// Canais das configurações.
#[derive(Default)]
pub struct Canais {
    pub espelho: HashSet<String>,
    pub principais: Vec<String>,
    pub registro: HashSet<String>,
}

/// A parte pura de `classificarTopicos` para um servidor: (índice, tipo, destino, idade).
pub fn classificar(
    topicos: &[Topico],
    denuncias: &[Document],
    canais: &Canais,
    agora: i64,
) -> Vec<(usize, Tipo, Option<Destino>, i64)> {
    let mut por_topico: HashMap<String, (Tipo, Option<String>)> = HashMap::new();
    for d in denuncias {
        let status = d.get_str("status").ok().map(str::to_owned);
        let mut marcar = |campo: &str, tipo: Tipo| {
            if let Ok(id) = d.get_str(campo)
                && !id.is_empty()
            {
                por_topico.insert(id.to_owned(), (tipo, status.clone()));
            }
        };
        marcar("threadId", Tipo::Denuncia);
        marcar("topicoPublicoId", Tipo::Denuncia);
        marcar("armazemThreadId", Tipo::Armazem);
        marcar("registroThreadId", Tipo::Registro);
    }
    let espelho_sem_registro =
        |t: &Topico| canais.espelho.contains(&t.pai) || nome_de_espelho(&t.nome);
    let mut de_denuncia: HashSet<String> = canais.espelho.clone();
    de_denuncia.extend(canais.principais.iter().cloned());
    for t in topicos {
        if por_topico.contains_key(&t.id) || espelho_sem_registro(t) {
            de_denuncia.insert(t.pai.clone());
        }
    }
    let mut itens = Vec::new();
    for (i, t) in topicos.iter().enumerate() {
        let achado = por_topico.get(&t.id);
        let criado = t.criado_ms.unwrap_or(agora);
        let idade = agora - criado;
        let sem_registro = achado.is_none() && espelho_sem_registro(t);
        let sem_dono = achado.is_none() && !sem_registro && idade >= IDADE_MAXIMA_MS;
        let antigo = sem_dono && de_denuncia.contains(&t.pai);
        let outro = sem_dono && !antigo;
        if achado.is_none() && !sem_registro && !sem_dono {
            continue;
        }
        let tipo = if antigo {
            Tipo::Antigo
        } else if outro {
            Tipo::Outro
        } else if let Some((tipo, _)) = achado {
            *tipo
        } else if canais.registro.contains(&t.pai) {
            Tipo::Registro
        } else {
            Tipo::Armazem
        };
        let status = achado.and_then(|(_, s)| s.as_deref());
        let destino = match tipo {
            Tipo::Antigo => Some(Destino::Trancar),
            Tipo::Outro => Some(Destino::Arquivar),
            Tipo::Denuncia => (status.is_some_and(|s| STATUS_FECHADOS.contains(&s))
                || idade >= IDADE_MAXIMA_MS)
                .then_some(Destino::Trancar),
            // Sem data, o espelho conta como criado em 0 (`createdTimestamp || 0`).
            _ => destino_do_espelho(
                if achado.is_some() {
                    Some(status.unwrap_or(""))
                } else {
                    None
                },
                t.criado_ms.unwrap_or(0),
                agora,
            ),
        };
        itens.push((i, tipo, destino, idade));
    }
    itens
}

async fn canais_das_configs(dados: &Dados) -> Canais {
    let configs: Vec<Document> = match dados
        .banco
        .principal("configs")
        .find(doc! {})
        .projection(doc! { "channels.armazem": 1, "channels.registro": 1, "channels.pc": 1, "channels.mobile": 1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    let mut canais = Canais::default();
    for c in &configs {
        let ch = |k: &str| {
            c.get_document("channels")
                .ok()
                .and_then(|x| x.get_str(k).ok())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        canais.espelho.extend(ch("armazem"));
        canais.espelho.extend(ch("registro"));
        canais.registro.extend(ch("registro"));
        canais.principais.extend(ch("pc"));
        canais.principais.extend(ch("mobile"));
    }
    canais
}

fn criado_em(t: &GuildChannel) -> Option<i64> {
    t.thread_metadata
        .and_then(|m| m.create_timestamp)
        .map(|ts| ts.unix_timestamp() * 1000)
}

/// Um servidor com os tópicos ativos classificados (`classificarTopicos`).
struct Servidor {
    id: u64,
    nome: String,
    lista: Vec<GuildChannel>,
    itens: Vec<(usize, Tipo, Option<Destino>, i64)>,
}

async fn classificar_topicos(ctx: &Context, dados: &Dados, agora: i64) -> Vec<Servidor> {
    let canais = canais_das_configs(dados).await;
    let mut servidores = Vec::new();
    for guild in ctx.cache.guilds() {
        let nome = ctx
            .cache
            .guild(guild)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let lista = match guild.get_active_threads(&ctx.http).await {
            Ok(l) => l.threads,
            Err(erro) => {
                tracing::warn!(%erro, %guild, "[Espelhos] Não foi possível listar os tópicos ativos");
                continue;
            }
        };
        let topicos: Vec<Topico> = lista
            .iter()
            .map(|t| Topico {
                id: t.id.to_string(),
                pai: t.parent_id.map(|p| p.to_string()).unwrap_or_default(),
                nome: t.name.clone(),
                criado_ms: criado_em(t),
            })
            .collect();
        let denuncias: Vec<Document> = if topicos.is_empty() {
            vec![]
        } else {
            let ids: Vec<&str> = topicos.iter().map(|t| t.id.as_str()).collect();
            match dados
                .banco
                .denuncias()
                .find(doc! { "$or": [
                    { "threadId": { "$in": &ids } }, { "armazemThreadId": { "$in": &ids } },
                    { "registroThreadId": { "$in": &ids } }, { "topicoPublicoId": { "$in": &ids } },
                ] })
                .projection(doc! { "status": 1, "threadId": 1, "armazemThreadId": 1, "registroThreadId": 1, "topicoPublicoId": 1 })
                .await
            {
                Ok(c) => c.try_collect().await.unwrap_or_default(),
                Err(_) => vec![],
            }
        };
        let itens = classificar(&topicos, &denuncias, &canais, agora);
        servidores.push(Servidor {
            id: guild.get(),
            nome,
            lista,
            itens,
        });
    }
    servidores
}

/// Andamento da limpeza (para o site).
#[derive(Clone, Default)]
struct Limpeza {
    fechados: usize,
    previstos: usize,
    terminou_em: Option<i64>,
}

static LIMPEZA: std::sync::Mutex<Limpeza> = std::sync::Mutex::new(Limpeza {
    fechados: 0,
    previstos: 0,
    terminou_em: None,
});
static RESUMO: std::sync::Mutex<Option<(i64, serde_json::Value)>> = std::sync::Mutex::new(None);
const LIMITE_DE_TOPICOS_ATIVOS: usize = 1000;

fn limpeza() -> std::sync::MutexGuard<'static, Limpeza> {
    LIMPEZA.lock().unwrap_or_else(|e| e.into_inner())
}

/// Está limpando agora?
pub fn limpeza_rodando() -> bool {
    RODANDO.load(Ordering::SeqCst)
}

fn limpeza_json() -> serde_json::Value {
    let l = limpeza().clone();
    serde_json::json!({
        "rodando": limpeza_rodando(), "fechados": l.fechados, "previstos": l.previstos,
        "terminouEm": l.terminou_em.map(crate::site::data_iso),
    })
}

/// `resumoDosTopicos`: quantos tópicos ativos cada servidor tem e quantos a
/// limpeza fecharia. Guardado por um minuto.
pub async fn resumo_dos_topicos(ctx: &Context, dados: &Dados, forcar: bool) -> serde_json::Value {
    let agora = althea_mongo::bson::DateTime::now().timestamp_millis();
    if !forcar
        && let Some((em, v)) = RESUMO.lock().unwrap_or_else(|e| e.into_inner()).clone()
        && agora - em < 60_000
    {
        let mut v = v;
        v["limpeza"] = limpeza_json();
        return v;
    }
    let mut servidores: Vec<serde_json::Value> = classificar_topicos(ctx, dados, agora)
        .await
        .iter()
        .map(|s| {
            serde_json::json!({
                "id": s.id.to_string(), "nome": s.nome, "ativos": s.lista.len(), "limite": LIMITE_DE_TOPICOS_ATIVOS,
                "deDenuncias": s.itens.iter().filter(|i| i.1 != Tipo::Outro).count(),
                "antigos": s.itens.iter().filter(|i| i.2.is_some() && i.3 >= IDADE_MAXIMA_MS).count(),
                "deOutrosCanais": s.itens.iter().filter(|i| i.1 == Tipo::Outro).count(),
            })
        })
        .collect();
    servidores.sort_by_key(|s| std::cmp::Reverse(s["ativos"].as_u64().unwrap_or(0)));
    let v = serde_json::json!({ "servidores": servidores, "conferidoEm": crate::site::data_iso(agora) });
    *RESUMO.lock().unwrap_or_else(|e| e.into_inner()) = Some((agora, v.clone()));
    let mut v = v;
    v["limpeza"] = limpeza_json();
    v
}

/// `limparEspelhosAbertos`. Com `so_antigos`, só os abertos há 7 dias ou mais.
pub async fn limpar(ctx: &Context, dados: &Dados, so_antigos: bool) -> Option<(usize, usize)> {
    if RODANDO.swap(true, Ordering::SeqCst) {
        return None;
    }
    {
        let mut l = limpeza();
        l.fechados = 0;
        l.previstos = 0;
    }
    let agora = althea_mongo::bson::DateTime::now().timestamp_millis();
    let servidores = classificar_topicos(ctx, dados, agora).await;
    let a_fechar = |s: &Servidor| -> Vec<(usize, Tipo, Destino)> {
        s.itens
            .iter()
            .filter_map(|&(i, tipo, destino, idade)| {
                destino
                    .filter(|_| !so_antigos || idade >= IDADE_MAXIMA_MS)
                    .map(|d| (i, tipo, d))
            })
            .collect()
    };
    limpeza().previstos = servidores.iter().map(|s| a_fechar(s).len()).sum();
    let (mut ativos, mut fechados) = (0, 0);
    for servidor in &servidores {
        for (i, tipo, destino) in a_fechar(servidor) {
            let t = &servidor.lista[i];
            let ok = if tipo == Tipo::Outro {
                t.id.edit_thread(
                    &ctx.http,
                    EditThread::new().archived(true).audit_log_reason(
                        "Tópico aberto há 7 dias ou mais arquivado para liberar tópicos ativos.",
                    ),
                )
                .await
                .is_ok()
            } else if destino == Destino::Trancar || so_antigos {
                crate::comandos::finalizar::fechar_topico(
                    ctx,
                    t.id,
                    "Tópico de denúncia fechado pela limpeza.",
                )
                .await
            } else {
                t.id.edit_thread(
                    &ctx.http,
                    EditThread::new()
                        .archived(true)
                        .auto_archive_duration(AutoArchiveDuration::OneHour)
                        .audit_log_reason("Espelho arquivado para liberar tópicos ativos."),
                )
                .await
                .is_ok()
            };
            if ok {
                fechados += 1;
                limpeza().fechados += 1;
            } else {
                tracing::warn!(topico = %t.id, nome = %t.name, "[Espelhos] Não foi possível fechar o tópico");
            }
            tokio::time::sleep(PAUSA_ENTRE_TOPICOS).await;
        }
        ativos += servidor.itens.len();
    }
    *RESUMO.lock().unwrap_or_else(|e| e.into_inner()) = None;
    limpeza().terminou_em = Some(althea_mongo::bson::DateTime::now().timestamp_millis());
    RODANDO.store(false, Ordering::SeqCst);
    Some((ativos, fechados))
}

/// `iniciarLimpezaDeEspelhos`: 1 minuto depois de ligar e depois de hora em hora.
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        crate::agendador::agendar(
            "limpezaEspelhos",
            INTERVALO,
            Some(ESPERA_INICIAL),
            move || {
                let ctx = ctx.clone();
                async move {
                    if let Some((ativos, fechados)) = limpar(&ctx, dados, false).await
                        && fechados > 0
                    {
                        tracing::info!("[Espelhos] {fechados} de {ativos} tópico(s) fechado(s).");
                    }
                    Ok(())
                }
            },
        );
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    fn t(id: &str, pai: &str, nome: &str, criado: Option<i64>) -> Topico {
        Topico {
            id: id.into(),
            pai: pai.into(),
            nome: nome.into(),
            criado_ms: criado,
        }
    }

    #[test]
    fn classifica_como_o_node() {
        let agora = 100 * 86_400_000;
        let dia = 86_400_000;
        let canais = Canais {
            espelho: ["arm".to_owned(), "reg".to_owned()].into(),
            principais: vec!["pc".into()],
            registro: ["reg".to_owned()].into(),
        };
        let topicos = vec![
            t("d1", "pc", "x", Some(agora - dia)), // denúncia aberta, nova: nada
            t("d2", "pc", "x", Some(agora - dia)), // denúncia finalizada: tranca
            t("a1", "arm", "x", Some(agora - dia)), // espelho de aberta: arquiva
            t("a2", "arm", "x", Some(agora - 60_000)), // espelho recém-criado: nada
            t(
                "s1",
                "velho",
                "Denúncia 123456789012345678",
                Some(agora - dia),
            ), // sem registro: tranca
            t("r1", "reg", "y", Some(agora - dia)), // sem registro no canal de registro
            t("o1", "geral", "papo", Some(agora - 8 * dia)), // outro canal, antigo: arquiva
            t("o2", "pc", "papo", Some(agora - 8 * dia)), // canal de denúncia, antigo: tranca
            t("o3", "geral", "papo", Some(agora - dia)), // outro, novo: fora
            t("d3", "pc", "x", Some(agora - 8 * dia)), // denúncia aberta há 8 dias: tranca
        ];
        let denuncias = vec![
            doc! { "status": "pendente", "threadId": "d1", "armazemThreadId": "a1" },
            doc! { "status": "finalizada", "threadId": "d2", "armazemThreadId": "a2" },
            doc! { "status": "reivindicada", "threadId": "d3" },
        ];
        let r: Vec<(String, Tipo, Option<Destino>)> =
            classificar(&topicos, &denuncias, &canais, agora)
                .into_iter()
                .map(|(i, tipo, d, _)| (topicos[i].id.clone(), tipo, d))
                .collect();
        assert_eq!(
            r,
            vec![
                ("d1".into(), Tipo::Denuncia, None),
                ("d2".into(), Tipo::Denuncia, Some(Destino::Trancar)),
                ("a1".into(), Tipo::Armazem, Some(Destino::Arquivar)),
                ("a2".into(), Tipo::Armazem, None),
                ("s1".into(), Tipo::Armazem, Some(Destino::Trancar)),
                ("r1".into(), Tipo::Registro, Some(Destino::Trancar)),
                ("o1".into(), Tipo::Outro, Some(Destino::Arquivar)),
                ("o2".into(), Tipo::Antigo, Some(Destino::Trancar)),
                ("d3".into(), Tipo::Denuncia, Some(Destino::Trancar)),
            ]
        );
    }
}
