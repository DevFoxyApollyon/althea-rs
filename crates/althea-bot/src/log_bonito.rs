//! Log em texto para ler no console da Square Cloud: hora de Brasília, um ícone por nível,
//! a mensagem e os campos como `nome: valor`, sem aspas nem JSON.
//!
//! ```text
//! 19/12 23:29:03  ✅ banco conectado · secundario: true
//! 19/12 23:29:03  ⚠️ comandos de barra NÃO registrados ...
//! ```

use std::fmt::{self, Write as _};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

/// Formato do [`tracing_subscriber::fmt`] usado com `LOG_FORMATO=texto`.
pub struct Bonito;

impl<S, N> FormatEvent<S, N> for Bonito
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut escrita: Writer<'_>,
        evento: &Event<'_>,
    ) -> fmt::Result {
        let segundos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let mut campos = Campos::default();
        evento.record(&mut campos);
        writeln!(
            escrita,
            "{}  {} {}",
            hora_de_brasilia(segundos),
            icone(*evento.metadata().level(), &campos.mensagem),
            campos.linha()
        )
    }
}

fn icone(nivel: Level, mensagem: &str) -> &'static str {
    match nivel {
        Level::ERROR => "❌",
        Level::WARN => "⚠️",
        Level::DEBUG | Level::TRACE => "🔎",
        Level::INFO => {
            let m = mensagem.to_lowercase();
            if m.contains("online") || m.contains("conectado") || m.contains("no ar") {
                "✅"
            } else if m.contains("finalizad") || m.contains("concluíd") || m.contains("aplicad") {
                "✔️"
            } else {
                "•"
            }
        }
    }
}

/// `dd/mm hh:mm:ss` em Brasília (UTC-3; o Brasil não tem mais horário de verão).
fn hora_de_brasilia(segundos_utc: i64) -> String {
    let local = segundos_utc - 3 * 3600;
    let (dias, s) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    let (_, mes, dia) = data_civil(dias);
    format!(
        "{dia:02}/{mes:02} {:02}:{:02}:{:02}",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// Dias desde 1970-01-01 para (ano, mês, dia), pelo algoritmo de Howard Hinnant.
fn data_civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dia = doy - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(mes <= 2), mes, dia)
}

#[derive(Default)]
struct Campos {
    mensagem: String,
    resto: Vec<(String, String)>,
}

impl Campos {
    fn linha(&self) -> String {
        let mut linha = self.mensagem.clone();
        for (i, (nome, valor)) in self.resto.iter().enumerate() {
            linha.push_str(if i == 0 { " · " } else { ", " });
            let _ = write!(linha, "{nome}: {valor}");
        }
        linha
    }
}

impl Visit for Campos {
    fn record_str(&mut self, campo: &Field, valor: &str) {
        if campo.name() == "message" {
            self.mensagem = valor.to_owned();
        } else {
            self.resto.push((campo.name().to_owned(), valor.to_owned()));
        }
    }

    fn record_debug(&mut self, campo: &Field, valor: &dyn fmt::Debug) {
        self.record_str(campo, &format!("{valor:?}"));
    }
}

/// Filtro dos logs: `RUST_LOG` (padrão `info`), com o serenity e a rede só em aviso, para o
/// console não encher de linhas internas da conexão com o Discord.
pub fn filtro() -> String {
    let base = std::env::var("RUST_LOG")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "info".to_owned());
    let mut filtro = base.clone();
    for alvo in ["serenity", "tracing", "hyper", "h2", "rustls", "mongodb"] {
        if !base.contains(alvo) {
            let _ = write!(filtro, ",{alvo}=warn");
        }
    }
    filtro
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn hora_e_data_de_brasilia() {
        // 2026-12-19T02:29:01Z = 18/12 23:29:01 em Brasília.
        assert_eq!(hora_de_brasilia(1_797_647_341), "18/12 23:29:01");
        assert_eq!(hora_de_brasilia(0), "31/12 21:00:00");
        assert_eq!(data_civil(19_723), (2024, 1, 1));
        assert_eq!(data_civil(19_782), (2024, 2, 29));
    }

    #[test]
    fn linha_com_campos() {
        let c = Campos {
            mensagem: "banco conectado".into(),
            resto: vec![
                ("secundario".into(), "true".into()),
                ("x".into(), "1".into()),
            ],
        };
        assert_eq!(c.linha(), "banco conectado · secundario: true, x: 1");
        assert_eq!(icone(Level::INFO, "BOT ONLINE"), "✅");
        assert_eq!(icone(Level::WARN, "x"), "⚠️");
    }
}
