//! Porta da tabela de motivos da ponte: `services/ponteSamp/constantes.js`
//! (`REGRAS_PUNICAO`), `validacao.js` (`tabelaDa`, `classificarMotivo`), `motivos.js`
//! (`obterTabela`) e `avisoOrganizacao.js` (`punicaoLegivel`).
//!
//! A tabela é uma só para todos os servidores (coleção `pontemotivos`, banco
//! secundário). Vazia: vale a tabela padrão.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, Document, doc};
use unicode_normalization::UnicodeNormalization as _;

use crate::banco::Banco;

/// Um motivo da tabela.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub nome: String,
    /// O nome é o primeiro.
    pub sinonimos: Vec<String>,
    pub cmd: String,
    pub tempo: i64,
    pub avisos: i64,
    pub texto: String,
    pub grupo: String,
}

/// O que `classificarMotivo` devolve.
#[derive(Debug, Clone, PartialEq)]
pub struct Regra {
    pub cmd: String,
    pub tempo: i64,
    pub avisos: i64,
    /// Vazia: nenhum motivo da tabela no texto.
    pub regra: String,
    pub motivos: Vec<String>,
    /// Só no "registro" (neutro).
    pub texto: Option<String>,
}

const CMD_PADRAO: &str = "ban";
const TEMPO_PADRAO: i64 = 1;
pub const FORA_DA_TABELA: &str = "Fora da tabela";

/// `REGRAS_PUNICAO`: (cmd, tempo, avisos, motivos com sinônimos por "|").
const REGRAS_PUNICAO: &[(&str, i64, i64, &[&str])] = &[
    (
        "ban",
        0,
        0,
        &[
            "NEGAR INFO",
            "VENDA DE ITENS",
            "COMPRA DE DINHEIRO",
            "OFENSA STAFF",
            "GOLPE DE COINS",
            "ASSEDIO",
            "OFENSAS DISCRIMINATORIAS|OFENSA DISCRIMINATORIA",
            "GOLPE EM PLAYERS|GOLPE EM PLAYER",
            "VENDA DE CONTA",
            "FARMS ILEGAIS|FARM ILEGAL",
            "JOGANDO BANIDO",
            "ABUSO DE FUNCOES|FLOOD DE MULTA|FLOOD DE ATO",
        ],
    ),
    ("ban", 30, 0, &["HK", "DB", "MONEY FARM|MF"]),
    (
        "ban",
        5,
        1,
        &[
            "DM",
            "RK",
            "KOS",
            "ADB",
            "BUG DE PIXEL",
            "FLODAR ESTRELA|FLOOD DE ESTRELA",
            "C-BUG|CBUG",
        ],
    ),
    (
        "ban",
        3,
        1,
        &[
            "ATP",
            "SAAV",
            "RUSH",
            "PK",
            "CL",
            "ACC|MORTE PERTO DE PM",
            "ACB",
            "FORCAR RP",
            "SK",
            "CORRER SAFE",
            "TK",
            "QRR SOLO",
            "CORTE DE ANIM",
            "ABORDAGEM SOLO",
            "ASSALTO SOLO",
            "ASSALTO SEM ORG",
            "ACOES EM SAFEZONE|ACAO EM SAFEZONE|ACOES EM SAFE",
            "APAGAR DENUNCIA|EDITAR DENUNCIA",
        ],
    ),
    (
        "ban",
        1,
        1,
        &[
            "MG",
            "PG",
            "ZZ",
            "VDM",
            "CB",
            "MAL USO /EU|MAL USO DO /EU",
            "SAMU ARMADO",
            "VENDA DE ARMAS",
            "CARRO DE INV|BRINQUEDOS|BQGG|CONE|JETPACK",
        ],
    ),
    ("cadeia", 120, 0, &["MIX", "CJ", "BH", "ANUNCIO INDEVIDO"]),
];

/// Maiúsculas e sem acentos.
pub fn normalizar(texto: &str) -> String {
    texto
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect::<String>()
        .to_uppercase()
}

fn alfanumerico(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

/// `contemMotivo`: sigla ou frase inteira (DB não casa dentro de ADB).
fn contem_motivo(normal: &str, motivo: &str) -> bool {
    let livre = |c: Option<char>| c.is_none_or(|c| !alfanumerico(c));
    let mut inicio = 0;
    while let Some(p) = normal[inicio..].find(motivo) {
        let i = inicio + p;
        if livre(normal[..i].chars().next_back())
            && livre(normal[i + motivo.len()..].chars().next())
        {
            return true;
        }
        match normal[i..].chars().next() {
            Some(c) => inicio = i + c.len_utf8(),
            None => return false,
        }
    }
    false
}

/// `grupoDe`.
pub fn grupo_de(cmd: &str, tempo: i64, avisos: i64, texto: &str) -> String {
    if cmd == "registro" {
        return format!(
            "{} (neutro)",
            if texto.is_empty() { "Neutro" } else { texto }
        );
    }
    let base = if cmd == "cadeia" {
        format!("Cadeia de {tempo} minutos")
    } else if tempo == 0 {
        "Banimento permanente".to_owned()
    } else {
        format!(
            "Banimento de {tempo} dia{}",
            if tempo == 1 { "" } else { "s" }
        )
    };
    if avisos > 0 {
        format!(
            "{base} + {avisos} aviso{}",
            if avisos == 1 { "" } else { "s" }
        )
    } else {
        base
    }
}

/// `ITENS_TABELA`: a tabela padrão, um item por motivo.
pub fn tabela_padrao() -> Vec<Item> {
    REGRAS_PUNICAO
        .iter()
        .flat_map(|&(cmd, tempo, avisos, motivos)| {
            motivos.iter().map(move |m| {
                let sinonimos: Vec<String> = m.split('|').map(str::to_owned).collect();
                Item {
                    nome: sinonimos[0].clone(),
                    sinonimos,
                    cmd: cmd.to_owned(),
                    tempo,
                    avisos,
                    texto: String::new(),
                    grupo: grupo_de(cmd, tempo, avisos, ""),
                }
            })
        })
        .collect()
}

fn numero(d: &Document, campo: &str) -> i64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// `tabelaDa`: as regras salvas ou, vazias, a padrão.
pub fn tabela_das_regras(regras: &[Document]) -> Vec<Item> {
    if regras.is_empty() {
        return tabela_padrao();
    }
    regras
        .iter()
        .map(|r| {
            let nome = r.get_str("nome").unwrap_or_default().to_owned();
            let mut sinonimos = vec![nome.clone()];
            if let Ok(lista) = r.get_array("sinonimos") {
                sinonimos.extend(lista.iter().filter_map(Bson::as_str).map(str::to_owned));
            }
            sinonimos.retain(|s| !s.is_empty());
            let cmd = r.get_str("cmd").unwrap_or_default().to_owned();
            let (tempo, avisos) = (numero(r, "tempo"), numero(r, "avisos"));
            let texto = r.get_str("texto").unwrap_or_default().to_owned();
            Item {
                grupo: grupo_de(&cmd, tempo, avisos, &texto),
                nome,
                sinonimos,
                cmd,
                tempo,
                avisos,
                texto,
            }
        })
        .collect()
}

/// `slice(0, n)` do JS (unidades UTF-16).
pub(crate) fn cortar(t: &str, n: usize) -> String {
    String::from_utf16_lossy(&t.encode_utf16().take(n).collect::<Vec<_>>())
}

/// `combinarMotivos`.
fn combinar(todos: &[&Item]) -> Regra {
    let itens: Vec<&&Item> = todos.iter().filter(|m| m.cmd != "registro").collect();
    if itens.is_empty() {
        let nomes: Vec<String> = todos.iter().map(|m| m.nome.clone()).collect();
        let textos: Vec<&str> = todos
            .iter()
            .map(|m| m.texto.as_str())
            .filter(|t| !t.is_empty())
            .collect();
        return Regra {
            cmd: "registro".into(),
            tempo: 0,
            avisos: 0,
            regra: cortar(&nomes.join(" + "), 60),
            motivos: nomes,
            texto: Some(cortar(&textos.join(" + "), 120)),
        };
    }
    let bans: Vec<&&Item> = itens.iter().copied().filter(|m| m.cmd == "ban").collect();
    let usados = if bans.is_empty() { &itens } else { &bans };
    let cmd = if bans.is_empty() {
        itens[0].cmd.clone()
    } else {
        "ban".into()
    };
    let permanente = bans.iter().any(|m| m.tempo == 0);
    let tempo = if permanente {
        0
    } else {
        usados.iter().map(|m| m.tempo).sum::<i64>().min(99_999)
    };
    let avisos = if permanente {
        0
    } else {
        usados.iter().map(|m| m.avisos).sum::<i64>().min(10)
    };
    let nomes: Vec<String> = usados.iter().map(|m| m.nome.clone()).collect();
    let regra = if usados.len() == 1 {
        format!("{}: {}", nomes[0], usados[0].grupo)
    } else {
        nomes.join(" + ")
    };
    Regra {
        cmd,
        tempo,
        avisos,
        regra: cortar(&regra, 60),
        motivos: nomes,
        texto: None,
    }
}

/// `classificarMotivo`.
pub fn classificar(texto: &str, tabela: &[Item]) -> Regra {
    let normal = normalizar(texto);
    let achados: Vec<&Item> = tabela
        .iter()
        .filter(|i| i.sinonimos.iter().any(|m| contem_motivo(&normal, m)))
        .collect();
    if achados.is_empty() {
        return Regra {
            cmd: CMD_PADRAO.into(),
            tempo: TEMPO_PADRAO,
            avisos: 1,
            regra: String::new(),
            motivos: vec![],
            texto: None,
        };
    }
    combinar(&achados)
}

/// `punicaoLegivel`: "Ban de 3 dias + 1 aviso", "Ban permanente", "Cadeia de 120 min".
pub fn punicao_legivel(cmd: &str, tempo: i64, avisos: i64) -> Option<String> {
    let base = match cmd {
        "cadeia" => format!("Cadeia de {tempo} min"),
        "ban" if tempo == 0 => "Ban permanente".to_owned(),
        "ban" => format!("Ban de {tempo} dia{}", if tempo == 1 { "" } else { "s" }),
        _ => return None,
    };
    Some(if avisos > 0 {
        format!(
            "{base} + {avisos} aviso{}",
            if avisos == 1 { "" } else { "s" }
        )
    } else {
        base
    })
}

/// `punicaoDoMotivo` (provas da staff).
pub fn punicao_do_motivo(r: &Regra) -> String {
    if r.regra.is_empty() {
        FORA_DA_TABELA.to_owned()
    } else if r.cmd == "registro" {
        r.texto
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Neutro".into())
    } else {
        punicao_legivel(&r.cmd, r.tempo, r.avisos).unwrap_or_default()
    }
}

const VALIDADE_CACHE: Duration = Duration::from_secs(60);
type Guardado = Option<(Instant, Vec<Document>)>;
static CACHE: LazyLock<Mutex<Guardado>> = LazyLock::new(|| Mutex::new(None));

/// `regrasGlobais`: na primeira vez aproveita a tabela antiga (GlobalConfig ou a de
/// algum servidor) e marca como definida.
async fn regras_globais(banco: &Banco) -> mongodb::error::Result<Vec<Document>> {
    if let Some((em, r)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && em.elapsed() < VALIDADE_CACHE
    {
        return Ok(r.clone());
    }
    let Some(col) = banco.secundaria("pontemotivos") else {
        return Ok(vec![]);
    };
    let salvo = col.find_one(doc! { "chave": "global" }).await?;
    let lista = |d: &Document, campo: &str| -> Vec<Document> {
        d.get_array(campo)
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default()
    };
    let mut regras = salvo
        .as_ref()
        .map(|d| lista(d, "regras"))
        .unwrap_or_default();
    if !salvo
        .as_ref()
        .is_some_and(|d| d.get_bool("definidas").unwrap_or(false))
    {
        let global = banco
            .principal("globalconfigs")
            .find_one(doc! { "key": "global" })
            .await
            .ok()
            .flatten()
            .map(|g| lista(&g, "ponteRegras"))
            .unwrap_or_default();
        let antigo = if global.is_empty() {
            match banco.secundaria("ponteservidores") {
                Some(s) => s
                    .find_one(doc! { "regras.0": { "$exists": true } })
                    .sort(doc! { "updatedAt": -1 })
                    .await?
                    .map(|d| lista(&d, "regras"))
                    .unwrap_or_default(),
                None => vec![],
            }
        } else {
            global
        };
        if regras.is_empty() && !antigo.is_empty() {
            regras = antigo;
        }
        let agora = althea_mongo::bson::DateTime::now();
        col.update_one(
            doc! { "chave": "global" },
            doc! {
                "$set": { "regras": regras.clone(), "definidas": true, "updatedAt": agora },
                "$setOnInsert": { "atualizadoPor": "", "createdAt": agora, "__v": 0 },
            },
        )
        .upsert(true)
        .await?;
    }
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), regras.clone()));
    Ok(regras)
}

/// `obterTabela().tabela`.
pub async fn obter_tabela(banco: &Banco) -> mongodb::error::Result<Vec<Item>> {
    Ok(tabela_das_regras(&regras_globais(banco).await?))
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::Value;

    #[test]
    fn classifica_igual_ao_node() {
        let v: Value = serde_json::from_str(include_str!("../../../fixtures/vetores_motivos.json"))
            .expect("json");
        let custom = tabela_das_regras(&[
            doc! { "nome": "FLOOD", "sinonimos": ["SPAM"], "cmd": "registro", "tempo": 0, "avisos": 0, "texto": "Mute 120 min" },
            doc! { "nome": "XIT", "sinonimos": [], "cmd": "ban", "tempo": 0, "avisos": 0 },
            doc! { "nome": "AFK", "sinonimos": ["AUSENTE"], "cmd": "cadeia", "tempo": 60, "avisos": 2 },
            doc! { "nome": "NEUTRO2", "sinonimos": [], "cmd": "registro", "tempo": 0, "avisos": 0, "texto": "" },
        ]);
        let padrao = tabela_padrao();
        for caso in v["casos"].as_array().expect("casos") {
            let tabela = if caso["tabela"] == "padrao" {
                &padrao
            } else {
                &custom
            };
            let texto = caso["texto"].as_str().expect("texto");
            let r = classificar(texto, tabela);
            let e = &caso["r"];
            assert_eq!(r.cmd, e["cmd"].as_str().expect("cmd"), "{texto}");
            assert_eq!(r.tempo, e["tempo"].as_i64().expect("tempo"), "{texto}");
            assert_eq!(r.avisos, e["avisos"].as_i64().expect("avisos"), "{texto}");
            assert_eq!(r.regra, e["regra"].as_str().expect("regra"), "{texto}");
            let motivos: Vec<String> = e["motivos"]
                .as_array()
                .expect("motivos")
                .iter()
                .map(|m| m.as_str().expect("m").to_owned())
                .collect();
            assert_eq!(r.motivos, motivos, "{texto}");
            assert_eq!(r.texto.as_deref(), e["texto"].as_str(), "{texto}");
            assert_eq!(punicao_do_motivo(&r), caso["punicao"], "{texto}");
        }
        for l in v["legivel"].as_array().expect("legivel") {
            let a = &l["a"];
            assert_eq!(
                punicao_legivel(
                    a["cmd"].as_str().expect("cmd"),
                    a["tempo"].as_i64().expect("t"),
                    a["avisos"].as_i64().expect("a")
                )
                .as_deref(),
                l["t"].as_str()
            );
        }
    }

    /// Primeira leitura: aproveita a tabela antiga de um servidor e marca como definida.
    #[tokio::test]
    async fn tabela_do_banco_aproveita_a_antiga() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let p = uri.replace("/?", "/althea_motivos_p?");
        let sec = uri.replace("/?", "/althea_motivos_s?");
        let banco = Banco::conectar(&p, Some(&sec)).await.expect("conecta");
        let col = banco.secundaria("pontemotivos").expect("sec");
        let serv = banco.secundaria("ponteservidores").expect("sec");
        col.drop().await.ok();
        serv.drop().await.ok();
        banco.principal("globalconfigs").drop().await.ok();
        serv.insert_one(doc! { "guildId": "1", "regras": [ { "nome": "XIT", "sinonimos": [], "cmd": "ban", "tempo": 0, "avisos": 0 } ], "updatedAt": althea_mongo::bson::DateTime::now() })
            .await
            .expect("insere");
        let t = obter_tabela(&banco).await.expect("tabela");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].nome, "XIT");
        let salvo = col
            .find_one(doc! { "chave": "global" })
            .await
            .expect("busca")
            .expect("salvo");
        assert!(salvo.get_bool("definidas").expect("definidas"));
        assert_eq!(salvo.get_array("regras").expect("regras").len(), 1);
    }
}
