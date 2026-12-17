//! Conversões que imitam o JavaScript da API em Node, para a API Rust aceitar e recusar
//! exatamente as mesmas entradas (`Number(...)`, `String(...)`, `trim()`, `slice()`).

use serde_json::Value;

/// `Number(texto)` do JavaScript para uma string: vazio dá 0, texto inválido dá NaN.
pub fn numero_de_texto(texto: &str) -> f64 {
    let t = trim(texto);
    if t.is_empty() {
        return 0.0;
    }
    let (sinal, sem_sinal) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    for (prefixo, base) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digitos) = t.strip_prefix(prefixo) {
            // Prefixo com sinal ("-0x10") é NaN no JavaScript.
            return u128::from_str_radix(digitos, base).map_or(f64::NAN, |n| n as f64);
        }
    }
    if sem_sinal == "Infinity" {
        return sinal * f64::INFINITY;
    }
    // Só dígitos, ponto e expoente: o parse do Rust aceita "inf" e "nan", o JavaScript não.
    let valido = !sem_sinal.is_empty()
        && sem_sinal
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !valido {
        return f64::NAN;
    }
    sem_sinal.parse::<f64>().map_or(f64::NAN, |n| sinal * n)
}

/// `Number(valor)` para um valor de JSON.
pub fn numero(valor: &Value) -> f64 {
    match valor {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => numero_de_texto(s),
        // Array de um item vira o item; vazio vira 0; objeto vira NaN.
        Value::Array(itens) => match itens.as_slice() {
            [] => 0.0,
            [unico] if !unico.is_array() && !unico.is_object() => numero_de_texto(&texto_de(unico)),
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

/// `String(valor ?? '')` para um valor de JSON.
pub fn texto_de(valor: &Value) -> String {
    match valor {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
            (None, Some(f)) => f.to_string(),
            (None, None) => n.to_string(),
        },
        Value::String(s) => s.clone(),
        Value::Array(itens) => itens
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    texto_de(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Espaço para o `trim()` do JavaScript: o do Unicode mais o BOM (U+FEFF).
fn e_espaco(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

pub fn trim(texto: &str) -> &str {
    texto.trim_matches(e_espaco)
}

/// `slice(0, max)` do JavaScript, que conta unidades UTF-16. Nunca corta um par substituto
/// ao meio (o JavaScript cortaria e deixaria um caractere inválido).
pub fn cortar(texto: &str, max: usize) -> String {
    let mut usado = 0;
    let mut saida = String::new();
    for c in texto.chars() {
        usado += c.len_utf16();
        if usado > max {
            break;
        }
        saida.push(c);
    }
    saida
}

/// `/\s+/g` → um espaço.
pub fn juntar_espacos(texto: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut em_espaco = false;
    for c in texto.chars() {
        if e_espaco(c) {
            if !em_espaco {
                saida.push(' ');
            }
            em_espaco = true;
        } else {
            saida.push(c);
            em_espaco = false;
        }
    }
    saida
}

/// `texto()` de `services/ponteSamp/pedidosGm.js`: controle vira espaço, tira as pontas, corta.
pub fn texto_limpo(valor: &Value, max: usize) -> String {
    let sem_controle: String = texto_de(valor)
        .chars()
        .map(|c| {
            if (c as u32) < 0x20 || c == '\u{7f}' {
                ' '
            } else {
                c
            }
        })
        .collect();
    cortar(trim(&sem_controle), max)
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_do_javascript() {
        assert_eq!(numero_de_texto(""), 0.0);
        assert_eq!(numero_de_texto("  12 "), 12.0);
        assert_eq!(numero_de_texto("1e1"), 10.0);
        assert_eq!(numero_de_texto("0x10"), 16.0);
        assert_eq!(numero_de_texto("-3"), -3.0);
        assert_eq!(numero_de_texto(".5"), 0.5);
        assert_eq!(numero_de_texto("-Infinity"), f64::NEG_INFINITY);
        assert!(numero_de_texto("abc").is_nan());
        assert!(numero_de_texto("inf").is_nan());
        assert!(numero_de_texto("NaN").is_nan());
        assert!(numero_de_texto("12abc").is_nan());
        assert!(numero_de_texto("-0x10").is_nan());
        assert_eq!(numero(&json!(true)), 1.0);
        assert_eq!(numero(&json!(null)), 0.0);
        assert_eq!(numero(&json!([7])), 7.0);
        assert!(numero(&json!({})).is_nan());
    }

    #[test]
    fn string_do_javascript() {
        assert_eq!(texto_de(&json!(null)), "");
        assert_eq!(texto_de(&json!(12)), "12");
        assert_eq!(texto_de(&json!(1.5)), "1.5");
        assert_eq!(texto_de(&json!([1, null, "a"])), "1,,a");
        assert_eq!(texto_de(&json!({"a": 1})), "[object Object]");
    }

    #[test]
    fn limpeza() {
        assert_eq!(texto_limpo(&json!("\u{feff} a\tb\u{7f} "), 40), "a b");
        assert_eq!(cortar("aé😀b", 3), "aé");
        assert_eq!(cortar("aé😀b", 4), "aé😀");
        assert_eq!(juntar_espacos("a  \t b"), "a b");
    }
}
