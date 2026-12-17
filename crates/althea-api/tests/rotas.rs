use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn chamar(metodo: &str, caminho: &str, corpo: Body) -> (StatusCode, Value) {
    let pedido = Request::builder()
        .method(metodo)
        .uri(caminho)
        .body(corpo)
        .expect("pedido");
    let resposta = althea_api::app(None)
        .oneshot(pedido)
        .await
        .expect("resposta");
    let status = resposta.status();
    let bytes = resposta
        .into_body()
        .collect()
        .await
        .expect("corpo")
        .to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json")
    };
    (status, json)
}

#[tokio::test]
async fn saude_responde_ok_com_a_versao() {
    let (status, corpo) = chamar("GET", "/saude", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        corpo,
        json!({ "ok": true, "servico": "althea-api", "versao": althea_api::VERSAO })
    );
}

#[tokio::test]
async fn rota_desconhecida_da_404_no_formato_da_api_em_node() {
    let (status, corpo) = chamar("GET", "/nao/existe", Body::empty()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        corpo,
        json!({ "ok": false, "erro": "Rota não encontrada." })
    );
}

#[tokio::test]
async fn corpo_grande_demais_e_recusado() {
    let grande = vec![b'a'; 64 * 1024 + 1];
    let pedido = Request::builder()
        .method("POST")
        .uri("/saude")
        .header("content-length", grande.len())
        .body(Body::from(grande))
        .expect("pedido");
    let resposta = althea_api::app(None)
        .oneshot(pedido)
        .await
        .expect("resposta");
    assert_eq!(resposta.status(), StatusCode::PAYLOAD_TOO_LARGE);
}
