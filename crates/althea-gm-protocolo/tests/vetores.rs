//! Os mesmos vetores que o Node e o Pawn conferem (`fixtures/vetores_protocolo_gm.json`).
//! Cópia de `althea/test/fixtures/`: se o protocolo mudar, troque nos dois projetos juntos.

use althea_gm_protocolo::*;
use serde_json::Value;

fn vetores() -> Value {
    let caminho = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/vetores_protocolo_gm.json"
    );
    let texto = std::fs::read_to_string(caminho).expect("ler vetores_protocolo_gm.json");
    serde_json::from_str(&texto).expect("json dos vetores")
}

fn texto(v: &Value, campo: &str) -> String {
    v[campo]
        .as_str()
        .unwrap_or_else(|| panic!("campo {campo}"))
        .to_owned()
}

fn numero(v: &Value, campo: &str) -> i64 {
    v[campo].as_i64().unwrap_or_else(|| panic!("campo {campo}"))
}

#[test]
fn requisicoes() {
    let v = vetores();
    let segredo = texto(&v, "segredo");
    let lista = v["requisicoes"].as_array().expect("requisicoes");
    assert!(!lista.is_empty());
    for r in lista {
        let corpo = texto(r, "corpo");
        let nonce = texto(r, "nonce");
        let metodo = texto(r, "metodo");
        let caminho = texto(r, "caminho");
        let req = Requisicao {
            metodo: &metodo,
            caminho: &caminho,
            ts: numero(r, "ts"),
            nonce: &nonce,
            corpo: corpo.as_bytes(),
        };
        assert_eq!(canonico_requisicao(&req), texto(r, "canonico"));
        let assinatura = texto(r, "assinatura");
        assert_eq!(assinar_requisicao(&segredo, &req), assinatura);
        assert!(assinatura_confere(&segredo, &req, &assinatura));
        assert!(!assinatura_confere("outro", &req, &assinatura));
    }
}

#[test]
fn pedidos() {
    let v = vetores();
    let segredo = texto(&v, "segredo");
    let lista = v["pedidos"].as_array().expect("pedidos");
    assert!(!lista.is_empty());
    for item in lista {
        let p = &item["pedido"];
        let pedido = PedidoSelado {
            id: texto(p, "id"),
            tipo: texto(p, "tipo"),
            conta: p["conta"].as_u64().expect("conta"),
            nick: texto(p, "nick"),
            tempo: p["tempo"].as_u64().expect("tempo"),
            avisos: p["avisos"].as_u64().expect("avisos"),
            somar: p["somar"].as_bool().expect("somar"),
            motivo: texto(p, "motivo"),
            aprovado_por: texto(p, "aprovadoPor"),
            emitido_em: numero(p, "emitidoEm"),
            teste: p["teste"].as_bool().expect("teste"),
        };
        assert_eq!(canonico_pedido(&pedido), texto(item, "canonico"));
        assert_eq!(selo_pedido(&segredo, &pedido), texto(item, "selo"));
    }
}

#[test]
fn links() {
    let v = vetores();
    let segredo = texto(&v, "segredo");
    let lista = v["links"].as_array().expect("links");
    assert!(!lista.is_empty());
    for l in lista {
        let (id, link) = (texto(l, "id"), texto(l, "link"));
        assert_eq!(canonico_link(&id, &link), texto(l, "canonico"));
        assert_eq!(selo_link(&segredo, &id, &link), Some(texto(l, "seloLink")));
    }
}

#[test]
fn acumulos() {
    let v = vetores();
    let segredo = texto(&v, "segredo");
    let lista = v["acumulos"].as_array().expect("acumulos");
    assert!(!lista.is_empty());
    for a in lista {
        let id = texto(a, "id");
        let n = |k: &str| a[k].as_i64().expect("número");
        let (tempo, anterior, novo) = (n("tempo"), n("tempoAnterior"), n("tempoNovo"));
        assert_eq!(canonico_acumulo(&id, anterior, novo), texto(a, "canonico"));
        assert_eq!(
            selo_acumulo(&segredo, &id, "ban", tempo, anterior, novo),
            Some(texto(a, "seloAcumulo"))
        );
        // Números que não fecham, cadeia ou sem acúmulo: o pedido vai sem os campos.
        assert_eq!(
            selo_acumulo(&segredo, &id, "ban", tempo + 1, anterior, novo),
            None
        );
        assert_eq!(
            selo_acumulo(&segredo, &id, "cadeia", tempo, anterior, novo),
            None
        );
        assert_eq!(selo_acumulo(&segredo, &id, "ban", novo, 0, novo), None);
    }
}
