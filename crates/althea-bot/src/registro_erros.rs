//! Guarda na memória os últimos erros e avisos do bot e do site
//! (`utils/registroDeErros.js`), para o responsável ver no admin sem abrir o log
//! da hospedagem. Tudo o que sai como `warn` ou `error` no `tracing` entra aqui,
//! já sem senha de banco, token ou chave. Some quando o bot reinicia.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Value, json};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

use althea_api::config::FormatoLog;

const MAXIMO: usize = 200;
const TAMANHO_MAXIMO: usize = 600;

struct Registro {
    nivel: &'static str,
    texto: String,
    em: i64,
    vezes: u64,
}

static REGISTROS: LazyLock<Mutex<VecDeque<Registro>>> = LazyLock::new(Mutex::default);

#[allow(clippy::unwrap_used)]
static FILTROS: LazyLock<[(Regex, &'static str); 4]> = LazyLock::new(|| {
    [
        (Regex::new(r"\x1b\[[0-9;]*m").unwrap(), ""),
        (Regex::new(r"(?i)(mongodb(?:\+srv)?://)[^@\s/]+@").unwrap(), "${1}***@"),
        (
            Regex::new(r"\b[A-Za-z0-9_-]{24,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{20,}\b").unwrap(),
            "[token oculto]",
        ),
        (
            Regex::new(r#"(?i)((?:token|secret|senha|password|authorization)["']?\s*[:=]\s*["']?)[^\s"',}]+"#)
                .unwrap(),
            "${1}***",
        ),
    ]
});

/// Tira as cores do terminal e esconde senha de banco, tokens e chaves.
pub fn limpar(texto: &str) -> String {
    let mut t = texto.to_owned();
    for (re, troca) in FILTROS.iter() {
        t = re.replace_all(&t, *troca).into_owned();
    }
    t.trim().chars().take(TAMANHO_MAXIMO).collect()
}

fn registrar(nivel: &'static str, texto: &str, em: i64) {
    let texto = limpar(texto);
    if texto.is_empty() {
        return;
    }
    let mut lista = REGISTROS.lock().unwrap_or_else(|e| e.into_inner());
    // O mesmo erro repetido em seguida vira uma linha só, com contador.
    if let Some(ultimo) = lista.back_mut()
        && ultimo.texto == texto
        && ultimo.nivel == nivel
    {
        ultimo.vezes += 1;
        ultimo.em = em;
        return;
    }
    lista.push_back(Registro {
        nivel,
        texto,
        em,
        vezes: 1,
    });
    while lista.len() > MAXIMO {
        lista.pop_front();
    }
}

/// Os últimos registros, o mais novo primeiro.
pub fn ultimos_registros(quantos: usize) -> Value {
    let lista = REGISTROS.lock().unwrap_or_else(|e| e.into_inner());
    Value::Array(
        lista
            .iter()
            .rev()
            .take(quantos)
            .map(|r| json!({ "nivel": r.nivel, "texto": r.texto, "em": crate::site::data_iso(r.em), "vezes": r.vezes }))
            .collect(),
    )
}

#[derive(Default)]
struct Texto(String);

impl Visit for Texto {
    fn record_debug(&mut self, campo: &Field, valor: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        if campo.name() == "message" {
            let _ = write!(self.0, "{valor:?}");
        } else {
            let _ = write!(self.0, "{}={valor:?}", campo.name());
        }
    }

    fn record_str(&mut self, campo: &Field, valor: &str) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        if campo.name() == "message" {
            self.0.push_str(valor);
        } else {
            let _ = write!(self.0, "{}={valor}", campo.name());
        }
    }
}

struct Camada;

impl<S: Subscriber> Layer<S> for Camada {
    fn on_event(&self, evento: &Event<'_>, _ctx: Context<'_, S>) {
        let nivel = match *evento.metadata().level() {
            Level::ERROR => "erro",
            Level::WARN => "aviso",
            _ => return,
        };
        let mut texto = Texto::default();
        evento.record(&mut texto);
        registrar(
            nivel,
            &texto.0,
            althea_mongo::bson::DateTime::now().timestamp_millis(),
        );
    }
}

/// Liga os logs (como `althea_api::logs::iniciar`) e a cópia dos erros e avisos.
pub fn iniciar_logs(formato: FormatoLog) {
    let filtro =
        EnvFilter::try_new(crate::log_bonito::filtro()).unwrap_or_else(|_| EnvFilter::new("info"));
    let registro = tracing_subscriber::registry().with(filtro).with(Camada);
    match formato {
        FormatoLog::Texto => registro
            .with(fmt::layer().event_format(crate::log_bonito::Bonito::do_ambiente()))
            .init(),
        FormatoLog::Json => registro
            .with(fmt::layer().with_target(false).json().flatten_event(true))
            .init(),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn esconde_segredos() {
        assert_eq!(
            limpar("falhou mongodb+srv://user:senha123@cluster0.x.net/db"),
            "falhou mongodb+srv://***@cluster0.x.net/db"
        );
        assert_eq!(limpar("token=abc123 ok"), "token=*** ok");
        assert_eq!(
            limpar(
                "\u{1b}[31mMTIzNDU2Nzg5MDEyMzQ1Njc4OTAxMjM0.GhIjKl.abcdefghijklmnopqrstuvwxyz12\u{1b}[0m"
            ),
            "[token oculto]"
        );
        assert_eq!(limpar(&"a".repeat(700)).len(), TAMANHO_MAXIMO);
    }

    #[test]
    fn junta_repetidos() {
        registrar("erro", "teste-repetido-xyz", 1);
        registrar("erro", "teste-repetido-xyz", 2);
        let lista = ultimos_registros(MAXIMO);
        let achado = lista
            .as_array()
            .and_then(|l| l.iter().find(|r| r["texto"] == "teste-repetido-xyz"))
            .cloned()
            .unwrap_or_default();
        assert_eq!(achado["vezes"], 2);
    }
}
