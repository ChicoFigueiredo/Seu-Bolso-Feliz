//! Os vigias ligados ao mundo real (spec 19 §3): as fontes que o planejamento olha.

use std::path::{Path, PathBuf};

use sbf_planejamento::{ColetaDaFonte, FonteDeColetas, PlanejamentoSqlite};
use sbf_reconhecimento::documentos_achados::DocumentosDoCofre;

/// Até quando cada fonte trouxe dado, do `worker-estado.json` da pasta de dados. A conta da
/// Pluggy (`pluggy:<nome>`) é a conta do extrato, com o mesmo nome do `conta_provavel`.
struct Coletas {
    pasta: PathBuf,
}

impl FonteDeColetas for Coletas {
    fn coletas(&self) -> Vec<ColetaDaFonte> {
        sbf_worker::estado::fontes(&self.pasta)
            .into_iter()
            .map(|(fonte, f)| ColetaDaFonte {
                conta_do_extrato: fonte.strip_prefix("pluggy:").map(str::to_owned),
                fonte,
                dado_ate: f.dado_ate,
                erro: f.ultimo_erro,
            })
            .collect()
    }
}

/// O planejamento do cofre com o que os vigias e as luzes olham: o extrato, os documentos e,
/// fora do cofre, o estado das coletas.
pub fn ligar_fontes(s: PlanejamentoSqlite, cofre: &Path) -> PlanejamentoSqlite {
    let s = s
        .com_movimentos(crate::mcp::movimentos_do_cofre(cofre))
        .com_documentos(Box::new(DocumentosDoCofre::novo(cofre)));
    match crate::worker::pasta_de_dados(cofre) {
        Ok(pasta) => s.com_coletas(Box::new(Coletas { pasta })),
        Err(_) => s,
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn a_conta_da_pluggy_vem_do_id_da_fonte() {
        let pasta = tempfile::tempdir().expect("pasta");
        std::fs::write(
            pasta.path().join("worker-estado.json"),
            r#"{"fontes":{"pluggy":{"dado_ate":10},
                "pluggy:BANCO EXEMPLO Poupança · 0001-2":{"dado_ate":20},
                "telegram":{"ultimo_erro":"externo"}}}"#,
        )
        .expect("gravar");
        let coletas = Coletas {
            pasta: pasta.path().to_owned(),
        }
        .coletas();
        let da = |id: &str| coletas.iter().find(|c| c.fonte == id).expect("fonte");
        assert_eq!(da("pluggy").conta_do_extrato, None);
        let conta = da("pluggy:BANCO EXEMPLO Poupança · 0001-2");
        assert_eq!(
            conta.conta_do_extrato.as_deref(),
            Some("BANCO EXEMPLO Poupança · 0001-2")
        );
        assert_eq!(conta.dado_ate, Some(20));
        assert_eq!(da("telegram").erro.as_deref(), Some("externo"));
    }
}
