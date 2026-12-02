//! A costura entre a ponte e o cofre para o que o celular compartilha (spec 18, F3, D13). A ponte
//! baixa o arquivo, confere o tamanho e o `sha256` e entrega ao [`RecebedorDeEnvios`]; só depois
//! de ele gravar é que ela confirma ao Gateway (que então apaga o arquivo). Este crate não
//! conhece o inventário nem o planejamento: o adaptador do `sbf` os conhece.
//!
//! Privacidade (F3-CA-09): o arquivo, o texto do OCR e a nota nunca vão a log, nem em `Debug`.

use sbf_livro::Data;

/// Os tipos de arquivo que o SBF aceita num envio (D13: só imagem e PDF).
pub const MIMES_ACEITOS: [&str; 4] = ["image/jpeg", "image/png", "image/webp", "application/pdf"];

/// O mesmo `mime` como texto fixo (para o log), se for um dos aceitos.
#[must_use]
pub fn mime_aceito(mime: &str) -> Option<&'static str> {
    MIMES_ACEITOS.into_iter().find(|m| *m == mime)
}

/// O que a ponte entrega para gravar: o arquivo já conferido e o que veio junto.
#[derive(Clone)]
pub struct EnvioParaGravar<'a> {
    /// O `shareId`: a chave de idempotência (a origem do documento é `hub:<shareId>`).
    pub id: &'a str,
    /// O nome original do arquivo, sem pastas nem controles.
    pub nome: &'a str,
    /// Um dos [`MIMES_ACEITOS`].
    pub mime: &'static str,
    /// Os bytes, com tamanho e `sha256` já conferidos.
    pub bytes: &'a [u8],
    /// O `sha256` dos bytes (hexadecimal minúsculo).
    pub sha256: &'a str,
    /// O texto que o OCR do aparelho leu; `None` se veio vazio.
    pub texto_do_ocr: Option<&'a str>,
    /// Quando a foto foi tirada (EXIF), em segundos Unix; `None` se não veio ou não tem fuso.
    pub capturado_em: Option<i64>,
    /// Quando o usuário mandou, em segundos Unix (o `sharedAt`, ou "agora" se não veio).
    pub enviado_em: i64,
    /// O dia, em São Paulo, em que o usuário mandou.
    pub dia_do_envio: Data,
    /// A nota do usuário; `None` se veio vazia. Quem grava a transforma numa Ordem.
    pub nota: Option<&'a str>,
}

impl std::fmt::Debug for EnvioParaGravar<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvioParaGravar")
            .field("mime", &self.mime)
            .field("tamanho", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Por que o recebedor não gravou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErroDoRecebimento {
    /// Falha que passa (banco ocupado, disco): a ponte NÃO confirma, e o Gateway entrega o envio
    /// de novo depois do prazo.
    Transitorio,
    /// Falha que nunca vai passar: a ponte rejeita o envio com este motivo curto (o usuário o lê
    /// no celular; sem conteúdo do documento).
    Permanente(String),
}

/// Quem guarda o envio no cofre. Tem de ser **idempotente por [`EnvioParaGravar::id`]**: o
/// Gateway entrega "ao menos uma vez", e a volta de uma queda antes do `ack` repete o envio.
pub trait RecebedorDeEnvios: Send {
    /// Grava o arquivo (e, se há nota, enfileira a Ordem). Voltar `Ok` é a promessa de que o
    /// envio está guardado de forma durável: a ponte confirma e o Gateway apaga o arquivo.
    ///
    /// # Errors
    /// [`ErroDoRecebimento`].
    fn receber(&mut self, envio: &EnvioParaGravar<'_>) -> Result<(), ErroDoRecebimento>;
}
