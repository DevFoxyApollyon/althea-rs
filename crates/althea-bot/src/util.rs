//! Utilitários pequenos do Node: `utils/nickUtils.js` e `utils/dateUtils.js`.

use std::time::{SystemTime, UNIX_EPOCH};

/// Troca os dígitos sobrescritos (⁰¹²…) pelos normais, como `normalizarNickname`.
pub fn normalizar_nickname(nick: &str) -> String {
    nick.chars()
        .map(|c| match c {
            '⁰' => '0',
            '¹' => '1',
            '²' => '2',
            '³' => '3',
            '⁴' => '4',
            '⁵' => '5',
            '⁶' => '6',
            '⁷' => '7',
            '⁸' => '8',
            '⁹' => '9',
            outro => outro,
        })
        .collect()
}

/// A conta do jogo no fim do apelido (`foxy_apollyon 1039` → `1039`), como
/// `extrairContaDoNickname`: o último número separado por espaço do que vem antes, sem
/// letra ou número colado depois, e com algum texto antes.
pub fn extrair_conta_do_nickname(nickname: Option<&str>) -> Option<String> {
    let normalizado = normalizar_nickname(nickname?);
    let chars: Vec<char> = normalizado.chars().collect();
    let mut ultimo: Option<String> = None;
    let mut i = 0;
    while i < chars.len() {
        // Início válido: começo do texto, ou espaços precedidos de algo que não é espaço.
        let inicio_ok = if i == 0 {
            true
        } else if chars[i - 1].is_whitespace() {
            let mut j = i - 1;
            while j > 0 && chars[j - 1].is_whitespace() {
                j -= 1;
            }
            j > 0
        } else {
            false
        };
        if chars[i].is_ascii_digit() && inicio_ok {
            let mut fim = i;
            while fim < chars.len() && chars[fim].is_ascii_digit() {
                fim += 1;
            }
            let colado = chars.get(fim).is_some_and(|c| c.is_alphanumeric());
            if !colado {
                ultimo = Some(chars[i..fim].iter().collect());
                i = fim;
                continue;
            }
            // O regex do Node volta e tenta menos dígitos; com dígito colado também falha,
            // e com letra colada nenhum prefixo serve: pula o bloco.
            i = fim;
            continue;
        }
        i += 1;
    }
    let numero = ultimo?;
    let idx = normalizado.rfind(&numero)?;
    if normalizado[..idx].trim().is_empty() {
        return None;
    }
    Some(numero)
}

fn segundos_brasilia(t: SystemTime) -> i64 {
    // UTC−3, sem horário de verão desde 2019.
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        - 3 * 3600
}

/// `HH:MM:SS` em Brasília (`getBrasiliaTime`).
pub fn hora_brasilia(t: SystemTime) -> String {
    let dia = segundos_brasilia(t).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", dia / 3600, (dia % 3600) / 60, dia % 60)
}

/// `DD/MM/AAAA` em Brasília (`formatDateBR`).
pub fn data_brasilia(t: SystemTime) -> String {
    let dias = segundos_brasilia(t).div_euclid(86400);
    let (a, m, d) = civil_de_dias(dias);
    format!("{d:02}/{m:02}/{a:04}")
}

/// `DD/MM/AAAA HH:MM:SS` em Brasília (`getBrasiliaDateTime`).
pub fn data_hora_brasilia(t: SystemTime) -> String {
    format!("{} {}", data_brasilia(t), hora_brasilia(t))
}

/// `<t:segundos:formato>` (`getDiscordTimestamp`).
pub fn marca_discord(ms: i64, formato: char) -> String {
    format!("<t:{}:{formato}>", ms.div_euclid(1000))
}

/// Dias desde 1970-01-01 → (ano, mês, dia), algoritmo de Howard Hinnant.
fn civil_de_dias(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::time::Duration;

    #[test]
    fn conta_do_apelido_igual_ao_node() {
        let c = |s: &str| extrair_conta_do_nickname(Some(s));
        assert_eq!(c("foxy_apollyon 1039").as_deref(), Some("1039"));
        assert_eq!(c("foxy ¹⁰³⁹").as_deref(), Some("1039"));
        assert_eq!(c("a 12 b 34").as_deref(), Some("34"));
        assert_eq!(c("1039"), None, "precisa de texto antes");
        assert_eq!(c("nome 12abc"), None, "letra colada");
        assert_eq!(c("nome12"), None, "sem espaço antes");
        assert_eq!(c("nome 12 xx1").as_deref(), Some("12"));
        assert_eq!(c("nome 7 "), Some("7".into()));
        assert_eq!(c("x  55").as_deref(), Some("55"));
        assert_eq!(c("x 1é"), None);
        assert_eq!(c("x 12_3").as_deref(), Some("12"));
        assert_eq!(c("x 12-3").as_deref(), Some("12"));
        assert_eq!(c(" 5 6").as_deref(), Some("6"));
        assert_eq!(extrair_conta_do_nickname(None), None);
    }

    #[test]
    fn datas_em_brasilia() {
        // 2026-12-17T04:22:57Z → 17/12/2026 01:22:57 em Brasília.
        let t = UNIX_EPOCH + Duration::from_secs(1_797_481_377);
        assert_eq!(data_hora_brasilia(t), "17/12/2026 01:22:57");
        // 02:00Z de 1º de janeiro ainda é 31/12 em Brasília.
        let t = UNIX_EPOCH + Duration::from_secs(1_767_232_800);
        assert_eq!(data_brasilia(t), "31/12/2025");
        assert_eq!(marca_discord(1_500, 'R'), "<t:1:R>");
    }
}
