//! Um [`PlanoDoHub`] em memória, para os testes da ponte e do adaptador. Faz o que o plano real
//! promete nas costuras: revisão que muda, id de ação idempotente, recusa de conciliada, valor
//! e data inválidos. Os dados são fictícios.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use sha2::{Digest, Sha256};

use sbf_livro::Data;

use crate::plano::{
    AcaoDeDesfazer, AcaoDeInformar, ErroDoPlano, EstadoDaLinha, LinhaDoHub, MotivoDaRecusa,
    PagamentoDoHub, PlanoDoHub, ResultadoDaAcao, VisaoDoCiclo,
};

/// A revisão de uma linha: hash do previsto, vencimento, estado, soma informada e conciliado.
#[must_use]
pub fn revisao_de(l: &LinhaDoHub) -> String {
    let texto = format!(
        "{:?}|{}|{:?}|{}|{}",
        l.previsto, l.vencimento, l.estado, l.informado, l.conciliado
    );
    let h = Sha256::digest(texto.as_bytes());
    h.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Uma linha de teste sem pagamentos.
#[must_use]
pub fn linha_de_teste(id: &str, nome: &str, vencimento: Data, previsto: i64) -> LinhaDoHub {
    let mut l = LinhaDoHub {
        id: id.to_owned(),
        nome: nome.to_owned(),
        vencimento,
        previsto: Some(previsto),
        informado: 0,
        conciliado: 0,
        falta: previsto,
        a_conferir: 0,
        estado: EstadoDaLinha::Prevista,
        centro: None,
        sem_valor_confirmado: false,
        revisao: String::new(),
        pagamentos: Vec::new(),
        provas: Vec::new(),
    };
    l.revisao = revisao_de(&l);
    l
}

#[derive(Debug)]
struct Interno {
    hoje: Data,
    inicio: Data,
    fim: Data,
    linhas: Vec<LinhaDoHub>,
    atrasadas: Vec<LinhaDoHub>,
    aplicadas: HashMap<String, ResultadoDaAcao>,
    efeitos: usize,
    indisponivel: bool,
    proximo_pagamento: u32,
}

/// O plano falso. É um identificador compartilhado: clonar dá outra mão no mesmo plano, para o
/// teste inspecionar depois de entregar uma cópia à ponte.
#[derive(Debug, Clone)]
pub struct PlanoFalso(Arc<Mutex<Interno>>);

impl PlanoFalso {
    /// Um plano no ciclo `inicio..=fim`, com o "hoje" que `informar_pagamento` usa para recusar
    /// data futura.
    #[must_use]
    pub fn novo(
        hoje: Data,
        inicio: Data,
        fim: Data,
        linhas: Vec<LinhaDoHub>,
        atrasadas: Vec<LinhaDoHub>,
    ) -> Self {
        Self(Arc::new(Mutex::new(Interno {
            hoje,
            inicio,
            fim,
            linhas,
            atrasadas,
            aplicadas: HashMap::new(),
            efeitos: 0,
            indisponivel: false,
            proximo_pagamento: 1,
        })))
    }

    fn dentro(&self) -> MutexGuard<'_, Interno> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Quantas alterações de fato foram aplicadas (ids repetidos não contam).
    #[must_use]
    pub fn efeitos(&self) -> usize {
        self.dentro().efeitos
    }

    /// A linha `id` como está agora.
    #[must_use]
    pub fn linha(&self, id: &str) -> Option<LinhaDoHub> {
        let d = self.dentro();
        d.linhas
            .iter()
            .chain(d.atrasadas.iter())
            .find(|l| l.id == id)
            .cloned()
    }

    /// Tira a ocorrência `id` do plano (saiu do ciclo).
    pub fn remover(&self, id: &str) {
        let mut d = self.dentro();
        d.linhas.retain(|l| l.id != id);
        d.atrasadas.retain(|l| l.id != id);
    }

    /// Muda o "hoje" do plano.
    pub fn definir_hoje(&self, hoje: Data) {
        self.dentro().hoje = hoje;
    }

    /// Faz `visao` falhar (o plano "indisponível").
    pub fn definir_indisponivel(&self, indisponivel: bool) {
        self.dentro().indisponivel = indisponivel;
    }

    /// Simula o banco: soma `valor` conciliado à linha e recalcula.
    pub fn conciliar(&self, id: &str, valor: i64) {
        let mut d = self.dentro();
        if let Some(l) = achar(&mut d, id) {
            l.conciliado += valor;
            recalcular(l);
        }
    }
}

fn recalcular(l: &mut LinhaDoHub) {
    let previsto = l.previsto.unwrap_or(0);
    l.falta = (previsto - l.informado.max(l.conciliado)).max(0);
    l.a_conferir = (previsto.min(l.informado) - l.conciliado).max(0);
    l.estado = if l.conciliado > 0 && l.falta == 0 {
        EstadoDaLinha::Conciliada
    } else if l.falta == 0 && l.informado > 0 {
        EstadoDaLinha::PagoInformado
    } else if l.informado > 0 || l.conciliado > 0 {
        EstadoDaLinha::Parcial
    } else {
        l.estado
    };
    for p in &mut l.pagamentos {
        p.desfazivel = l.conciliado == 0;
    }
    l.revisao = revisao_de(l);
}

fn achar<'a>(d: &'a mut Interno, id: &str) -> Option<&'a mut LinhaDoHub> {
    let Interno {
        linhas, atrasadas, ..
    } = d;
    linhas
        .iter_mut()
        .chain(atrasadas.iter_mut())
        .find(|l| l.id == id)
}

impl PlanoDoHub for PlanoFalso {
    fn visao(&self, _hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano> {
        let d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        Ok(VisaoDoCiclo {
            inicio: d.inicio,
            fim: d.fim,
            linhas: d.linhas.clone(),
            atrasadas_de_antes: d.atrasadas.clone(),
        })
    }

    fn informar_pagamento(&mut self, a: AcaoDeInformar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = d.aplicadas.get(&a.acao_id) {
            return Ok(match r {
                ResultadoDaAcao::Aplicada { mensagem }
                | ResultadoDaAcao::JaAplicada { mensagem } => ResultadoDaAcao::JaAplicada {
                    mensagem: mensagem.clone(),
                },
                outra => outra.clone(),
            });
        }
        let hoje = d.hoje;
        let numero = d.proximo_pagamento;
        let Some(l) = achar(&mut d, &a.ocorrencia) else {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let resultado = if l.revisao != a.revisao {
            recusa(MotivoDaRecusa::OcorrenciaMudou)
        } else if a.valor <= 0 {
            recusa(MotivoDaRecusa::ValorInvalido)
        } else if a.data > hoje {
            recusa(MotivoDaRecusa::DataFutura)
        } else {
            l.pagamentos.push(PagamentoDoHub {
                id: format!("pg{numero}"),
                valor: a.valor,
                data: a.data,
                origem: "manual".to_owned(),
                desfazivel: l.conciliado == 0,
            });
            l.informado += a.valor;
            recalcular(l);
            ResultadoDaAcao::Aplicada {
                mensagem: String::new(),
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.proximo_pagamento += 1;
            d.efeitos += 1;
        }
        d.aplicadas.insert(a.acao_id, resultado.clone());
        Ok(resultado)
    }

    fn desfazer_pagamento(&mut self, a: AcaoDeDesfazer) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = d.aplicadas.get(&a.acao_id) {
            return Ok(match r {
                ResultadoDaAcao::Aplicada { mensagem }
                | ResultadoDaAcao::JaAplicada { mensagem } => ResultadoDaAcao::JaAplicada {
                    mensagem: mensagem.clone(),
                },
                outra => outra.clone(),
            });
        }
        let Some(l) = achar(&mut d, &a.ocorrencia) else {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let resultado = if l.revisao != a.revisao {
            recusa(MotivoDaRecusa::OcorrenciaMudou)
        } else if l.conciliado > 0 {
            recusa(MotivoDaRecusa::Conciliada)
        } else if let Some(i) = l.pagamentos.iter().position(|p| p.id == a.pagamento) {
            let tirado = l.pagamentos.remove(i);
            l.informado -= tirado.valor;
            if l.informado == 0 {
                l.estado = EstadoDaLinha::Prevista;
            }
            recalcular(l);
            ResultadoDaAcao::Aplicada {
                mensagem: String::new(),
            }
        } else {
            recusa(MotivoDaRecusa::PagamentoNaoEncontrado)
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.efeitos += 1;
        }
        d.aplicadas.insert(a.acao_id, resultado.clone());
        Ok(resultado)
    }
}

fn recusa(motivo: MotivoDaRecusa) -> ResultadoDaAcao {
    ResultadoDaAcao::Recusada {
        motivo,
        mensagem: String::new(),
    }
}

/// Um relógio que o teste move à mão (ms Unix).
#[derive(Debug, Clone)]
pub struct RelogioFalso(Arc<std::sync::atomic::AtomicI64>);

impl RelogioFalso {
    /// Um relógio parado em `ms`.
    #[must_use]
    pub fn em(ms: i64) -> Self {
        Self(Arc::new(std::sync::atomic::AtomicI64::new(ms)))
    }

    /// Põe o relógio em `ms`.
    pub fn definir(&self, ms: i64) {
        self.0.store(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Anda `ms` para a frente.
    pub fn avancar(&self, ms: i64) {
        self.0.fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }
}

impl crate::ponte::Relogio for RelogioFalso {
    fn agora_ms(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}
