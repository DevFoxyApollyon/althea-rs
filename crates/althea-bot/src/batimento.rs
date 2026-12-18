//! Batimento do bot (`utils/batimento.js`): a cada minuto grava que está vivo
//! (com a memória e o que está fazendo). A hospedagem mata o processo sem deixar
//! log; na volta, o bot vê que a execução anterior não marcou a saída e registra
//! a queda: no log e na Saúde do site. Coleção `batimentobots` (secundário,
//! permanente), documento `_id: "bot"`, o mesmo do Node.

use std::path::{Path, PathBuf};
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use serde_json::{Value, json};

use crate::estado::Dados;

const INTERVALO: Duration = Duration::from_secs(60);
const QUEDAS_GUARDADAS: i32 = 10;
const COLECAO: &str = "batimentobots";

fn arquivo_saida() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_default()
        .join(".althea-saida")
}

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

/// Marca de saída limpa num arquivo, gravada na hora ao receber o sinal de
/// desligar (a hospedagem às vezes encerra antes de o banco gravar).
pub fn marcar_saida_local(motivo: &str) {
    marcar_saida_em(&arquivo_saida(), motivo, agora_ms());
}

fn marcar_saida_em(arquivo: &Path, motivo: &str, em: i64) {
    let motivo: String = motivo.chars().take(100).collect();
    let _ = std::fs::write(arquivo, json!({ "em": em, "motivo": motivo }).to_string());
}

/// Lê e apaga a marca: `(em, motivo)`.
fn ler_saida_em(arquivo: &Path) -> Option<(i64, String)> {
    let texto = std::fs::read_to_string(arquivo).ok()?;
    let _ = std::fs::remove_file(arquivo);
    let v: Value = serde_json::from_str(&texto).ok()?;
    Some((
        v.get("em")?.as_i64()?,
        v.get("motivo")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    ))
}

/// A execução anterior caiu? (sem saída marcada e com um batimento gravado).
/// Se a marca do arquivo for depois do último batimento, saiu limpa.
pub fn queda_da_execucao_anterior(
    doc: Option<&Document>,
    saida_local: Option<i64>,
) -> Option<Document> {
    let d = doc?;
    let vivo = d.get_datetime("vivoEm").ok()?;
    if matches!(d.get("encerradoEm"), Some(Bson::DateTime(_))) {
        return None;
    }
    if let Some(em) = saida_local
        && em >= vivo.timestamp_millis() - 5000
    {
        return None;
    }
    Some(doc! {
        "em": *vivo,
        "iniciadoEm": d.get("iniciadoEm").cloned().unwrap_or(Bson::Null),
        "rssMb": d.get("rssMb").cloned().unwrap_or(Bson::Null),
        "atividade": d.get_str("atividade").unwrap_or(""),
    })
}

fn rss(dados: &Dados) -> i64 {
    i64::try_from(crate::memoria::rss_mb(dados)).unwrap_or(0)
}

async fn bater(dados: &Dados) -> Result<(), String> {
    let Some(col) = dados.banco.secundaria(COLECAO) else {
        return Ok(());
    };
    col.update_one(
        doc! { "_id": "bot" },
        doc! { "$set": { "vivoEm": DateTime::now(), "rssMb": rss(dados), "atividade": crate::memoria::atividade_atual() } },
    )
    .upsert(true)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn hora_de_brasilia(ms: i64) -> String {
    let s = ms.div_euclid(1000) - 3 * 3600;
    let dias = s.div_euclid(86_400);
    let resto = s.rem_euclid(86_400);
    let (a, m, d) = crate::retencao::civil(dias);
    format!(
        "{d:02}/{m:02}/{a}, {:02}:{:02}:{:02}",
        resto / 3600,
        resto % 3600 / 60,
        resto % 60
    )
}

pub fn iniciar(dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        tokio::spawn(async move {
            let Some(col) = dados.banco.secundaria(COLECAO) else {
                return;
            };
            let anterior = col.find_one(doc! { "_id": "bot" }).await.ok().flatten();
            let saida = ler_saida_em(&arquivo_saida()).map(|(em, _)| em);
            let queda = queda_da_execucao_anterior(anterior.as_ref(), saida);
            if let Some(q) = &queda {
                let em = q.get_datetime("em").map(|d| d.timestamp_millis()).unwrap_or(0);
                let rss_q = q.get("rssMb").and_then(Bson::as_f64).or_else(|| q.get("rssMb").and_then(Bson::as_i64).map(|v| v as f64));
                let atividade = q.get_str("atividade").unwrap_or("");
                let memoria_alta = rss_q.unwrap_or(0.0) >= 2000.0;
                tracing::warn!(
                    "[Queda] A execução anterior parou sem avisar por volta de {} (memória {} MB{}). {}",
                    hora_de_brasilia(em),
                    rss_q.map_or_else(|| "?".to_owned(), |v| format!("{v:.0}")),
                    if atividade.is_empty() { String::new() } else { format!(", fazendo: {atividade}") },
                    if memoria_alta {
                        "Memória alta: provavelmente a hospedagem encerrou o processo pelo limite do plano."
                    } else {
                        "Memória normal: se alguém reiniciou ou subiu o bot pelo painel nessa hora, foi isso; senão, o processo caiu sem erro."
                    }
                );
            }
            let agora = DateTime::now();
            let mut atualizacao = doc! { "$set": {
                "iniciadoEm": agora, "vivoEm": agora, "encerradoEm": Bson::Null, "motivoSaida": "",
                "rssMb": rss(dados), "atividade": "",
            } };
            if let Some(q) = queda {
                atualizacao.insert("$push", doc! { "quedas": { "$each": [q], "$slice": -QUEDAS_GUARDADAS } });
            }
            if let Err(erro) = col.update_one(doc! { "_id": "bot" }, atualizacao).upsert(true).await {
                tracing::warn!("Batimento: não foi possível gravar: {erro}");
            }
            crate::agendador::agendar("batimento", INTERVALO, None, move || async move {
                let _ = bater(dados).await;
                Ok(())
            });
        });
    });
}

/// Saída limpa (desligar, reinício pela memória): marca para não contar como queda.
pub async fn registrar_saida(dados: &Dados, motivo: &str) {
    let Some(col) = dados.banco.secundaria(COLECAO) else {
        return;
    };
    let motivo: String = motivo.chars().take(100).collect();
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        col.update_one(
            doc! { "_id": "bot" },
            doc! { "$set": { "encerradoEm": DateTime::now(), "motivoSaida": motivo } },
        ),
    )
    .await;
}

/// Para a Saúde do site: quando ligou e as últimas quedas (a mais nova primeiro).
pub async fn resumo_do_batimento(dados: &Dados) -> Value {
    let doc = match dados.banco.secundaria(COLECAO) {
        Some(col) => col.find_one(doc! { "_id": "bot" }).await.ok().flatten(),
        None => None,
    };
    let data = |v: Option<&Bson>| match v {
        Some(Bson::DateTime(d)) => json!(crate::site::data_iso(d.timestamp_millis())),
        _ => Value::Null,
    };
    let quedas: Vec<Value> = doc
        .as_ref()
        .and_then(|d| d.get_array("quedas").ok())
        .map(|l| {
            l.iter()
                .rev()
                .filter_map(Bson::as_document)
                .map(|q| {
                    json!({
                        "em": data(q.get("em")), "iniciadoEm": data(q.get("iniciadoEm")),
                        "rssMb": q.get("rssMb").cloned().map_or(Value::Null, |b| b.into_relaxed_extjson()),
                        "atividade": q.get_str("atividade").unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "iniciadoEm": data(doc.as_ref().and_then(|d| d.get("iniciadoEm"))), "quedas": quedas })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn queda() {
        let vivo = DateTime::from_millis(1_000_000);
        let caiu =
            doc! { "vivoEm": vivo, "encerradoEm": Bson::Null, "rssMb": 900, "atividade": "x" };
        assert!(queda_da_execucao_anterior(Some(&caiu), None).is_some());
        // Marca de saída depois do último batimento: saiu limpa.
        assert!(queda_da_execucao_anterior(Some(&caiu), Some(999_000)).is_none());
        assert!(queda_da_execucao_anterior(Some(&caiu), Some(900_000)).is_some());
        let limpa = doc! { "vivoEm": vivo, "encerradoEm": DateTime::from_millis(1_000_500) };
        assert!(queda_da_execucao_anterior(Some(&limpa), None).is_none());
        assert!(queda_da_execucao_anterior(None, None).is_none());
    }

    #[test]
    fn arquivo_de_saida() {
        let pasta = std::env::temp_dir().join(format!("althea-saida-{}", std::process::id()));
        marcar_saida_em(&pasta, "SIGTERM", 123);
        assert_eq!(ler_saida_em(&pasta), Some((123, "SIGTERM".to_owned())));
        assert_eq!(ler_saida_em(&pasta), None);
    }

    #[test]
    fn hora() {
        // 2026-01-01T03:00:00Z = 01/01/2026 00:00:00 em Brasília.
        assert_eq!(hora_de_brasilia(1_767_236_400_000), "01/01/2026, 00:00:00");
    }
}
