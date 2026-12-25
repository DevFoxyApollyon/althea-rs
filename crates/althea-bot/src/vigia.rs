//! Vigia de travamento: uma tarefa do tokio marca a hora a cada 10 s e uma thread comum
//! confere. Se o runtime parar de rodar tarefas por mais de 2 minutos (todas as threads
//! presas), o processo sai com o código 70 e o `iniciar.js` liga de novo.
//!
//! Queda do Discord ou do MongoDB não é travamento: as conexões voltam sozinhas (serenity e
//! driver do Mongo tentam de novo) e o runtime continua rodando, então o vigia não age.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// Código de saída por travamento (o `iniciar.js` religa).
pub const CODIGO_TRAVADO: i32 = 70;
const MARCA: Duration = Duration::from_secs(10);
const CONFERE: Duration = Duration::from_secs(15);
const LIMITE_MS: i64 = 2 * 60 * 1000;

static ULTIMA_MARCA: AtomicI64 = AtomicI64::new(0);

fn agora_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// O runtime está travado: a última marca é mais velha que o limite.
pub fn travado(ultima: i64, agora: i64, limite_ms: i64) -> bool {
    ultima > 0 && agora - ultima > limite_ms
}

/// Liga o vigia. Chamar uma vez, dentro do runtime do tokio.
pub fn iniciar() {
    ULTIMA_MARCA.store(agora_ms(), Ordering::Relaxed);
    tokio::spawn(async {
        let mut intervalo = tokio::time::interval(MARCA);
        loop {
            intervalo.tick().await;
            ULTIMA_MARCA.store(agora_ms(), Ordering::Relaxed);
        }
    });
    let criada = std::thread::Builder::new()
        .name("vigia".into())
        .spawn(|| {
            loop {
                std::thread::sleep(CONFERE);
                let ultima = ULTIMA_MARCA.load(Ordering::Relaxed);
                let agora = agora_ms();
                if travado(ultima, agora, LIMITE_MS) {
                    // eprintln: o log do tracing pode depender do runtime travado.
                    eprintln!(
                        "[vigia] O bot travou: nenhuma tarefa rodou nos últimos {} s. Saindo com o código {CODIGO_TRAVADO} para ligar de novo.",
                        (agora - ultima) / 1000
                    );
                    std::process::exit(CODIGO_TRAVADO);
                }
            }
        });
    if let Err(erro) = criada {
        tracing::warn!("Não consegui ligar o vigia de travamento: {erro}");
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_trava_depois_do_limite() {
        assert!(!travado(1_000, 1_000 + LIMITE_MS, LIMITE_MS));
        assert!(travado(1_000, 1_001 + LIMITE_MS, LIMITE_MS));
        // Sem marca ainda (vigia acabou de ligar): não é travamento.
        assert!(!travado(0, i64::MAX, LIMITE_MS));
    }
}
