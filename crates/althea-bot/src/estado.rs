//! Estado compartilhado por todos os comandos e eventos do bot.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};
use tokio::task::AbortHandle;

use crate::banco::Banco;

pub type Erro = Box<dyn std::error::Error + Send + Sync>;
/// Os dados do framework são `&'static Dados`: as tarefas em segundo plano (atualização
/// automática do /status, jobs) precisam deles além da vida do comando.
pub type Contexto<'a> = poise::Context<'a, &'static Dados, Erro>;

/// Quantas medidas o gráfico de latência guarda (igual ao Node).
pub const HISTORICO_MAX: usize = 20;
const JANELA_ERROS: Duration = Duration::from_secs(3600);

/// Os fragmentos do Discord (latência para a Saúde do site).
pub static FRAGMENTOS: std::sync::OnceLock<std::sync::Arc<poise::serenity_prelude::ShardManager>> =
    std::sync::OnceLock::new();

pub struct Dados {
    pub banco: Banco,
    pub inicio: Instant,
    sistema: Mutex<System>,
    metricas: Mutex<Metricas>,
    pub comandos: AtomicU64,
    pub interacoes: AtomicU64,
    /// Mensagens do /status com atualização automática ligada (id da mensagem → tarefa).
    pub auto_atualizar: Mutex<HashMap<u64, AbortHandle>>,
    /// `SITE_URL` público (https), sem barra no fim.
    pub site_url: Option<String>,
    /// `SUPORTE_BOT_ID`.
    pub suporte_bot_id: Option<u64>,
    /// Última denúncia enviada por membro (espera entre denúncias).
    pub ultimas_denuncias: Mutex<HashMap<u64, Instant>>,
    pub dms: crate::dm::PausaDeDms,
    /// Aceites com o formulário de punição aberto: staff → (denúncia, link da mensagem).
    pub aceites_abertos: Mutex<HashMap<u64, (althea_mongo::bson::Document, String)>>,
    /// Travas em memória do `sendOnce` (canal + começo do texto).
    pub envios_unicos: std::sync::Arc<Mutex<std::collections::HashSet<String>>>,
    /// Cliente HTTP para fora do Discord (títulos do YouTube).
    pub http: reqwest::Client,
}

#[derive(Default)]
pub struct Metricas {
    pub pings: VecDeque<u64>,
    pub rams: VecDeque<u64>,
    pub pico_ram: Option<(f64, SystemTime)>,
    pub pico_ping: Option<(u64, SystemTime)>,
    erros: VecDeque<Instant>,
}

impl Metricas {
    /// Guarda uma medida de ping e RAM, como o `recordMetrics` do Node.
    pub fn registrar(&mut self, ping_ms: u64, ram_mb: f64, agora: SystemTime) {
        empurrar(&mut self.pings, ping_ms);
        empurrar(&mut self.rams, ram_mb.round() as u64);
        if self.pico_ram.is_none_or(|(p, _)| ram_mb > p) {
            self.pico_ram = Some((ram_mb, agora));
        }
        if self.pico_ping.is_none_or(|(p, _)| ping_ms > p) {
            self.pico_ping = Some((ping_ms, agora));
        }
    }

    pub fn erro(&mut self, agora: Instant) {
        self.erros.push_back(agora);
        self.limpar_erros(agora);
    }

    pub fn erros_na_ultima_hora(&mut self, agora: Instant) -> usize {
        self.limpar_erros(agora);
        self.erros.len()
    }

    fn limpar_erros(&mut self, agora: Instant) {
        while self
            .erros
            .front()
            .is_some_and(|t| agora.duration_since(*t) > JANELA_ERROS)
        {
            self.erros.pop_front();
        }
    }
}

fn empurrar(fila: &mut VecDeque<u64>, valor: u64) {
    fila.push_back(valor);
    while fila.len() > HISTORICO_MAX {
        fila.pop_front();
    }
}

/// O que o /status mostra sobre a máquina.
pub struct Maquina {
    pub ram_mb: f64,
    pub cpu_pct: f64,
    pub carga: [f64; 3],
    pub nucleos: usize,
    pub modelo_cpu: String,
    pub pid: u32,
}

impl Dados {
    pub fn new(banco: Banco, site_url: Option<String>, suporte_bot_id: Option<u64>) -> Self {
        let mut sistema = System::new_with_specifics(RefreshKind::nothing());
        sistema.refresh_cpu_all();
        Self {
            banco,
            inicio: Instant::now(),
            sistema: Mutex::new(sistema),
            metricas: Mutex::new(Metricas::default()),
            comandos: AtomicU64::new(0),
            interacoes: AtomicU64::new(0),
            auto_atualizar: Mutex::new(HashMap::new()),
            site_url,
            suporte_bot_id,
            ultimas_denuncias: Mutex::new(HashMap::new()),
            dms: crate::dm::PausaDeDms::default(),
            aceites_abertos: Mutex::new(HashMap::new()),
            envios_unicos: std::sync::Arc::new(Mutex::new(std::collections::HashSet::new())),
            http: crate::util::cliente_http(),
        }
    }

    pub fn metricas(&self) -> std::sync::MutexGuard<'_, Metricas> {
        self.metricas.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn contar_comando(&self) {
        self.comandos.fetch_add(1, Ordering::Relaxed);
    }

    pub fn contar_interacao(&self) {
        self.interacoes.fetch_add(1, Ordering::Relaxed);
    }

    /// Mede a máquina agora (RAM do processo, CPU, carga).
    pub fn maquina(&self) -> Maquina {
        let pid = std::process::id();
        let mut s = self.sistema.lock().unwrap_or_else(|e| e.into_inner());
        s.refresh_cpu_all();
        s.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let ram = s
            .process(Pid::from_u32(pid))
            .map(|p| p.memory())
            .unwrap_or(0);
        let carga = System::load_average();
        Maquina {
            ram_mb: ram as f64 / 1024.0 / 1024.0,
            cpu_pct: f64::from(s.global_cpu_usage()).clamp(0.0, 100.0),
            carga: [carga.one, carga.five, carga.fifteen],
            nucleos: s.cpus().len(),
            modelo_cpu: s
                .cpus()
                .first()
                .map(|c| c.brand().split('@').next().unwrap_or("").trim().to_owned())
                .unwrap_or_default(),
            pid,
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn historico_guarda_20_e_picos() {
        let mut m = Metricas::default();
        let t = SystemTime::UNIX_EPOCH;
        for i in 0..25 {
            m.registrar(i, 100.0 + i as f64, t);
        }
        assert_eq!(m.pings.len(), HISTORICO_MAX);
        assert_eq!(m.pings.front(), Some(&5));
        assert_eq!(m.pico_ping.map(|p| p.0), Some(24));
        m.registrar(3, 10.0, t);
        assert_eq!(m.pico_ram.map(|p| p.0), Some(124.0));
    }

    #[test]
    fn erros_saem_depois_de_uma_hora() {
        let mut m = Metricas::default();
        let t0 = Instant::now();
        m.erro(t0);
        m.erro(t0 + Duration::from_secs(10));
        assert_eq!(m.erros_na_ultima_hora(t0 + Duration::from_secs(20)), 2);
        assert_eq!(m.erros_na_ultima_hora(t0 + Duration::from_secs(3605)), 1);
    }
}
