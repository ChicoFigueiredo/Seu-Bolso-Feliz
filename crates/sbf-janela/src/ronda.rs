//! A porta da ronda dos vigias (spec 19 §4): o resumo da última rodada, que o worker grava
//! fora do planejamento, e o pedido de coleta. O binário liga a real; aqui fica a fictícia.

use std::path::PathBuf;

use sbf_planejamento::Data;
use sbf_worker::estado::EstadoDoWorker;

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

    /// Muda a cada rodada, tenha ela achado algo ou não: a janela relê as luzes e as
    /// perguntas quando muda.
    fn rodada(&self) -> Option<u64> {
        None
    }

    /// Pede a coleta das fontes agora.
    ///
    /// # Errors
    /// O motivo, sem conteúdo.
    fn pedir_coleta(&self) -> Result<(), String>;
}

/// A frase quando não há quem colete.
pub const WORKER_PARADO: &str = "O worker está parado, então nada foi coletado. \
     Ligue com `sbf worker instalar --inventario <cofre>`.";

/// A ronda do worker desta máquina: `worker-estado.json` na pasta de dados.
#[derive(Debug, Clone)]
pub struct RondaDoWorker {
    pub pasta: PathBuf,
}

impl RondaDosVigias for RondaDoWorker {
    fn ultima(&self) -> Option<ResumoDaRonda> {
        let vigias = sbf_worker::estado::vigias(&self.pasta)?;
        let quando = i64::try_from(vigias.achou_em?).ok()?;
        Some(ResumoDaRonda {
            quando: Data::de_instante_em_sao_paulo(quando),
            achados: vigias.compromissos,
        })
    }

    fn rodada(&self) -> Option<u64> {
        sbf_worker::estado::vigias(&self.pasta).map(|v| v.quando)
    }

    fn pedir_coleta(&self) -> Result<(), String> {
        let vivo = EstadoDoWorker::ler(&self.pasta.join("worker-estado.json"))
            .is_some_and(|e| e.rodando(sbf_worker::estado::agora()));
        if !vivo {
            return Err(WORKER_PARADO.to_owned());
        }
        sbf_worker::estado::pedir_coleta(&self.pasta).map_err(|e| e.to_string())
    }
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

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_worker::estado::EstadoDosVigias;

    fn gravar(pasta: &std::path::Path, pid: u32, vigias: EstadoDosVigias) {
        let mut e = EstadoDoWorker {
            pid,
            vigias: Some(vigias),
            ..Default::default()
        };
        e.gravar(&pasta.join("worker-estado.json")).expect("estado");
    }

    #[test]
    fn sem_worker_vivo_o_coletar_diz_o_que_fazer() {
        let dir = tempfile::tempdir().expect("pasta");
        let ronda = RondaDoWorker {
            pasta: dir.path().to_owned(),
        };
        assert_eq!(ronda.pedir_coleta(), Err(WORKER_PARADO.to_owned()));
        assert!(!dir.path().join("coletar-agora").exists());
        gravar(dir.path(), std::process::id(), EstadoDosVigias::default());
        assert_eq!(ronda.pedir_coleta(), Ok(()));
        assert!(dir.path().join("coletar-agora").exists());
    }

    #[test]
    fn a_frase_vem_da_ultima_rodada_que_achou_algo() {
        let dir = tempfile::tempdir().expect("pasta");
        let ronda = RondaDoWorker {
            pasta: dir.path().to_owned(),
        };
        assert_eq!((ronda.ultima(), ronda.rodada()), (None, None));
        gravar(
            dir.path(),
            1,
            EstadoDosVigias {
                quando: 1_800_000_500,
                achou_em: Some(1_800_000_000),
                compromissos: vec!["Água".into()],
                ..Default::default()
            },
        );
        let r = ronda.ultima().expect("resumo");
        assert_eq!(r.achados, ["Água"]);
        assert_eq!(r.quando, Data::de_instante_em_sao_paulo(1_800_000_000));
        assert_eq!(ronda.rodada(), Some(1_800_000_500));
    }
}
