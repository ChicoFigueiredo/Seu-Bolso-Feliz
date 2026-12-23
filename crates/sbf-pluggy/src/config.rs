//! `pluggy.json`, na pasta de dados do app: os ids das conexões (`itens`) e, se quiser, os
//! nomes do titular (`titular`, expressões regulares sobre o nome em maiúsculas e sem acento,
//! para os apelidos que o banco não informa como dono da conta).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Erro, Resultado, bruto};

/// O nome do arquivo.
pub const ARQUIVO: &str = "pluggy.json";

/// A configuração.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub itens: Vec<String>,
    pub titular: Vec<String>,
}

impl Config {
    /// Lê `pasta/pluggy.json`. Sem o arquivo, semeia os itens do `contas.jsonl` mais recente
    /// do cofre e grava (só se achar algum).
    ///
    /// # Errors
    /// Arquivo ilegível, ou disco.
    pub fn carregar_ou_semear(pasta: &Path, cofre: &Path) -> Resultado<Self> {
        Self::carregar(pasta, cofre, true)
    }

    /// Como [`Config::carregar_ou_semear`], gravando a semente só se `gravar`.
    ///
    /// # Errors
    /// Arquivo ilegível, ou disco.
    pub fn carregar(pasta: &Path, cofre: &Path, gravar: bool) -> Resultado<Self> {
        let arquivo = pasta.join(ARQUIVO);
        match std::fs::read_to_string(&arquivo) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|_| Erro::Configuracao("pluggy.json não é válido".to_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Self {
                    itens: itens_do_cofre(cofre),
                    titular: Vec::new(),
                };
                if gravar && !c.itens.is_empty() {
                    std::fs::create_dir_all(pasta)?;
                    let texto = serde_json::to_vec_pretty(&c)
                        .map_err(|_| Erro::Configuracao("pluggy.json".to_owned()))?;
                    bruto::escrever(&arquivo, &texto)?;
                }
                Ok(c)
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// Os `itemId` do bruto mais recente do cofre.
fn itens_do_cofre(cofre: &Path) -> Vec<String> {
    let Some(contas) = bruto::contas_mais_recentes(cofre) else {
        return Vec::new();
    };
    let mut itens: Vec<String> = contas
        .iter()
        .filter_map(|c| c.get("itemId").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    itens.sort_unstable();
    itens.dedup();
    itens
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn semeia_do_bruto_mais_recente_e_depois_o_arquivo_manda() {
        let d = tempfile::tempdir().expect("pasta");
        let (cofre, pasta) = (d.path().join("cofre"), d.path().join("dados"));
        assert!(
            Config::carregar_ou_semear(&pasta, &cofre)
                .expect("vazio")
                .itens
                .is_empty()
        );
        assert!(!pasta.join(ARQUIVO).exists(), "sem itens não grava");
        for (data, item) in [("2026-01-01", "velho"), ("2026-02-01", "novo")] {
            let p = cofre.join(format!("entrada/pluggy/bruto-{data}"));
            std::fs::create_dir_all(&p).expect("pasta");
            let linha = format!(r#"{{"id":"a","itemId":"{item}"}}"#);
            std::fs::write(p.join("contas.jsonl"), format!("{linha}\n{linha}")).expect("contas");
        }
        let c = Config::carregar_ou_semear(&pasta, &cofre).expect("semear");
        assert_eq!(c.itens, ["novo"]);
        std::fs::write(pasta.join(ARQUIVO), r#"{"itens":["outro"]}"#).expect("editar");
        let c = Config::carregar_ou_semear(&pasta, &cofre).expect("ler");
        assert_eq!(c.itens, ["outro"]);
    }
}
