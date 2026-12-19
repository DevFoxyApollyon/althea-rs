//! Troca da `PONTE_CHAVE_MESTRA` pelo painel do dono (`/admin`), porta de
//! `services/ponteSamp/chaveMestra.js`. Os segredos das credenciais são decifrados com a
//! chave atual e cifrados com a nova, então as gamemodes continuam funcionando sem trocar
//! o `althea_credenciais.txt`.
//!
//! A chave nova vale na hora para o bot e a API (`althea_cifra::definir_chave_trocada`) e
//! é gravada no `.env` da pasta em que o bot roda. O `.env` do PC do dono NÃO muda: ele
//! precisa colar a chave lá antes de montar o próximo zip, senão o zip leva a chave antiga.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use althea_mongo::bson::{Bson, Document, doc};
use futures_util::TryStreamExt as _;

use crate::estado::Dados;

const NOME: &str = "PONTE_CHAVE_MESTRA";
static TROCANDO: AtomicBool = AtomicBool::new(false);

/// O que a troca fez (`{ chave, impressao, recifradas, ilegiveis, envGravado }`).
#[derive(Debug)]
pub struct Troca {
    pub chave: String,
    pub recifradas: usize,
    pub ilegiveis: usize,
    pub env_gravado: bool,
}

/// O `.env` da pasta em que o bot roda (o mesmo que o `dotenvy` leu ao ligar).
pub fn arquivo_env() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".env")
}

/// `comChave`: troca (ou cria) a linha `PONTE_CHAVE_MESTRA=valor`, mantendo o resto igual.
pub fn com_chave(texto_env: &str, valor: &str) -> String {
    let mut linhas: Vec<String> = texto_env
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_owned())
        .collect();
    let eh_a_linha = |l: &str| {
        l.trim_start()
            .strip_prefix(NOME)
            .is_some_and(|resto| resto.trim_start().starts_with('='))
    };
    if let Some(pos) = linhas.iter().position(|l| eh_a_linha(l)) {
        linhas[pos] = format!("{NOME}={valor}");
    } else {
        if linhas.last().is_some_and(String::is_empty) {
            linhas.pop();
        }
        linhas.push(format!("{NOME}={valor}"));
        linhas.push(String::new());
    }
    linhas.join("\n")
}

/// `gravarNoEnv`: escreve num temporário e troca, sem deixar o `.env` pela metade.
pub fn gravar_no_env(valor: &str, arquivo: &Path) -> std::io::Result<()> {
    let atual = std::fs::read_to_string(arquivo).unwrap_or_default();
    let temporario = arquivo.with_extension(format!("tmp-{}", std::process::id()));
    let mut opcoes = std::fs::OpenOptions::new();
    opcoes.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opcoes.mode(0o600);
    }
    {
        use std::io::Write as _;
        let mut f = opcoes.open(&temporario)?;
        f.write_all(com_chave(&atual, valor).as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&temporario, arquivo)
}

fn cifrado_de(d: &Document) -> Option<althea_cifra::Cifrado> {
    let c = d.get_document("segredoCifrado").ok()?;
    Some(althea_cifra::Cifrado {
        iv: c.get_str("iv").ok()?.to_owned(),
        tag: c.get_str("tag").ok()?.to_owned(),
        dados: c.get_str("dados").ok()?.to_owned(),
    })
}

fn em_bson(c: &althea_cifra::Cifrado) -> Document {
    doc! { "iv": &c.iv, "tag": &c.tag, "dados": &c.dados }
}

/// `trocarChaveMestra`. `Err` com o motivo para o painel.
pub async fn trocar(dados: &Dados, arquivo: &Path) -> Result<Troca, String> {
    if TROCANDO.swap(true, Ordering::SeqCst) {
        return Err("Já existe uma troca de chave em andamento.".into());
    }
    let r = trocar_sem_trava(dados, arquivo).await;
    TROCANDO.store(false, Ordering::SeqCst);
    r
}

async fn trocar_sem_trava(dados: &Dados, arquivo: &Path) -> Result<Troca, String> {
    let col = dados
        .banco
        .secundaria("ponteconexoesgm")
        .ok_or("Banco secundário indisponível.")?;
    let texto_anterior = althea_cifra::texto_da_chave_atual();
    let atual = althea_cifra::ChaveMestra::de_base64(&texto_anterior).ok();
    let nova = althea_cifra::gerar_chave();
    let chave_nova =
        althea_cifra::ChaveMestra::de_base64(&nova).map_err(|_| "Falha ao gerar a chave nova.")?;

    // Tudo é recifrado em memória antes de mexer em qualquer coisa.
    let conexoes: Vec<Document> = col
        .find(doc! {})
        .projection(doc! { "segredoCifrado": 1 })
        .await
        .map_err(|e| e.to_string())?
        .try_collect()
        .await
        .map_err(|e| e.to_string())?;
    let mut atualizacoes: Vec<(Bson, Document, Document)> = Vec::new();
    let mut ilegiveis = 0;
    for c in &conexoes {
        let segredo = atual
            .as_ref()
            .zip(cifrado_de(c))
            .and_then(|(chave, cifrado)| chave.decifrar(&cifrado).ok());
        let (Some(segredo), Some(id), Ok(original)) = (
            segredo,
            c.get("_id").cloned(),
            c.get_document("segredoCifrado"),
        ) else {
            ilegiveis += 1;
            continue;
        };
        atualizacoes.push((id, original.clone(), em_bson(&chave_nova.cifrar(&segredo))));
    }

    // A chave nova passa a valer antes do banco mudar: se o banco falhar, volta a anterior.
    let anterior_trocada = (!texto_anterior.is_empty()).then(|| texto_anterior.clone());
    althea_cifra::definir_chave_trocada(Some(nova.clone()));
    let env_gravado = gravar_no_env(&nova, arquivo).is_ok();
    let mut feitas: Vec<(Bson, Document)> = Vec::new();
    for (id, original, novo) in &atualizacoes {
        let r = col
            .update_one(
                doc! { "_id": id.clone() },
                doc! { "$set": { "segredoCifrado": novo } },
            )
            .await;
        if let Err(erro) = r {
            // Desfaz: quem já foi recifrado volta ao segredo antigo, e a chave anterior volta.
            for (id, original) in &feitas {
                let _ = col
                    .update_one(
                        doc! { "_id": id.clone() },
                        doc! { "$set": { "segredoCifrado": original } },
                    )
                    .await;
            }
            althea_cifra::definir_chave_trocada(anterior_trocada.clone());
            if env_gravado {
                let _ = gravar_no_env(&texto_anterior, arquivo);
            }
            return Err(erro.to_string());
        }
        feitas.push((id.clone(), original.clone()));
    }
    Ok(Troca {
        chave: nova,
        recifradas: atualizacoes.len(),
        ilegiveis,
        env_gravado,
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn linha_do_env() {
        assert_eq!(
            com_chave("A=1\nPONTE_CHAVE_MESTRA=velha\nB=2", "nova"),
            "A=1\nPONTE_CHAVE_MESTRA=nova\nB=2"
        );
        assert_eq!(
            com_chave("A=1\r\n PONTE_CHAVE_MESTRA = x\r\n", "n"),
            "A=1\nPONTE_CHAVE_MESTRA=n\n"
        );
        assert_eq!(com_chave("A=1\n", "n"), "A=1\nPONTE_CHAVE_MESTRA=n\n");
        assert_eq!(com_chave("", "n"), "PONTE_CHAVE_MESTRA=n\n");
        assert_eq!(
            com_chave("PONTE_CHAVE_MESTRA_X=1", "n"),
            "PONTE_CHAVE_MESTRA_X=1\nPONTE_CHAVE_MESTRA=n\n"
        );
    }

    #[tokio::test]
    async fn troca_recifra_e_grava() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_chave_p?"),
            Some(&uri.replace("/?", "/althea_chave_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        let col = dados.banco.secundaria("ponteconexoesgm").expect("sec");
        col.drop().await.ok();
        let velha = althea_cifra::gerar_chave();
        althea_cifra::definir_chave_trocada(Some(velha.clone()));
        let chave_velha = althea_cifra::ChaveMestra::de_base64(&velha).expect("chave");
        col.insert_one(doc! { "segredoCifrado": em_bson(&chave_velha.cifrar("segredo-1")) })
            .await
            .expect("grava");
        col.insert_one(doc! { "segredoCifrado": { "iv": "x", "tag": "y", "dados": "z" } })
            .await
            .expect("grava");
        let pasta = std::env::temp_dir().join(format!("althea-chave-{}", std::process::id()));
        std::fs::create_dir_all(&pasta).expect("pasta");
        let env = pasta.join(".env");
        std::fs::write(&env, "A=1\nPONTE_CHAVE_MESTRA=velha\n").expect("env");

        let t = trocar(&dados, &env).await.expect("troca");
        assert_eq!((t.recifradas, t.ilegiveis, t.env_gravado), (1, 1, true));
        assert_eq!(althea_cifra::texto_da_chave_atual(), t.chave);
        assert_eq!(
            std::fs::read_to_string(&env).expect("lê"),
            format!("A=1\nPONTE_CHAVE_MESTRA={}\n", t.chave)
        );
        let nova = althea_cifra::ChaveMestra::de_base64(&t.chave).expect("nova");
        let d = col
            .find_one(doc! { "segredoCifrado.iv": { "$ne": "x" } })
            .await
            .expect("lê")
            .expect("tem");
        assert_eq!(
            nova.decifrar(&cifrado_de(&d).expect("cifrado"))
                .expect("decifra"),
            "segredo-1"
        );
        althea_cifra::definir_chave_trocada(None);
        col.drop().await.ok();
        std::fs::remove_dir_all(&pasta).ok();
    }
}
