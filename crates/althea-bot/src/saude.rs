//! `GET /saude`: o estado do bot para um monitor externo (UptimeRobot e parecidos).
//!
//! 200 com tudo no ar; 503 com o Discord ou um banco fora. A fila parada não muda o status:
//! quase sempre é a gamemode desligada, não o bot (ela tem os próprios alertas). A rota é
//! pública, então só diz o que está no ar e quantos pedidos esperam: nenhum nome ou ID.

use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, doc};
use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::estado::Dados;

/// A mesma resposta vale por este tempo: muitas chamadas não viram muitas idas ao banco.
const VALE_POR: Duration = Duration::from_secs(10);
const PRAZO_DA_FILA: Duration = Duration::from_secs(3);

static ULTIMA: Mutex<Option<(Instant, StatusCode, Value)>> = Mutex::const_new(None);

async fn discord_conectado() -> bool {
    match crate::estado::FRAGMENTOS.get() {
        Some(f) => f
            .runners
            .lock()
            .await
            .values()
            .any(|r| r.stage == serenity::ConnectionStage::Connected),
        None => false,
    }
}

/// Pedidos esperando a gamemode, há quantos minutos espera o mais antigo, e os incertos.
async fn fila(dados: &Dados) -> Option<Value> {
    let col = dados.banco.secundaria("pontepedidosgm")?;
    let esperando = doc! { "status": "aprovado" };
    let (total, antigo, incertos) = tokio::try_join!(
        async { col.count_documents(esperando.clone()).await },
        async {
            col.find_one(esperando.clone())
                .sort(doc! { "criadoEm": 1 })
                .projection(doc! { "criadoEm": 1 })
                .await
        },
        async { col.count_documents(doc! { "status": "incerto" }).await },
    )
    .ok()?;
    let agora = althea_mongo::bson::DateTime::now().timestamp_millis();
    let minutos = antigo.and_then(|d| match d.get("criadoEm") {
        Some(Bson::DateTime(em)) => Some((agora - em.timestamp_millis()).max(0) / 60_000),
        _ => None,
    });
    Some(json!({ "esperando": total, "maisAntigoMin": minutos, "incertos": incertos }))
}

/// O status e o corpo. `secundario` é `None` quando o bot roda sem esse banco.
fn montar(
    discord: bool,
    principal: bool,
    secundario: Option<bool>,
    fila: Option<Value>,
) -> (StatusCode, Value) {
    let ok = discord && principal && secundario != Some(false);
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let corpo = json!({
        "ok": ok, "servico": "althea", "versao": althea_api::VERSAO, "discord": discord,
        "bancos": { "principal": principal, "secundario": secundario },
        "fila": fila,
    });
    (status, corpo)
}

async fn conferir(dados: &Dados) -> (StatusCode, Value) {
    let ping_secundario = async {
        match dados.banco.db_secundario() {
            Some(s) => Some(crate::saude_banco::ping(s).await.is_some()),
            None => None,
        }
    };
    let (discord, principal, secundario) = tokio::join!(
        discord_conectado(),
        crate::saude_banco::ping(dados.banco.db_principal()),
        ping_secundario,
    );
    let fila = if secundario == Some(true) {
        tokio::time::timeout(PRAZO_DA_FILA, fila(dados))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    montar(discord, principal.is_some(), secundario, fila)
}

async fn responder(dados: &'static Dados) -> Response {
    // O cadeado fica preso durante a conferência: chamadas juntas esperam a mesma resposta.
    let mut ultima = ULTIMA.lock().await;
    let (status, corpo) = match ultima.as_ref() {
        Some((em, status, corpo)) if em.elapsed() < VALE_POR => (*status, corpo.clone()),
        _ => {
            let (status, corpo) = conferir(dados).await;
            *ultima = Some((Instant::now(), status, corpo.clone()));
            (status, corpo)
        }
    };
    drop(ultima);
    (status, [(header::CACHE_CONTROL, "no-store")], Json(corpo)).into_response()
}

pub fn rota(dados: &'static Dados) -> MethodRouter {
    get(move || responder(dados))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn status_de_cada_situacao() {
        let ok = StatusCode::OK;
        let fora = StatusCode::SERVICE_UNAVAILABLE;
        assert_eq!(montar(true, true, Some(true), None).0, ok);
        // Sem banco secundário configurado não é queda.
        assert_eq!(montar(true, true, None, None).0, ok);
        assert_eq!(montar(false, true, Some(true), None).0, fora);
        assert_eq!(montar(true, false, Some(true), None).0, fora);
        let (status, corpo) = montar(true, true, Some(false), None);
        assert_eq!(status, fora);
        assert_eq!(corpo["ok"], false);
        assert_eq!(corpo["bancos"]["secundario"], false);
    }

    #[tokio::test]
    async fn conta_a_fila_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_saude_p?"),
            Some(&uri.replace("/?", "/althea_saude_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        let col = dados.banco.secundaria("pontepedidosgm").expect("sec");
        col.drop().await.ok();
        let agora = althea_mongo::bson::DateTime::now().timestamp_millis();
        let ha = |min: i64| althea_mongo::bson::DateTime::from_millis(agora - min * 60_000);
        col.insert_many([
            doc! { "status": "aprovado", "criadoEm": ha(3) },
            doc! { "status": "aprovado", "criadoEm": ha(12) },
            doc! { "status": "incerto", "criadoEm": ha(90) },
            doc! { "status": "aplicada", "criadoEm": ha(500) },
        ])
        .await
        .expect("insere");
        let (status, corpo) = conferir(&dados).await;
        // Sem Discord neste teste: 503, com os bancos no ar e a fila contada.
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            corpo["bancos"],
            json!({ "principal": true, "secundario": true })
        );
        assert_eq!(
            corpo["fila"],
            json!({ "esperando": 2, "maisAntigoMin": 12, "incertos": 1 })
        );
        col.drop().await.ok();
    }
}
