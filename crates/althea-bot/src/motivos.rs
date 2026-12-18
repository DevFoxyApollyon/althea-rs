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

/// `obterTabela` com `propria`: se a tabela salva existe (não é a padrão).
pub async fn obter_tabela_e_propria(banco: &Banco) -> mongodb::error::Result<(Vec<Item>, bool)> {
    let regras = regras_globais(banco).await?;
    Ok((tabela_das_regras(&regras), !regras.is_empty()))
}

/// Um motivo como chega para salvar (do Discord ou do site).
#[derive(Debug, Clone, Default)]
pub struct Entrada {
    pub nome: String,
    pub sinonimos: Vec<String>,
    pub cmd: String,
    /// `Number(...)` do JavaScript: NaN quando não é número.
    pub tempo: f64,
    pub avisos: f64,
    pub texto: String,
}

/// `limpar` de `validarTabela`: maiúsculas, sem acento, só A-Z 0-9 espaço / + -.
fn limpar_nome(t: &str) -> String {
    let n: String = normalizar(t)
        .chars()
        .filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || " /+-".contains(*c))
        .collect();
    cortar(&n.split_whitespace().collect::<Vec<_>>().join(" "), 30)
}

/// `validarTabela`: as regras como ficam gravadas.
pub fn validar_tabela(lista: &[Entrada]) -> Result<Vec<Document>, String> {
    if lista.len() > 150 {
        return Err("Tabela inválida (até 150 motivos).".into());
    }
    let mut regras = Vec::new();
    let mut vistos: Vec<String> = Vec::new();
    for (i, b) in lista.iter().enumerate() {
        let n = i + 1;
        let nome = limpar_nome(&b.nome);
        let sinonimos: Vec<String> = b
            .sinonimos
            .iter()
            .map(|s| limpar_nome(s))
            .filter(|s| !s.is_empty())
            .take(5)
            .filter(|s| *s != nome)
            .collect();
        if nome.chars().count() < 2 {
            return Err(format!("Motivo {n}: nome muito curto."));
        }
        if vistos.contains(&nome) {
            return Err(format!("Motivo \"{nome}\" repetido."));
        }
        if b.cmd == "registro" {
            let texto = cortar(
                &b.texto.split_whitespace().collect::<Vec<_>>().join(" "),
                60,
            );
            vistos.push(nome.clone());
            regras.push(doc! { "nome": nome, "sinonimos": sinonimos, "cmd": "registro", "tempo": 0, "avisos": 0,
                "texto": if texto.is_empty() { "Neutro".to_owned() } else { texto } });
            continue;
        }
        if b.cmd != "ban" && b.cmd != "cadeia" {
            return Err(format!(
                "Motivo {nome}: tipo inválido (ban, cadeia ou neutro)."
            ));
        }
        let inteiro = |f: f64| f.is_finite() && f.fract() == 0.0;
        if !inteiro(b.tempo)
            || !(0.0..=99999.0).contains(&b.tempo)
            || (b.cmd == "cadeia" && b.tempo == 0.0)
        {
            return Err(format!("Motivo {nome}: tempo inválido."));
        }
        if !inteiro(b.avisos) || !(0.0..=10.0).contains(&b.avisos) {
            return Err(format!("Motivo {nome}: avisos inválidos (0 a 10)."));
        }
        vistos.push(nome.clone());
        regras.push(doc! { "nome": nome, "sinonimos": sinonimos, "cmd": &b.cmd, "tempo": b.tempo as i64, "avisos": b.avisos as i64, "texto": "" });
    }
    Ok(regras)
}

/// `limparCache`.
pub fn limpar_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `salvarTabela`. `pode_apagar`: só o dono apaga ou renomeia motivo (ou volta à padrão).
pub async fn salvar_tabela(
    banco: &Banco,
    lista: &[Entrada],
    autor: &str,
    pode_apagar: bool,
) -> Result<Vec<Item>, String> {
    let regras = validar_tabela(lista)?;
    if !pode_apagar {
        let propria = !regras_globais(banco)
            .await
            .map_err(|e| e.to_string())?
            .is_empty();
        let atual = obter_tabela(banco).await.map_err(|e| e.to_string())?;
        if propria && lista.is_empty() {
            return Err("Só o dono do bot pode voltar para a tabela padrão.".into());
        }
        let novos: Vec<&str> = regras
            .iter()
            .filter_map(|r| r.get_str("nome").ok())
            .collect();
        let sumiram: Vec<String> = atual
            .iter()
            .map(|t| t.nome.clone())
            .filter(|n| !novos.contains(&n.as_str()))
            .collect();
        if !sumiram.is_empty() {
            return Err(format!(
                "Só o dono do bot pode apagar ou renomear motivos: {}.",
                sumiram
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let col = banco
        .secundaria("pontemotivos")
        .ok_or("Banco secundário não configurado.")?;
    let agora = althea_mongo::bson::DateTime::now();
    col.update_one(
        doc! { "chave": "global" },
        doc! {
            "$set": { "regras": regras, "definidas": true, "atualizadoPor": cortar(if autor.is_empty() { "Sistema" } else { autor }, 80), "updatedAt": agora },
            "$setOnInsert": { "createdAt": agora, "__v": 0 },
        },
    )
    .upsert(true)
    .await
    .map_err(|e| e.to_string())?;
    limpar_cache();
    obter_tabela(banco).await.map_err(|e| e.to_string())
}

/// `cadastrarMotivo`: um motivo novo no fim da tabela. Devolve (tabela, item novo).
pub async fn cadastrar_motivo(
    banco: &Banco,
    nome: &str,
    sinonimos: Vec<String>,
    tipo: &str,
    tempo: f64,
    avisos: f64,
    autor: &str,
) -> Result<(Vec<Item>, Item), String> {
    let cmd = match tipo.trim().to_lowercase().as_str() {
        "ban" => "ban",
        "cadeia" => "cadeia",
        "neutro" | "registro" => "registro",
        _ => return Err("Tipo precisa ser ban, cadeia ou neutro.".into()),
    };
    let tabela = obter_tabela(banco).await.map_err(|e| e.to_string())?;
    let mut lista: Vec<Entrada> = tabela
        .iter()
        .map(|t| Entrada {
            nome: t.nome.clone(),
            sinonimos: t.sinonimos.iter().skip(1).cloned().collect(),
            cmd: t.cmd.clone(),
            tempo: t.tempo as f64,
            avisos: t.avisos as f64,
            texto: t.texto.clone(),
        })
        .collect();
    let item = Entrada {
        nome: nome.to_owned(),
        sinonimos,
        cmd: cmd.to_owned(),
        tempo: if cmd == "registro" { 0.0 } else { tempo },
        avisos: if cmd == "registro" { 0.0 } else { avisos },
        texto: String::new(),
    };
    let novo = validar_tabela(std::slice::from_ref(&item))?
        .pop()
        .ok_or("Tabela inválida.")?;
    let nome_novo = novo.get_str("nome").unwrap_or_default().to_owned();
    let sin_novos: Vec<String> = novo
        .get_array("sinonimos")
        .map(|a| {
            a.iter()
                .filter_map(Bson::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let existentes: Vec<&String> = tabela.iter().flat_map(|t| t.sinonimos.iter()).collect();
    let repetidos: Vec<String> = std::iter::once(nome_novo.clone())
        .chain(sin_novos.iter().cloned())
        .filter(|n| existentes.contains(&n))
        .collect();
    if !repetidos.is_empty() {
        return Err(format!(
            "{} já está na tabela. Para mudar a punição dele, use /ponte motivos.",
            repetidos.join(", ")
        ));
    }
    lista.push(Entrada {
        nome: nome_novo.clone(),
        sinonimos: sin_novos,
        cmd: cmd.to_owned(),
        tempo: item.tempo,
        avisos: item.avisos,
        texto: novo.get_str("texto").unwrap_or_default().to_owned(),
    });
    let salva = salvar_tabela(banco, &lista, autor, false).await?;
    let item = salva
        .iter()
        .find(|t| t.nome == nome_novo)
        .cloned()
        .ok_or("Motivo não ficou na tabela.")?;
    Ok((salva, item))
}

#[cfg(test)]
mod testes {
    /// Os testes de banco dividem o cache da tabela: um de cada vez.
    static TRAVA_DO_CACHE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
        let _vez = TRAVA_DO_CACHE.lock().await;
        limpar_cache();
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

    #[test]
    fn valida_tabela_como_o_node() {
        let e = |nome: &str, cmd: &str, tempo: f64, avisos: f64| Entrada {
            nome: nome.into(),
            sinonimos: vec!["qrn".into(), nome.into()],
            cmd: cmd.into(),
            tempo,
            avisos,
            texto: String::new(),
        };
        let r = validar_tabela(&[e("Quebra de negociação!", "ban", 3.0, 1.0)]).expect("ok");
        assert_eq!(r[0].get_str("nome").expect("n"), "QUEBRA DE NEGOCIACAO");
        assert_eq!(r[0].get_array("sinonimos").expect("s").len(), 1);
        assert_eq!(
            validar_tabela(&[e("x", "ban", 1.0, 0.0)]).expect_err("e"),
            "Motivo 1: nome muito curto."
        );
        assert_eq!(
            validar_tabela(&[e("AB", "cadeia", 0.0, 0.0)]).expect_err("e"),
            "Motivo AB: tempo inválido."
        );
        assert_eq!(
            validar_tabela(&[e("AB", "ban", f64::NAN, 0.0)]).expect_err("e"),
            "Motivo AB: tempo inválido."
        );
        assert_eq!(
            validar_tabela(&[e("AB", "kick", 1.0, 0.0)]).expect_err("e"),
            "Motivo AB: tipo inválido (ban, cadeia ou neutro)."
        );
        assert_eq!(
            validar_tabela(&[e("AB", "ban", 1.0, 0.0), e("ab", "ban", 1.0, 0.0)]).expect_err("e"),
            "Motivo \"AB\" repetido."
        );
        let n = validar_tabela(&[e("FLOOD", "registro", 9.0, 9.0)]).expect("ok");
        assert_eq!(n[0].get_str("texto").expect("t"), "Neutro");
    }

    /// Cadastrar no fim da tabela; nome repetido e apagar sem ser o dono são recusados.
    #[tokio::test]
    async fn cadastra_motivo_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let _vez = TRAVA_DO_CACHE.lock().await;
        let banco = Banco::conectar(
            &uri.replace("/?", "/althea_cad_p?"),
            Some(&uri.replace("/?", "/althea_cad_s?")),
        )
        .await
        .expect("conecta");
        banco
            .secundaria("pontemotivos")
            .expect("sec")
            .drop()
            .await
            .ok();
        banco
            .secundaria("ponteservidores")
            .expect("sec")
            .drop()
            .await
            .ok();
        banco.principal("globalconfigs").drop().await.ok();
        limpar_cache();
        let antes = obter_tabela(&banco).await.expect("tabela").len();
        let (tabela, item) = cadastrar_motivo(
            &banco,
            "Quebra de negociação",
            vec!["qrn".into()],
            "Ban",
            3.0,
            1.0,
            "teste",
        )
        .await
        .expect("cadastra");
        assert_eq!(tabela.len(), antes + 1);
        assert_eq!(item.nome, "QUEBRA DE NEGOCIACAO");
        assert!(
            classificar("fez QRN no rp", &tabela)
                .regra
                .starts_with("QUEBRA DE NEGOCIACAO")
        );
        let erro = cadastrar_motivo(&banco, "QRN", vec![], "ban", 1.0, 0.0, "t")
            .await
            .expect_err("repetido");
        assert!(erro.contains("já está na tabela"), "{erro}");
        let mut menos: Vec<Entrada> = tabela
            .iter()
            .skip(1)
            .map(|t| Entrada {
                nome: t.nome.clone(),
                sinonimos: t.sinonimos.iter().skip(1).cloned().collect(),
                cmd: t.cmd.clone(),
                tempo: t.tempo as f64,
                avisos: t.avisos as f64,
                texto: t.texto.clone(),
            })
            .collect();
        let erro = salvar_tabela(&banco, &menos, "t", false)
            .await
            .expect_err("apagar");
        assert!(erro.starts_with("Só o dono do bot pode apagar"), "{erro}");
        menos.clear();
        assert_eq!(
            salvar_tabela(&banco, &menos, "t", false)
                .await
                .expect_err("padrão"),
            "Só o dono do bot pode voltar para a tabela padrão."
        );
    }
}
