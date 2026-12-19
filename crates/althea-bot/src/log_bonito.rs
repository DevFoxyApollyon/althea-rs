//! Log em texto para ler no console da Square Cloud: uma coluna com a área do bot, um ícone
//! por nível, a mensagem e os campos como `nome: valor`, sem aspas nem JSON.
//!
//! ```text
//! 00:14:36 │ BANCO    │ ✅ banco conectado · secundario: true
//! 00:14:39 │ BOT      │ ⚠️ Thread espelho não encontrada · espelho: 1583...
//! ```
//!
//! `LOG_HORA=0` tira a hora (a Square Cloud já mostra a dela); `LOG_CORES=0` tira as cores.

use std::fmt::{self, Write as _};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

/// Formato do [`tracing_subscriber::fmt`] usado com `LOG_FORMATO=texto`.
pub struct Bonito {
    hora: bool,
    cores: bool,
}

impl Bonito {
    /// Lê `LOG_HORA` e `LOG_CORES` (as duas ligadas por padrão).
    pub fn do_ambiente() -> Self {
        let ligado = |nome: &str| std::env::var(nome).map_or(true, |v| v.trim() != "0");
        Self {
            hora: ligado("LOG_HORA"),
            cores: ligado("LOG_CORES"),
        }
    }
}

const CINZA: &str = "\x1b[90m";
const AMARELO: &str = "\x1b[33m";
const VERMELHO: &str = "\x1b[31m";
const FIM: &str = "\x1b[0m";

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
        let mut campos = Campos::default();
        evento.record(&mut campos);
        campos.mensagem = sem_prefixo(&campos.mensagem).to_owned();
        let nivel = *evento.metadata().level();
        let (area, cor_area) = area(evento.metadata().target());
        let cor = |c: &'static str| if self.cores { c } else { "" };
        let mut linha = String::new();
        if self.hora {
            let segundos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            let _ = write!(
                linha,
                "{}{}{} │ ",
                cor(CINZA),
                &hora_de_brasilia(segundos)[6..],
                cor(FIM)
            );
        }
        let cor_mensagem = match nivel {
            Level::ERROR => cor(VERMELHO),
            Level::WARN => cor(AMARELO),
            _ => "",
        };
        let _ = write!(
            linha,
            "{}{area:<8}{} {}│{} {} {cor_mensagem}{}{}",
            cor(cor_area),
            cor(FIM),
            cor(CINZA),
            cor(FIM),
            icone(nivel, &campos.mensagem),
            campos.mensagem,
            cor(FIM)
        );
        if !campos.resto.is_empty() {
            let _ = write!(linha, "{}  · {}{}", cor(CINZA), campos.detalhes(), cor(FIM));
        }
        writeln!(escrita, "{linha}")
    }
}

/// A área do bot pelo módulo que gravou o log, com a cor da coluna.
fn area(alvo: &str) -> (&'static str, &'static str) {
    let mut partes = alvo.split("::");
    let raiz = partes.next().unwrap_or_default();
    let modulo = partes.next().unwrap_or_default();
    if raiz.starts_with("althea_api") || raiz.starts_with("althea_mongo") {
        return ("PONTE", "\x1b[35m");
    }
    match modulo {
        "site" if alvo.contains("ponte_admin") => ("ADMIN", "\x1b[35m"),
        "site" => ("SITE", "\x1b[36m"),
        "ponte" => ("PONTE", "\x1b[35m"),
        "banco" | "saude_banco" | "retencao" | "backup" => ("BANCO", "\x1b[34m"),
        "auto_finalizador"
        | "aviso_reivindicacao"
        | "reivindicacao"
        | "formulario"
        | "apagadas"
        | "mensagens"
        | "strikes" => ("DENÚNCIA", "\x1b[32m"),
        "comandos" if alvo.contains("denuncia") => ("DENÚNCIA", "\x1b[32m"),
        "comandos" => ("COMANDO", "\x1b[32m"),
        "espelhos" => ("ESPELHOS", "\x1b[33m"),
        "membros" | "isentos" => ("MEMBROS", "\x1b[33m"),
        "ranking_diario" => ("RANKING", "\x1b[33m"),
        _ if raiz.starts_with("serenity") || raiz.starts_with("poise") => ("DISCORD", "\x1b[34m"),
        _ => ("BOT", "\x1b[37m"),
    }
}

/// Tira os prefixos antigos das mensagens (`[REPARO] `, `POLLER: `), já que a coluna da área
/// diz de onde vem.
fn sem_prefixo(mensagem: &str) -> &str {
    let m = mensagem.trim_start();
    if let Some(resto) = m.strip_prefix('[')
        && let Some(fim) = resto.find("] ")
        && fim <= 20
    {
        return &resto[fim + 2..];
    }
    if let Some(fim) = m.find(": ")
        && fim >= 3
        && m[..fim].chars().all(|c| c.is_uppercase() || c == ' ')
    {
        return &m[fim + 2..];
    }
    m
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
    fn detalhes(&self) -> String {
        self.resto
            .iter()
            .map(|(nome, valor)| format!("{nome}: {valor}"))
            .collect::<Vec<_>>()
            .join(", ")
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
    fn campos_area_e_prefixos() {
        let c = Campos {
            mensagem: "banco conectado".into(),
            resto: vec![
                ("secundario".into(), "true".into()),
                ("x".into(), "1".into()),
            ],
        };
        assert_eq!(c.detalhes(), "secundario: true, x: 1");
        assert_eq!(icone(Level::INFO, "BOT ONLINE"), "✅");
        assert_eq!(icone(Level::WARN, "x"), "⚠️");
        assert_eq!(area("althea::banco").0, "BANCO");
        assert_eq!(area("althea::site::chat").0, "SITE");
        assert_eq!(area("althea::site::ponte_admin").0, "ADMIN");
        assert_eq!(area("althea::comandos::denuncia_envio").0, "DENÚNCIA");
        assert_eq!(area("althea_api::gm").0, "PONTE");
        assert_eq!(area("serenity::gateway").0, "DISCORD");
        assert_eq!(area("althea").0, "BOT");
        assert_eq!(sem_prefixo("[REPARO] Nenhum registro"), "Nenhum registro");
        assert_eq!(sem_prefixo("POLLER: iniciado."), "iniciado.");
        assert_eq!(sem_prefixo("CONTAS DUPLICADAS: Limpeza"), "Limpeza");
        assert_eq!(sem_prefixo("BOT ONLINE"), "BOT ONLINE");
        assert_eq!(sem_prefixo("banco: x"), "banco: x");
    }
}
