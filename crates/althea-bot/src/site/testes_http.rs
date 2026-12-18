//! O site de ponta a ponta (sem Discord): cookie de sessão, guarda da `/api`, origem,
//! sessões, login e arquivos.

use std::sync::Arc;

use althea_mongo::bson::doc;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use poise::serenity_prelude as serenity;
use serde_json::{Map, Value, json};
use tower::ServiceExt as _;

use super::*;

const SEGREDO: &str = "segredo-de-teste-com-mais-de-32-letras";
const ORIGEM: &str = "http://localhost:8080";

fn cookie_de(id: &str, sid: &str) -> String {
    let mut dados = Map::new();
    dados.insert("id".into(), json!(id));
    dados.insert("nome".into(), json!("Ana"));
    dados.insert("sid".into(), json!(sid));
    format!(
        "{COOKIE_SESSAO}={}",
        sessao::criar_token(dados, SEGREDO, DURACAO_SESSAO_MS, agora())
    )
}

async fn pedir(app: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let r = app.clone().oneshot(req).await.expect("responde");
    let (partes, corpo) = r.into_parts();
    let bytes = axum::body::to_bytes(corpo, 1 << 20).await.expect("corpo");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (partes.status, partes.headers, json)
}

#[tokio::test]
async fn site_de_ponta_a_ponta() {
    let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
        return;
    };
    let banco = crate::banco::Banco::conectar(
        &uri.replace("/?", "/althea_site_p?"),
        Some(&uri.replace("/?", "/althea_site_s?")),
    )
    .await
    .expect("conecta");
    let dados: &'static Dados = Box::leak(Box::new(Dados::new(banco, None, None)));
    let logins = dados.banco.secundaria("loginsites").expect("sec");
    logins.drop().await.ok();
    let config = ConfigSite {
        origem: ORIGEM.into(),
        seguro: false,
        client_id: "123".into(),
        client_secret: "s".into(),
        segredo: SEGREDO.into(),
    };
    let pasta = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/public");
    let site = Arc::new(Site::new(
        Some(config),
        dados,
        Arc::new(serenity::Cache::new()),
        Arc::new(serenity::Http::new("")),
        Some(pasta),
    ));
    let app = app(Arc::clone(&site), Router::new());
    let get = |caminho: &str| Request::get(caminho).body(Body::empty()).expect("pedido");

    // Sem login: a /api pede para entrar; a /api/site é pública.
    let (status, h, corpo) = pedir(&app, get("/api/sessoes")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        corpo["erro"],
        "Entre com sua conta do Discord para continuar."
    );
    assert_eq!(
        h.get("x-frame-options").map(|v| v.as_bytes()),
        Some(&b"DENY"[..])
    );
    assert!(h.get("content-security-policy").is_some());
    assert!(h.get("strict-transport-security").is_none());
    let (status, _, corpo) = pedir(&app, get("/api/site")).await;
    assert_eq!(
        (status, corpo),
        (
            StatusCode::OK,
            json!({ "nome": "Denúncias", "icone": null })
        )
    );

    // Alterar sem a origem do site: recusado.
    let (status, _, corpo) = pedir(
        &app,
        Request::post("/auth/sair").body(Body::empty()).expect("p"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(corpo["erro"], "Origem da requisição não permitida.");

    // Logado, com duas sessões registradas.
    for (sid, ip) in [("sid-a", "1.1.1.1"), ("sid-b", "2.2.2.2")] {
        let login = sessoes::Login {
            usuario_id: "77".into(),
            nome: "Ana".into(),
            ip: ip.into(),
            agente: "teste".into(),
            sid: sid.into(),
        };
        let novo = sessoes::registrar_login(dados, &login).await;
        assert_eq!(novo, sid == "sid-b", "IP novo só no segundo login");
    }
    let salvo = logins
        .find_one(doc! { "sid": "sid-a" })
        .await
        .expect("lê")
        .expect("tem");
    assert!(salvo.get_datetime("dataRetencaoAte").is_ok());
    let a = cookie_de("77", "sid-a");
    let com_cookie = |metodo: &str, caminho: &str, corpo: &str| {
        Request::builder()
            .method(metodo)
            .uri(caminho)
            .header(header::COOKIE, &a)
            .header(header::ORIGIN, ORIGEM)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(corpo.to_owned()))
            .expect("pedido")
    };
    let (status, h, corpo) = pedir(&app, com_cookie("GET", "/api/sessoes", "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"no-store"[..])
    );
    let lista = corpo["sessoes"].as_array().expect("lista");
    assert_eq!(lista.len(), 2);
    assert_eq!(lista.iter().filter(|s| s["atual"] == true).count(), 1);
    assert_eq!(corpo["semIdentificador"], false);
    let (status, _, corpo) = pedir(&app, com_cookie("GET", "/api/nada", "")).await;
    assert_eq!(
        (status, corpo["erro"].as_str()),
        (StatusCode::NOT_FOUND, Some("Rota não encontrada."))
    );

    // Encerra as outras: a sessão B deixa de valer na hora.
    let (status, _, corpo) = pedir(
        &app,
        com_cookie("POST", "/api/sessoes/encerrar", r#"{"outras":true}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        corpo["mensagem"],
        "1 sessão(ões) encerrada(s). Só este aparelho continua logado."
    );
    let b = Request::get("/api/sessoes")
        .header(header::COOKIE, cookie_de("77", "sid-b"))
        .body(Body::empty())
        .expect("p");
    assert_eq!(pedir(&app, b).await.0, StatusCode::UNAUTHORIZED);
    let (status, _, corpo) = pedir(
        &app,
        com_cookie("POST", "/api/sessoes/encerrar", r#"{"id":"xyz"}"#),
    )
    .await;
    assert_eq!(
        (status, corpo["erro"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Sessão inválida."))
    );
    let (status, _, _) = pedir(&app, com_cookie("POST", "/api/sessoes/encerrar", "{ruim")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Sair: o cookie é apagado e a sessão A também para de valer.
    let (status, h, corpo) = pedir(&app, com_cookie("POST", "/auth/sair", "")).await;
    assert_eq!((status, corpo), (StatusCode::OK, json!({ "ok": true })));
    let apagado = h
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(apagado.starts_with("althea_sessao=;"));
    assert_eq!(
        pedir(&app, com_cookie("GET", "/api/sessoes", "")).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Entrar: vai ao Discord com o estado guardado num cookie assinado.
    let (status, h, _) = pedir(&app, get("/auth/entrar?destino=/admin")).await;
    assert_eq!(status, StatusCode::FOUND);
    let destino = h
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(destino.starts_with("https://discord.com/oauth2/authorize?client_id=123&response_type=code&scope=identify&redirect_uri=http%3A%2F%2Flocalhost%3A8080%2Fauth%2Fretorno&state="));
    let estado = h
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let token = estado
        .trim_start_matches("althea_estado=")
        .split(';')
        .next()
        .unwrap_or_default();
    let lido = sessao::ler_token(Some(token), SEGREDO, agora()).expect("estado");
    assert_eq!(lido["destino"], "/admin");
    assert!(destino.contains(&format!(
        "state={}",
        lido["estado"].as_str().unwrap_or_default()
    )));
    // Retorno sem o estado certo: volta com erro, sem chamar o Discord.
    let (status, h, _) = pedir(&app, get("/auth/retorno?code=1&state=outro")).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        h.get(header::LOCATION).map(|v| v.as_bytes()),
        Some(&b"/?erro=login"[..])
    );

    // Telas: a página inicial aponta para os arquivos da versão, que ficam guardados um ano.
    let r = app.clone().oneshot(get("/")).await.expect("responde");
    assert_eq!(
        r.headers().get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"no-store"[..])
    );
    let html = String::from_utf8(
        axum::body::to_bytes(r.into_body(), 1 << 20)
            .await
            .expect("c")
            .to_vec(),
    )
    .expect("utf8");
    assert!(html.contains(&format!("/v/{}/app.js", site.versao)));
    assert!(html.contains("rel=\"modulepreload\""));
    let (status, h, _) = pedir(&app, get(&format!("/v/{}/estilo.css", site.versao))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"public, max-age=31536000, immutable"[..])
    );
    let (status, h, _) = pedir(&app, get("/sw.js")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"no-store"[..])
    );
    let (_, h, _) = pedir(&app, get("/logo.png")).await;
    assert_eq!(
        h.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"public, max-age=86400"[..])
    );
}
