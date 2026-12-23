//! O `clientId` e o `clientSecret` da Pluggy: chaveiro primeiro (`pluggy/app/client_id` e
//! `pluggy/app/client_secret`), depois o ambiente. Nunca em argumento, log ou erro.

use sbf_chaveiro::{Chaveiro, Segredo};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::{Erro, Resultado};

/// O nome do id no chaveiro.
pub const ROTULO_DO_ID: &str = "pluggy/app/client_id";
/// O nome do secret no chaveiro.
pub const ROTULO_DO_SEGREDO: &str = "pluggy/app/client_secret";
/// A variável do id.
pub const VARIAVEL_DO_ID: &str = "PLUGGY_CLIENT_ID";
/// A variável do secret.
pub const VARIAVEL_DO_SEGREDO: &str = "PLUGGY_CLIENT_SECRET";

/// As credenciais do aplicativo.
#[derive(Clone)]
pub struct Credenciais {
    pub client_id: Zeroizing<String>,
    pub client_secret: Zeroizing<String>,
}

impl std::fmt::Debug for Credenciais {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credenciais").finish_non_exhaustive()
    }
}

impl Credenciais {
    #[must_use]
    pub fn novas(client_id: &str, client_secret: &str) -> Self {
        Self {
            client_id: Zeroizing::new(client_id.trim().to_owned()),
            client_secret: Zeroizing::new(client_secret.trim().to_owned()),
        }
    }

    fn completas(self) -> Option<Self> {
        (!self.client_id.is_empty() && !self.client_secret.is_empty()).then_some(self)
    }

    /// Do chaveiro e, na falta, de `variavel`.
    ///
    /// # Errors
    /// [`Erro::SemCredenciais`].
    pub fn resolver(
        chaveiro: Option<&Chaveiro>,
        variavel: &dyn Fn(&str) -> Option<String>,
    ) -> Resultado<Self> {
        let do_chaveiro = chaveiro.and_then(|c| {
            let ler = |nome: &str| {
                c.tem_segredo_de_conexao(nome)
                    .then(|| c.segredo_de_conexao(nome).ok())
                    .flatten()
            };
            Self::novas(ler(ROTULO_DO_ID)?.expor(), ler(ROTULO_DO_SEGREDO)?.expor()).completas()
        });
        do_chaveiro
            .or_else(|| {
                Self::novas(&variavel(VARIAVEL_DO_ID)?, &variavel(VARIAVEL_DO_SEGREDO)?).completas()
            })
            .ok_or(Erro::SemCredenciais)
    }

    /// Guarda no chaveiro.
    ///
    /// # Errors
    /// Chaveiro que não grava, ou campo vazio.
    pub fn guardar(&self, chaveiro: &Chaveiro) -> Resultado<()> {
        if self.clone().completas().is_none() {
            return Err(Erro::SemCredenciais);
        }
        for (nome, valor) in [
            (ROTULO_DO_ID, &self.client_id),
            (ROTULO_DO_SEGREDO, &self.client_secret),
        ] {
            chaveiro
                .guardar_segredo_de_conexao(nome, Segredo::novo(valor.as_str()))
                .map_err(|e| Erro::Configuracao(format!("chaveiro: {e}")))?;
        }
        Ok(())
    }

    /// Uma impressão das credenciais: muda quando elas mudam, e não as revela.
    #[must_use]
    pub fn marca(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.client_id.as_bytes());
        h.update([0]);
        h.update(self.client_secret.as_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[cfg(test)]
mod testes {
    use std::sync::Arc;

    use bancada_segredos::ParametrosDeDerivacao;
    use bancada_segredos::testes::ChaveiroEmMemoria;

    use super::*;

    #[test]
    fn chaveiro_vence_o_ambiente_e_sem_nada_e_erro() {
        let d = tempfile::tempdir().expect("pasta");
        let c = Chaveiro::abrir_com_chaveiro(
            d.path(),
            Arc::new(ChaveiroEmMemoria::novo()),
            ParametrosDeDerivacao::rapidos_para_testes(),
        )
        .expect("chaveiro");
        let ambiente = |n: &str| Some(format!("do-ambiente-{n}"));
        let nada = |_: &str| None;
        assert!(matches!(
            Credenciais::resolver(Some(&c), &nada),
            Err(Erro::SemCredenciais)
        ));
        let r = Credenciais::resolver(Some(&c), &ambiente).expect("ambiente");
        assert!(r.client_id.ends_with(VARIAVEL_DO_ID));
        Credenciais::novas("id-um", "segredo-um")
            .guardar(&c)
            .expect("guardar");
        let r = Credenciais::resolver(Some(&c), &ambiente).expect("chaveiro");
        assert_eq!(
            (r.client_id.as_str(), r.client_secret.as_str()),
            ("id-um", "segredo-um")
        );
        assert_ne!(
            r.marca(),
            Credenciais::novas("id-um", "segredo-dois").marca()
        );
        assert!(!format!("{r:?}").contains("segredo"));
    }
}
