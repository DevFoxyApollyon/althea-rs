//! Cifra cruzada com o Node (`fixtures/vetores_cifra.json`; o bot em Node tem a mesma cópia em
//! `althea/test/fixtures/` e confere em `althea/test/ponteGamemode.test.js`).

use althea_cifra::{ChaveMestra, Cifrado};
use serde_json::Value;

fn cifrado(v: &Value) -> Cifrado {
    let campo = |nome: &str| v[nome].as_str().expect(nome).to_owned();
    Cifrado {
        iv: campo("iv"),
        tag: campo("tag"),
        dados: campo("dados"),
    }
}

#[test]
fn abre_o_que_o_node_cifrou() {
    let caminho = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/vetores_cifra.json"
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(caminho).expect("ler vetor"))
        .expect("json do vetor");
    let chave = ChaveMestra::de_base64(v["chave"].as_str().expect("chave")).expect("chave válida");
    let segredo = v["segredo"].as_str().expect("segredo");
    assert_eq!(
        chave.decifrar(&cifrado(&v["cifradoNode"])).as_deref(),
        Ok(segredo)
    );
    assert_eq!(
        chave.decifrar(&cifrado(&v["cifradoRust"])).as_deref(),
        Ok(segredo)
    );
}
