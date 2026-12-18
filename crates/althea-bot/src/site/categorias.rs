//! Porta de `site/categorias.js` e `site/configSite.js`: categoria e prioridade de cada
//! denúncia pelo texto do motivo, com as categorias que o responsável salvou no site.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::StreamExt as _;
use regex::Regex;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization as _;

use crate::estado::Dados;

pub const OUTROS: &str = "Outros";
const RECARREGAR: Duration = Duration::from_secs(60);

type Linha = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

/// A ordem importa: vale a primeira categoria que casar.
const PADRAO: &[Linha] = &[
    ("Zaralho", "Graves", "alta", &["zaralh"]),
    ("Slide", "Graves", "alta", &["slid"]),
    (
        "Hack",
        "Graves",
        "alta",
        &["hack", "cheat", "aimbot", "wallhack", "speed hack"],
    ),
    (
        "Mods proibidos",
        "Graves",
        "alta",
        &["mod proibid", "mods proibid", "mod menu", "modmenu", "cleo"],
    ),
    (
        "Dark RP",
        "Roleplay",
        "normal",
        &["dark rp", "darkrp", "dark-rp"],
    ),
    (
        "Anti-RP",
        "Roleplay",
        "normal",
        &[
            "anti rp", "antirp", "anti-rp", "non rp", "nonrp", "non-rp", "nrp", "fail rp", "failrp",
        ],
    ),
    (
        "Metagaming",
        "Roleplay",
        "normal",
        &["metagam", "meta gam", "meta-gam", "mg"],
    ),
    (
        "Power gaming",
        "Roleplay",
        "normal",
        &["powergam", "power gam", "power-gam", "pg"],
    ),
    (
        "Amor à vida",
        "Roleplay",
        "normal",
        &["amor a vida", "saav", "fear rp", "fearrp"],
    ),
    (
        "Fuga de RP",
        "Roleplay",
        "normal",
        &[
            "fuga de rp",
            "fugir do rp",
            "fugiu do rp",
            "fugir de rp",
            "fugiu de rp",
            "evadir rp",
        ],
    ),
    (
        "Combat log",
        "Roleplay",
        "normal",
        &[
            "combat log",
            "combatlog",
            "combat-log",
            "deslog",
            "relog",
            "cl",
        ],
    ),
    (
        "Quebra de imersão",
        "Roleplay",
        "normal",
        &[
            "quebra de imersao",
            "quebrar imersao",
            "ooc",
            "fora do personagem",
        ],
    ),
    (
        "Voltar ao local da morte",
        "Roleplay",
        "normal",
        &[
            "nlr",
            "new life",
            "voltou ao local",
            "voltar ao local",
            "voltou no local",
        ],
    ),
    (
        "Cop bait",
        "Roleplay",
        "normal",
        &[
            "cop bait",
            "copbait",
            "cop-bait",
            "provocar policia",
            "provocando policia",
        ],
    ),
    ("Algemar em ação", "Roleplay", "normal", &["algem"]),
    (
        "Roubo ou sequestro fora das regras",
        "Roleplay",
        "normal",
        &["roubo", "roubar", "roubou", "assalt", "sequestr", "refem"],
    ),
    (
        "Abuso de profissão",
        "Roleplay",
        "normal",
        &["abuso de profissao", "abuso de cargo", "corrup"],
    ),
    (
        "RDM",
        "Combate",
        "normal",
        &["rdm", "dm", "random death", "matou sem motivo"],
    ),
    ("VDM", "Combate", "normal", &["vdm", "atropel"]),
    ("Revenge kill", "Combate", "normal", &["revenge", "rk"]),
    (
        "Drive-by",
        "Combate",
        "normal",
        &["drive by", "driveby", "drive-by", "db"],
    ),
    (
        "Spawn kill",
        "Combate",
        "normal",
        &["spawn kill", "spawnkill", "spawn-kill", "sk"],
    ),
    (
        "Team kill",
        "Combate",
        "normal",
        &["team kill", "teamkill", "team-kill", "tk"],
    ),
    (
        "Heli kill",
        "Combate",
        "normal",
        &["heli kill", "helikill", "heli-kill", "hk"],
    ),
    (
        "Car jack",
        "Combate",
        "normal",
        &["car jack", "carjack", "ninja jack", "ninjajack", "cj", "nj"],
    ),
    ("Bunny hop", "Combate", "normal", &["bunny", "bh"]),
    (
        "Safe zone",
        "Combate",
        "normal",
        &[
            "safe zone",
            "safezone",
            "safe-zone",
            "area segura",
            "area safe",
            "safe",
        ],
    ),
    (
        "Abuso de bug",
        "Combate",
        "normal",
        &["bug", "cbug", "glitch", "exploit"],
    ),
    (
        "Racismo ou preconceito",
        "Conduta",
        "normal",
        &["racis", "preconceit", "homofob", "xenofob", "discrimin"],
    ),
    ("Assédio", "Conduta", "normal", &["assedi"]),
    ("Ameaça", "Conduta", "normal", &["ameac"]),
    (
        "Ofensa",
        "Conduta",
        "normal",
        &["ofens", "xing", "toxic", "insult", "desrespeit"],
    ),
    ("Flood", "Conduta", "normal", &["flood", "flod", "spam"]),
    ("Divulgação", "Conduta", "normal", &["divulg", "propaganda"]),
    (
        "Golpe",
        "Conduta",
        "normal",
        &["golpe", "scam", "estelionat"],
    ),
    (
        "Comércio com dinheiro real",
        "Conduta",
        "normal",
        &[
            "dinheiro real",
            "rmt",
            "venda de conta",
            "vender conta",
            "vendendo conta",
        ],
    ),
    (
        "Conta falsa",
        "Conduta",
        "normal",
        &[
            "conta fake",
            "conta falsa",
            "multi conta",
            "multiconta",
            "fake",
        ],
    ),
    (
        "Atrapalhar staff ou evento",
        "Conduta",
        "normal",
        &["atrapalh"],
    ),
    (
        "Conduta de staff",
        "Conduta",
        "normal",
        &["abuso de poder", "conduta de staff", "abuso de staff"],
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Categoria {
    pub nome: String,
    pub grupo: String,
    pub prioridade: String,
    pub termos: Vec<String>,
}

struct Compilada {
    categoria: Categoria,
    regex: Option<Regex>,
}

/// Minúsculas e sem acento.
pub fn normalizar(texto: &str) -> String {
    texto
        .to_lowercase()
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

fn compilar(lista: &[Categoria]) -> Vec<Compilada> {
    lista
        .iter()
        .map(|c| {
            let termos: Vec<String> = c
                .termos
                .iter()
                .map(|t| normalizar(t).trim().to_owned())
                .filter(|t| !t.is_empty())
                .map(|t| {
                    // `(?![a-z0-9])` no Node; aqui o mesmo teste sem olhar à frente.
                    let e = regex::escape(&t);
                    if t.chars().count() <= 2 {
                        format!("{e}(?:[^a-z0-9]|$)")
                    } else {
                        e
                    }
                })
                .collect();
            let regex = (!termos.is_empty())
                .then(|| Regex::new(&format!("(?:^|[^a-z0-9])(?:{})", termos.join("|"))).ok())
                .flatten();
            Compilada {
                categoria: c.clone(),
                regex,
            }
        })
        .collect()
}

fn padrao() -> Vec<Categoria> {
    PADRAO
        .iter()
        .map(|(n, g, p, t)| Categoria {
            nome: (*n).into(),
            grupo: (*g).into(),
            prioridade: (*p).into(),
            termos: t.iter().map(|x| (*x).to_owned()).collect(),
        })
        .collect()
}

static PADRAO_COMPILADO: LazyLock<Vec<Compilada>> = LazyLock::new(|| compilar(&padrao()));
static POR_SERVIDOR: LazyLock<RwLock<HashMap<String, Vec<Compilada>>>> =
    LazyLock::new(RwLock::default);
static CARREGADO_EM: Mutex<Option<Instant>> = Mutex::new(None);

fn definir(guild_id: &str, lista: Option<&[Categoria]>) {
    let mut t = POR_SERVIDOR.write().unwrap_or_else(|e| e.into_inner());
    match lista {
        Some(l) => {
            t.insert(guild_id.to_owned(), compilar(l));
        }
        None => {
            t.remove(guild_id);
        }
    }
}

fn com_config<R>(guild_id: &str, f: impl FnOnce(&[Compilada], bool) -> R) -> R {
    let t = POR_SERVIDOR.read().unwrap_or_else(|e| e.into_inner());
    match t.get(guild_id) {
        Some(l) => f(l, true),
        None => f(&PADRAO_COMPILADO, false),
    }
}

fn achar(motivo: &str, guild_id: &str) -> Option<(String, String)> {
    let texto = normalizar(motivo);
    com_config(guild_id, |l, _| {
        l.iter()
            .find(|c| c.regex.as_ref().is_some_and(|r| r.is_match(&texto)))
            .map(|c| (c.categoria.nome.clone(), c.categoria.prioridade.clone()))
    })
}

pub fn categoria_do_motivo(motivo: &str, guild_id: &str) -> String {
    achar(motivo, guild_id).map_or_else(|| OUTROS.to_owned(), |c| c.0)
}

pub fn prioridade_do_motivo(motivo: &str, guild_id: &str) -> String {
    achar(motivo, guild_id).map_or_else(|| "normal".to_owned(), |c| c.1)
}

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
pub fn nomes_das_categorias(guild_id: &str) -> Vec<String> {
    com_config(guild_id, |l, _| {
        l.iter().map(|c| c.categoria.nome.clone()).collect()
    })
}

/// `PADRAO`, como o site mostra.
pub fn padrao_visivel() -> Value {
    json!({
        "categorias": padrao().iter().map(|c| json!({
            "nome": c.nome, "grupo": c.grupo, "prioridade": c.prioridade, "termos": c.termos
        })).collect::<Vec<_>>()
    })
}

/// `configVisivel`.
pub fn config_visivel(guild_id: &str) -> Value {
    com_config(guild_id, |l, personalizada| {
        json!({
            "personalizada": personalizada,
            "categorias": l.iter().map(|c| json!({
                "nome": c.categoria.nome, "grupo": c.categoria.grupo,
                "prioridade": c.categoria.prioridade, "termos": c.categoria.termos
            })).collect::<Vec<_>>()
        })
    })
}

fn do_documento(d: &Document) -> Vec<Categoria> {
    d.get_array("categorias")
        .map(|l| {
            l.iter()
                .filter_map(Bson::as_document)
                .map(|c| Categoria {
                    nome: c.get_str("nome").unwrap_or_default().to_owned(),
                    grupo: c.get_str("grupo").unwrap_or_default().to_owned(),
                    prioridade: c.get_str("prioridade").unwrap_or("normal").to_owned(),
                    termos: c
                        .get_array("termos")
                        .map(|t| {
                            t.iter()
                                .filter_map(|x| x.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `garantirConfigDoSite`: o banco só é consultado uma vez por minuto.
pub async fn garantir(dados: &Dados) {
    {
        let c = CARREGADO_EM.lock().unwrap_or_else(|e| e.into_inner());
        if c.is_some_and(|em| em.elapsed() < RECARREGAR) {
            return;
        }
    }
    let Some(col) = dados.banco.secundaria("configsites") else {
        return;
    };
    let Ok(mut cursor) = col.find(doc! {}).await else {
        return;
    };
    while let Some(Ok(d)) = cursor.next().await {
        if let Ok(g) = d.get_str("guildId") {
            definir(g, Some(&do_documento(&d)));
        }
    }
    *CARREGADO_EM.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// `String(valor ?? '').trim().slice(0, limite)`.
fn texto(v: Option<&Value>, limite: usize) -> String {
    super::comum::texto_js(v.unwrap_or(&Value::Null))
        .trim()
        .chars()
        .take(limite)
        .collect()
}

/// `validarConfig`.
pub fn validar(entrada: &Value) -> Result<Vec<Categoria>, String> {
    let itens = entrada
        .get("categorias")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let categorias: Vec<Categoria> = itens
        .iter()
        .take(60)
        .map(|item| {
            let termos_brutos: Vec<Value> = match item.get("termos") {
                Some(Value::Array(l)) => l.clone(),
                outro => super::comum::texto_js(outro.unwrap_or(&Value::Null))
                    .split(',')
                    .map(|s| Value::String(s.to_owned()))
                    .collect(),
            };
            let mut termos: Vec<String> = Vec::new();
            for t in &termos_brutos {
                let t = texto(Some(t), 40).to_lowercase();
                if t.chars().count() >= 2 && !termos.contains(&t) {
                    termos.push(t);
                }
            }
            termos.truncate(15);
            Categoria {
                nome: texto(item.get("nome"), 40),
                grupo: texto(item.get("grupo"), 30),
                prioridade: if item.get("prioridade").and_then(Value::as_str) == Some("alta") {
                    "alta".into()
                } else {
                    "normal".into()
                },
                termos,
            }
        })
        .filter(|c| !c.nome.is_empty())
        .collect();
    if categorias.is_empty() {
        return Err("Mantenha pelo menos uma categoria.".into());
    }
    let mut nomes: Vec<String> = categorias.iter().map(|c| c.nome.to_lowercase()).collect();
    nomes.sort();
    nomes.dedup();
    if nomes.len() != categorias.len() {
        return Err("Há duas categorias com o mesmo nome.".into());
    }
    if let Some(c) = categorias.iter().find(|c| c.termos.is_empty()) {
        return Err(format!(
            "A categoria \"{}\" precisa de pelo menos um termo com 2 letras ou mais.",
            c.nome
        ));
    }
    Ok(categorias)
}

/// `salvarConfigDoSite`.
pub async fn salvar(
    dados: &Dados,
    guild_id: &str,
    entrada: &Value,
    usuario: &str,
) -> Result<Vec<Categoria>, super::ErroHttp> {
    let categorias = validar(entrada).map_err(|e| super::ErroHttp::novo(400, e))?;
    let col = dados
        .banco
        .secundaria("configsites")
        .ok_or_else(super::ErroHttp::interno)?;
    let lista: Vec<Document> = categorias
        .iter()
        .map(|c| doc! { "nome": &c.nome, "grupo": &c.grupo, "prioridade": &c.prioridade, "termos": &c.termos })
        .collect();
    let agora = DateTime::now();
    col.update_one(
        doc! { "guildId": guild_id },
        doc! {
            "$set": { "categorias": lista, "atualizadoPor": usuario, "updatedAt": agora },
            "$setOnInsert": { "createdAt": agora, "__v": 0 }
        },
    )
    .upsert(true)
    .await
    .map_err(super::ErroHttp::de)?;
    definir(guild_id, Some(&categorias));
    Ok(categorias)
}

/// `restaurarConfigDoSite`.
pub async fn restaurar(dados: &Dados, guild_id: &str) -> Result<(), super::ErroHttp> {
    let col = dados
        .banco
        .secundaria("configsites")
        .ok_or_else(super::ErroHttp::interno)?;
    col.delete_one(doc! { "guildId": guild_id })
        .await
        .map_err(super::ErroHttp::de)?;
    definir(guild_id, None);
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn categoria_pelo_motivo() {
        assert_eq!(
            categoria_do_motivo("Fez SLIDE no meio da rua", "x"),
            "Slide"
        );
        assert_eq!(prioridade_do_motivo("Fez SLIDE", "x"), "alta");
        assert_eq!(categoria_do_motivo("amor à vida", "x"), "Amor à vida");
        assert_eq!(categoria_do_motivo("PG no assalto", "x"), "Power gaming");
        // "pg" só casa com a palavra inteira.
        assert_eq!(categoria_do_motivo("pgxx", "x"), OUTROS);
        assert_eq!(categoria_do_motivo("deu DB", "x"), "Drive-by");
        assert_eq!(categoria_do_motivo("nada", "x"), OUTROS);
        assert_eq!(nomes_das_categorias("x").len(), PADRAO.len());
    }

    #[test]
    fn validacao() {
        assert_eq!(
            validar(&json!({})),
            Err("Mantenha pelo menos uma categoria.".into())
        );
        assert!(
            validar(
                &json!({"categorias":[{"nome":"A","termos":"ab"},{"nome":"a","termos":["cd"]}]})
            )
            .is_err()
        );
        assert_eq!(
            validar(&json!({"categorias":[{"nome":"A","termos":"x"}]})),
            Err("A categoria \"A\" precisa de pelo menos um termo com 2 letras ou mais.".into())
        );
        let c = validar(
            &json!({"categorias":[{"nome":" A ","prioridade":"alta","termos":"Ab, ab,cd"}]}),
        )
        .expect("ok");
        assert_eq!(c[0].termos, vec!["ab", "cd"]);
        assert_eq!(c[0].prioridade, "alta");
        definir("g", Some(&c));
        assert_eq!(categoria_do_motivo("tem cd aqui", "g"), "A");
        assert_eq!(config_visivel("g")["personalizada"], true);
        definir("g", None);
    }
}
