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
    // Com o navegador pedindo, o CSS vai comprimido.
    let (_, h, _) = pedir(
        &app,
        Request::builder()
            .uri(format!("/v/{}/estilo.css", site.versao))
            .header(header::ACCEPT_ENCODING, "br, gzip")
            .body(Body::empty())
            .expect("pedido"),
    )
    .await;
    assert_eq!(
        h.get(header::CONTENT_ENCODING).map(|v| v.as_bytes()),
        Some(&b"br"[..])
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

/// `/admin`: 404 para quem não foi liberado (ID só deste teste: a lista de bloqueados é
/// global e `bloqueio::bloqueia_e_le` bloqueia outro); liberado lê, mas precisa do token CSRF
/// para mudar algo e não faz o que é só do dono.
#[tokio::test]
async fn painel_admin() {
    let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
        return;
    };
    let banco = crate::banco::Banco::conectar(
        &uri.replace("/?", "/althea_admin_p?"),
        Some(&uri.replace("/?", "/althea_admin_s?")),
    )
    .await
    .expect("conecta");
    let dados: &'static Dados = Box::leak(Box::new(Dados::new(banco, None, None)));
    let acessos = dados.banco.secundaria("ponteacessosadmin").expect("sec");
    acessos.drop().await.ok();
    acesso_admin::limpar_cache();
    let config = ConfigSite {
        origem: ORIGEM.into(),
        seguro: false,
        client_id: "123".into(),
        client_secret: "s".into(),
        segredo: SEGREDO.into(),
    };
    let site = Arc::new(Site::new(
        Some(config),
        dados,
        Arc::new(serenity::Cache::new()),
        Arc::new(serenity::Http::new("")),
        None,
    ));
    let app = app(Arc::clone(&site), Router::new());
    let login = sessoes::Login {
        usuario_id: "555444333222111000".into(),
        nome: "Ana".into(),
        ip: "1.1.1.1".into(),
        agente: "teste".into(),
        sid: "sid-admin".into(),
    };
    sessoes::registrar_login(dados, &login).await;
    let cookie = cookie_de("555444333222111000", "sid-admin");
    let pedido = |metodo: &str, caminho: &str, csrf: Option<&str>, corpo: &str| {
        let mut b = Request::builder()
            .method(metodo)
            .uri(caminho)
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, ORIGEM)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = csrf {
            b = b.header("x-csrf", t);
        }
        b.body(Body::from(corpo.to_owned())).expect("pedido")
    };

    // Não liberado: a rota nem existe.
    let (status, _, _) = pedir(&app, pedido("GET", "/admin/api/status", None, "")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = pedir(
        &app,
        Request::get("/admin/").body(Body::empty()).expect("p"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    acessos
        .insert_one(doc! { "userId": "555444333222111000", "nome": "Ana", "adicionadoPor": "1" })
        .await
        .expect("grava");
    acesso_admin::limpar_cache();
    for caminho in ["/admin/", "/admin/admin.js", "/admin/admin.css"] {
        let (status, _, _) = pedir(&app, pedido("GET", caminho, None, "")).await;
        assert_eq!(status, StatusCode::OK, "{caminho}");
    }
    let (status, _, _) = pedir(&app, pedido("GET", "/admin/nada", None, "")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, h, _) = pedir(&app, pedido("GET", "/admin", None, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"no-store"[..])
    );
    let (status, _, corpo) = pedir(&app, pedido("GET", "/admin/api/csrf", None, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(corpo["dono"], false);
    let token = corpo["csrf"].as_str().expect("token").to_owned();
    for rota in [
        "/admin/api/status",
        "/admin/api/servidores",
        "/admin/api/gamemode/incertos",
        "/admin/api/atividade",
        "/admin/api/uso?acao=gm",
        "/admin/api/codigos",
        "/admin/api/gamemode/conexoes",
        "/admin/api/gamemode/pedidos",
        "/admin/api/gamemode/bans?horas=48",
        "/admin/api/chave",
        "/admin/api/gamemode/guia",
    ] {
        let (status, _, corpo) = pedir(&app, pedido("GET", rota, None, "")).await;
        assert_eq!(status, StatusCode::OK, "{rota}: {corpo}");
    }
    // Mudar sem token: recusado; com token, o que é do dono continua fechado.
    let (status, _, corpo) = pedir(&app, pedido("POST", "/admin/api/codigos", None, "{}")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(corpo["erro"], "Token CSRF inválido. Recarregue a página.");
    let (status, _, corpo) = pedir(
        &app,
        pedido("POST", "/admin/api/codigos", Some(&token), "{}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(corpo["erro"], "Só o dono do bot pode fazer isso.");
    let (status, _, corpo) = pedir(
        &app,
        pedido(
            "POST",
            "/admin/api/gamemode/conexoes/xyz/pausar",
            Some(&token),
            "{}",
        ),
    )
    .await;
    assert_eq!(
        (status, corpo["erro"].clone()),
        (StatusCode::BAD_REQUEST, json!("ID inválido."))
    );
    let (status, _, corpo) = pedir(
        &app,
        pedido(
            "POST",
            "/admin/api/gamemode/conexoes/0123456789abcdef01234567/pausar",
            Some(&token),
            "{\"pausada\":true}",
        ),
    )
    .await;
    assert_eq!((status, corpo), (StatusCode::OK, json!({ "ok": false })));
    acessos.drop().await.ok();
    acesso_admin::limpar_cache();
}

/// Depois da troca a gamemode fala direto com o app (sem o Node): `/ponte/gm/v1` passa pela
/// porta do site sem Origin nem sessão e chega à autenticação por HMAC.
#[tokio::test]
async fn gamemode_direto_pelo_app() {
    let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
        return;
    };
    let banco = crate::banco::Banco::conectar(
        &uri.replace("/?", "/althea_gmdireto_p?"),
        Some(&uri.replace("/?", "/althea_gmdireto_s?")),
    )
    .await
    .expect("conecta");
    let ponte = althea_mongo::Ponte::com_banco(banco.db_secundario().expect("sec").clone());
    let dados: &'static Dados = Box::leak(Box::new(Dados::new(banco, None, None)));
    let config = ConfigSite {
        origem: ORIGEM.into(),
        seguro: false,
        client_id: "123".into(),
        client_secret: "s".into(),
        segredo: SEGREDO.into(),
    };
    let site = Arc::new(Site::new(
        Some(config),
        dados,
        Arc::new(serenity::Cache::new()),
        Arc::new(serenity::Http::new("")),
        None,
    ));
    let estado = althea_api::gm::EstadoGm::new(
        ponte,
        true,
        Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="),
        String::new(),
        althea_api::gm::Limites::default(),
        althea_api::gm::relogio_do_sistema(),
    )
    .com_acesso_direto();
    let app = app(
        Arc::clone(&site),
        althea_api::rotas_api(Some(Arc::new(estado))),
    );
    // Sem o repasse do Node a rota existe: cai na autenticação (nunca 404 nem 403 de origem).
    for (metodo, caminho) in [
        ("GET", "/ponte/gm/v1/pedidos"),
        (
            "POST",
            "/ponte/gm/v1/pedidos/0123456789abcdef01234567/resultado",
        ),
    ] {
        let (status, _, corpo) = pedir(
            &app,
            Request::builder()
                .method(metodo)
                .uri(caminho)
                .body(Body::from("{}"))
                .expect("pedido"),
        )
        .await;
        assert_ne!(status, StatusCode::NOT_FOUND, "{metodo} {caminho}: {corpo}");
        assert_ne!(
            corpo["erro"], "Origem da requisição não permitida.",
            "{metodo} {caminho}"
        );
        assert!(
            status.is_client_error(),
            "{metodo} {caminho}: {status} {corpo}"
        );
    }
}
