//! O rascunho de padrão da Rita, no catálogo de regras do cofre (spec 18, F4-CA-09; ADR-021).
//!
//! Um padrão que a Rita cria **nasce rascunho**, com autor `ia` e o texto da ordem como
//! motivo. Quem ativa é o usuário, na janela: nenhuma ferramenta da ordem ativa, consolida ou
//! reverte. O CPF/CNPJ que um padrão "Pix do favorecido → compromisso" carrega vai só para o
//! catálogo local do cofre, nunca para o provedor: a definição é montada e gravada aqui
//! dentro, e o que volta ao modelo é só "rascunho criado; ative na janela".

use std::path::Path;

use sbf_reconhecimento::regras::ARQUIVO_DAS_REGRAS;
use sbf_regras::Autor;
use sbf_regras::catalogo::{Catalogo, NovaVersao};
use sbf_regras::definicao::{Definicao, normalizar};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ordens::mascara::mascarar;
use crate::ordens::sqlite::GravadorDePadroes;

/// O que o celular mostra de um rascunho criado.
pub const MENSAGEM_DO_RASCUNHO: &str = "Rascunho de padrão criado; ative na janela.";

const TAMANHO_DO_NOME: usize = 80;
const TAMANHO_DO_MOTIVO: usize = 400;

/// O catálogo de regras do cofre como [`GravadorDePadroes`].
pub struct PadroesDoCofre {
    catalogo: Catalogo,
}

impl std::fmt::Debug for PadroesDoCofre {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PadroesDoCofre").finish_non_exhaustive()
    }
}

impl PadroesDoCofre {
    /// Abre (criando, se preciso) o `regras.sqlite` da pasta do cofre.
    ///
    /// # Errors
    /// O texto do erro do catálogo.
    pub fn abrir(cofre: &Path) -> Result<Self, String> {
        Catalogo::abrir(&cofre.join(ARQUIVO_DAS_REGRAS))
            .map(Self::com_catalogo)
            .map_err(|e| e.to_string())
    }

    #[must_use]
    pub fn com_catalogo(catalogo: Catalogo) -> Self {
        Self { catalogo }
    }
}

/// `pix-da-josi`: o que sobra do nome sem acento, com hífen no lugar do resto.
fn lema(nome: &str) -> String {
    let mut saida = String::new();
    for c in normalizar(nome).chars() {
        if c.is_ascii_alphanumeric() {
            saida.push(c);
        } else if !saida.ends_with('-') {
            saida.push('-');
        }
    }
    let saida = saida.trim_matches('-');
    saida
        .chars()
        .take(32)
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

/// O id da regra: o lema do nome e seis hexadecimais da definição (o mesmo padrão não vira
/// duas regras; padrões diferentes com o mesmo nome não se atropelam). O hash não revela o
/// que há na definição além do que o cofre já guarda.
fn id_da_regra(nome: &str, definicao: &Definicao) -> String {
    let json = serde_json::to_string(definicao).unwrap_or_default();
    let hash = Sha256::digest(json.as_bytes());
    let hex: String = hash.iter().take(3).map(|b| format!("{b:02x}")).collect();
    let lema = lema(nome);
    if lema.is_empty() {
        format!("rita-padrao-{hex}")
    } else {
        format!("rita-{lema}-{hex}")
    }
}

impl GravadorDePadroes for PadroesDoCofre {
    fn gravar(
        &mut self,
        ordem_id: &str,
        nome: &str,
        motivo: &str,
        definicao: &Value,
    ) -> Result<(String, String), String> {
        let definicao: Definicao = serde_json::from_value(definicao.clone())
            .map_err(|e| format!("definição de padrão inválida: {e}"))?;
        let nome: String = nome.trim().chars().take(TAMANHO_DO_NOME).collect();
        let regra = id_da_regra(&nome, &definicao);
        let motivo: String = mascarar(motivo.trim())
            .chars()
            .take(TAMANHO_DO_MOTIVO)
            .collect();
        let versao = self
            .catalogo
            .salvar_rascunho(NovaVersao {
                regra,
                nome: if nome.is_empty() {
                    "Padrão da Rita".to_owned()
                } else {
                    nome
                },
                definicao,
                script: None,
                autor: Autor::Ia,
                motivo: format!("Rita, ordem {ordem_id}: {motivo}"),
            })
            .map_err(|e| e.to_string())?;
        Ok((versao.regra, MENSAGEM_DO_RASCUNHO.to_owned()))
    }
}
