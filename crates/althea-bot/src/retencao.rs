//! Porta de `validadePara` (`utils/retencaoDados.js`): a data em que o MongoDB apaga um
//! registro sozinho (campo `dataRetencaoAte`, índice TTL criado pelo Node).
//!
//! No Node o campo vem do padrão do esquema; aqui cada gravação nova põe o campo com
//! [`marcar`], senão o registro nunca venceria.

use althea_mongo::bson::{DateTime, Document};

pub const CAMPO: &str = "dataRetencaoAte";
const DIA_MS: i64 = 24 * 60 * 60 * 1000;
const MESES_RETENCAO: i64 = 6;

/// Nunca são apagadas sozinhas (`COLECOES_PERMANENTES`).
const PERMANENTES: &[&str] = &[
    "configs",
    "globalconfigs",
    "configsites",
    "chatsalas",
    "chatfixadas",
    "chatbanimentos",
    "chavepushes",
    "inscricaopushes",
    "staffprofiles",
    "testestaffs",
    "metastaffs",
    "usuarios",
    "ponteservidores",
    "pontecodigos",
    "pontemotivos",
    "ponteconexoesgm",
    "ponteacessosadmin",
    "bloqueiosbot",
    "senhastaffs",
    "batimentobots",
];

/// O prazo fica no próprio modelo (`COLECOES_COM_REGRA_PROPRIA`).
const REGRA_PROPRIA: &[&str] = &["strikes", "denuncias", "backups.files", "backups.chunks"];

/// `PRAZOS_EM_DIAS`. O que não está aqui dura seis meses.
const PRAZOS_EM_DIAS: &[(&str, i64)] = &[
    ("denunciamensagems", 45),
    ("moderationactions", 30),
    ("acessocasos", 15),
    ("loginsites", 30),
    ("rascunhodenuncias", 15),
    ("pontepunicoes", 45),
    ("ponteusos", 90),
    ("pontepedidosgm", 90),
    ("ponteeventosgm", 7),
    ("denunciastaffs", 4),
];

/// Dias desde 1970-01-01 para (ano, mês, dia) e o contrário (algoritmo de Howard Hinnant).
pub(crate) fn civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn dias_de(ano: i64, mes: i64, dia: i64) -> i64 {
    let y = if mes <= 2 { ano - 1 } else { ano };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if mes > 2 { mes - 3 } else { mes + 9 };
    let doy = (153 * mp + 2) / 5 + dia - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `adicionarMeses`: como o `setMonth` do JavaScript, e dia que não existe no mês de
/// destino (31/08 + 6 meses) cai no último dia do mês anterior a ele (`setDate(0)`).
/// O fuso é o do servidor no Node; aqui é UTC (a diferença é de horas, num prazo de meses).
fn adicionar_meses(agora_ms: i64, meses: i64) -> i64 {
    let dias = agora_ms.div_euclid(DIA_MS);
    let resto = agora_ms.rem_euclid(DIA_MS);
    let (ano, mes, dia) = civil(dias);
    let total = ano * 12 + (mes - 1) + meses;
    let (novo_ano, novo_mes) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let mut alvo = dias_de(novo_ano, novo_mes, dia);
    if civil(alvo).2 != dia {
        // Passou para o mês seguinte: volta ao último dia do mês certo.
        alvo -= civil(alvo).2;
    }
    alvo * DIA_MS + resto
}

/// `validadePara`: `None` para coleção permanente ou com regra própria.
pub fn validade(colecao: &str, agora_ms: i64) -> Option<DateTime> {
    if PERMANENTES.contains(&colecao) || REGRA_PROPRIA.contains(&colecao) {
        return None;
    }
    let ms = PRAZOS_EM_DIAS
        .iter()
        .find(|(c, _)| *c == colecao)
        .map_or_else(
            || adicionar_meses(agora_ms, MESES_RETENCAO),
            |(_, dias)| agora_ms + dias * DIA_MS,
        );
    Some(DateTime::from_millis(ms))
}

/// Põe `dataRetencaoAte` no documento novo, se ainda não tem.
pub fn marcar(d: &mut Document, colecao: &str) {
    if d.contains_key(CAMPO) {
        return;
    }
    if let Some(v) = validade(colecao, DateTime::now().timestamp_millis()) {
        d.insert(CAMPO, v);
    }
}

/// O documento com `dataRetencaoAte`.
pub fn marcado(mut d: Document, colecao: &str) -> Document {
    marcar(&mut d, colecao);
    d
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn prazos_iguais_ao_node() {
        let agora = 1_700_000_000_000; // 2023-11-14T22:13:20Z
        let dia =
            |c: &str| (validade(c, agora).expect("prazo").timestamp_millis() - agora) / DIA_MS;
        assert_eq!(dia("ponteusos"), 90);
        assert_eq!(dia("loginsites"), 30);
        assert_eq!(dia("denunciastaffs"), 4);
        assert!(validade("ponteservidores", agora).is_none());
        assert!(validade("denuncias", agora).is_none());
        // Seis meses: 14/11/2023 → 14/05/2024, mesma hora.
        assert_eq!(
            validade("avisos", agora)
                .expect("6 meses")
                .timestamp_millis(),
            1_715_724_800_000
        );
        // 31/08/2023 + 6 meses: fevereiro não tem 31, cai em 29/02/2024 (setDate(0)).
        let fim_de_agosto = dias_de(2023, 8, 31) * DIA_MS;
        assert_eq!(
            civil(adicionar_meses(fim_de_agosto, 6).div_euclid(DIA_MS)),
            (2024, 2, 29)
        );
        assert_eq!(civil(dias_de(2024, 2, 29)), (2024, 2, 29));
        let mut d = althea_mongo::bson::doc! { "a": 1 };
        marcar(&mut d, "ponteusos");
        assert!(d.get_datetime(CAMPO).is_ok());
        let mut p = althea_mongo::bson::doc! {};
        marcar(&mut p, "configs");
        assert!(p.is_empty());
    }
}
