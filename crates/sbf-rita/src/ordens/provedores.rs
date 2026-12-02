//! Os provedores das ordens (spec 18, D16): a API da Anthropic (Sonnet) primeiro; com erro,
//! limite (429) ou tempo esgotado, a mesma ordem segue pelo OpenRouter.
//!
//! A configuração é **separada** da Rita da janela: um rótulo próprio no Chaveiro
//! (`ia:rita-ordens-config`, só os modelos). As chaves são as de sempre (`ia:rita/anthropic` e
//! `ia:openrouter`); nada é guardado fora do Chaveiro e nenhuma chave passa por aqui.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use sbf_chaveiro::{Chaveiro, Segredo};
use sbf_ia::{ErroDeIa, ProvedorDeConversa};
use serde::{Deserialize, Serialize};

use crate::provedores::{
    GuardaDeProvedores, ProvedorConfigurado, ProvedorDaRita, TipoDeProvedor, construir,
};

/// O rótulo (sem o prefixo `ia:`) da configuração das ordens no Chaveiro.
pub const ROTULO_DA_CONFIGURACAO: &str = "rita-ordens-config";

/// O modelo padrão da API da Anthropic.
pub const MODELO_ANTHROPIC_PADRAO: &str = "claude-sonnet-5-5";
/// O modelo padrão do OpenRouter (configurável).
pub const MODELO_OPENROUTER_PADRAO: &str = "anthropic/claude-sonnet-4.5";

/// Os modelos de cada provedor das ordens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguracaoDasOrdens {
    pub anthropic_modelo: String,
    pub openrouter_modelo: String,
}

impl Default for ConfiguracaoDasOrdens {
    fn default() -> Self {
        Self {
            anthropic_modelo: MODELO_ANTHROPIC_PADRAO.to_owned(),
            openrouter_modelo: MODELO_OPENROUTER_PADRAO.to_owned(),
        }
    }
}

impl ConfiguracaoDasOrdens {
    /// Lê do Chaveiro; sem configuração (ou ilegível), os padrões.
    #[must_use]
    pub fn ler(c: &Chaveiro) -> Self {
        c.chave_de_ia(ROTULO_DA_CONFIGURACAO)
            .ok()
            .and_then(|s| serde_json::from_str(s.expor()).ok())
            .unwrap_or_default()
    }

    /// Grava no Chaveiro.
    ///
    /// # Errors
    /// Modelo vazio ou falha do Chaveiro (texto para a tela, nunca a chave).
    pub fn gravar(&self, c: &Chaveiro) -> Result<(), String> {
        if self.anthropic_modelo.trim().is_empty() || self.openrouter_modelo.trim().is_empty() {
            return Err("falta o modelo".to_owned());
        }
        let json = serde_json::to_string(self)
            .map_err(|_| "não deu para montar a configuração".to_owned())?;
        c.guardar_chave_de_ia(ROTULO_DA_CONFIGURACAO, Segredo::novo(json))
            .map_err(|e| e.to_string())
    }
}

/// A cadeia de provedores de uma ordem: o primeiro, e a reserva para quando ele falha.
#[derive(Clone)]
pub struct CadeiaDeProvedores {
    elos: Vec<Arc<dyn ProvedorDeConversa>>,
    cancelar: Arc<AtomicBool>,
}

impl std::fmt::Debug for CadeiaDeProvedores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CadeiaDeProvedores")
            .field("elos", &self.elos.len())
            .finish_non_exhaustive()
    }
}

impl CadeiaDeProvedores {
    /// `primario` e, se houver, a `reserva`.
    #[must_use]
    pub fn nova(
        primario: Arc<dyn ProvedorDeConversa>,
        reserva: Option<Arc<dyn ProvedorDeConversa>>,
    ) -> Self {
        let mut elos = vec![primario];
        elos.extend(reserva);
        Self {
            elos,
            cancelar: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Anthropic (Sonnet) e OpenRouter, com as chaves do Chaveiro. Quem não tem chave fica de
    /// fora; sem nenhuma, não há cadeia.
    ///
    /// # Errors
    /// [`ErroDeIa::Indisponivel`] se nenhum dos dois tem chave.
    pub fn do_chaveiro(
        guarda: &Arc<dyn GuardaDeProvedores>,
        config: &ConfiguracaoDasOrdens,
    ) -> Result<Self, ErroDeIa> {
        let mut elos: Vec<Arc<dyn ProvedorDeConversa>> = Vec::new();
        for (tipo, modelo) in [
            (TipoDeProvedor::Anthropic, &config.anthropic_modelo),
            (TipoDeProvedor::OpenRouter, &config.openrouter_modelo),
        ] {
            let mut p = ProvedorConfigurado::padrao_do_tipo(tipo);
            p.modelo.clone_from(modelo);
            if !guarda.tem_chave(p.id_da_chave()) {
                continue;
            }
            if let ProvedorDaRita::Conversa(c) = construir(&p, guarda, Path::new("sbf"))? {
                elos.push(c);
            }
        }
        if elos.is_empty() {
            return Err(ErroDeIa::Indisponivel(
                "nenhuma chave de provedor guardada no Chaveiro (Anthropic ou OpenRouter)"
                    .to_owned(),
            ));
        }
        Ok(Self {
            elos,
            cancelar: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(crate) fn elos(&self) -> &[Arc<dyn ProvedorDeConversa>] {
        &self.elos
    }

    pub(crate) fn cancelar(&self) -> &AtomicBool {
        &self.cancelar
    }

    /// O sinal que interrompe a ordem em andamento (o botão Parar do Hub).
    #[must_use]
    pub fn interruptor(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelar)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::provedores::GuardaEmMemoria;

    fn chaveiro() -> (tempfile::TempDir, Chaveiro) {
        let pasta = tempfile::tempdir().expect("pasta");
        let c = Chaveiro::abrir_com_chaveiro(
            pasta.path(),
            Arc::new(bancada_segredos::testes::ChaveiroEmMemoria::novo()),
            bancada_segredos::ParametrosDeDerivacao::rapidos_para_testes(),
        )
        .expect("chaveiro");
        (pasta, c)
    }

    #[test]
    fn o_padrao_e_o_sonnet_da_anthropic() {
        let c = ConfiguracaoDasOrdens::default();
        assert_eq!(c.anthropic_modelo, "claude-sonnet-5-5");
        assert!(!c.openrouter_modelo.is_empty());
    }

    #[test]
    fn a_configuracao_das_ordens_fica_num_rotulo_proprio_do_chaveiro() {
        let (_p, c) = chaveiro();
        assert_eq!(
            ConfiguracaoDasOrdens::ler(&c),
            ConfiguracaoDasOrdens::default()
        );
        let nova = ConfiguracaoDasOrdens {
            anthropic_modelo: "claude-sonnet-9".into(),
            openrouter_modelo: "anthropic/outro".into(),
        };
        nova.gravar(&c).expect("gravar");
        assert_eq!(ConfiguracaoDasOrdens::ler(&c), nova);
        assert!(c.tem_chave_de_ia("rita-ordens-config"));
        // A da Rita da janela não foi tocada.
        assert!(!c.tem_chave_de_ia("rita-config"));
        let vazio = ConfiguracaoDasOrdens {
            anthropic_modelo: " ".into(),
            ..ConfiguracaoDasOrdens::default()
        };
        assert!(vazio.gravar(&c).is_err());
    }

    #[test]
    fn a_cadeia_so_tem_os_provedores_com_chave_e_anthropic_vem_primeiro() {
        let guarda = Arc::new(GuardaEmMemoria::default());
        let dyn_guarda: Arc<dyn GuardaDeProvedores> = guarda.clone();
        let config = ConfiguracaoDasOrdens::default();
        assert!(CadeiaDeProvedores::do_chaveiro(&dyn_guarda, &config).is_err());

        guarda
            .guardar_chave("openrouter", Segredo::novo("sk-or-ficticia"))
            .expect("guardar");
        let so_openrouter = CadeiaDeProvedores::do_chaveiro(&dyn_guarda, &config).expect("cadeia");
        assert_eq!(so_openrouter.elos().len(), 1);
        assert_eq!(
            so_openrouter.elos()[0].endereco(),
            "https://openrouter.ai/api/v1"
        );

        guarda
            .guardar_chave("anthropic", Segredo::novo("sk-ant-ficticia"))
            .expect("guardar");
        let cadeia = CadeiaDeProvedores::do_chaveiro(&dyn_guarda, &config).expect("cadeia");
        assert_eq!(cadeia.elos().len(), 2);
        assert_eq!(cadeia.elos()[0].endereco(), "https://api.anthropic.com/v1");
        assert_eq!(cadeia.elos()[0].modelo(), "claude-sonnet-5-5");
        assert_eq!(cadeia.elos()[1].endereco(), "https://openrouter.ai/api/v1");
    }
}
