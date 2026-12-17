//! Resultado que a gamemode manda em `POST /resultados/:id` (doc/PONTE_GAMEMODE.md, seção 6).
//! Mesmas regras de `lerResultado`, `organizacaoDaGamemode`, `CODIGOS` e `DESTINO` em
//! `services/ponteSamp/pedidosGm.js`.

use serde_json::Value;

use crate::js;
use crate::status::StatusPedido;

/// Mais devoluções que isto (sem contar `LIMITE_HORA`) e o pedido vira `erro`.
pub const MAX_DEVOLUCOES: i64 = 5;

/// Status que a gamemode pode mandar, com os códigos de cada um.
const CODIGOS: &[(&str, &[&str])] = &[
    ("aplicada", &["OK", "DUPLICADO"]),
    ("simulada", &["SIMULADA"]),
    (
        "recusada",
        &[
            "CONTA_INEXISTENTE",
            "CONTA_PROTEGIDA",
            "JA_BANIDO",
            "NAO_BANIDO",
            "NAO_PRESO",
            "RECUSADO",
            "DADOS_INVALIDOS",
            "EXPIRADO",
            "SELO_INVALIDO",
        ],
    ),
    ("devolvida", &["PAUSADO", "LIMITE_HORA"]),
    ("erro", &["ERRO_GAMEMODE", "TIMEOUT_GAMEMODE"]),
];

/// Situação da conta, só na resposta da consulta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SituacaoConta {
    pub banido: bool,
    pub preso: bool,
    pub avisos: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resultado {
    pub status: String,
    pub codigo: String,
    pub nome: String,
    pub organizacao: String,
    /// 0 quando não veio ou é inválida.
    pub conta: i64,
    pub consulta: Option<SituacaoConta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ErroResultado {
    #[error("Corpo inválido.")]
    Corpo,
    #[error("Status ou código inválido.")]
    Codigo,
}

/// `String(corpo.x || '')`: valor "falso" do JavaScript vira vazio.
fn texto_ou_vazio(valor: Option<&Value>) -> String {
    match valor {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(s)) if s.is_empty() => String::new(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(v) => js::texto_de(v),
    }
}

pub fn ler_resultado(corpo: &Value) -> Result<Resultado, ErroResultado> {
    let Value::Object(campos) = corpo else {
        return Err(ErroResultado::Corpo);
    };
    let status = texto_ou_vazio(campos.get("status"));
    let codigo = texto_ou_vazio(campos.get("codigo"));
    let valido = CODIGOS
        .iter()
        .any(|(s, codigos)| *s == status && codigos.contains(&codigo.as_str()));
    if !valido {
        return Err(ErroResultado::Codigo);
    }
    let nulo = Value::Null;
    let conta = js::numero(campos.get("conta").unwrap_or(&nulo));
    let conta = if conta.fract() == 0.0 && conta > 0.0 && conta <= 999_999_999.0 {
        conta as i64
    } else {
        0
    };
    // Consulta: só quando a gamemode manda banido ou preso (mesmo que null).
    let consulta = (campos.contains_key("banido") || campos.contains_key("preso")).then(|| {
        let marcado = |nome: &str| {
            let v = campos.get(nome).unwrap_or(&nulo);
            *v == Value::Bool(true) || js::numero(v) == 1.0
        };
        let avisos = js::numero(campos.get("avisos").unwrap_or(&nulo));
        let avisos = if avisos.is_nan() || avisos == 0.0 {
            0.0
        } else {
            avisos
        };
        SituacaoConta {
            banido: marcado("banido"),
            preso: marcado("preso"),
            avisos: js_round(avisos).clamp(0.0, 99.0) as i64,
        }
    });
    Ok(Resultado {
        status,
        codigo,
        nome: js::texto_limpo(campos.get("nome").unwrap_or(&nulo), 40),
        organizacao: organizacao_da_gamemode(campos.get("organizacao").unwrap_or(&nulo)),
        conta,
        consulta,
    })
}

/// `Math.round` do JavaScript (meio vai para cima, também nos negativos).
fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

/// "4 GTO [35] (Membro - 3)" → "4 GTO · ID 35 (Membro - 3)". ID 0 some. Só o primeiro
/// `[número]` antes dos parênteses conta.
pub fn organizacao_da_gamemode(valor: &Value) -> String {
    let texto = js::texto_limpo(valor, 60);
    let (antes, depois) = match texto.find('(') {
        Some(i) => (&texto[..i], &texto[i..]),
        None => (texto.as_str(), ""),
    };
    let com_id = trocar_id(antes);
    let junto = if depois.is_empty() {
        js::trim(&com_id).to_owned()
    } else {
        format!("{} {}", js::trim(&com_id), depois)
    };
    js::cortar(js::trim(&js::juntar_espacos(&junto)), 70)
}

/// `/\s*\[(\d+)\]\s*/` (primeira ocorrência) → " " ou " · ID n ".
fn trocar_id(antes: &str) -> String {
    let bytes = antes.as_bytes();
    let mut i = 0;
    while let Some(rel) = antes[i..].find('[') {
        let abre = i + rel;
        let mut fecha = abre + 1;
        while fecha < bytes.len() && bytes[fecha].is_ascii_digit() {
            fecha += 1;
        }
        if fecha > abre + 1 && fecha < bytes.len() && bytes[fecha] == b']' {
            let digitos = &antes[abre + 1..fecha];
            let inicio = antes[..abre].trim_end_matches(char::is_whitespace).len();
            let resto = &antes[fecha + 1..];
            let fim =
                fecha + 1 + (resto.len() - resto.trim_start_matches(char::is_whitespace).len());
            let id = digitos.trim_start_matches('0');
            let meio = if id.is_empty() {
                " ".to_owned()
            } else {
                format!(" · ID {id} ")
            };
            return format!("{}{}{}", &antes[..inicio], meio, &antes[fim..]);
        }
        i = abre + 1;
    }
    antes.to_owned()
}

impl Resultado {
    pub fn devolvida(&self) -> bool {
        self.status == "devolvida"
    }

    /// Devolução que conta para o limite (`LIMITE_HORA` não conta).
    pub fn conta_devolucao(&self) -> bool {
        self.devolvida() && self.codigo != "LIMITE_HORA"
    }

    /// Status do pedido para este resultado, sem olhar o limite de devoluções.
    pub fn destino_normal(&self) -> StatusPedido {
        match self.status.as_str() {
            "aplicada" => StatusPedido::Aplicada,
            "simulada" => StatusPedido::Simulada,
            "recusada" => StatusPedido::Recusada,
            "devolvida" => StatusPedido::Aprovado,
            _ => StatusPedido::Incerto,
        }
    }

    /// Status do pedido, com o limite de devoluções.
    pub fn destino(&self, devolucoes: i64) -> StatusPedido {
        if self.conta_devolucao() && devolucoes + 1 > MAX_DEVOLUCOES {
            StatusPedido::Erro
        } else {
            self.destino_normal()
        }
    }

    /// O pedido já gravado tem este mesmo resultado (repetição idêntica: responde 200).
    pub fn mesmo(&self, status: StatusPedido, codigo: &str) -> bool {
        codigo == self.codigo
            && if self.devolvida() {
                matches!(status, StatusPedido::Aprovado | StatusPedido::Erro)
            } else {
                status == self.destino_normal()
            }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn le_o_resultado_basico() {
        let r = ler_resultado(&json!({"status":"aplicada","codigo":"OK","nome":"Fulano_Tal","organizacao":"Policia Militar [12] (Cabo - 6)","conta":472860}))
            .expect("válido");
        assert_eq!(r.nome, "Fulano_Tal");
        assert_eq!(r.organizacao, "Policia Militar · ID 12 (Cabo - 6)");
        assert_eq!(r.conta, 472860);
        assert_eq!(r.consulta, None);
    }

    #[test]
    fn recusa_corpo_e_codigo_invalidos() {
        assert_eq!(ler_resultado(&json!([])), Err(ErroResultado::Corpo));
        assert_eq!(ler_resultado(&json!(null)), Err(ErroResultado::Corpo));
        assert_eq!(
            ler_resultado(&json!({"status":"aplicada","codigo":"SIMULADA"})),
            Err(ErroResultado::Codigo)
        );
        assert_eq!(
            ler_resultado(&json!({"status":"x","codigo":"OK"})),
            Err(ErroResultado::Codigo)
        );
    }

    #[test]
    fn conta_invalida_vira_zero() {
        for conta in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(1_000_000_000),
            json!("abc"),
            json!(null),
        ] {
            let r = ler_resultado(&json!({"status":"aplicada","codigo":"OK","conta":conta}))
                .expect("válido");
            assert_eq!(r.conta, 0);
        }
        let r = ler_resultado(&json!({"status":"aplicada","codigo":"OK","conta":"12"}))
            .expect("válido");
        assert_eq!(r.conta, 12);
    }

    #[test]
    fn consulta() {
        let r = ler_resultado(
            &json!({"status":"aplicada","codigo":"OK","banido":1,"preso":"0","avisos":"2.5"}),
        )
        .expect("válido");
        assert_eq!(
            r.consulta,
            Some(SituacaoConta {
                banido: true,
                preso: false,
                avisos: 3
            })
        );
        let r =
            ler_resultado(&json!({"status":"aplicada","codigo":"OK","preso":true,"avisos":500}))
                .expect("válido");
        assert_eq!(
            r.consulta,
            Some(SituacaoConta {
                banido: false,
                preso: true,
                avisos: 99
            })
        );
        let r = ler_resultado(&json!({"status":"aplicada","codigo":"OK","banido":null}))
            .expect("válido");
        assert_eq!(
            r.consulta,
            Some(SituacaoConta {
                banido: false,
                preso: false,
                avisos: 0
            })
        );
    }

    #[test]
    fn organizacoes() {
        let org = |t: &str| organizacao_da_gamemode(&json!(t));
        assert_eq!(org("4 GTO [35]"), "4 GTO · ID 35");
        assert_eq!(org("4 GTO [35] (Membro - 3)"), "4 GTO · ID 35 (Membro - 3)");
        assert_eq!(org("Civil [0]"), "Civil");
        assert_eq!(org("Civil [000] (x)"), "Civil (x)");
        assert_eq!(org("Org [007]"), "Org · ID 7");
        assert_eq!(org("Org (cargo [3])"), "Org (cargo [3])");
        assert_eq!(org("Org [a] [5]"), "Org [a] · ID 5");
        assert_eq!(org(""), "");
    }

    #[test]
    fn destinos() {
        let r = |s: &str, c: &str| ler_resultado(&json!({"status":s,"codigo":c})).expect("válido");
        assert_eq!(r("devolvida", "PAUSADO").destino(4), StatusPedido::Aprovado);
        assert_eq!(r("devolvida", "PAUSADO").destino(5), StatusPedido::Erro);
        assert_eq!(
            r("devolvida", "LIMITE_HORA").destino(50),
            StatusPedido::Aprovado
        );
        assert_eq!(
            r("erro", "TIMEOUT_GAMEMODE").destino(0),
            StatusPedido::Incerto
        );
        assert!(r("devolvida", "PAUSADO").mesmo(StatusPedido::Erro, "PAUSADO"));
        assert!(!r("aplicada", "OK").mesmo(StatusPedido::Aplicada, "DUPLICADO"));
    }
}
