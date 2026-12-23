//! Um [`PlanoDoHub`] em memória, para os testes da ponte e do adaptador. Faz o que o plano real
//! promete nas costuras: revisão que muda, id de ação idempotente, recusa de conciliada, valor
//! e data inválidos. Os dados são fictícios.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use sha2::{Digest, Sha256};

use sbf_livro::{Ciclo, Data, DiaDeCorte};

use crate::envio::{EnvioParaGravar, ErroDoRecebimento, RecebedorDeEnvios};
use crate::plano::{
    AcaoDeDecidir, AcaoDeDesfazer, AcaoDeDesfazerDaRita, AcaoDeDesfazerDecisao,
    AcaoDeDesfazerPausa, AcaoDeEscolher, AcaoDeExatas, AcaoDeInformar, AcaoDeInformarMarcados,
    AcaoDeOrdem, AcaoDePausar, AcaoDeProposta, AcaoDeRetomar, AchadoDoHub, DecisaoDoHub,
    DecisoesDoHub, EntradasDoHub, ErroDoPlano, EstadoDaLinha, LimitesDosCiclos, LinhaDoHub,
    MotivoDaDecisao, MotivoDaRecusa, NaturezaDaLinha, PagamentoDoHub, PainelDaRita, PausaDaLinha,
    PlanoDoHub, PropostaDoHub, RespondidaDoHub, RespostaDoHub, ResultadoDaAcao, RitaDoHub,
    VisaoDoCiclo,
};
use crate::telas::ciclo_a;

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
        grupo: "Essencial".to_owned(),
        subgrupo: None,
        natureza: NaturezaDaLinha::Saida,
        sem_valor_confirmado: false,
        revisao: String::new(),
        pagamentos: Vec::new(),
        provas: Vec::new(),
        pausa: None,
        banco_cego: None,
    };
    l.revisao = revisao_de(&l);
    l
}

/// Uma linha de teste suprimida por pausa: o previsto fica e a pagar é zero.
#[must_use]
pub fn pausada_de_teste(
    id: &str,
    nome: &str,
    vencimento: Data,
    previsto: i64,
    desde: &str,
    motivo: &str,
) -> LinhaDoHub {
    let mut l = linha_de_teste(id, nome, vencimento, previsto);
    l.estado = EstadoDaLinha::Pausada;
    l.falta = 0;
    l.pausa = Some(PausaDaLinha {
        desde: desde.to_owned(),
        ate: None,
        motivo: motivo.to_owned(),
        comeca_neste_mes: false,
    });
    l.revisao = revisao_de(&l);
    l
}

/// Uma pergunta de teste com um candidato do banco.
#[must_use]
pub fn pergunta_de_teste(id: &str, motivo: MotivoDaDecisao, vencimento: Data) -> DecisaoDoHub {
    DecisaoDoHub {
        id: id.to_owned(),
        motivo,
        ocorrencia: Some("rec_1:2026-12".to_owned()),
        compromisso: Some("Energia".to_owned()),
        vencimento: Some(vencimento),
        previsto: Some(20_000),
        informado: None,
        achados: vec![AchadoDoHub {
            chave: "0011223344556677".to_owned(),
            documento: false,
            quem: Some("Distribuidora Exemplo".to_owned()),
            data: Some(vencimento),
            valor: Some(26_000),
        }],
        procura: None,
        pre_teste: None,
        grupos: Vec::new(),
        ligaveis: Vec::new(),
        mais_ligaveis: false,
    }
}

#[derive(Debug)]
struct Interno {
    hoje: Data,
    /// Todas as ocorrências do plano, de qualquer ciclo, na ordem de prioridade (a do teste).
    linhas: Vec<LinhaDoHub>,
    entradas: EntradasDoHub,
    limites: LimitesDosCiclos,
    /// Quantas vezes cada ciclo foi lido (o teste confere o que a ponte recalcula).
    leituras: HashMap<String, usize>,
    aplicadas: HashMap<String, ResultadoDaAcao>,
    efeitos: usize,
    indisponivel: bool,
    proximo_pagamento: u32,
    painel: PainelDaRita,
    decisoes: DecisoesDoHub,
    /// O que o celular respondeu, na ordem (sem repetidas).
    respostas: Vec<RespostaDoHub>,
    /// As perguntas respondidas, para o "Desfazer" devolver.
    respondidas: Vec<DecisaoDoHub>,
    ordens: Vec<AcaoDeOrdem>,
    escolhas: Vec<AcaoDeEscolher>,
    /// Quantas propostas foram aprovadas ou descartadas e alterações desfeitas (os efeitos da Rita).
    efeitos_da_rita: usize,
}

/// O plano falso. É um identificador compartilhado: clonar dá outra mão no mesmo plano, para o
/// teste inspecionar depois de entregar uma cópia à ponte.
#[derive(Debug, Clone)]
pub struct PlanoFalso(Arc<Mutex<Interno>>);

impl PlanoFalso {
    /// Um plano com as `linhas` (de qualquer ciclo) e o "hoje" que `informar_pagamento` usa para
    /// recusar data futura. Os limites dos ciclos são 24 antes e 24 depois do ciclo de `hoje`
    /// (mude com [`PlanoFalso::definir_limites`]).
    #[must_use]
    pub fn novo(hoje: Data, linhas: Vec<LinhaDoHub>) -> Self {
        let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        Self(Arc::new(Mutex::new(Interno {
            hoje,
            linhas,
            entradas: EntradasDoHub::default(),
            limites: LimitesDosCiclos {
                primeiro: ciclo_a(corrente, -24),
                ultimo: ciclo_a(corrente, 24),
            },
            leituras: HashMap::new(),
            aplicadas: HashMap::new(),
            efeitos: 0,
            indisponivel: false,
            proximo_pagamento: 1,
            painel: PainelDaRita::default(),
            decisoes: DecisoesDoHub::default(),
            respostas: Vec::new(),
            respondidas: Vec::new(),
            ordens: Vec::new(),
            escolhas: Vec::new(),
            efeitos_da_rita: 0,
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
        self.dentro().linhas.iter().find(|l| l.id == id).cloned()
    }

    /// Tira a ocorrência `id` do plano (saiu do ciclo).
    pub fn remover(&self, id: &str) {
        self.dentro().linhas.retain(|l| l.id != id);
    }

    /// Põe uma ocorrência no plano (depois das que já estão).
    pub fn acrescentar(&self, linha: LinhaDoHub) {
        self.dentro().linhas.push(linha);
    }

    /// Muda o primeiro e o último ciclo que têm o que mostrar.
    pub fn definir_limites(&self, primeiro: Ciclo, ultimo: Ciclo) {
        self.dentro().limites = LimitesDosCiclos { primeiro, ultimo };
    }

    /// Põe o resumo das entradas (o mesmo em todos os ciclos).
    pub fn definir_entradas(&self, entradas: EntradasDoHub) {
        self.dentro().entradas = entradas;
    }

    /// Quantas vezes o ciclo `AAAA-MM` foi lido pela ponte.
    #[must_use]
    pub fn leituras_do_ciclo(&self, nome: &str) -> usize {
        self.dentro().leituras.get(nome).copied().unwrap_or(0)
    }

    /// Quantas leituras de ciclo foram feitas, somando todos.
    #[must_use]
    pub fn leituras_no_total(&self) -> usize {
        self.dentro().leituras.values().sum()
    }

    /// Muda o "hoje" do plano.
    pub fn definir_hoje(&self, hoje: Data) {
        self.dentro().hoje = hoje;
    }

    /// Faz `visao` falhar (o plano "indisponível").
    pub fn definir_indisponivel(&self, indisponivel: bool) {
        self.dentro().indisponivel = indisponivel;
    }

    /// Põe o que a Tela de propostas mostra (a Rita "respondeu").
    pub fn definir_painel(&self, painel: PainelDaRita) {
        self.dentro().painel = painel;
    }

    /// O painel como está agora (aprovar, descartar e desfazer o esvaziam).
    #[must_use]
    pub fn painel(&self) -> PainelDaRita {
        self.dentro().painel.clone()
    }

    /// As ordens que o campo de busca enfileirou, na ordem (sem repetidas).
    #[must_use]
    pub fn ordens(&self) -> Vec<AcaoDeOrdem> {
        self.dentro().ordens.clone()
    }

    /// As escolhas de pergunta que viraram ordem, na ordem (sem repetidas).
    #[must_use]
    pub fn escolhas(&self) -> Vec<AcaoDeEscolher> {
        self.dentro().escolhas.clone()
    }

    /// Quantas propostas decididas e alterações desfeitas (ids repetidos não contam).
    #[must_use]
    pub fn efeitos_da_rita(&self) -> usize {
        self.dentro().efeitos_da_rita
    }

    /// Põe perguntas dos vigias no plano.
    pub fn definir_perguntas(&self, perguntas: Vec<DecisaoDoHub>) {
        self.dentro().decisoes.perguntas = perguntas;
    }

    /// As respostas que o celular deu (sem repetidas).
    #[must_use]
    pub fn respostas(&self) -> Vec<RespostaDoHub> {
        self.dentro().respostas.clone()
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
    if l.estado != EstadoDaLinha::Pausada {
        l.pausa = None;
    }
    for p in &mut l.pagamentos {
        p.desfazivel = l.conciliado == 0;
    }
    l.revisao = revisao_de(l);
}

fn ja_aplicada(r: &ResultadoDaAcao) -> ResultadoDaAcao {
    match r {
        ResultadoDaAcao::Aplicada { mensagem } | ResultadoDaAcao::JaAplicada { mensagem } => {
            ResultadoDaAcao::JaAplicada {
                mensagem: mensagem.clone(),
            }
        }
        outra => outra.clone(),
    }
}

fn achar<'a>(d: &'a mut Interno, id: &str) -> Option<&'a mut LinhaDoHub> {
    d.linhas.iter_mut().find(|l| l.id == id)
}

impl PlanoDoHub for PlanoFalso {
    fn visao_do_ciclo(&self, ciclo: Ciclo, _hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        *d.leituras.entry(ciclo.nome()).or_default() += 1;
        let do_ciclo = |l: &&LinhaDoHub| ciclo.contem(l.vencimento);
        Ok(VisaoDoCiclo {
            ciclo,
            linhas: d
                .linhas
                .iter()
                .filter(do_ciclo)
                .filter(|l| l.natureza == NaturezaDaLinha::Saida)
                .filter(|l| l.estado != EstadoDaLinha::Pausada)
                .cloned()
                .collect(),
            pausadas: d
                .linhas
                .iter()
                .filter(do_ciclo)
                .filter(|l| l.natureza == NaturezaDaLinha::Saida)
                .filter(|l| l.estado == EstadoDaLinha::Pausada)
                .cloned()
                .collect(),
            outras: d
                .linhas
                .iter()
                .filter(do_ciclo)
                .filter(|l| l.natureza != NaturezaDaLinha::Saida)
                .cloned()
                .collect(),
            entradas: d.entradas,
        })
    }

    fn decisoes(&self, _hoje: Data) -> Result<DecisoesDoHub, ErroDoPlano> {
        Ok(self.dentro().decisoes.clone())
    }

    fn decidir(&mut self, a: AcaoDeDecidir) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let Some(i) = d.decisoes.perguntas.iter().position(|q| q.id == a.pergunta) else {
            return Ok(ResultadoDaAcao::JaAplicada {
                mensagem: "Isto já foi resolvido.".to_owned(),
            });
        };
        let q = d.decisoes.perguntas.remove(i);
        let alteracao = format!("alt{}", d.respostas.len() + 1);
        let resumo = format!(
            "{}: respondido.",
            q.compromisso.as_deref().unwrap_or("Documento")
        );
        d.decisoes.respondidas.insert(
            0,
            RespondidaDoHub {
                pergunta: a.pergunta,
                alteracao,
                resumo: resumo.clone(),
            },
        );
        d.respondidas.push(q);
        d.respostas.push(a.resposta);
        let r = ResultadoDaAcao::Aplicada { mensagem: resumo };
        d.aplicadas.insert(a.acao_id, r.clone());
        d.efeitos += 1;
        Ok(r)
    }

    fn desfazer_decisao(
        &mut self,
        a: AcaoDeDesfazerDecisao,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let Some(i) = d
            .decisoes
            .respondidas
            .iter()
            .position(|r| r.alteracao == a.alteracao)
        else {
            return Ok(ResultadoDaAcao::Recusada {
                motivo: MotivoDaRecusa::AlteracaoNaoEncontrada,
                mensagem: String::new(),
            });
        };
        let desfeita = d.decisoes.respondidas.remove(i);
        if let Some(j) = d.respondidas.iter().position(|q| q.id == desfeita.pergunta) {
            let q = d.respondidas.remove(j);
            d.decisoes.perguntas.push(q);
        }
        let r = ResultadoDaAcao::Aplicada {
            mensagem: "Resposta desfeita.".to_owned(),
        };
        d.aplicadas.insert(a.acao_id, r.clone());
        d.efeitos += 1;
        Ok(r)
    }

    fn limites_dos_ciclos(&self, _hoje: Data) -> Result<LimitesDosCiclos, ErroDoPlano> {
        let d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        Ok(d.limites)
    }

    fn informar_marcados(
        &mut self,
        a: AcaoDeInformarMarcados,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let passou = a.ciclo.fim < a.hoje;
        let (mut aplicadas, mut de_fora) = (0_usize, 0_usize);
        for (id, revisao) in &a.marcadas {
            let numero = d.proximo_pagamento;
            let Some(l) = achar(&mut d, id) else {
                de_fora += 1;
                continue;
            };
            if l.revisao != *revisao || l.falta <= 0 {
                de_fora += 1;
                continue;
            }
            let valor = crate::telas::valor_a_informar(l);
            if valor <= 0 {
                de_fora += 1;
                continue;
            }
            l.pagamentos.push(PagamentoDoHub {
                id: format!("pg{numero}"),
                valor,
                data: if passou {
                    l.vencimento.min(a.hoje)
                } else {
                    a.hoje
                },
                origem: "manual".to_owned(),
                desfazivel: l.conciliado == 0,
            });
            l.informado += valor;
            recalcular(l);
            d.proximo_pagamento += 1;
            d.efeitos += 1;
            aplicadas += 1;
        }
        if aplicadas == 0 {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaMudou));
        }
        let mut mensagem = if aplicadas == 1 {
            "1 pagamento informado.".to_owned()
        } else {
            format!("{aplicadas} pagamentos informados.")
        };
        if de_fora > 0 {
            let verbo = if de_fora == 1 {
                "mudou e ficou de fora"
            } else {
                "mudaram e ficaram de fora"
            };
            mensagem.push_str(&format!(" {de_fora} {verbo}: confira e marque de novo."));
        }
        let r = ResultadoDaAcao::Aplicada { mensagem };
        d.aplicadas.insert(a.acao_id, r.clone());
        Ok(r)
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

    fn pausar(&mut self, a: AcaoDePausar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = d.aplicadas.get(&a.acao_id) {
            return Ok(ja_aplicada(r));
        }
        let Some(l) = achar(&mut d, &a.ocorrencia) else {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let resultado = if l.revisao != a.revisao {
            recusa(MotivoDaRecusa::OcorrenciaMudou)
        } else if l.estado == EstadoDaLinha::Pausada {
            recusa(MotivoDaRecusa::NaoAplicavel)
        } else {
            l.estado = EstadoDaLinha::Pausada;
            l.falta = 0;
            l.pausa = Some(PausaDaLinha {
                desde: format!("{:02}/{:04}", l.vencimento.mes, l.vencimento.ano),
                ate: None,
                motivo: if a.motivo.trim().is_empty() {
                    "pausado pelo celular".to_owned()
                } else {
                    a.motivo.trim().to_owned()
                },
                comeca_neste_mes: true,
            });
            l.revisao = revisao_de(l);
            ResultadoDaAcao::Aplicada {
                mensagem: format!(
                    "Pausado a partir de {:02}/{:04}.",
                    l.vencimento.mes, l.vencimento.ano
                ),
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.efeitos += 1;
        }
        d.aplicadas.insert(a.acao_id, resultado.clone());
        Ok(resultado)
    }

    fn desfazer_pausa(&mut self, a: AcaoDeDesfazerPausa) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = d.aplicadas.get(&a.acao_id) {
            return Ok(ja_aplicada(r));
        }
        let Some(l) = achar(&mut d, &a.ocorrencia) else {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let resultado = if l.revisao != a.revisao {
            recusa(MotivoDaRecusa::OcorrenciaMudou)
        } else if l.pausa.as_ref().is_none_or(|p| !p.comeca_neste_mes) {
            recusa(MotivoDaRecusa::NaoAplicavel)
        } else {
            l.estado = EstadoDaLinha::Prevista;
            l.falta = l.previsto.unwrap_or(0);
            l.pausa = None;
            l.revisao = revisao_de(l);
            ResultadoDaAcao::Aplicada {
                mensagem: format!(
                    "Pausa de {:02}/{:04} desfeita.",
                    l.vencimento.mes, l.vencimento.ano
                ),
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.efeitos += 1;
        }
        d.aplicadas.insert(a.acao_id, resultado.clone());
        Ok(resultado)
    }

    fn retomar(&mut self, a: AcaoDeRetomar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = d.aplicadas.get(&a.acao_id) {
            return Ok(ja_aplicada(r));
        }
        let Some(l) = achar(&mut d, &a.ocorrencia) else {
            return Ok(recusa(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let resultado = if l.revisao != a.revisao {
            recusa(MotivoDaRecusa::OcorrenciaMudou)
        } else if l.estado != EstadoDaLinha::Pausada {
            recusa(MotivoDaRecusa::NaoAplicavel)
        } else {
            l.estado = EstadoDaLinha::Prevista;
            l.falta = l.previsto.unwrap_or(0);
            l.pausa = None;
            l.revisao = revisao_de(l);
            ResultadoDaAcao::Aplicada {
                mensagem: format!(
                    "Retomado a partir de {:02}/{:04}.",
                    l.vencimento.mes, l.vencimento.ano
                ),
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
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

impl RitaDoHub for PlanoFalso {
    fn painel(&self, _hoje: Data) -> Result<PainelDaRita, ErroDoPlano> {
        let d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        Ok(d.painel.clone())
    }

    fn enfileirar_ordem(&mut self, a: AcaoDeOrdem) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if !d.ordens.iter().any(|o| o.acao_id == a.acao_id) {
            d.ordens.push(a);
        }
        Ok(ResultadoDaAcao::Aplicada {
            mensagem: String::new(),
        })
    }

    fn escolher(&mut self, a: AcaoDeEscolher) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if !d.escolhas.iter().any(|e| e.acao_id == a.acao_id) {
            if d.escolhas.iter().any(|e| e.pergunta == a.pergunta) {
                return Ok(recusa(MotivoDaRecusa::PropostaJaDecidida));
            }
            d.escolhas.push(a);
        }
        Ok(ResultadoDaAcao::Aplicada {
            mensagem: String::new(),
        })
    }

    fn aprovar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let resultado = match d.painel.propostas.iter().position(|p| p.id == a.proposta) {
            None => recusa(MotivoDaRecusa::PropostaNaoEncontrada),
            Some(i) if d.painel.propostas[i].precisa_revisar => {
                recusa(MotivoDaRecusa::PropostaDesatualizada)
            }
            Some(i) => {
                d.painel.propostas.remove(i);
                d.efeitos_da_rita += 1;
                ResultadoDaAcao::Aplicada {
                    mensagem: String::new(),
                }
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.aplicadas.insert(a.acao_id, resultado.clone());
        }
        Ok(resultado)
    }

    fn aprovar_exatas(&mut self, a: AcaoDeExatas) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let das_exatas = |p: &PropostaDoHub| p.exatas_da_ordem.as_deref() == Some(a.ordem.as_str());
        let total = d.painel.propostas.iter().filter(|p| das_exatas(p)).count();
        let a_revisar = d
            .painel
            .propostas
            .iter()
            .filter(|p| das_exatas(p) && p.precisa_revisar)
            .count();
        let aprovadas = total - a_revisar;
        let resultado = if total == 0 {
            recusa(MotivoDaRecusa::PropostaNaoEncontrada)
        } else if aprovadas == 0 {
            recusa(MotivoDaRecusa::PropostaDesatualizada)
        } else {
            d.painel
                .propostas
                .retain(|p| !(das_exatas(p) && !p.precisa_revisar));
            d.efeitos_da_rita += aprovadas;
            ResultadoDaAcao::Aplicada {
                mensagem: format!("{aprovadas} aprovadas; {a_revisar} precisam de nova revisão"),
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.aplicadas.insert(a.acao_id, resultado.clone());
        }
        Ok(resultado)
    }

    fn descartar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let resultado = match d.painel.propostas.iter().position(|p| p.id == a.proposta) {
            None => recusa(MotivoDaRecusa::PropostaNaoEncontrada),
            Some(i) => {
                d.painel.propostas.remove(i);
                d.efeitos_da_rita += 1;
                ResultadoDaAcao::Aplicada {
                    mensagem: String::new(),
                }
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.aplicadas.insert(a.acao_id, resultado.clone());
        }
        Ok(resultado)
    }

    fn desfazer_da_rita(
        &mut self,
        a: AcaoDeDesfazerDaRita,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let mut d = self.dentro();
        if d.indisponivel {
            return Err(ErroDoPlano::Indisponivel);
        }
        if let Some(r) = repetida(&d, &a.acao_id) {
            return Ok(r);
        }
        let resultado = match d
            .painel
            .aplicadas
            .iter()
            .position(|p| p.alteracao == a.alteracao)
        {
            None => recusa(MotivoDaRecusa::AlteracaoNaoEncontrada),
            Some(i) => {
                d.painel.aplicadas.remove(i);
                d.efeitos_da_rita += 1;
                ResultadoDaAcao::Aplicada {
                    mensagem: String::new(),
                }
            }
        };
        if matches!(resultado, ResultadoDaAcao::Aplicada { .. }) {
            d.aplicadas.insert(a.acao_id, resultado.clone());
        }
        Ok(resultado)
    }
}

/// O resultado já guardado de um id de ação, como `JaAplicada`.
fn repetida(d: &Interno, acao_id: &str) -> Option<ResultadoDaAcao> {
    d.aplicadas.get(acao_id).map(|r| match r {
        ResultadoDaAcao::Aplicada { mensagem } | ResultadoDaAcao::JaAplicada { mensagem } => {
            ResultadoDaAcao::JaAplicada {
                mensagem: mensagem.clone(),
            }
        }
        outra => outra.clone(),
    })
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

/// Um envio que o [`RecebedorFalso`] guardou (dados fictícios dos testes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvioGuardado {
    /// O `shareId`.
    pub id: String,
    /// O nome do arquivo.
    pub nome: String,
    /// O tipo.
    pub mime: String,
    /// Os bytes.
    pub bytes: Vec<u8>,
    /// O texto do OCR do aparelho.
    pub texto_do_ocr: Option<String>,
    /// A nota.
    pub nota: Option<String>,
    /// Quando a foto foi tirada (segundos Unix).
    pub capturado_em: Option<i64>,
    /// O dia do envio.
    pub dia_do_envio: Data,
}

#[derive(Debug, Default)]
struct InternoDoRecebedor {
    guardados: Vec<EnvioGuardado>,
    chamadas: usize,
    falhas_transitorias: usize,
    recusar_com: Option<String>,
}

/// Um [`RecebedorDeEnvios`] em memória: idempotente por `shareId`, com falhas injetáveis. Clonar
/// dá outra mão no mesmo recebedor.
#[derive(Debug, Clone, Default)]
pub struct RecebedorFalso(Arc<Mutex<InternoDoRecebedor>>);

impl RecebedorFalso {
    /// Um recebedor vazio.
    #[must_use]
    pub fn novo() -> Self {
        Self::default()
    }

    fn dentro(&self) -> MutexGuard<'_, InternoDoRecebedor> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Os próximos `n` recebimentos falham com [`ErroDoRecebimento::Transitorio`].
    pub fn falhar_transitoriamente(&self, n: usize) {
        self.dentro().falhas_transitorias = n;
    }

    /// Todo recebimento passa a falhar para sempre, com este motivo.
    pub fn recusar_com(&self, motivo: &str) {
        self.dentro().recusar_com = Some(motivo.to_owned());
    }

    /// Os envios guardados, na ordem.
    #[must_use]
    pub fn guardados(&self) -> Vec<EnvioGuardado> {
        self.dentro().guardados.clone()
    }

    /// Quantas vezes `receber` foi chamado (com ou sem sucesso).
    #[must_use]
    pub fn chamadas(&self) -> usize {
        self.dentro().chamadas
    }
}

impl RecebedorDeEnvios for RecebedorFalso {
    fn receber(&mut self, e: &EnvioParaGravar<'_>) -> Result<(), ErroDoRecebimento> {
        let mut d = self.dentro();
        d.chamadas += 1;
        if let Some(motivo) = &d.recusar_com {
            return Err(ErroDoRecebimento::Permanente(motivo.clone()));
        }
        if d.falhas_transitorias > 0 {
            d.falhas_transitorias -= 1;
            return Err(ErroDoRecebimento::Transitorio);
        }
        if d.guardados.iter().any(|g| g.id == e.id) {
            return Ok(());
        }
        d.guardados.push(EnvioGuardado {
            id: e.id.to_owned(),
            nome: e.nome.to_owned(),
            mime: e.mime.to_owned(),
            bytes: e.bytes.to_vec(),
            texto_do_ocr: e.texto_do_ocr.map(str::to_owned),
            nota: e.nota.map(str::to_owned),
            capturado_em: e.capturado_em,
            dia_do_envio: e.dia_do_envio,
        });
        Ok(())
    }
}
