//! Leitura da organização que a gamemode informa (de `avisoOrganizacao.js`).

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;

use crate::motivos::cortar;

/// O que o /vercontaid mostra para quem não tem organização.
const SEM_ORGANIZACAO: [&str; 10] = [
    "",
    "NENHUMA",
    "NENHUM",
    "CIVIL",
    "SEM",
    "SEM ORGANIZACAO",
    "DESEMPREGADO",
    "NAO POSSUI",
    "-",
    "N/A",
];

/// Cargos que fazem o relatório marcar o responsável e quem aceitou (6 a 12).
pub const CARGO_ALTO: (i64, i64) = (6, 12);

fn normalizar(t: &str) -> String {
    t.nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect::<String>()
        .to_uppercase()
        .trim()
        .to_owned()
}

/// `semParenteses`.
pub fn sem_parenteses(t: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\([^)]*\)").expect("regex"));
    RE.replace_all(t, "").trim().to_owned()
}

/// `temOrganizacao`.
pub fn tem_organizacao(org: &str) -> bool {
    !SEM_ORGANIZACAO.contains(&normalizar(&sem_parenteses(org)).as_str())
}

fn texto_do_cargo(org: &str) -> String {
    static PAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\((.*)\)").expect("regex"));
    static COL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\s*$").expect("regex"));
    if let Some(c) = PAR.captures(org)
        && !c[1].is_empty()
    {
        return c[1].to_owned();
    }
    COL.captures(org)
        .map(|c| c[1].to_owned())
        .unwrap_or_default()
}

/// `cargoDaOrganizacao`: o último número do cargo.
pub fn cargo_da_organizacao(org: &str) -> Option<i64> {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("regex"));
    NUM.find_iter(&texto_do_cargo(org))
        .last()
        .and_then(|m| m.as_str().parse().ok())
}

/// `nomeDoCargo`.
pub fn nome_do_cargo(org: &str) -> String {
    static CARGO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)cargo\s*:?").expect("regex"));
    static COL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\[\]]").expect("regex"));
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("regex"));
    static SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-:–|]+").expect("regex"));
    static ESP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    let t = texto_do_cargo(org);
    let t = CARGO.replace(&t, "");
    let t = COL.replace_all(&t, "");
    let t = NUM.replace_all(&t, "");
    let t = SEP.replace_all(&t, " ");
    let t = ESP.replace_all(&t, " ");
    cortar(t.trim(), 40)
}

/// `nomeDaOrganizacao`.
pub fn nome_da_organizacao(org: &str) -> String {
    static FIM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s*\[[^\]]*\]\s*$").expect("regex"));
    static ESP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    let t = sem_parenteses(org);
    let t = FIM.replace(&t, "");
    cortar(ESP.replace_all(&t, " ").trim(), 100)
}

/// `organizacaoComCargo`.
pub fn organizacao_com_cargo(org: &str) -> String {
    let nome = nome_da_organizacao(org);
    let texto = match cargo_da_organizacao(org) {
        Some(c) => format!("{nome} - {c}"),
        None => nome,
    };
    cortar(&texto, 100)
}

/// `cargoLegivel`.
pub fn cargo_legivel(org: &str) -> String {
    let nome = nome_do_cargo(org);
    match cargo_da_organizacao(org) {
        None if nome.is_empty() => "Não informado".into(),
        None => nome,
        Some(n) if nome.is_empty() => n.to_string(),
        Some(n) => format!("{nome} ({n})"),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn organizacoes() {
        let o = "Tropa da Holanda ( Membro - 4)";
        assert!(tem_organizacao(o));
        assert_eq!(nome_da_organizacao(o), "Tropa da Holanda");
        assert_eq!(cargo_legivel(o), "Membro (4)");
        assert_eq!(organizacao_com_cargo(o), "Tropa da Holanda - 4");
        assert_eq!(organizacao_com_cargo("U$ BEN$A [10]"), "U$ BEN$A - 10");
        assert_eq!(cargo_legivel("U$ BEN$A [10]"), "10");
        assert_eq!(cargo_legivel("(Cargo:[ lider - 12])"), "lider (12)");
        assert_eq!(cargo_legivel("Nada"), "Não informado");
        assert!(!tem_organizacao("Civil"));
        assert!(!tem_organizacao(" nenhuma (x)"));
        assert!(!tem_organizacao(""));
    }
}
