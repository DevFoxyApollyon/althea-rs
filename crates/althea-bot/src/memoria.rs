//! Memória e travamentos do processo (`utils/memoria.js`). A hospedagem mata o
//! bot sem aviso quando a memória total (RSS) passa do limite do plano (3000 MB).
//! Aqui as faixas aparecem no log antes, uma parada longa do runtime também, e
//! perto do limite o bot sai de forma limpa (a hospedagem religa).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::estado::Dados;

const LIMITE_TRABALHO_PESADO_MB: u64 = 2000;
const FAIXAS_MB: [u64; 3] = [1200, 1800, 2400];
const TRAVAMENTO_MS: u64 = 3000;
pub const REINICIAR_ACIMA_MB: u64 = 2600;
const REINICIO_SO_DEPOIS_DE_S: u64 = 5 * 60;
const MEDIR_A_CADA: Duration = Duration::from_secs(15);
const RELOGIO_DO_TRAVAMENTO: Duration = Duration::from_millis(250);

static ATIVIDADE: LazyLock<Mutex<String>> = LazyLock::new(Mutex::default);
static SAIR: LazyLock<Notify> = LazyLock::new(Notify::new);
static REINICIANDO: AtomicBool = AtomicBool::new(false);

/// O que o bot está fazendo agora (o AutoFinalizador marca cada etapa).
pub fn marcar_atividade(texto: &str) {
    let t: String = texto.chars().take(200).collect();
    *ATIVIDADE.lock().unwrap_or_else(|e| e.into_inner()) = t;
}

pub fn atividade_atual() -> String {
    ATIVIDADE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn com_atividade(texto: String) -> String {
    let a = atividade_atual();
    if a.is_empty() {
        texto
    } else {
        format!("{texto} — fazendo: {a}")
    }
}

/// RSS do processo em MB.
pub fn rss_mb(dados: &Dados) -> u64 {
    let mb = dados.maquina().ram_mb.round();
    if mb.is_finite() && mb > 0.0 {
        mb as u64
    } else {
        0
    }
}

pub fn texto_da_memoria(rss: u64) -> String {
    format!("RSS {rss} MB")
}

/// Faixa de memória cruzada (para cima) desde a última medida.
pub fn faixa_cruzada(rss: u64, anterior: u64) -> (u64, bool) {
    let faixa = FAIXAS_MB.iter().copied().rfind(|f| rss >= *f).unwrap_or(0);
    (faixa, faixa > anterior)
}

pub fn deve_reiniciar(rss: u64, ligado_ha_s: u64) -> bool {
    rss >= REINICIAR_ACIMA_MB && ligado_ha_s >= REINICIO_SO_DEPOIS_DE_S
}

/// Com a memória alta, não começa trabalho pesado (baixar vídeos).
pub fn memoria_livre_para_trabalho_pesado(dados: &Dados) -> bool {
    rss_mb(dados) <= LIMITE_TRABALHO_PESADO_MB
}

/// Resolve quando a memória passou do limite e o bot deve sair de forma limpa.
pub async fn pedido_de_saida() {
    SAIR.notified().await;
}

pub fn iniciar(dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        // Maior atraso do relógio do runtime desde a última medida.
        let maior_parada = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let p = maior_parada.clone();
        tokio::spawn(async move {
            loop {
                let antes = Instant::now();
                tokio::time::sleep(RELOGIO_DO_TRAVAMENTO).await;
                let atraso = antes.elapsed().saturating_sub(RELOGIO_DO_TRAVAMENTO);
                let ms = u64::try_from(atraso.as_millis()).unwrap_or(u64::MAX);
                p.fetch_max(ms, Ordering::Relaxed);
            }
        });
        tokio::spawn(async move {
            let mut faixa_anterior = 0;
            loop {
                tokio::time::sleep(MEDIR_A_CADA).await;
                let rss = rss_mb(dados);
                let (faixa, subiu) = faixa_cruzada(rss, faixa_anterior);
                if subiu {
                    tracing::warn!(
                        "{}",
                        com_atividade(format!(
                            "[Memória] {} — passou de {faixa} MB (limite do plano: 3000 MB)",
                            texto_da_memoria(rss)
                        ))
                    );
                }
                faixa_anterior = faixa;
                if !REINICIANDO.load(Ordering::Relaxed)
                    && deve_reiniciar(rss, dados.inicio.elapsed().as_secs())
                {
                    REINICIANDO.store(true, Ordering::Relaxed);
                    tracing::warn!(
                        "{}",
                        com_atividade(format!(
                            "[Memória] {} — acima de {REINICIAR_ACIMA_MB} MB: reiniciando o bot de forma limpa",
                            texto_da_memoria(rss)
                        ))
                    );
                    SAIR.notify_one();
                }
                let parada = maior_parada.swap(0, Ordering::Relaxed);
                if parada >= TRAVAMENTO_MS {
                    tracing::warn!(
                        "{}",
                        com_atividade(format!(
                            "[Travamento] o bot ficou parado {:.1} s ({})",
                            Duration::from_millis(parada).as_secs_f64(),
                            texto_da_memoria(rss)
                        ))
                    );
                }
            }
        });
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn faixas_e_reinicio() {
        assert_eq!(faixa_cruzada(1000, 0), (0, false));
        assert_eq!(faixa_cruzada(1300, 0), (1200, true));
        assert_eq!(faixa_cruzada(1300, 1200), (1200, false));
        assert_eq!(faixa_cruzada(2500, 1200), (2400, true));
        assert_eq!(faixa_cruzada(1000, 2400), (0, false));
        assert!(!deve_reiniciar(2700, 60));
        assert!(deve_reiniciar(2700, 400));
        assert!(!deve_reiniciar(2500, 400));
    }

    #[test]
    fn atividade() {
        marcar_atividade(&"x".repeat(300));
        assert_eq!(atividade_atual().len(), 200);
        marcar_atividade("");
        assert_eq!(com_atividade("a".into()), "a");
    }
}
