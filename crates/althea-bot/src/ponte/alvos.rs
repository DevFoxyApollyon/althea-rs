//! Porta da parte pura de `services/ponteSamp/aceite.js` e `validacao.js`: quem leva
//! punição no aceite, com que motivo, e a limpeza do motivo para o jogo.

use std::sync::LazyLock;

use fancy_regex::Regex as Fancy;
use regex::Regex;
use serde_json::{Value, json};

use crate::motivos::{self, Item, cortar, normalizar};
use crate::util::separar_contas;

pub const CMD_PADRAO: &str = "ban";
pub const TEMPO_PADRAO: i64 = 1;
pub const SUFIXO_MOTIVO: &str = "[DC]";

/// `RE_CONTA`.
pub fn eh_conta(t: &str) -> bool {
    (1..=9).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit())
}

/// `RE_NICK`.
pub fn eh_nick(t: &str) -> bool {
    (3..=24).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_[].$@=()".contains(&b))
}

/// `limparMotivo`: sem quebra de linha, chaves de cor, barra no início ou controle; 60 letras.
pub fn limpar_motivo(texto: &str) -> String {
    static ESPACOS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    static BARRA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/+\s*").expect("regex"));
    let trocado: String = texto
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '{' | '}' | '\u{7f}') || (c as u32) < 0x20 {
                ' '
            } else {
                c
            }
        })
        .collect();
    let junto = ESPACOS.replace_all(&trocado, " ");
    let sem_barra = BARRA.replace(junto.trim(), "");
    cortar(&sem_barra, 60).trim().to_owned()
}

/// `motivoComSufixo`: o motivo no jogo sempre termina com [DC].
pub fn motivo_com_sufixo(texto: &str) -> String {
    let motivo = limpar_motivo(texto);
    if motivo.to_uppercase().ends_with(SUFIXO_MOTIVO) {
        return motivo;
    }
    let base = cortar(&motivo, 60 - SUFIXO_MOTIVO.len() - 1)
        .trim()
        .to_owned();
    if base.is_empty() {
        SUFIXO_MOTIVO.into()
    } else {
        format!("{base} {SUFIXO_MOTIVO}")
    }
}

fn distancia(a: &[char], b: &[char]) -> usize {
    let mut linha: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut anterior = linha[0];
        linha[0] = i;
        for j in 1..=b.len() {
            let guardado = linha[j];
            linha[j] = (linha[j] + 1)
                .min(linha[j - 1] + 1)
                .min(anterior + usize::from(a[i - 1] != b[j - 1]));
            anterior = guardado;
        }
    }
    linha[b.len()]
}

fn so_letras(texto: &str) -> String {
    normalizar(texto)
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect()
}

/// `sugerirMotivo`: o motivo da tabela mais parecido com o escrito.
pub fn sugerir_motivo<'a>(texto: &str, tabela: &'a [Item]) -> Option<&'a Item> {
    let palavras: Vec<String> = so_letras(texto)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if palavras.is_empty() {
        return None;
    }
    let mut melhor: Option<(&Item, usize)> = None;
    for item in tabela {
        if item.cmd == "registro" {
            continue;
        }
        for sinonimo in &item.sinonimos {
            let alvo = so_letras(sinonimo)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if alvo.replace(' ', "").chars().count() <= 3 {
                continue;
            }
            let tamanho = alvo.split(' ').count();
            let tolerancia = if alvo.chars().count() >= 7 { 2 } else { 1 };
            let alvo_c: Vec<char> = alvo.chars().collect();
            let mut i = 0;
            while i + tamanho <= palavras.len() {
                let trecho: Vec<char> = palavras[i..i + tamanho].join(" ").chars().collect();
                let d = distancia(&trecho, &alvo_c);
                if d <= tolerancia && melhor.is_none_or(|(_, m)| d < m) {
                    melhor = Some((item, d));
                }
                i += 1;
            }
        }
    }
    melhor.map(|(i, _)| i)
}

/// Motivos por acusado, na ordem em que apareceram (chave em minúsculas).
pub type PorAcusado = Vec<(String, String)>;

fn juntar(mapa: &mut PorAcusado, chave: &str, motivo: &str) {
    if let Some((_, m)) = mapa.iter_mut().find(|(c, _)| c == chave) {
        *m = format!("{m} + {motivo}");
    } else {
        mapa.push((chave.to_owned(), motivo.to_owned()));
    }
}

/// O `limpar` de `separarPorAcusado`.
fn limpar_parte(t: &str) -> String {
    static E: LazyLock<Fancy> =
        LazyLock::new(|| Fancy::new(r"(?i)(^|\s)e(?=\s|$)").expect("regex"));
    static ESP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    static SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[+,](\s*[+,])+").expect("regex"));
    static PONTAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\s+,]+|[\s+,]+$").expect("regex"));
    let a = E.replace_all(t, " ");
    let b = ESP.replace_all(&a, " ");
    let c = SEP.replace_all(&b, "+");
    PONTAS.replace_all(&c, "").trim().to_owned()
}

fn escapar(t: &str) -> String {
    regex::escape(t)
}

/// `separarPorAcusado`.
fn separar_por_acusado(texto: &str, acusados: &[String], exigir_todos: bool) -> PorAcusado {
    let mut mapa = PorAcusado::new();
    let partes_txt: String = texto
        .chars()
        .map(|c| match c {
            ')' | '}' | ']' => '/',
            '(' | '{' | '[' => ' ',
            x => x,
        })
        .collect();
    let mut pendente = String::new();
    for bruta in partes_txt.split(['/', '|', ';']) {
        let parte = format!("{pendente} {bruta}");
        pendente.clear();
        let mut achados: Vec<(String, usize, usize)> = acusados
            .iter()
            .filter_map(|a| {
                let re = Fancy::new(&format!(
                    r"(?i)(^|[^A-Za-z0-9_]){}(?![A-Za-z0-9_])",
                    escapar(a)
                ))
                .ok()?;
                let c = re.captures(&parte).ok()??;
                let todo = c.get(0)?;
                let antes = c.get(1).map_or(0, |m| m.as_str().len());
                Some((a.to_lowercase(), todo.start() + antes, todo.end()))
            })
            .collect();
        achados.sort_by_key(|x| x.1);
        if achados.is_empty() {
            pendente = limpar_parte(&parte);
            continue;
        }
        let textos: Vec<String> = achados
            .iter()
            .enumerate()
            .map(|(i, x)| limpar_parte(&parte[if i > 0 { achados[i - 1].2 } else { 0 }..x.1]))
            .collect();
        let depois = limpar_parte(&parte[achados[achados.len() - 1].2..]);
        // (chaves, antes, depois)
        let mut grupos: Vec<(Vec<String>, String, String)> = Vec::new();
        for (i, x) in achados.iter().enumerate() {
            if i > 0 && textos[i].is_empty() {
                if let Some(g) = grupos.last_mut() {
                    g.0.push(x.0.clone());
                }
            } else {
                grupos.push((vec![x.0.clone()], textos[i].clone(), String::new()));
            }
        }
        let n = grupos.len();
        for i in 0..n {
            let d = if i + 1 < n {
                grupos[i + 1].1.clone()
            } else {
                depois.clone()
            };
            grupos[i].2 = d;
        }
        if n == 1 {
            let motivo = limpar_parte(&format!("{} {depois}", grupos[0].1));
            if !motivo.is_empty() {
                for c in &grupos[0].0 {
                    juntar(&mut mapa, c, &motivo);
                }
            }
            continue;
        }
        let motivo_antes = !grupos[0].1.is_empty();
        for (i, g) in grupos.iter().enumerate() {
            let motivo = if motivo_antes {
                limpar_parte(&format!(
                    "{} {}",
                    g.1,
                    if i == n - 1 { depois.as_str() } else { "" }
                ))
            } else {
                g.2.clone()
            };
            if !motivo.is_empty() {
                for c in &g.0 {
                    juntar(&mut mapa, c, &motivo);
                }
            }
        }
    }
    let corrido = !texto.chars().any(|c| "(){}[]/|;".contains(c));
    if exigir_todos
        && corrido
        && !acusados
            .iter()
            .all(|a| mapa.iter().any(|(c, _)| *c == a.to_lowercase()))
    {
        return PorAcusado::new();
    }
    mapa
}

/// `motivosPorAcusado`.
pub fn motivos_por_acusado(texto: &str, acusados: &[String]) -> PorAcusado {
    static DEMAIS: LazyLock<Fancy> = LazyLock::new(|| {
        Fancy::new(r"(?iu)(?:^|[^\p{L}\p{N}_])(?:e\s+)?(?:(?:para|pra|pros?)\s+)?(?:(?:os|as)\s+(?:demais|outros|outras|restantes)|o\s+resto|demais|restantes)(?:\s+(?:ids?|contas?|acusados?|jogadores?|players?))?(?![\p{L}\p{N}_])")
            .expect("regex")
    });
    static PONTAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\s:=\-–>+,]+|\s+$").expect("regex"));
    if let Ok(Some(m)) = DEMAIS.find(texto) {
        let motivo_demais = PONTAS.replace_all(&texto[m.end()..], "").trim().to_owned();
        if !motivo_demais.is_empty() {
            let mut mapa = separar_por_acusado(&texto[..m.start()], acusados, false);
            for a in acusados {
                let k = a.to_lowercase();
                if !mapa.iter().any(|(c, _)| *c == k) {
                    mapa.push((k, motivo_demais.clone()));
                }
            }
            return mapa;
        }
    }
    separar_por_acusado(texto, acusados, true)
}

/// `contasForaDosAcusados`: número citado no motivo que não é acusado (fora tempo e avisos).
pub fn contas_fora_dos_acusados(texto: &str, acusados: &[String]) -> Vec<String> {
    static RE: LazyLock<Fancy> = LazyLock::new(|| {
        Fancy::new(r"(?iu)(?<![\p{L}\p{N}_])([0-9]{3,9})(?![\p{L}\p{N}_])(?!\s*(?:d|dias?|min|minutos?|h|horas?|avisos?)(?![\p{L}]))")
            .expect("regex")
    });
    let lista: Vec<String> = acusados.iter().map(|a| a.to_lowercase()).collect();
    let mut achados: Vec<String> = Vec::new();
    for c in RE.captures_iter(texto).flatten() {
        if let Some(n) = c.get(1).map(|m| m.as_str().to_owned())
            && !lista.contains(&n)
            && !achados.contains(&n)
        {
            achados.push(n);
        }
    }
    achados
}

/// Um jogador da punição (`alvos` da PontePunicao).
#[derive(Debug, Clone, PartialEq)]
pub struct Alvo {
    pub conta_id: String,
    pub nick: String,
    pub cmd: String,
    pub tempo: i64,
    pub avisos: i64,
    pub regra: String,
    pub motivo: String,
    /// `None`: o Node não grava o campo.
    pub sugestao: Option<String>,
}

impl Alvo {
    fn sem_motivo(a: &str) -> Self {
        let conta = eh_conta(a);
        Self {
            conta_id: if conta { a.into() } else { String::new() },
            nick: if conta { String::new() } else { a.into() },
            cmd: CMD_PADRAO.into(),
            tempo: TEMPO_PADRAO,
            avisos: 1,
            regra: String::new(),
            motivo: String::new(),
            sugestao: None,
        }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({
            "contaId": self.conta_id, "nick": self.nick, "cmd": self.cmd, "tempo": self.tempo,
            "avisos": self.avisos, "regra": self.regra, "motivo": self.motivo,
        });
        if let Some(s) = &self.sugestao {
            v["sugestao"] = json!(s);
        }
        v
    }
}

/// `montarAlvos`: comando e tempo saem do motivo do aceite.
pub fn montar_alvos(acusado_id: &str, motivo_aceite: &str, tabela: &[Item]) -> Vec<Alvo> {
    let acusados = separar_contas(acusado_id);
    let por = motivos_por_acusado(motivo_aceite, &acusados);
    let suspeitos = contas_fora_dos_acusados(motivo_aceite, &acusados);
    acusados
        .iter()
        .filter(|a| eh_conta(a) || eh_nick(a))
        .map(|a| {
            if !suspeitos.is_empty() {
                return Alvo::sem_motivo(a);
            }
            let proprio = por
                .iter()
                .find(|(c, _)| *c == a.to_lowercase())
                .map(|(_, m)| m.clone());
            if proprio.is_none() && !por.is_empty() {
                return Alvo::sem_motivo(a);
            }
            let motivo = proprio.unwrap_or_else(|| motivo_aceite.to_owned());
            let r = motivos::classificar(&motivo, tabela);
            let sugestao = if r.regra.is_empty() {
                sugerir_motivo(&motivo, tabela)
                    .map(|i| i.nome.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let conta = eh_conta(a);
            Alvo {
                conta_id: if conta { a.clone() } else { String::new() },
                nick: if conta { String::new() } else { a.clone() },
                cmd: r.cmd,
                tempo: r.tempo,
                avisos: r.avisos,
                regra: r.regra,
                motivo: limpar_motivo(&motivo),
                sugestao: Some(sugestao),
            }
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn vetores_do_node() {
        let casos: Vec<Value> =
            serde_json::from_str(include_str!("../../fixtures/vetores_alvos.json")).expect("json");
        let tabela = motivos::tabela_padrao();
        for c in casos {
            let motivo = c["motivo"].as_str().expect("motivo");
            let acusado = c["acusadoId"].as_str().expect("acusado");
            let acus = separar_contas(acusado);
            let mut por: Vec<(String, String)> = motivos_por_acusado(motivo, &acus);
            por.sort();
            let mut esperado: Vec<(String, String)> = c["porAcusado"]
                .as_object()
                .expect("mapa")
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                .collect();
            esperado.sort();
            assert_eq!(por, esperado, "porAcusado: {motivo}");
            let fora: Vec<Value> = contas_fora_dos_acusados(motivo, &acus)
                .into_iter()
                .map(Value::from)
                .collect();
            assert_eq!(Value::from(fora), c["fora"], "fora: {motivo}");
            let alvos: Vec<Value> = montar_alvos(acusado, motivo, &tabela)
                .iter()
                .map(Alvo::json)
                .collect();
            let esperados: Vec<Value> = c["alvos"]
                .as_array()
                .expect("alvos")
                .iter()
                .map(|a| {
                    let mut a = a.clone();
                    if a.get("sugestao").is_some_and(Value::is_null) {
                        a.as_object_mut().expect("obj").remove("sugestao");
                    }
                    a
                })
                .collect();
            assert_eq!(
                Value::from(alvos),
                Value::from(esperados),
                "alvos: {motivo}"
            );
            assert_eq!(
                limpar_motivo(motivo),
                c["limpo"].as_str().expect("limpo"),
                "limpo: {motivo}"
            );
            assert_eq!(
                motivo_com_sufixo(motivo),
                c["sufixo"].as_str().expect("sufixo"),
                "sufixo: {motivo}"
            );
            assert_eq!(
                sugerir_motivo(motivo, &tabela).map(|i| i.nome.clone()),
                c["sugestao"].as_str().map(str::to_owned),
                "sugestao: {motivo}"
            );
        }
    }
}
