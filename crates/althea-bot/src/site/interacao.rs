//! Porta de `site/interacaoSite.js`: o desfecho das respostas que os fluxos do bot dariam
//! no Discord, para o site mostrar.

use std::sync::LazyLock;

use serde_json::Value;

/// Os handlers respondem com um emoji de situação no começo do texto.
const PREFIXOS_DE_ERRO: [&str; 5] = ["❌", "⏳", "⚠️", "🛠️", "⛔"];

/// `limparTexto`: menções do Discord não fazem sentido fora dele.
pub fn limpar_texto(t: &str) -> String {
    static CANAL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<#(\d+)>").expect("regex"));
    static CARGO: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<@&(\d+)>").expect("regex"));
    static PESSOA: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<@!?(\d+)>").expect("regex"));
    let t = CANAL.replace_all(t, "o tópico no Discord");
    let t = CARGO.replace_all(&t, "o cargo exigido");
    let t = PESSOA.replace_all(&t, "o usuário");
    t.replace("**", "").replace('`', "")
}

/// `resultadoDaInteracao`: (ok, mensagem). A última resposta é o desfecho.
pub fn resultado(respostas: &[String], padrao: &str) -> (bool, String) {
    let Some(ultima) = respostas.last() else {
        return (true, padrao.to_owned());
    };
    let ok = !PREFIXOS_DE_ERRO.iter().any(|p| ultima.starts_with(p));
    let limpo = limpar_texto(ultima);
    let sem_inicio = limpo.trim_start_matches(|c: char| !c.is_alphanumeric());
    (ok, sem_inicio.trim().to_owned())
}

/// `Number(valor)` do JavaScript (`None` = NaN).
pub fn numero_js(v: Option<&Value>) -> Option<f64> {
    match v {
        None => None,
        Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Some(0.0)
            } else {
                t.parse().ok().filter(|x: &f64| x.is_finite())
            }
        }
        Some(_) => None,
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn desfecho() {
        assert_eq!(resultado(&[], "Ok."), (true, "Ok.".to_owned()));
        let r = resultado(
            &[
                "⏳ Processando...".into(),
                "❌ Você não tem o cargo <@&123>.".into(),
            ],
            "x",
        );
        assert_eq!(
            r,
            (false, "Você não tem o cargo o cargo exigido.".to_owned())
        );
        let r = resultado(&["✅ **Reivindicada** por <@1> em <#2>".into()], "x");
        assert_eq!(
            r,
            (
                true,
                "Reivindicada por o usuário em o tópico no Discord".to_owned()
            )
        );
        assert_eq!(numero_js(Some(&serde_json::json!("7"))), Some(7.0));
        assert_eq!(numero_js(Some(&serde_json::json!("x"))), None);
    }
}
