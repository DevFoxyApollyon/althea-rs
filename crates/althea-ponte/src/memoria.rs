//! Estado em memória da API da gamemode: nonces vistos, limites por minuto e IPs bloqueados.
//! Igual ao Node, vale só para este processo: só um lado (Node ou Rust) atende cada conexão.
//! O tempo vem de fora (milissegundos), para os testes controlarem o relógio.

use std::collections::{HashMap, VecDeque};

pub const NONCE_MS: i64 = 10 * 60 * 1000;
pub const MAX_NONCES: usize = 20_000;
pub const BLOQUEIO_IP_MS: i64 = 10 * 60 * 1000;
const JANELA_LIMITE_MS: i64 = 60 * 1000;
const MAX_CHAVES: usize = 5000;

/// Nonces aceitos por conexão nos últimos 10 minutos (no máximo 20 mil; sai o mais antigo).
#[derive(Default)]
pub struct Nonces {
    por_conexao: HashMap<String, VecDeque<(String, i64)>>,
}

impl Nonces {
    fn lista(&mut self, conexao: &str, agora: i64) -> &mut VecDeque<(String, i64)> {
        let lista = self.por_conexao.entry(conexao.to_owned()).or_default();
        let limite = agora - NONCE_MS;
        while lista.front().is_some_and(|(_, em)| *em < limite) {
            lista.pop_front();
        }
        lista
    }

    pub fn visto(&mut self, conexao: &str, nonce: &str, agora: i64) -> bool {
        self.lista(conexao, agora).iter().any(|(n, _)| n == nonce)
    }

    pub fn guardar(&mut self, conexao: &str, nonce: &str, agora: i64) {
        let lista = self.lista(conexao, agora);
        lista.push_back((nonce.to_owned(), agora));
        while lista.len() > MAX_NONCES {
            lista.pop_front();
        }
    }
}

/// Até `maximo` usos por chave a cada minuto (`criarLimitador` em site/rotas/comum.js).
pub struct Limitador {
    maximo: usize,
    usos: HashMap<String, Vec<i64>>,
}

impl Limitador {
    pub fn new(maximo: usize) -> Self {
        Self {
            maximo,
            usos: HashMap::new(),
        }
    }

    /// `true` se ainda pode (e conta este uso).
    pub fn permitir(&mut self, chave: &str, agora: i64) -> bool {
        let recentes = self.usos.entry(chave.to_owned()).or_default();
        recentes.retain(|em| agora - em < JANELA_LIMITE_MS);
        if recentes.len() >= self.maximo {
            return false;
        }
        recentes.push(agora);
        if self.usos.len() > MAX_CHAVES {
            self.usos.clear();
        }
        true
    }
}

/// Falhas de autenticação por IP: passou do limite, o IP fica bloqueado 10 minutos.
pub struct BloqueioIp {
    falhas: Limitador,
    bloqueados: HashMap<String, i64>,
}

impl BloqueioIp {
    pub fn new(max_falhas_por_minuto: usize) -> Self {
        Self {
            falhas: Limitador::new(max_falhas_por_minuto),
            bloqueados: HashMap::new(),
        }
    }

    pub fn bloqueado(&self, ip: &str, agora: i64) -> bool {
        self.bloqueados.get(ip).is_some_and(|ate| *ate > agora)
    }

    /// Conta uma falha. Devolve `true` se este IP acabou de ser bloqueado (para o alerta).
    pub fn falhou(&mut self, ip: &str, agora: i64) -> bool {
        if self.falhas.permitir(ip, agora) || self.bloqueado(ip, agora) {
            return false;
        }
        self.bloqueados
            .insert(ip.to_owned(), agora + BLOQUEIO_IP_MS);
        if self.bloqueados.len() > MAX_CHAVES {
            self.bloqueados.retain(|_, ate| *ate > agora);
        }
        true
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nonce_vence_em_10_minutos() {
        let mut n = Nonces::default();
        n.guardar("c", "a", 0);
        assert!(n.visto("c", "a", NONCE_MS));
        assert!(!n.visto("c", "a", NONCE_MS + 1));
        assert!(!n.visto("outra", "a", 0));
    }

    #[test]
    fn limite_por_minuto() {
        let mut l = Limitador::new(2);
        assert!(l.permitir("c", 0));
        assert!(l.permitir("c", 1));
        assert!(!l.permitir("c", 2));
        assert!(l.permitir("c", 60_000));
    }

    #[test]
    fn bloqueio_na_falha_que_passa_do_limite() {
        let mut b = BloqueioIp::new(2);
        assert!(!b.falhou("ip", 0));
        assert!(!b.falhou("ip", 1));
        assert!(b.falhou("ip", 2));
        assert!(b.bloqueado("ip", 3));
        assert!(!b.falhou("ip", 4));
        assert!(!b.bloqueado("ip", 2 + BLOQUEIO_IP_MS));
    }
}
