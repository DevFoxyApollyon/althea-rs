//! Cifra dos segredos da ponte (AES-256-GCM), compatível com `services/ponteSamp/cifra.js`:
//! IV de 12 bytes, tag de 16 bytes guardada à parte, os três campos em base64 padrão.
//! A chave é a `PONTE_CHAVE_MESTRA`: base64 de 32 bytes.

use aes_gcm::{
    Aes256Gcm, Key, Nonce, Tag,
    aead::{AeadInOut, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};

const TAMANHO_IV: usize = 12;
const TAMANHO_TAG: usize = 16;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ErroCifra {
    #[error("PONTE_CHAVE_MESTRA ausente ou inválida (base64 de 32 bytes)")]
    Chave,
    #[error("segredo cifrado malformado")]
    Formato,
    /// Conteúdo, IV ou tag alterados, ou chave errada.
    #[error("segredo cifrado não confere")]
    Autenticacao,
}

/// Segredo cifrado, como fica no banco (`segredoCifrado` em `ponteconexoesgm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cifrado {
    pub iv: String,
    pub tag: String,
    pub dados: String,
}

/// Chave mestra já validada.
#[derive(Clone)]
pub struct ChaveMestra(Key<Aes256Gcm>);

impl std::fmt::Debug for ChaveMestra {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChaveMestra(***)")
    }
}

impl ChaveMestra {
    /// Lê o valor do `.env` (espaços nas pontas são ignorados, como no Node).
    pub fn de_base64(texto: &str) -> Result<Self, ErroCifra> {
        let bytes = STANDARD
            .decode(texto.trim())
            .map_err(|_| ErroCifra::Chave)?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| ErroCifra::Chave)?;
        Ok(Self(bytes.into()))
    }

    pub fn decifrar(&self, c: &Cifrado) -> Result<String, ErroCifra> {
        let iv: [u8; TAMANHO_IV] = decodificar(&c.iv)?
            .try_into()
            .map_err(|_| ErroCifra::Formato)?;
        let tag: [u8; TAMANHO_TAG] = decodificar(&c.tag)?
            .try_into()
            .map_err(|_| ErroCifra::Formato)?;
        let mut dados = decodificar(&c.dados)?;
        Aes256Gcm::new(&self.0)
            .decrypt_inout_detached(
                &Nonce::from(iv),
                b"",
                dados.as_mut_slice().into(),
                &Tag::from(tag),
            )
            .map_err(|_| ErroCifra::Autenticacao)?;
        String::from_utf8(dados).map_err(|_| ErroCifra::Formato)
    }

    pub fn cifrar(&self, texto: &str) -> Cifrado {
        let mut iv = [0u8; TAMANHO_IV];
        rand::fill(&mut iv);
        let mut dados = texto.as_bytes().to_vec();
        let tag = Aes256Gcm::new(&self.0)
            .encrypt_inout_detached(&Nonce::from(iv), b"", dados.as_mut_slice().into())
            .unwrap_or_else(|_| unreachable!("AES-GCM só falha com texto acima de 64 GB"));
        Cifrado {
            iv: STANDARD.encode(iv),
            tag: STANDARD.encode(tag),
            dados: STANDARD.encode(dados),
        }
    }
}

fn decodificar(campo: &str) -> Result<Vec<u8>, ErroCifra> {
    STANDARD.decode(campo).map_err(|_| ErroCifra::Formato)
}

/// Chave trocada com o bot no ar (`/admin`, troca da chave mestra): vale no lugar da
/// `PONTE_CHAVE_MESTRA` lida ao ligar, para o bot e a API do mesmo processo.
static TROCADA: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Passa a usar esta chave (base64 de 32 bytes) no processo inteiro.
pub fn definir_chave_trocada(base64: Option<String>) {
    *TROCADA
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = base64;
}

/// A chave trocada no processo, se houve troca.
pub fn chave_trocada() -> Option<ChaveMestra> {
    let t = TROCADA
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()?;
    ChaveMestra::de_base64(&t).ok()
}

/// O texto da chave em uso: a trocada ou a `PONTE_CHAVE_MESTRA` do ambiente.
pub fn texto_da_chave_atual() -> String {
    TROCADA
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .or_else(|| std::env::var("PONTE_CHAVE_MESTRA").ok())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// `gerarChaveMestra`: 32 bytes aleatórios em base64.
pub fn gerar_chave() -> String {
    let mut b = [0u8; 32];
    rand::fill(&mut b);
    STANDARD.encode(b)
}

#[cfg(test)]
mod testes {
    use super::*;

    const CHAVE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    #[test]
    fn ida_e_volta() {
        let chave = ChaveMestra::de_base64(CHAVE).expect("chave");
        let c = chave.cifrar("segredo é segredo");
        assert_eq!(chave.decifrar(&c), Ok("segredo é segredo".to_owned()));
    }

    #[test]
    fn chave_invalida() {
        assert!(ChaveMestra::de_base64("").is_err());
        assert!(ChaveMestra::de_base64("AAEC").is_err());
        assert!(ChaveMestra::de_base64("não é base64").is_err());
    }

    #[test]
    fn adulterado_nao_abre() {
        let chave = ChaveMestra::de_base64(CHAVE).expect("chave");
        let mut c = chave.cifrar("abc");
        c.dados = STANDARD.encode(b"abd");
        assert_eq!(chave.decifrar(&c), Err(ErroCifra::Autenticacao));
        let outra =
            ChaveMestra::de_base64("HwAeAR0CHAMbBBoFGQYYBxcIFgkVChQLEwwSDREOEA8=").expect("outra");
        assert_eq!(
            outra.decifrar(&chave.cifrar("x")),
            Err(ErroCifra::Autenticacao)
        );
    }

    #[test]
    fn debug_nao_mostra_a_chave() {
        let chave = ChaveMestra::de_base64(CHAVE).expect("chave");
        assert_eq!(format!("{chave:?}"), "ChaveMestra(***)");
    }
}

/// Gera o `cifradoRust` de `fixtures/vetores_cifra.json` (rodar só ao trocar o vetor):
/// `cargo test -p althea-cifra -- --ignored --nocapture gerar_vetor`
#[cfg(test)]
mod gerar {
    use super::*;

    #[test]
    #[ignore = "só gera o vetor"]
    fn gerar_vetor() {
        let chave =
            ChaveMestra::de_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").expect("chave");
        let c = chave.cifrar("a3f1c9e2b7d84f60a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718");
        println!(
            "{{\"iv\":\"{}\",\"tag\":\"{}\",\"dados\":\"{}\"}}",
            c.iv, c.tag, c.dados
        );
    }
}
