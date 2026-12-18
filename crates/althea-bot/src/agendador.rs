//! Agendador único dos jobs do bot (`utils/agendador.js`). Cada job roda de
//! tempos em tempos, nunca dois ao mesmo tempo (a rodada é sequencial: o tempo
//! que passou de um intervalo inteiro conta como "pulo"), com o erro preso e
//! registrado. `estado_dos_jobs` alimenta a tela de Saúde do site.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::task::AbortHandle;

#[derive(Clone, Default)]
struct Estado {
    intervalo_ms: u64,
    rodando: bool,
    ultima_em: Option<i64>,
    ultima_ms: Option<u64>,
    erros: u64,
    ultimo_erro: Option<String>,
    pulos: u64,
}

struct Job {
    estado: Estado,
    tarefa: Option<AbortHandle>,
}

static JOBS: LazyLock<Mutex<BTreeMap<String, Job>>> = LazyLock::new(Mutex::default);

fn jobs() -> std::sync::MutexGuard<'static, BTreeMap<String, Job>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn mexer(nome: &str, f: impl FnOnce(&mut Estado)) {
    if let Some(job) = jobs().get_mut(nome) {
        f(&mut job.estado);
    }
}

fn agora_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Quantos intervalos inteiros a rodada atravessou além do próprio (os que o
/// `setInterval` do Node teria pulado por a rodada anterior ainda estar rodando).
pub fn pulos_da_rodada(duracao_ms: u64, intervalo_ms: u64) -> u64 {
    if intervalo_ms == 0 {
        return 0;
    }
    duracao_ms / intervalo_ms
}

/// Roda `f` a cada `intervalo`. Sem `atraso_inicial`, a primeira rodada é depois
/// de um intervalo, como no Node. Agendar de novo com o mesmo nome troca o job.
pub fn agendar<F, Fut>(nome: &str, intervalo: Duration, atraso_inicial: Option<Duration>, f: F)
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), String>> + Send + 'static,
{
    parar(nome);
    let intervalo_ms = u64::try_from(intervalo.as_millis()).unwrap_or(u64::MAX);
    let chave = nome.to_owned();
    jobs().insert(
        chave.clone(),
        Job {
            estado: Estado {
                intervalo_ms,
                ..Estado::default()
            },
            tarefa: None,
        },
    );
    let tarefa = tokio::spawn(async move {
        tokio::time::sleep(atraso_inicial.unwrap_or(intervalo)).await;
        loop {
            mexer(&chave, |e| e.rodando = true);
            let inicio = Instant::now();
            let resultado = f().await;
            let duracao = u64::try_from(inicio.elapsed().as_millis()).unwrap_or(u64::MAX);
            if let Err(erro) = &resultado {
                tracing::warn!("[Agendador] {chave} falhou: {erro}");
            }
            mexer(&chave, |e| {
                e.rodando = false;
                e.ultima_em = Some(agora_ms());
                e.ultima_ms = Some(duracao);
                e.pulos += pulos_da_rodada(duracao, intervalo_ms);
                if let Err(erro) = resultado {
                    e.erros += 1;
                    e.ultimo_erro = Some(erro);
                }
            });
            tokio::time::sleep(intervalo.saturating_sub(inicio.elapsed())).await;
        }
    });
    if let Some(job) = jobs().get_mut(nome) {
        job.tarefa = Some(tarefa.abort_handle());
    }
}

pub fn parar(nome: &str) {
    if let Some(job) = jobs().remove(nome)
        && let Some(t) = job.tarefa
    {
        t.abort();
    }
}

pub fn parar_todos() {
    let nomes: Vec<String> = jobs().keys().cloned().collect();
    for nome in nomes {
        parar(&nome);
    }
}

#[cfg(test)]
pub fn agendado(nome: &str) -> bool {
    jobs().contains_key(nome)
}

/// Para a tela de Saúde: quando cada job rodou e quanto demorou.
pub fn estado_dos_jobs() -> Value {
    Value::Array(
        jobs()
            .iter()
            .map(|(nome, j)| {
                let e = &j.estado;
                json!({
                    "nome": nome, "intervaloMs": e.intervalo_ms, "rodando": e.rodando,
                    "ultimaEm": e.ultima_em.map(crate::site::data_iso),
                    "ultimaMs": e.ultima_ms, "erros": e.erros, "ultimoErro": e.ultimo_erro, "pulos": e.pulos,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn pulos() {
        assert_eq!(pulos_da_rodada(50, 100), 0);
        assert_eq!(pulos_da_rodada(250, 100), 2);
        assert_eq!(pulos_da_rodada(5, 0), 0);
    }

    #[tokio::test]
    async fn roda_registra_erro_e_para() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        let vezes = Arc::new(AtomicU32::new(0));
        let v = vezes.clone();
        agendar(
            "teste-quebra",
            Duration::from_millis(20),
            Some(Duration::ZERO),
            move || {
                let v = v.clone();
                async move {
                    v.fetch_add(1, Ordering::SeqCst);
                    Err("falhou".to_owned())
                }
            },
        );
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(agendado("teste-quebra"));
        let estado = estado_dos_jobs();
        let job = estado
            .as_array()
            .and_then(|l| l.iter().find(|j| j["nome"] == "teste-quebra"))
            .cloned()
            .unwrap_or_default();
        assert!(job["erros"].as_u64().unwrap_or(0) >= 2);
        assert_eq!(job["ultimoErro"], "falhou");
        parar("teste-quebra");
        let depois = vezes.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(vezes.load(Ordering::SeqCst), depois);
        assert!(!agendado("teste-quebra"));
    }
}
