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

/// `separarContas` (services/ponteSamp/validacao.js): "708579+8285", "1270101 CL" e afins
/// viram a lista de contas, sem repetir.
pub fn separar_contas(texto: &str) -> Vec<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<[regex::Regex; 4]> = OnceLock::new();
    let [teclas, figuras, rotulo, separador] = RE.get_or_init(|| {
        [
            regex::Regex::new(r"[0-9#*]\x{FE0F}?\x{20E3}").expect("regex"),
            regex::Regex::new(r"[\p{Extended_Pictographic}\x{FE0F}\x{200D}]").expect("regex"),
            regex::Regex::new(r"(?i)(?-u:\b)(?:ids?|contas?)(?-u:\b)\s*[:#-]?").expect("regex"),
            regex::Regex::new(r"[+,;/|]+|\)\(").expect("regex"),
        ]
    });
    let sem_emoji = figuras
        .replace_all(&teclas.replace_all(texto, " "), " ")
        .into_owned();
    let sem_rotulo = rotulo.replace_all(&sem_emoji, " ").into_owned();
    let limpar = |t: &str| -> String {
        t.trim_start_matches(['#', ':', '.', '(', '-'])
            .trim_end_matches(['#', ':', '.', ')', '-'])
            .trim()
            .to_owned()
    };
    let mut partes: Vec<String> = Vec::new();
    for trecho in separador.split(&sem_rotulo) {
        let palavras: Vec<String> = trecho
            .split_whitespace()
            .map(limpar)
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("e"))
            .collect();
        if palavras.len() == 1 {
            partes.extend(palavras);
        } else {
            partes.extend(palavras.into_iter().filter(|t| {
                (1..=9).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit())
                    || t.contains('_')
            }));
        }
    }
    let mut unicas = Vec::new();
    for p in partes {
        if !unicas.contains(&p) {
            unicas.push(p);
        }
    }
    unicas
}

/// Início da semana em Brasília (domingo 00:00), como o `registrarAcaoModerador` do Node.
pub fn inicio_da_semana_ms(agora_ms: i64) -> i64 {
    let local = agora_ms - 3 * 3_600_000;
    let dia = local.div_euclid(86_400_000);
    // 1970-01-01 foi quinta (4).
    let dia_da_semana = (dia + 4).rem_euclid(7);
    (dia - dia_da_semana) * 86_400_000 + 3 * 3_600_000
}

/// `ModerationAction.getCurrentWeekNumber` (em Brasília).
pub fn numero_da_semana(agora_ms: i64) -> i64 {
    let local = agora_ms - 3 * 3_600_000;
    let (ano, _, _) = civil_de_dias(local.div_euclid(86_400_000));
    let jan1 = dias_de_civil(ano, 1, 1);
    let dia_da_semana_jan1 = (jan1 + 4).rem_euclid(7);
    let primeira = jan1 + (1 - dia_da_semana_jan1);
    let dias = (local - primeira * 86_400_000).div_euclid(86_400_000);
    (dias + 1 + 6).div_euclid(7)
}

/// Meia-noite de hoje em Brasília, em ms.
pub fn inicio_do_dia_ms(agora_ms: i64) -> i64 {
    let local = agora_ms - 3 * 3_600_000;
    local.div_euclid(86_400_000) * 86_400_000 + 3 * 3_600_000
}

/// Dia 1º do mês, 00:00 em Brasília, em ms.
pub fn inicio_do_mes_ms(agora_ms: i64) -> i64 {
    let local = agora_ms - 3 * 3_600_000;
    let (a, m, _) = civil_de_dias(local.div_euclid(86_400_000));
    dias_de_civil(a, m, 1) * 86_400_000 + 3 * 3_600_000
}

/// Segunda-feira 00:00 em Brasília (`getWeekDates`), em ms.
pub fn inicio_da_semana_segunda_ms(agora_ms: i64) -> i64 {
    let local = agora_ms - 3 * 3_600_000;
    let dia = local.div_euclid(86_400_000);
    let desde_segunda = (dia + 3).rem_euclid(7);
    (dia - desde_segunda) * 86_400_000 + 3 * 3_600_000
}

/// `formatDateBR` de um instante em ms.
pub fn data_brasilia_ms(ms: i64) -> String {
    data_brasilia(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64))
}

/// (ano, mês, dia) → dias desde 1970-01-01.
pub(crate) fn dias_de_civil(a: i64, m: u32, d: u32) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let era = a.div_euclid(400);
    let yoe = a - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Dias desde 1970-01-01 → (ano, mês, dia), algoritmo de Howard Hinnant.
pub(crate) fn civil_de_dias(z: i64) -> (i64, u32, u32) {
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

    #[test]
    fn separar_contas_igual_ao_node() {
        let v: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/vetores_separar_contas.json"
        )))
        .expect("vetores");
        for caso in v.as_array().expect("lista") {
            let t = caso["t"].as_str().expect("texto");
            let esperado: Vec<String> = caso["r"]
                .as_array()
                .expect("r")
                .iter()
                .map(|x| x.as_str().expect("str").to_owned())
                .collect();
            assert_eq!(separar_contas(t), esperado, "{t:?}");
        }
    }

    #[test]
    fn semana_em_brasilia() {
        // Quinta 17/12/2026 01:22 em Brasília → domingo 13/12/2026 00:00 (03:00Z).
        assert_eq!(inicio_da_semana_ms(1_797_481_377_000), 1_797_130_800_000);
        // Quarta 31/12/2025 23:00 em Brasília (02:00Z de 1º/1) ainda é 2025.
        assert_eq!(numero_da_semana(1_767_232_800_000), 53);
        assert_eq!(numero_da_semana(1_797_481_377_000), 51);
    }

    #[test]
    fn inicios_em_brasilia() {
        // Quinta 17/12/2026 01:22 em Brasília.
        let t = 1_797_481_377_000;
        assert_eq!(inicio_do_dia_ms(t), 1_797_476_400_000);
        assert_eq!(inicio_do_mes_ms(t), 1_796_094_000_000);
        assert_eq!(inicio_da_semana_segunda_ms(t), 1_797_217_200_000);
        assert_eq!(data_brasilia_ms(t), "17/12/2026");
    }
}

/// Próximo instante (ms) em que o relógio de Brasília marca `hora:minuto`, depois de
/// `agora_ms` (como o `cron` com `timezone: 'America/Sao_Paulo'`). Com `so_dia_1`,
/// só vale no dia 1º do mês.
pub fn proximo_horario_ms(agora_ms: i64, hora: i64, minuto: i64, so_dia_1: bool) -> i64 {
    const DIA: i64 = 86_400_000;
    let local = agora_ms - 3 * 3_600_000;
    let mut dia = local.div_euclid(DIA);
    loop {
        let alvo = dia * DIA + (hora * 60 + minuto) * 60_000;
        if alvo > local && (!so_dia_1 || civil_de_dias(dia).2 == 1) {
            return alvo + 3 * 3_600_000;
        }
        dia += 1;
    }
}

#[cfg(test)]
mod testes_horario {
    use super::proximo_horario_ms;

    #[test]
    fn proximo_horario_em_brasilia() {
        // 2026-12-17 10:00 BRT = 13:00 UTC.
        let agora = 1_797_512_400_000;
        // 23:55 BRT do mesmo dia = 02:55 UTC do dia 18.
        assert_eq!(proximo_horario_ms(agora, 23, 55, false), 1_797_562_500_000);
        // 2027-01-01 00:05 BRT = 03:05 UTC.
        assert_eq!(proximo_horario_ms(agora, 0, 5, true), 1_798_772_700_000);
        // Exatamente no horário: vai para o próximo.
        let em = 1_797_562_500_000;
        assert_eq!(proximo_horario_ms(em, 23, 55, false), em + 86_400_000);
    }
}

/// `adicionarMeses` de `utils/retencaoDados.js` (horário de Brasília): o mesmo dia
/// `meses` depois; dia que não existe no mês de destino vira o último dia dele.
pub fn adicionar_meses_ms(agora_ms: i64, meses: i64) -> i64 {
    const DIA: i64 = 86_400_000;
    let local = agora_ms - 3 * 3_600_000;
    let dias = local.div_euclid(DIA);
    let resto = local.rem_euclid(DIA);
    let (a, m, d) = civil_de_dias(dias);
    let total = a * 12 + i64::from(m) - 1 + meses;
    let (na, nm) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32);
    let proximo = if nm == 12 { (na + 1, 1) } else { (na, nm + 1) };
    let ultimo = (dias_de_civil(proximo.0, proximo.1, 1) - dias_de_civil(na, nm, 1)) as u32;
    let novo = dias_de_civil(na, nm, d.min(ultimo));
    novo * DIA + resto + 3 * 3_600_000
}

#[cfg(test)]
mod testes_meses {
    use super::*;

    #[test]
    fn seis_meses_depois() {
        // 31/08/2026 12:00 em Brasília → 28/02/2027 12:00.
        let base = dias_de_civil(2026, 8, 31) * 86_400_000 + 15 * 3_600_000;
        let alvo = dias_de_civil(2027, 2, 28) * 86_400_000 + 15 * 3_600_000;
        assert_eq!(adicionar_meses_ms(base, 6), alvo);
        let base = dias_de_civil(2026, 12, 17) * 86_400_000 + 2 * 3_600_000;
        let alvo = dias_de_civil(2027, 6, 17) * 86_400_000 + 2 * 3_600_000;
        assert_eq!(adicionar_meses_ms(base, 6), alvo);
    }
}

/// Cliente HTTP do Discord e dos downloads. Na hospedagem, conexão parada no pool é cortada
/// pela rede sem aviso, e reaproveitá-la dá "Error while sending HTTP request": por isso a
/// conexão parada há 20 s é descartada, o TCP manda keepalive e conectar tem prazo.
pub fn cliente_http() -> reqwest::Client {
    reqwest::Client::builder()
        .use_rustls_tls()
        .pool_idle_timeout(std::time::Duration::from_secs(20))
        .tcp_keepalive(std::time::Duration::from_secs(15))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}
