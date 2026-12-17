//! Configuração de cada servidor (coleção `configs` do banco principal, model `Config` do
//! Node) e as regras de `utils/esperas.js` que dependem dela.
//!
//! Campo ausente no banco vale o padrão do schema do mongoose, como no Node.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, Document};

/// Os canais de `channels` (IDs; vazio ou inválido vira `None`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Canais {
    pub pc: Option<u64>,
    pub mobile: Option<u64>,
    pub logs: Option<u64>,
    /// Log Admin.
    pub log: Option<u64>,
    pub backup: Option<u64>,
    pub armazem: Option<u64>,
    pub registro: Option<u64>,
    pub cloud: Option<u64>,
    pub canal_denuncia: Option<u64>,
    pub analysis: Option<u64>,
    pub top_daily: Option<u64>,
    pub relatorio_punicoes: Option<u64>,
    pub provas_staff: Option<u64>,
    pub ponte_tickets: Option<u64>,
}

/// Os cargos de `roles`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cargos {
    /// Quem pode abrir denúncia Mobile.
    pub permitido: Option<u64>,
    /// Quem pode abrir denúncia PC.
    pub pc: Option<u64>,
    pub administrador: Option<u64>,
    pub responsavel_admin: Option<u64>,
    pub fundador: Option<u64>,
    pub suporte: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigServidor {
    pub guild_id: String,
    pub canais: Canais,
    pub cargos: Cargos,
    pub manutencao_denuncia: bool,
    pub bloquear_reivindicacao_com_pendentes: bool,
    pub site_somente_leitura: bool,
    pub alerta_motivo_critico: bool,
    pub espera_entre_denuncias: bool,
    pub minutos_entre_denuncias: Option<f64>,
    pub aviso_reivindicacao: bool,
    pub minutos_aviso_reivindicacao: Option<f64>,
    pub minutos_arquivar_topico: Option<f64>,
    /// Sem valor no banco: vale a lista `CLAIM_COOLDOWN_GUILD_IDS` (ver esperas.js).
    pub espera_entre_reivindicacoes: Option<bool>,
    pub topicos_privados: bool,
    pub botao_ticket_revisao: bool,
    pub senha_cadeia_staff: bool,
    pub provas_staff_painel_msg_id: String,
    pub provas_exigir_motivo: bool,
    pub minutos_entre_reivindicacoes: Option<f64>,
    pub analise_automatica: bool,
    pub minutos_analise_automatica: Option<f64>,
}

impl Default for ConfigServidor {
    /// Os padrões do schema `Config`.
    fn default() -> Self {
        Self {
            guild_id: String::new(),
            canais: Canais::default(),
            cargos: Cargos::default(),
            manutencao_denuncia: false,
            bloquear_reivindicacao_com_pendentes: true,
            site_somente_leitura: false,
            alerta_motivo_critico: true,
            espera_entre_denuncias: true,
            minutos_entre_denuncias: Some(1.0),
            aviso_reivindicacao: true,
            minutos_aviso_reivindicacao: Some(15.0),
            minutos_arquivar_topico: Some(1440.0),
            espera_entre_reivindicacoes: None,
            topicos_privados: true,
            botao_ticket_revisao: true,
            senha_cadeia_staff: false,
            provas_staff_painel_msg_id: String::new(),
            provas_exigir_motivo: true,
            minutos_entre_reivindicacoes: Some(1.0),
            analise_automatica: true,
            minutos_analise_automatica: Some(30.0),
        }
    }
}

fn id(v: Option<&Bson>) -> Option<u64> {
    match v? {
        Bson::String(s) => s.trim().parse().ok().filter(|n| *n > 0),
        _ => None,
    }
}

fn booleano(d: &Document, campo: &str, padrao: bool) -> bool {
    match d.get(campo) {
        Some(Bson::Boolean(b)) => *b,
        _ => padrao,
    }
}

fn numero(d: &Document, campo: &str, padrao: Option<f64>) -> Option<f64> {
    match d.get(campo) {
        Some(Bson::Int32(n)) => Some(f64::from(*n)),
        Some(Bson::Int64(n)) => Some(*n as f64),
        Some(Bson::Double(n)) => Some(*n),
        Some(Bson::Null) => None,
        Some(Bson::String(s)) => s.trim().parse().ok(),
        Some(_) => None,
        None => padrao,
    }
}

impl ConfigServidor {
    pub fn do_documento(d: &Document) -> Self {
        let p = Self::default();
        let vazio = Document::new();
        let c = d.get_document("channels").unwrap_or(&vazio);
        let r = d.get_document("roles").unwrap_or(&vazio);
        Self {
            guild_id: d.get_str("guildId").unwrap_or_default().to_owned(),
            canais: Canais {
                pc: id(c.get("pc")),
                mobile: id(c.get("mobile")),
                logs: id(c.get("logs")),
                log: id(c.get("log")),
                backup: id(c.get("backup")),
                armazem: id(c.get("armazem")),
                registro: id(c.get("registro")),
                cloud: id(c.get("cloud")),
                canal_denuncia: id(c.get("canalDenuncia")),
                analysis: id(c.get("analysis")),
                top_daily: id(c.get("topDaily")),
                relatorio_punicoes: id(c.get("relatorioPunicoes")),
                provas_staff: id(c.get("provasStaff")),
                ponte_tickets: id(c.get("ponteTickets")),
            },
            cargos: Cargos {
                permitido: id(r.get("permitido")),
                pc: id(r.get("pc")),
                administrador: id(r.get("administrador")),
                responsavel_admin: id(r.get("responsavel_admin")),
                fundador: id(r.get("fundador")),
                suporte: id(r.get("suporte")),
            },
            manutencao_denuncia: booleano(d, "manutencaoDenuncia", p.manutencao_denuncia),
            bloquear_reivindicacao_com_pendentes: booleano(
                d,
                "bloquearReivindicacaoComPendentes",
                p.bloquear_reivindicacao_com_pendentes,
            ),
            site_somente_leitura: booleano(d, "siteSomenteLeitura", p.site_somente_leitura),
            alerta_motivo_critico: booleano(d, "alertaMotivoCritico", p.alerta_motivo_critico),
            espera_entre_denuncias: booleano(d, "esperaEntreDenuncias", p.espera_entre_denuncias),
            minutos_entre_denuncias: numero(d, "minutosEntreDenuncias", p.minutos_entre_denuncias),
            aviso_reivindicacao: booleano(d, "avisoReivindicacao", p.aviso_reivindicacao),
            minutos_aviso_reivindicacao: numero(
                d,
                "minutosAvisoReivindicacao",
                p.minutos_aviso_reivindicacao,
            ),
            minutos_arquivar_topico: numero(d, "minutosArquivarTopico", p.minutos_arquivar_topico),
            espera_entre_reivindicacoes: match d.get("esperaEntreReivindicacoes") {
                Some(Bson::Boolean(b)) => Some(*b),
                _ => None,
            },
            topicos_privados: booleano(d, "topicosPrivados", p.topicos_privados),
            botao_ticket_revisao: booleano(d, "botaoTicketRevisao", p.botao_ticket_revisao),
            senha_cadeia_staff: booleano(d, "senhaCadeiaStaff", p.senha_cadeia_staff),
            provas_staff_painel_msg_id: d
                .get_str("provasStaffPainelMsgId")
                .unwrap_or_default()
                .to_owned(),
            provas_exigir_motivo: booleano(d, "provasExigirMotivo", p.provas_exigir_motivo),
            minutos_entre_reivindicacoes: numero(
                d,
                "minutosEntreReivindicacoes",
                p.minutos_entre_reivindicacoes,
            ),
            analise_automatica: booleano(d, "analiseAutomatica", p.analise_automatica),
            minutos_analise_automatica: numero(
                d,
                "minutosAnaliseAutomatica",
                p.minutos_analise_automatica,
            ),
        }
    }

    /// `minutosEntreDenuncias` dentro de 1..=60 (padrão 1).
    pub fn minutos_entre_denuncias(&self) -> u64 {
        minutos_dentro(self.minutos_entre_denuncias, 1, 1, 60)
    }

    pub fn espera_entre_denuncias_ms(&self) -> u64 {
        self.minutos_entre_denuncias() * 60_000
    }

    #[allow(dead_code, reason = "usado pelos jobs e botões da etapa 3c")]
    /// `minutosAvisoReivindicacao` dentro de 5..=120 (padrão 15).
    pub fn minutos_aviso_reivindicacao(&self) -> u64 {
        minutos_dentro(self.minutos_aviso_reivindicacao, 15, 5, 120)
    }

    #[allow(dead_code, reason = "usado pelos jobs e botões da etapa 3c")]
    /// `minutosEntreReivindicacoes` dentro de 1..=60 (padrão 1).
    pub fn minutos_entre_reivindicacoes(&self) -> u64 {
        minutos_dentro(self.minutos_entre_reivindicacoes, 1, 1, 60)
    }

    #[allow(dead_code, reason = "usado pelos jobs e botões da etapa 3c")]
    /// `minutosAnaliseAutomatica` dentro de 5..=240 (padrão 30).
    pub fn minutos_analise_automatica(&self) -> u64 {
        minutos_dentro(self.minutos_analise_automatica, 30, 5, 240)
    }

    /// Só os valores do Discord (60, 1440, 4320, 10080); outro vira 1440.
    pub fn minutos_arquivar_topico(&self) -> u16 {
        match self.minutos_arquivar_topico {
            Some(m) if [60.0, 4320.0, 10080.0].contains(&m) => m as u16,
            _ => 1440,
        }
    }

    #[allow(dead_code, reason = "usado pelos jobs e botões da etapa 3c")]
    /// Com valor salvo, vale ele; sem, a lista `CLAIM_COOLDOWN_GUILD_IDS` do ambiente.
    pub fn espera_entre_reivindicacoes_ativa(&self, guild_id: u64) -> bool {
        if let Some(b) = self.espera_entre_reivindicacoes {
            return b;
        }
        let lista = std::env::var("CLAIM_COOLDOWN_GUILD_IDS")
            .unwrap_or_else(|_| "817924556358156360".to_owned());
        lista
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .any(|g| g == guild_id.to_string())
    }
}

/// O `minutosDentro` do Node: vazio, zero ou inválido vale o padrão.
fn minutos_dentro(valor: Option<f64>, padrao: u64, minimo: u64, maximo: u64) -> u64 {
    match valor {
        Some(v) if v.is_finite() && v != 0.0 => (v.round().max(0.0) as u64).clamp(minimo, maximo),
        _ => padrao,
    }
}

/// O `tempoRestante` do Node: "2m 5s" ou "40s".
pub fn tempo_restante(ms: u64) -> String {
    let segundos = ms.div_ceil(1000);
    let minutos = segundos / 60;
    if minutos > 0 {
        format!("{minutos}m {}s", segundos % 60)
    } else {
        format!("{segundos}s")
    }
}

/// Cache das configurações, como `utils/configCache.js`: 5 min com config, 1 min sem.
#[derive(Default)]
pub struct CacheConfig {
    itens: Mutex<HashMap<u64, (Instant, Option<ConfigServidor>)>>,
}

const TTL_COM: Duration = Duration::from_secs(5 * 60);
const TTL_SEM: Duration = Duration::from_secs(60);

impl CacheConfig {
    /// `Some(valor)` se ainda vale (o valor pode ser "servidor sem config").
    pub fn pegar(&self, guild_id: u64) -> Option<Option<ConfigServidor>> {
        let mut itens = self.itens.lock().expect("cache de config");
        match itens.get(&guild_id) {
            Some((vence, valor)) if Instant::now() < *vence => Some(valor.clone()),
            Some(_) => {
                itens.remove(&guild_id);
                None
            }
            None => None,
        }
    }

    pub fn guardar(&self, guild_id: u64, valor: Option<ConfigServidor>) {
        let ttl = if valor.is_some() { TTL_COM } else { TTL_SEM };
        self.itens
            .lock()
            .expect("cache de config")
            .insert(guild_id, (Instant::now() + ttl, valor));
    }

    pub fn invalidar(&self, guild_id: u64) {
        self.itens
            .lock()
            .expect("cache de config")
            .remove(&guild_id);
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use althea_mongo::bson::doc;

    #[test]
    fn padroes_do_schema_quando_o_campo_falta() {
        let c = ConfigServidor::do_documento(&doc! { "guildId": "1" });
        assert_eq!(c.guild_id, "1");
        assert!(c.topicos_privados && c.espera_entre_denuncias && !c.manutencao_denuncia);
        assert_eq!(c.minutos_entre_denuncias(), 1);
        assert_eq!(c.minutos_arquivar_topico(), 1440);
        assert_eq!(c.minutos_analise_automatica(), 30);
        assert_eq!(c.espera_entre_reivindicacoes, None);
    }

    #[test]
    fn le_canais_cargos_e_numeros() {
        let c = ConfigServidor::do_documento(&doc! {
            "channels": { "log": "123", "pc": "", "canalDenuncia": "77" },
            "roles": { "responsavel_admin": "9", "pc": "abc" },
            "manutencaoDenuncia": true,
            "minutosEntreDenuncias": 500,
            "minutosArquivarTopico": 4320.0,
            "minutosAvisoReivindicacao": 0,
            "esperaEntreReivindicacoes": false,
        });
        assert_eq!(c.canais.log, Some(123));
        assert_eq!(c.canais.pc, None);
        assert_eq!(c.canais.canal_denuncia, Some(77));
        assert_eq!(c.cargos.responsavel_admin, Some(9));
        assert_eq!(c.cargos.pc, None);
        assert!(c.manutencao_denuncia);
        assert_eq!(c.minutos_entre_denuncias(), 60);
        assert_eq!(c.minutos_arquivar_topico(), 4320);
        assert_eq!(c.minutos_aviso_reivindicacao(), 15);
        assert!(!c.espera_entre_reivindicacoes_ativa(817924556358156360));
    }

    #[test]
    fn tempo_restante_igual_ao_node() {
        assert_eq!(tempo_restante(40_000), "40s");
        assert_eq!(tempo_restante(40_001), "41s");
        assert_eq!(tempo_restante(125_000), "2m 5s");
    }

    #[test]
    fn cache_guarda_e_invalida() {
        let cache = CacheConfig::default();
        assert_eq!(cache.pegar(1), None);
        cache.guardar(1, None);
        assert_eq!(cache.pegar(1), Some(None));
        cache.invalidar(1);
        assert_eq!(cache.pegar(1), None);
    }
}
