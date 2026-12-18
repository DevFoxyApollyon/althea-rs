//! Porta de `utils/avisoPendentesAnteriores.js` e `utils/testesObrigatorios.js`: as duas
//! conferências feitas antes de "Reivindicar" (pelo Discord e pelo site).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, Document, doc};
use futures_util::StreamExt as _;
use poise::serenity_prelude::{ChannelId, Context, RoleId};

use crate::comandos::status_denuncia::Resposta;
use crate::estado::Dados;

const MAX_LINKS: i64 = 5;
const DIA_MS: i64 = 24 * 60 * 60 * 1000;
const GUARDAR_POR: Duration = Duration::from_secs(30);

fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::ObjectId(o)) => o.to_hex(),
        _ => String::new(),
    }
}

fn vazio(d: &Document, campo: &str) -> bool {
    match d.get(campo) {
        None | Some(Bson::Null) => true,
        Some(Bson::String(s)) => s.is_empty(),
        _ => false,
    }
}

fn link_do_topico(d: &Document) -> String {
    let g = texto(d, "guildId");
    let t = texto(d, "threadId");
    if t.is_empty() {
        format!(
            "https://discord.com/channels/{g}/{}/{}",
            texto(d, "channelId"),
            texto(d, "messageId")
        )
    } else {
        format!("https://discord.com/channels/{g}/{t}")
    }
}

/// `buscarPendentesAnteriores`: denúncias mais antigas do mesmo canal, pendentes e sem dono.
pub async fn pendentes_anteriores(
    dados: &Dados,
    guild: u64,
    topico: ChannelId,
) -> mongodb::error::Result<Option<(u64, Vec<Document>)>> {
    let col = dados.banco.denuncias();
    let Some(atual) = col
        .find_one(doc! { "guildId": guild.to_string(), "threadId": topico.to_string() })
        .await?
    else {
        return Ok(None);
    };
    let Some(criada) = atual.get_datetime("dataCriacao").ok().copied() else {
        return Ok(None);
    };
    if !vazio(&atual, "claimedBy") || !vazio(&atual, "reivindicadoPor") {
        return Ok(None);
    }
    let filtro = doc! {
        "guildId": texto(&atual, "guildId"),
        "channelId": texto(&atual, "channelId"),
        "_id": { "$ne": atual.get("_id").cloned().unwrap_or(Bson::Null) },
        "status": "pendente",
        "topicoApagadoEm": Bson::Null,
        "claimedBy": { "$in": [Bson::Null, ""] },
        "reivindicadoPor": { "$in": [Bson::Null, ""] },
        "dataCriacao": { "$lt": criada },
    };
    let total = col.count_documents(filtro.clone()).await?;
    if total == 0 {
        return Ok(None);
    }
    let mut lista = Vec::new();
    let mut c = col
        .find(filtro)
        .sort(doc! { "dataCriacao": 1 })
        .limit(MAX_LINKS)
        .await?;
    while let Some(d) = c.next().await {
        lista.push(d?);
    }
    Ok(Some((total, lista)))
}

pub fn aviso_de_pendentes(total: u64, lista: &[Document]) -> String {
    let plural = total > 1;
    let s = |x: &'static str| if plural { x } else { "" };
    let mut linhas = vec![
        "🚫 **Você não pode reivindicar esta denúncia ainda.**".to_owned(),
        format!(
            "Há **{total}** denúncia{} mais antiga{} ainda pendente{} e sem reivindicação neste canal. Atenda {} primeiro:",
            s("s"),
            s("s"),
            s("s"),
            if plural {
                "as mais antigas"
            } else {
                "a mais antiga"
            }
        ),
        String::new(),
    ];
    for (i, d) in lista.iter().enumerate() {
        let quando = d
            .get_datetime("dataCriacao")
            .map(|t| crate::util::marca_discord(t.timestamp_millis(), 'R'))
            .unwrap_or_default();
        let acusado = Some(texto(d, "acusado"))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "?".into());
        linhas.push(format!(
            "**{}.** {} — acusado `{acusado}` • {quando}",
            i + 1,
            link_do_topico(d)
        ));
    }
    let resto = total.saturating_sub(lista.len() as u64);
    if resto > 0 {
        linhas.push(format!("… e mais **{resto}**."));
    }
    linhas.join("\n")
}

// ---------- testes obrigatórios ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Situacao {
    pub id: String,
    pub titulo: String,
    pub obrigatorio: bool,
    /// novo, reprovado, vencido ou aprovado.
    pub situacao: &'static str,
    pub vence_em: Option<i64>,
}

/// `situacaoNoTeste`.
pub fn situacao_no_teste(
    validade_dias: i64,
    ultima: Option<(bool, i64)>,
    agora: i64,
) -> (&'static str, Option<i64>) {
    let Some((aprovado, em)) = ultima else {
        return ("novo", None);
    };
    if !aprovado {
        return ("reprovado", None);
    }
    if validade_dias <= 0 {
        return ("aprovado", None);
    }
    let vence = em + validade_dias * DIA_MS;
    (
        if vence <= agora {
            "vencido"
        } else {
            "aprovado"
        },
        Some(vence),
    )
}

fn numero(d: &Document, campo: &str) -> i64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(clippy::cast_possible_truncation, reason = "dias de validade")]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// `situacaoDaPessoa`: testes publicados do servidor, com a situação da pessoa em cada um.
pub async fn situacao_da_pessoa(
    dados: &Dados,
    guild: &str,
    usuario: &str,
    agora: i64,
) -> mongodb::error::Result<Vec<Situacao>> {
    let (Some(testes_col), Some(resp_col)) = (
        dados.banco.secundaria("testestaffs"),
        dados.banco.secundaria("testerespostas"),
    ) else {
        return Ok(Vec::new());
    };
    let mut testes = Vec::new();
    let mut c = testes_col
        .find(doc! { "guildId": guild })
        .sort(doc! { "criadoEm": 1, "_id": 1 })
        .projection(doc! { "titulo": 1, "ativo": 1, "obrigatorio": 1, "validadeDias": 1, "perguntas.id": 1 })
        .await?;
    while let Some(t) = c.next().await {
        testes.push(t?);
    }
    let mut respostas = Vec::new();
    let mut c = resp_col
        .find(doc! { "guildId": guild, "usuarioId": usuario })
        .sort(doc! { "em": -1 })
        .limit(300)
        .projection(doc! { "testeId": 1, "aprovado": 1, "em": 1 })
        .await?;
    while let Some(r) = c.next().await {
        respostas.push(r?);
    }
    let mais_antigo = testes.first().map(|t| texto(t, "_id"));
    Ok(testes
        .iter()
        .filter(|t| {
            t.get_bool("ativo") != Ok(false)
                && t.get_array("perguntas").is_ok_and(|p| !p.is_empty())
        })
        .map(|t| {
            let id = texto(t, "_id");
            let ultima = respostas
                .iter()
                .find(|r| {
                    let tid = texto(r, "testeId");
                    let tid = if tid.is_empty() {
                        mais_antigo.clone().unwrap_or_default()
                    } else {
                        tid
                    };
                    tid == id
                })
                .map(|r| {
                    (
                        r.get_bool("aprovado").unwrap_or(false),
                        r.get_datetime("em")
                            .map(|d| d.timestamp_millis())
                            .unwrap_or(0),
                    )
                });
            let (situacao, vence_em) = situacao_no_teste(numero(t, "validadeDias"), ultima, agora);
            Situacao {
                id,
                titulo: texto(t, "titulo"),
                obrigatorio: t.get_bool("obrigatorio").unwrap_or(false),
                situacao,
                vence_em,
            }
        })
        .collect())
}

type Pendencias = (usize, Vec<Situacao>);
static GUARDADAS: LazyLock<Mutex<HashMap<String, (Instant, Pendencias)>>> =
    LazyLock::new(Mutex::default);

/// `pendenciasDeTeste`: total sem aprovação em dia e os obrigatórios, guardado por 30 s.
pub async fn pendencias_de_teste(
    dados: &Dados,
    guild: &str,
    usuario: &str,
) -> mongodb::error::Result<Pendencias> {
    let chave = format!("{guild}:{usuario}");
    if let Some((em, p)) = GUARDADAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&chave)
        && em.elapsed() < GUARDAR_POR
    {
        return Ok(p.clone());
    }
    let todos = situacao_da_pessoa(
        dados,
        guild,
        usuario,
        althea_mongo::bson::DateTime::now().timestamp_millis(),
    )
    .await?;
    let pendentes: Vec<Situacao> = todos
        .into_iter()
        .filter(|s| s.situacao != "aprovado")
        .collect();
    let p: Pendencias = (
        pendentes.len(),
        pendentes.into_iter().filter(|s| s.obrigatorio).collect(),
    );
    let mut t = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    if t.len() > 2000 {
        t.clear();
    }
    t.insert(chave, (Instant::now(), (p.0, p.1.clone())));
    Ok(p)
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
/// `esquecerPendencias`.
pub fn esquecer_pendencias(guild: &str, usuario: Option<&str>) {
    let mut t = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    match usuario {
        Some(u) => {
            t.remove(&format!("{guild}:{u}"));
        }
        None => t.retain(|k, _| !k.starts_with(&format!("{guild}:"))),
    }
}

pub fn aviso_de_testes(obrigatorios: &[Situacao], site_url: Option<&str>) -> String {
    let motivo = |s: &str| match s {
        "novo" => "ainda não fez",
        "reprovado" => "não foi aprovado",
        _ => "aprovação vencida",
    };
    let mut linhas = vec![
        "🚫 **Você ainda não pode reivindicar denúncias.**".to_owned(),
        if obrigatorios.len() == 1 {
            "Falta a aprovação em um teste obrigatório da staff:".to_owned()
        } else {
            format!(
                "Falta a aprovação em {} testes obrigatórios da staff:",
                obrigatorios.len()
            )
        },
        String::new(),
    ];
    linhas.extend(
        obrigatorios
            .iter()
            .take(8)
            .map(|i| format!("• **{}** ({})", i.titulo, motivo(i.situacao))),
    );
    linhas.push(String::new());
    let site = site_url.unwrap_or_default().trim().trim_end_matches('/');
    linhas.push(if site.starts_with("https://") {
        format!("Faça pelo site: {site}/#/teste")
    } else {
        "Faça os testes pelo site, na área da staff.".into()
    });
    linhas.join("\n")
}

/// As duas conferências antes de "Reivindicar". `true`: bloqueou (a pessoa já foi avisada).
/// Numa falha de consulta libera: o atendimento não trava por problema técnico.
pub async fn bloqueada(
    _ctx: &Context,
    dados: &Dados,
    guild: u64,
    topico: ChannelId,
    user: u64,
    cargos: &[RoleId],
    r: &Resposta,
) -> bool {
    let Ok(Some(config)) = dados.banco.config_do_servidor(guild).await else {
        return false;
    };
    // Testes obrigatórios (o responsável fica de fora).
    let responsavel = config
        .cargos
        .responsavel_admin
        .is_some_and(|c| cargos.contains(&RoleId::new(c)));
    if !responsavel {
        match pendencias_de_teste(dados, &guild.to_string(), &user.to_string()).await {
            Ok((_, obrigatorios)) if !obrigatorios.is_empty() => {
                r.dizer(&aviso_de_testes(
                    &obrigatorios,
                    std::env::var("SITE_URL").ok().as_deref(),
                ))
                .await;
                return true;
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(
                "[Testes] Falha ao conferir os testes obrigatórios; liberando a reivindicação: {e}"
            ),
        }
    }
    // Pendentes mais antigas no mesmo canal.
    if !config.bloquear_reivindicacao_com_pendentes {
        return false;
    }
    match pendentes_anteriores(dados, guild, topico).await {
        Ok(Some((total, lista))) => {
            r.dizer(&aviso_de_pendentes(total, &lista)).await;
            tracing::info!(
                "[BloqueioReivindicar] {user} BLOQUEADO: {total} pendente(s) anterior(es)."
            );
            true
        }
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(
                "[BloqueioReivindicar] Falha ao verificar pendentes; liberando reivindicação: {e}"
            );
            false
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn avisos() {
        assert_eq!(situacao_no_teste(0, None, 0), ("novo", None));
        assert_eq!(
            situacao_no_teste(0, Some((false, 0)), 0),
            ("reprovado", None)
        );
        assert_eq!(
            situacao_no_teste(0, Some((true, 0)), 99),
            ("aprovado", None)
        );
        assert_eq!(
            situacao_no_teste(1, Some((true, 0)), DIA_MS),
            ("vencido", Some(DIA_MS))
        );
        assert_eq!(situacao_no_teste(2, Some((true, 0)), DIA_MS).0, "aprovado");
        let d = doc! { "guildId": "1", "threadId": "2", "acusado": "55" };
        let a = aviso_de_pendentes(7, &[d]);
        assert!(a.contains("Há **7** denúncias mais antigas ainda pendentes"));
        assert!(a.contains("**1.** https://discord.com/channels/1/2 — acusado `55` • "));
        assert!(a.ends_with("… e mais **6**."));
        let s = Situacao {
            id: "1".into(),
            titulo: "Regras".into(),
            obrigatorio: true,
            situacao: "novo",
            vence_em: None,
        };
        let t = aviso_de_testes(&[s], Some("https://a.com/"));
        assert!(
            t.contains("• **Regras** (ainda não fez)")
                && t.ends_with("Faça pelo site: https://a.com/#/teste")
        );
    }
}
