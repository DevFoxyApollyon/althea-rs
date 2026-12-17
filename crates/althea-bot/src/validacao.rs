//! Porta de `utils/validacaoDenuncia.js` e das listas do formulário em
//! `utils/palavrasProibidas.js`. As expressões do Node usam recursos que o crate `regex` não
//! tem (lookahead, referência de volta) e o `\b` só-ASCII do JavaScript: por isso a busca é
//! feita à mão, com as mesmas regras.

use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;

// ---------- listas (utils/palavrasProibidas.js, parte do formulário) ----------

const PALAVRAS_BLOQUEADAS: &[&str] = &[
    "mtfe7",
    "virada de saldo",
    "equipe mtfe",
    "entra no grupo",
    "vem aprender",
    "trampo do",
    "trampo ",
    "saldo equipe",
    "t.me/",
    "telegram.me/",
    "ADM",
    "TOMA NO CU",
    "FILHO DA PUTA",
    "raposa",
    "mcc",
];

const PALAVROES: &[&str] = &[
    "fdp",
    "filho da puta",
    "filha da puta",
    "ADM",
    "TOMA NO CU",
    "raposa",
    "viado",
    "viadão",
    "viadinho",
    "cuzao",
    "cuzão",
    "cu",
    "chores",
    "porra",
    "puta merda",
    "puta que pariu",
    "vai se foder",
    "vai tomar no cu",
    "vai tomar no",
    "foder",
    "fodase",
    "foda-se",
    "foda se",
    "otario",
    "otário",
    "otaria",
    "otária",
    "idiota",
    "imbecil",
    "retardado",
    "retardada",
    "burro",
    "burra",
    "animal",
    "lixo humano",
    "escoria",
    "escória",
    "vagabundo",
    "vagabunda",
    "prostituta",
    "puta",
    "piranha",
    "corno",
    "corna",
    "babaca",
    "baba ovo",
    "babaovo",
    "arrombado",
    "arrombada",
    "mcc",
    "merda",
    "preto",
    "inútil",
    "desgraçado",
    "desgraçado",
    "desgraca",
    "maldito",
    "maldita",
    "lázaro",
    "lazarento",
    "lazarenta",
    "peste",
    "sua mãe",
    "tua mãe",
    "cala boca",
    "cala a boca",
    "bosta",
    "cagão",
    "covarde",
    "lixo",
];

const CONTEUDO_INVALIDO: &[&str] = &[
    "fdp",
    "filho da puta",
    "filha da puta",
    "adm",
    "admin",
    "staff",
    "suporte",
    "moderador",
    "mod",
    "dono",
    "líder",
    "sub líder",
    "sublíder",
    "ADM",
    "TOMA NO CU",
    "raposa",
    "princesa",
    "lixo",
    "vai tomar no cu",
    "fdp",
    "macacada",
    "macaco",
    "fundador",
    "choro",
    "gordo",
    "gorda",
];

/// `juntarLetrasRepetidas` de utils/strikeWords.js: minúsculas e letras repetidas viram uma.
pub fn juntar_letras_repetidas(texto: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut anterior: Option<char> = None;
    for c in texto.to_lowercase().chars() {
        if c.is_alphabetic() && anterior == Some(c) {
            continue;
        }
        anterior = Some(c);
        saida.push(c);
    }
    saida
}

fn palavras_proibidas() -> &'static Vec<Vec<char>> {
    static LISTA: OnceLock<Vec<Vec<char>>> = OnceLock::new();
    LISTA.get_or_init(|| {
        let mut vistas: Vec<Vec<char>> = Vec::new();
        for p in PALAVRAS_BLOQUEADAS
            .iter()
            .chain(PALAVROES)
            .chain(CONTEUDO_INVALIDO)
        {
            let j: Vec<char> = juntar_letras_repetidas(p).chars().collect();
            if !vistas.contains(&j) {
                vistas.push(j);
            }
        }
        vistas
    })
}

/// Caractere de palavra do `\b` do JavaScript sem a flag `u`: `[A-Za-z0-9_]`.
fn e_de_palavra(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `\b` do JavaScript entre `antes` e `depois`.
fn fronteira(antes: Option<char>, depois: Option<char>) -> bool {
    e_de_palavra(antes) != e_de_palavra(depois)
}

/// `new RegExp('\\b' + termo + '\\b', 'i').test(texto)`.
fn tem_termo(texto: &[char], termo: &[char]) -> bool {
    if termo.is_empty() || termo.len() > texto.len() {
        return false;
    }
    (0..=texto.len() - termo.len()).any(|i| {
        texto[i..i + termo.len()]
            .iter()
            .zip(termo)
            .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            && fronteira(i.checked_sub(1).map(|j| texto[j]), Some(texto[i]))
            && fronteira(
                Some(texto[i + termo.len() - 1]),
                texto.get(i + termo.len()).copied(),
            )
    })
}

pub fn validar_conteudo_proibido(texto: &str, campo: &str) -> Option<String> {
    let junto: Vec<char> = juntar_letras_repetidas(texto).chars().collect();
    palavras_proibidas()
        .iter()
        .any(|p| tem_termo(&junto, p))
        .then(|| format!("❌ O campo **{campo}** contém uma palavra ou expressão não permitida. Verifique o conteúdo e tente novamente."))
}

// ---------- risada / spam ----------

/// `[a-zA-Zà-úÀ-Ú]` (com a flag `i`, também a outra caixa).
fn letra_da_risada(c: char) -> bool {
    let dentro = |c: char| {
        c.is_ascii_alphabetic()
            || ('\u{e0}'..='\u{fa}').contains(&c)
            || ('\u{c0}'..='\u{da}').contains(&c)
    };
    dentro(c) || c.to_uppercase().any(dentro) || c.to_lowercase().any(dentro)
}

fn mesma_letra(a: char, b: char) -> bool {
    a == b || a.to_uppercase().eq(b.to_uppercase())
}

/// `/([a-zA-Zà-úÀ-Ú]{1,3})\1{3,}/i`: um pedaço de 1 a 3 letras repetido 4 vezes ou mais.
pub fn tem_repeticao_de_risada(texto: &str) -> bool {
    let c: Vec<char> = texto.chars().collect();
    for i in 0..c.len() {
        for n in 1..=3 {
            if i + n > c.len() || !c[i..i + n].iter().all(|x| letra_da_risada(*x)) {
                break;
            }
            let mut repeticoes = 0;
            let mut j = i + n;
            while j + n <= c.len() && (0..n).all(|k| mesma_letra(c[i + k], c[j + k])) {
                repeticoes += 1;
                j += n;
            }
            if repeticoes >= 3 {
                return true;
            }
        }
    }
    false
}

/// `pareceRisadaSpam`: palavra só de k, s, h, r com metade ou mais de k/s.
pub fn parece_risada_spam(palavra: &str) -> bool {
    let dentro = |c: char| {
        c.is_ascii_alphabetic()
            || ('\u{e0}'..='\u{fa}').contains(&c)
            || ('\u{c0}'..='\u{da}').contains(&c)
    };
    let limpa: Vec<char> = palavra.chars().filter(|c| dentro(*c)).collect();
    if limpa.len() < 4 {
        return false;
    }
    if !limpa
        .iter()
        .all(|c| matches!(c.to_ascii_lowercase(), 'k' | 's' | 'h' | 'r'))
    {
        return false;
    }
    let ks = limpa
        .iter()
        .filter(|c| matches!(c.to_ascii_lowercase(), 'k' | 's'))
        .count();
    ks as f64 >= limpa.len() as f64 * 0.5
}

pub fn validar_risada_spam(texto: &str, campo: &str) -> Option<String> {
    if tem_repeticao_de_risada(texto) {
        return Some(format!(
            "❌ O campo **{campo}** parece conter repetição de risada/spam. Descreva o conteúdo normalmente, sem textos desnecessários."
        ));
    }
    if texto.split_whitespace().any(parece_risada_spam) {
        return Some(format!(
            "❌ O campo **{campo}** parece conter risada/spam em vez de conteúdo real. Descreva o conteúdo normalmente, sem textos desnecessários."
        ));
    }
    None
}

// ---------- links ----------

/// `/https?:\/\/[^\s]+/gi`.
pub fn links(texto: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)https?://\S+").expect("regex de link"))
        .find_iter(texto)
        .map(|m| m.as_str().to_owned())
        .collect()
}

/// `/\b(?!https?:\/\/)[a-zA-Z]{1,5}:\/\/[^\s]+/gi`: algo como `htts://` (não http/https).
pub fn tem_link_quebrado(texto: &str) -> bool {
    let c: Vec<char> = texto.chars().collect();
    let mut k = 0;
    while k + 3 <= c.len() {
        if c[k] == ':' && c[k + 1] == '/' && c[k + 2] == '/' {
            // Letras ASCII logo antes do "://".
            let mut s = k;
            while s > 0 && c[s - 1].is_ascii_alphabetic() {
                s -= 1;
            }
            let tamanho = k - s;
            let antes = s.checked_sub(1).map(|j| c[j]);
            let esquema: String = c[s..k].iter().collect::<String>().to_ascii_lowercase();
            let depois_ok = c.get(k + 3).is_some_and(|x| !x.is_whitespace());
            if (1..=5).contains(&tamanho)
                && !e_de_palavra(antes)
                && esquema != "http"
                && esquema != "https"
                && depois_ok
            {
                return true;
            }
        }
        k += 1;
    }
    false
}

pub fn validar_motivo(motivo: &str) -> Option<String> {
    if tem_link_quebrado(motivo) {
        return Some("❌ O campo **Motivo** contém um link inválido. Não é permitido incluir links no motivo.".into());
    }
    if !links(motivo).is_empty() {
        return Some(
            "❌ O campo **Motivo** não pode conter links. Descreva o motivo em texto.".into(),
        );
    }
    None
}

pub fn validar_motivo_tamanho(motivo: &str) -> Option<String> {
    (motivo.trim().encode_utf16().count() < 2)
        .then(|| "❌ O campo **Motivo** é muito curto. Digite pelo menos 2 caracteres.".into())
}

pub fn validar_acusado_vazio(acusado: &str) -> Option<String> {
    acusado
        .trim()
        .is_empty()
        .then(|| "❌ O campo **Acusado** está vazio.".into())
}

/// `/^[a-zA-Z0-9+ ]+$/`.
pub fn acusado_tem_so_caracteres_validos(acusado: &str) -> bool {
    !acusado.is_empty()
        && acusado
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == ' ')
}

fn host_do_link(link: &str) -> String {
    url::Url::parse(link)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .map(|h| h.strip_prefix("www.").map(str::to_owned).unwrap_or(h))
        .unwrap_or_default()
}

fn no_dominio(host: &str, dominios: &[&str]) -> bool {
    !host.is_empty()
        && dominios
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

const DOMINIOS_PERMITIDOS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "cdn.discordapp.com",
    "ptb.discord.com",
    "canary.discord.com",
    "discord.media",
    "media.discordapp.net",
];

pub fn validar_provas_links(provas: &str, guild_id: u64) -> Option<String> {
    static CONVITE: OnceLock<Regex> = OnceLock::new();
    static CANAL: OnceLock<Regex> = OnceLock::new();
    if tem_link_quebrado(provas) {
        return Some("❌ O campo **Provas** contém um link inválido (ex: `htts://...`, `ttps://...`). Certifique-se de copiar o link completo começando com `https://`.".into());
    }
    let lista = links(provas);
    let convite = CONVITE.get_or_init(|| {
        Regex::new(r"(?i)https?://(?:www\.)?(?:discord\.gg|discord(?:app)?\.com/invite)/\S+")
            .expect("regex de convite")
    });
    if lista.iter().any(|l| convite.is_match(l)) {
        return Some("❌ O campo **Provas** contém um link de convite do Discord. Convites para outros servidores não são permitidos.".into());
    }
    let canal =
        CANAL.get_or_init(|| Regex::new(r"(?i)/channels/([0-9]+)/").expect("regex de canal"));
    for link in &lista {
        let host = host_do_link(link);
        if no_dominio(&host, &["discord.com", "discordapp.com"])
            && let Some(m) = canal.captures(link)
        {
            if m[1] != guild_id.to_string() {
                return Some("❌ O campo **Provas** contém um link para outro servidor Discord. Links de outros servidores não são permitidos.".into());
            }
            continue;
        }
        if no_dominio(&host, DOMINIOS_PERMITIDOS) {
            continue;
        }
        return Some("❌ O campo **Provas** contém um link não permitido. Apenas links do YouTube ou domínios oficiais do Discord (neste servidor) são aceitos.".into());
    }
    None
}

// ---------- YouTube (utils/youtubeUtils.js) ----------

/// `findYouTubeLinks`: links do YouTube, sem os de clipe.
pub fn links_do_youtube(texto: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)https?://(?:www\.)?(?:youtube\.com|youtu\.be)/[A-Za-z0-9_\-?&=;%#@/.]+")
            .expect("regex do youtube")
    })
    .find_iter(texto)
    .map(|m| m.as_str().to_owned())
    .filter(|l| !l.contains("youtube.com/clip/"))
    .collect()
}

/// `extractYouTubeVideoId`.
pub fn id_do_video(link: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?:youtu\.be/|youtube\.com/(?:watch\?v=|shorts/|embed/|live/))([A-Za-z0-9_-]{11})",
        )
        .expect("regex do id")
    })
    .captures(link)
    .map(|c| c[1].to_owned())
}

/// `fetchYouTubeTitle`: título pelo oEmbed; erro ou resposta ruim dá `None`.
pub async fn titulo_do_video(http: &reqwest::Client, id: &str) -> Option<String> {
    let url = format!(
        "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={id}&format=json"
    );
    let resposta = http
        .get(url)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resposta.status().is_success() {
        return None;
    }
    let corpo: serde_json::Value = resposta.json().await.ok()?;
    corpo
        .get("title")
        .and_then(|t| t.as_str())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

/// `validarVideosHL`: recusa vídeo com "hl" no título.
pub async fn validar_videos_hl(http: &reqwest::Client, provas: &str) -> Option<String> {
    for link in links_do_youtube(provas) {
        let Some(id) = id_do_video(&link) else {
            continue;
        };
        if titulo_do_video(http, &id)
            .await
            .is_some_and(|t| t.to_lowercase().contains("hl"))
        {
            return Some("❌ Um dos vídeos enviados no campo **Provas** não é permitido. Verifique os links e tente novamente.".into());
        }
    }
    None
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn juntar_letras() {
        assert_eq!(juntar_letras_repetidas("PUTAAAA"), "puta");
        assert_eq!(juntar_letras_repetidas("arrombado 11"), "arombado 11");
    }

    #[test]
    fn palavra_proibida_com_fronteira_do_js() {
        let v = |t: &str| validar_conteudo_proibido(t, "Motivo").is_some();
        assert!(v("ele é gordooo"));
        assert!(v("me chamou de ADM"));
        assert!(!v("cuidado com o carro"), "cu dentro de palavra não conta");
        assert!(v("entrou t.me/grupo"));
        assert!(!v("fez dark rp na praça"));
        assert!(v("o líder mandou"));
    }

    #[test]
    fn risada() {
        assert!(validar_risada_spam("kkkkkkk", "Motivo").is_some());
        assert!(validar_risada_spam("hahahaha", "Motivo").is_some());
        assert!(validar_risada_spam("ele kshk mentiu", "Motivo").is_some());
        assert!(validar_risada_spam("matou sem motivo", "Motivo").is_none());
        assert!(!parece_risada_spam("shhh"), "pouco k/s");
    }

    #[test]
    fn links_no_motivo_e_nas_provas() {
        assert!(validar_motivo("veja htts://x").is_some());
        assert!(validar_motivo("veja https://x").is_some());
        assert!(validar_motivo("sem link").is_none());
        assert!(!tem_link_quebrado("abc1ttps://x"));
        assert!(tem_link_quebrado("ttps://x"));
        assert!(!tem_link_quebrado("https://x"));
        let g = 817_924_556_358_156_360;
        assert!(validar_provas_links("https://youtu.be/abc", g).is_none());
        assert!(validar_provas_links("https://discord.gg/abc", g).is_some());
        assert!(
            validar_provas_links("https://discord.com/channels/817924556358156360/1/2", g)
                .is_none()
        );
        assert!(validar_provas_links("https://discord.com/channels/1/1/2", g).is_some());
        assert!(validar_provas_links("https://golpe.com/?youtube.com/", g).is_some());
        assert!(validar_provas_links("https://www.youtube.com/watch?v=x", g).is_none());
    }

    #[test]
    fn acusado_e_motivo() {
        assert!(acusado_tem_so_caracteres_validos("12+34 abc"));
        assert!(!acusado_tem_so_caracteres_validos("12;34"));
        assert!(validar_motivo_tamanho(" a ").is_some());
        assert!(validar_acusado_vazio("  ").is_some());
    }

    #[test]
    fn youtube() {
        let l = links_do_youtube("a https://youtu.be/dQw4w9WgXcQ b https://youtube.com/clip/x");
        assert_eq!(l, ["https://youtu.be/dQw4w9WgXcQ"]);
        assert_eq!(id_do_video(&l[0]).as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(
            id_do_video("https://youtube.com/shorts/abcdefghijk").as_deref(),
            Some("abcdefghijk")
        );
    }

    /// Os mesmos textos passados pelo Node (fixtures/vetores_validacao_denuncia.json).
    #[test]
    fn igual_ao_node() {
        let vetores: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/vetores_validacao_denuncia.json"
        )))
        .expect("vetores");
        let opcao = |v: &serde_json::Value| v.as_str().map(str::to_owned);
        let mut erros = Vec::new();
        for caso in vetores.as_array().expect("lista") {
            let t = caso["t"].as_str().expect("texto");
            let pares = [
                ("risada", validar_risada_spam(t, "Motivo")),
                ("proibido", validar_conteudo_proibido(t, "Motivo")),
                ("motivo", validar_motivo(t)),
                ("tamanho", validar_motivo_tamanho(t)),
                ("provas", validar_provas_links(t, 817_924_556_358_156_360)),
            ];
            for (campo, rust) in pares {
                let node = opcao(&caso[campo]);
                if rust != node {
                    erros.push(format!("{t:?} {campo}: node={node:?} rust={rust:?}"));
                }
            }
        }
        assert!(erros.is_empty(), "{}", erros.join("\n"));
    }
}
