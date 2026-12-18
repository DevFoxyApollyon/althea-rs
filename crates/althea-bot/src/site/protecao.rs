//! Porta de `site/protecao.js`: recusa cedo e barato quem pede demais.
//!
//! Por endereço IP:
//!   1. limite de pedidos por minuto: passou, recebe 429 até a janela virar;
//!   2. insistiu muito além do limite: fica bloqueado por alguns minutos;
//!   3. limite de pedidos ao mesmo tempo (conexões abertas);
//!   4. com o site sobrecarregado, quem não está logado é recusado primeiro.
//!
//! Também tem o `criarLimitador` de `site/rotas/comum.js` e o `ipDoCliente`.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub janela_ms: i64,
    /// Abrir o site carrega uns 40 arquivos; 600 por minuto sobra para uso normal.
    pub maximo_por_janela: u32,
    /// Acima disto na mesma janela não é uso normal: bloqueio temporário.
    pub maximo_antes_do_bloqueio: u32,
    pub bloqueio_ms: i64,
    /// Conta também as conexões de tempo real (cada aba aberta mantém duas ou três).
    pub simultaneos_por_ip: u32,
    /// Pedidos em andamento no site inteiro a partir dos quais ele está sobrecarregado.
    pub simultaneos_no_site: u32,
    pub maximo_de_ips: usize,
    pub tamanho_maximo_do_endereco: usize,
}

pub const PADRAO: Config = Config {
    janela_ms: 60 * 1000,
    maximo_por_janela: 600,
    maximo_antes_do_bloqueio: 1500,
    bloqueio_ms: 10 * 60 * 1000,
    simultaneos_por_ip: 120,
    simultaneos_no_site: 400,
    maximo_de_ips: 20000,
    tamanho_maximo_do_endereco: 2048,
};

pub const METODOS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// Faixas de IP da Cloudflare (<https://www.cloudflare.com/ips/>).
const FAIXAS_CLOUDFLARE: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

/// "1.2.3.0/24" (sem prefixo: o IP exato) contém o IP?
fn na_faixa(ip: IpAddr, faixa: &str) -> bool {
    let mut partes = faixa.trim().split('/');
    let Some(Ok(base)) = partes.next().map(str::parse::<IpAddr>) else {
        return false;
    };
    match (ip, base) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let prefixo: u32 = partes
                .next()
                .map_or(Some(32), |p| p.parse().ok())
                .unwrap_or(99);
            if prefixo > 32 {
                return false;
            }
            let mascara = u32::MAX.checked_shl(32 - prefixo).unwrap_or(0);
            u32::from(a) & mascara == u32::from(b) & mascara
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let prefixo: u32 = partes
                .next()
                .map_or(Some(128), |p| p.parse().ok())
                .unwrap_or(999);
            if prefixo > 128 {
                return false;
            }
            let mascara = u128::MAX.checked_shl(128 - prefixo).unwrap_or(0);
            u128::from(a) & mascara == u128::from(b) & mascara
        }
        _ => false,
    }
}

/// "::ffff:1.2.3.4" é o mesmo IP que "1.2.3.4".
pub fn sem_prefixo_v6(ip: &str) -> String {
    let t = ip.trim();
    match t.get(..7) {
        Some(p)
            if p.eq_ignore_ascii_case("::ffff:")
                && t[7..].parse::<std::net::Ipv4Addr>().is_ok() =>
        {
            t[7..].to_owned()
        }
        _ => t.to_owned(),
    }
}

/// A Cloudflare e, se houver, os endereços de `SITE_PROXIES_CONFIAVEIS` (IPs ou faixas
/// separados por vírgula).
fn proxy_confiavel(ip: &str, extras: &str) -> bool {
    let Ok(ip) = ip.parse::<IpAddr>() else {
        return false;
    };
    FAIXAS_CLOUDFLARE.iter().any(|f| na_faixa(ip, f))
        || extras
            .split(',')
            .filter(|f| !f.trim().is_empty())
            .any(|f| na_faixa(ip, f))
}

/// `req.ip` com `trust proxy` 1: o último endereço do `X-Forwarded-For` (o que a hospedagem
/// viu), ou o da conexão.
pub fn ip_da_conexao(socket: Option<IpAddr>, encaminhado: Option<&str>) -> String {
    let repassado = encaminhado
        .and_then(|x| x.rsplit(',').next())
        .map(str::trim)
        .filter(|x| !x.is_empty());
    match repassado {
        Some(ip) => ip.to_owned(),
        None => socket.map(|s| s.to_string()).unwrap_or_default(),
    }
}

/// `ipDoCliente`: o `cf-connecting-ip` só vale quando o pedido chegou de fato pela
/// Cloudflare (quem acessa direto poderia mandar qualquer IP nele e fugir do limite).
pub fn ip_do_cliente(conexao: &str, cf: Option<&str>, extras: &str) -> String {
    let conexao = sem_prefixo_v6(conexao);
    let repassado = cf.map(str::trim).unwrap_or_default();
    if proxy_confiavel(&conexao, extras) && repassado.parse::<IpAddr>().is_ok() {
        return sem_prefixo_v6(repassado);
    }
    if conexao.is_empty() {
        "desconhecido".into()
    } else {
        conexao
    }
}

#[derive(Debug, Default)]
struct Registro {
    inicio: i64,
    pedidos: u32,
    abertos: u32,
    bloqueado_ate: i64,
}

#[derive(Debug, Default)]
struct Interno {
    por_ip: HashMap<String, Registro>,
    em_andamento: u32,
    recusados: u64,
    bloqueios: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recusa {
    /// 429 ou 503, com o tempo de espera.
    Sim { status: u16, esperar_ms: i64 },
}

/// Estado da proteção, compartilhado entre os pedidos.
#[derive(Debug)]
pub struct Protecao {
    config: Config,
    interno: Mutex<Interno>,
}

/// Enquanto existe, o pedido conta como aberto. Some quando a resposta termina.
pub struct Aberto {
    protecao: Arc<Protecao>,
    ip: String,
    tempo_real: bool,
}

impl Drop for Aberto {
    fn drop(&mut self) {
        let mut i = self.protecao.trancar();
        if let Some(r) = i.por_ip.get_mut(&self.ip) {
            r.abertos = r.abertos.saturating_sub(1);
        }
        if !self.tempo_real {
            i.em_andamento = i.em_andamento.saturating_sub(1);
        }
    }
}

impl Protecao {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            interno: Mutex::default(),
        }
    }

    fn trancar(&self) -> std::sync::MutexGuard<'_, Interno> {
        self.interno
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn contar_recusa(&self) {
        self.trancar().recusados += 1;
    }

    /// `avaliar`: decide o que fazer com um pedido. Permitido, devolve o [`Aberto`]
    /// (as conexões de tempo real contam por IP, mas não na sobrecarga do site).
    pub fn avaliar(
        self: &Arc<Self>,
        ip: &str,
        logado: bool,
        tempo_real: bool,
        agora: i64,
    ) -> Result<Aberto, Recusa> {
        let c = self.config;
        let mut i = self.trancar();
        if !i.por_ip.contains_key(ip) && i.por_ip.len() >= c.maximo_de_ips {
            // Memória limitada: num ataque com muitos IPs, saem os que não estão bloqueados.
            let limite = c.maximo_de_ips * 8 / 10;
            let soltos: Vec<String> = i
                .por_ip
                .iter()
                .filter(|(_, r)| r.bloqueado_ate <= agora && r.abertos == 0)
                .map(|(k, _)| k.clone())
                .collect();
            for k in soltos {
                i.por_ip.remove(&k);
                if i.por_ip.len() < limite {
                    break;
                }
            }
        }
        let em_andamento = i.em_andamento;
        let r = i.por_ip.entry(ip.to_owned()).or_insert_with(|| Registro {
            inicio: agora,
            ..Registro::default()
        });
        if agora - r.inicio >= c.janela_ms {
            r.inicio = agora;
            r.pedidos = 0;
        }
        if r.bloqueado_ate > agora {
            return Err(Recusa::Sim {
                status: 429,
                esperar_ms: r.bloqueado_ate - agora,
            });
        }
        r.pedidos += 1;
        if r.pedidos > c.maximo_antes_do_bloqueio {
            r.bloqueado_ate = agora + c.bloqueio_ms;
            let pedidos = r.pedidos;
            i.bloqueios += 1;
            tracing::warn!(
                "[Proteção] IP {ip} bloqueado por {} min: {pedidos} pedidos em menos de um minuto.",
                c.bloqueio_ms / 60000
            );
            return Err(Recusa::Sim {
                status: 429,
                esperar_ms: c.bloqueio_ms,
            });
        }
        if r.pedidos > c.maximo_por_janela {
            return Err(Recusa::Sim {
                status: 429,
                esperar_ms: r.inicio + c.janela_ms - agora,
            });
        }
        if r.abertos >= c.simultaneos_por_ip {
            return Err(Recusa::Sim {
                status: 429,
                esperar_ms: 5000,
            });
        }
        if !logado && em_andamento >= c.simultaneos_no_site {
            return Err(Recusa::Sim {
                status: 503,
                esperar_ms: 10000,
            });
        }
        r.abertos += 1;
        if !tempo_real {
            i.em_andamento += 1;
        }
        Ok(Aberto {
            protecao: Arc::clone(self),
            ip: ip.to_owned(),
            tempo_real,
        })
    }

    /// De tempos em tempos: esquece quem parou de acessar e resume no log o que foi barrado.
    pub fn limpar(&self, agora: i64) {
        let janela = self.config.janela_ms;
        let mut i = self.trancar();
        i.por_ip.retain(|_, r| {
            !(r.abertos == 0 && r.bloqueado_ate <= agora && agora - r.inicio >= janela * 2)
        });
        if i.recusados > 0 {
            tracing::warn!(
                "[Proteção] {} pedido(s) recusado(s) e {} IP(s) bloqueado(s) nos últimos 5 minutos.",
                i.recusados,
                i.bloqueios
            );
            i.recusados = 0;
            i.bloqueios = 0;
        }
    }
}

/// `criarLimitador` (`site/rotas/comum.js`): até `maximo` usos por chave na janela.
#[derive(Debug)]
pub struct Limitador {
    maximo: usize,
    janela_ms: i64,
    usos: Mutex<HashMap<String, Vec<i64>>>,
}

impl Limitador {
    pub fn new(maximo: usize, janela_ms: i64) -> Self {
        Self {
            maximo,
            janela_ms,
            usos: Mutex::default(),
        }
    }

    /// `true` se ainda cabe (e conta o uso).
    pub fn pode(&self, chave: &str, agora: i64) -> bool {
        let mut usos = self
            .usos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut recentes: Vec<i64> = usos
            .get(chave)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|t| agora - t < self.janela_ms)
                    .collect()
            })
            .unwrap_or_default();
        if recentes.len() >= self.maximo {
            usos.insert(chave.to_owned(), recentes);
            return false;
        }
        recentes.push(agora);
        usos.insert(chave.to_owned(), recentes);
        if usos.len() > 5000 {
            usos.clear();
        }
        true
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn faixas_e_ip() {
        let ip = |t: &str| t.parse::<IpAddr>().expect("ip");
        assert!(na_faixa(ip("104.16.5.1"), "104.16.0.0/13"));
        assert!(!na_faixa(ip("104.24.0.1"), "104.16.0.0/13"));
        assert!(na_faixa(ip("2606:4700::1"), "2606:4700::/32"));
        assert!(na_faixa(ip("10.0.0.1"), "10.0.0.1"));
        assert!(!na_faixa(ip("10.0.0.1"), "::/0"));
        assert_eq!(sem_prefixo_v6("::ffff:1.2.3.4"), "1.2.3.4");
        assert_eq!(sem_prefixo_v6("::ffff:abcd"), "::ffff:abcd");
        // Pela Cloudflare: vale o cf-connecting-ip. Direto: o IP da conexão.
        assert_eq!(
            ip_do_cliente("::ffff:104.16.0.9", Some("8.8.8.8"), ""),
            "8.8.8.8"
        );
        assert_eq!(ip_do_cliente("9.9.9.9", Some("8.8.8.8"), ""), "9.9.9.9");
        assert_eq!(
            ip_do_cliente("9.9.9.9", Some("8.8.8.8"), "9.9.0.0/16"),
            "8.8.8.8"
        );
        assert_eq!(ip_do_cliente("104.16.0.9", Some("lixo"), ""), "104.16.0.9");
        assert_eq!(ip_do_cliente("", None, ""), "desconhecido");
        assert_eq!(
            ip_da_conexao(Some(ip("10.0.0.2")), Some("1.1.1.1, 2.2.2.2")),
            "2.2.2.2"
        );
        assert_eq!(ip_da_conexao(Some(ip("10.0.0.2")), None), "10.0.0.2");
    }

    #[test]
    fn limites_e_bloqueio() {
        let config = Config {
            maximo_por_janela: 3,
            maximo_antes_do_bloqueio: 5,
            simultaneos_por_ip: 2,
            simultaneos_no_site: 1,
            ..PADRAO
        };
        let p = Arc::new(Protecao::new(config));
        let a = p.avaliar("1", true, false, 0).expect("1º");
        let b = p.avaliar("1", true, true, 0).expect("2º");
        // Dois abertos neste IP: o terceiro espera.
        assert_eq!(
            p.avaliar("1", true, false, 0).err(),
            Some(Recusa::Sim {
                status: 429,
                esperar_ms: 5000
            })
        );
        drop((a, b));
        // Passou do limite da janela.
        assert_eq!(
            p.avaliar("1", true, false, 10).err(),
            Some(Recusa::Sim {
                status: 429,
                esperar_ms: 59_990
            })
        );
        assert!(p.avaliar("1", true, false, 10).is_err());
        // Muito além: bloqueio de 10 minutos, que segue depois da janela virar.
        assert_eq!(
            p.avaliar("1", true, false, 10).err(),
            Some(Recusa::Sim {
                status: 429,
                esperar_ms: 600_000
            })
        );
        assert!(p.avaliar("1", true, false, 70_000).is_err());
        assert!(p.avaliar("1", true, false, 600_011).is_ok());
        // Sobrecarga: o site tem 1 pedido em andamento; quem não está logado é recusado.
        let _c = p.avaliar("2", true, false, 0).expect("logado");
        assert_eq!(
            p.avaliar("3", false, false, 0).err(),
            Some(Recusa::Sim {
                status: 503,
                esperar_ms: 10000
            })
        );
        assert!(p.avaliar("3", false, true, 0).is_err());
        assert!(p.avaliar("3", true, false, 0).is_ok());

        let l = Limitador::new(2, 1000);
        assert!(l.pode("x", 0) && l.pode("x", 1));
        assert!(!l.pode("x", 2));
        assert!(l.pode("y", 2));
        assert!(l.pode("x", 1000));
    }
}
