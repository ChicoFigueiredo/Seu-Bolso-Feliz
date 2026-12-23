//! A porta da ronda dos vigias (spec 19 §4): o resumo da última rodada, que o worker grava
//! fora do planejamento, e o pedido de coleta. O binário liga a real; aqui fica a fictícia.

use sbf_planejamento::Data;

/// O que a última rodada dos vigias achou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumoDaRonda {
    /// O dia da rodada.
    pub quando: Data,
    /// Os nomes dos compromissos cujo pagamento foi achado.
    pub achados: Vec<String>,
}

/// O que a janela pede a quem coleta as fontes.
pub trait RondaDosVigias: std::fmt::Debug + Send {
    /// O resumo da última rodada; `None` quando nunca houve.
    fn ultima(&self) -> Option<ResumoDaRonda>;

    /// Pede a coleta das fontes agora.
    ///
    /// # Errors
    /// O motivo, sem conteúdo.
    fn pedir_coleta(&self) -> Result<(), String>;
}

/// A ronda da demonstração: devolve o que lhe deram e aceita o pedido sem fazer nada.
#[derive(Debug, Clone, Default)]
pub struct RondaFicticia(pub Option<ResumoDaRonda>);

impl RondaFicticia {
    /// A do protótipo: ontem os vigias acharam duas assinaturas.
    pub fn de_demonstracao(hoje: Data) -> Self {
        Self(Some(ResumoDaRonda {
            quando: hoje.somar_dias(-1),
            achados: vec!["Música".to_owned(), "Filmes".to_owned()],
        }))
    }
}

impl RondaDosVigias for RondaFicticia {
    fn ultima(&self) -> Option<ResumoDaRonda> {
        self.0.clone()
    }

    fn pedir_coleta(&self) -> Result<(), String> {
        Ok(())
    }
}
