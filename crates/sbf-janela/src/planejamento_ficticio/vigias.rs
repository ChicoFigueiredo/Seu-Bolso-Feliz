//! Os vigias do planejamento fictício: a mesma conta pura do serviço
//! ([`sbf_planejamento::avaliar`] e [`sbf_planejamento::luzes_da_ocorrencia`]) sobre os dados
//! em memória, e as respostas do Decidir gravadas pelas alterações de sempre.

use std::collections::{HashMap, HashSet};

use sbf_planejamento::{
    Acao, Achado, ColetaDaFonte, DocumentoAchado, EntradaDaRodada, EstadoDoVigia, Faixa,
    FeitoPeloVigia, Luzes, Motivo, NovoRecorrente, Paga, Pergunta, Procura, Quem, Recusa, Resposta,
    ResumoDaRodada, Vigia, VigiasDoCompromisso, Vinculo, avaliar, luzes_da_ocorrencia, vigentes,
};

use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct EstadoDosVigias {
    pub(super) listas: Vec<VigiasDoCompromisso>,
    /// O que o usuário recusou, com a pergunta que foi respondida.
    pub(super) recusas: Vec<(String, Option<IdOcorrencia>, Vec<String>)>,
    /// A pergunta respondida e o recibo que desfaz a resposta.
    respondidas: HashMap<String, Recibo>,
    /// Os documentos que chegaram.
    pub(super) documentos: Vec<DocumentoAchado>,
}

fn invalida(m: &str) -> ErroDoPlanejamento {
    ErroDoPlanejamento::Invalida(m.to_owned())
}

/// O instante do meio-dia (UTC) da data, como o estado das fontes guarda.
fn instante(d: Data) -> i64 {
    Data::de_iso("1970-01-01").map_or(0, |zero| zero.dias_ate(d) * 86_400 + 43_200)
}

impl PlanejamentoFicticio {
    pub(super) fn listas_de_vigias(&self, recorrente: &str) -> Vec<VigiasDoCompromisso> {
        let mut v: Vec<VigiasDoCompromisso> = self
            .vigias
            .listas
            .iter()
            .filter(|l| l.recorrente == recorrente)
            .cloned()
            .collect();
        v.sort_by_key(|l| l.desde);
        v
    }

    /// Grava (ou tira) a lista do compromisso a partir de `desde` e devolve a de antes.
    pub(super) fn gravar_vigias(
        &mut self,
        recorrente: &str,
        desde: Competencia,
        vigias: Option<Vec<Vigia>>,
    ) -> Resultado<Option<Vec<Vigia>>> {
        if let Some(motivo) = vigias.iter().flatten().find_map(Vigia::motivo_de_invalidez) {
            return Err(invalida(motivo));
        }
        let onde = self
            .vigias
            .listas
            .iter()
            .position(|l| l.recorrente == recorrente && l.desde == desde);
        let antes = onde.map(|i| self.vigias.listas.remove(i).vigias);
        if let Some(mut vigias) = vigias {
            for v in &mut vigias {
                if v.id.is_empty() {
                    v.id = self.proximo_id("vig");
                }
            }
            self.vigias.listas.push(VigiasDoCompromisso {
                recorrente: recorrente.to_owned(),
                desde,
                vigias,
            });
        }
        Ok(antes)
    }

    pub(super) fn esquecer_resposta(&mut self, alteracao_id: &str) {
        self.vigias
            .respondidas
            .retain(|_, r| r.alteracao_id != alteracao_id);
    }

    /// Tudo o que uma rodada olha, como o serviço monta.
    fn entrada(&self, hoje: Data) -> EntradaDaRodada {
        let mes = Competencia::de_data(hoje);
        let ciclo = ciclo_de(hoje);
        let vigiados: HashSet<&str> = self
            .vigias
            .listas
            .iter()
            .map(|l| l.recorrente.as_str())
            .collect();
        let ocorrencias: Vec<Ocorrencia> = self
            .recorrentes
            .iter()
            .filter(|r| r.excluido.is_none() && vigiados.contains(r.id.as_str()))
            .flat_map(|r| {
                (-6..=1).filter_map(move |d| self.ocorrencia_de(&r.id, mes.somar_meses(d), hoje))
            })
            .collect();
        let historico = self
            .conciliacoes
            .iter()
            .filter(|c| c.confirmada)
            .filter_map(|c| {
                let id = &c.ocorrencia;
                let o = self.ocorrencia_de(&id.recorrente, id.competencia, hoje)?;
                Some(Paga {
                    ocorrencia: c.ocorrencia.clone(),
                    vencimento: o.vencimento,
                    movimento: c.movimento.clone(),
                    valor: c.valor,
                    data: c.data,
                })
            })
            .collect();
        let mut vinculados = Vec::new();
        let mut recusas: Vec<Recusa> = Vec::new();
        for d in &self.documentos {
            let (recorrente, ocorrencia) = match &d.alvo {
                AlvoDoDocumento::Recorrente { id } => (id.clone(), None),
                AlvoDoDocumento::Ocorrencia { id } => (id.recorrente.clone(), Some(id.clone())),
            };
            if d.desvinculado {
                recusas.push(Recusa {
                    recorrente,
                    ocorrencia,
                    achado: d.sha256.clone(),
                });
            } else {
                vinculados.push(Vinculo {
                    recorrente,
                    ocorrencia,
                    sha256: d.sha256.clone(),
                    comprova: matches!(
                        d.tipo,
                        TipoDeDocumento::Comprovante | TipoDeDocumento::Contracheque
                    ),
                });
            }
        }
        for (_, ocorrencia, achados) in &self.vigias.recusas {
            let Some(o) = ocorrencia else { continue };
            recusas.extend(achados.iter().map(|a| Recusa {
                recorrente: o.recorrente.clone(),
                ocorrencia: Some(o.clone()),
                achado: a.clone(),
            }));
        }
        let respondidas = self
            .vigias
            .recusas
            .iter()
            .filter(|(_, _, achados)| achados.is_empty())
            .map(|(p, _, _)| p.clone())
            .collect();
        EntradaDaRodada {
            hoje,
            inicio: Some(ciclo.inicio.somar_dias(-40)),
            ocorrencias,
            vigias: self.vigias.listas.clone(),
            movimentos: self.extrato.clone(),
            documentos: self.vigias.documentos.clone(),
            conciliacoes: self.conciliacoes.clone(),
            vinculados,
            recusas,
            respondidas,
            historico,
            ciclo: (ciclo.inicio, ciclo.fim),
        }
    }

    pub(super) fn perguntas_dos_vigias(&self, hoje: Data) -> Vec<Pergunta> {
        avaliar(&self.entrada(hoje)).perguntas
    }

    /// As luzes das linhas do período, com a coleta de cada conta tirada dos saldos.
    pub(super) fn luzes_dos_vigias(
        &self,
        periodo: &Periodo,
        hoje: Data,
    ) -> Resultado<Vec<(IdOcorrencia, Luzes)>> {
        if self.vigias.listas.is_empty() {
            return Ok(Vec::new());
        }
        let coletas: Vec<ColetaDaFonte> = self
            .saldos
            .iter()
            .map(|s| ColetaDaFonte {
                fonte: format!("pluggy:{}", s.conta),
                conta_do_extrato: Some(s.conta.clone()),
                dado_ate: s.quando.get(..10).and_then(Data::de_iso).map(instante),
                erro: None,
            })
            .collect();
        let c = self.controle(periodo, Filtro::Todos, None, hoje)?;
        Ok(c.atrasadas_de_antes
            .into_iter()
            .chain(c.linhas)
            .map(|o| {
                let documentado = self.documentos.iter().any(|d| {
                    !d.desvinculado && d.alvo == AlvoDoDocumento::Ocorrencia { id: o.id.clone() }
                });
                let luzes = luzes_da_ocorrencia(
                    vigentes(&self.vigias.listas, &o.id.recorrente, o.id.competencia),
                    o.conciliado.is_some(),
                    documentado,
                    Some(&coletas),
                    hoje,
                );
                (o.id, luzes)
            })
            .collect())
    }

    fn nome_de(&self, recorrente: &str) -> String {
        self.recorrente_interno(recorrente)
            .map_or_else(String::new, |r| r.nome.clone())
    }

    /// Aplica o que o motor decidiu, uma ligação de cada vez.
    pub(super) fn rodar(&mut self, hoje: Data) -> Resultado<ResumoDaRodada> {
        let rodada = avaliar(&self.entrada(hoje));
        let mut resumo = ResumoDaRodada {
            perguntas: u32::try_from(rodada.perguntas.len()).unwrap_or(u32::MAX),
            ..ResumoDaRodada::default()
        };
        for acao in rodada.acoes {
            match acao {
                Acao::Conciliar {
                    ocorrencia,
                    movimento,
                    valor,
                    data,
                    vigia,
                } => {
                    let nome = self.nome_de(&ocorrencia.recorrente);
                    let recibo = self.aplicar(
                        Alteracao::Conciliar {
                            conciliacao: Conciliacao {
                                ocorrencia: ocorrencia.clone(),
                                movimento,
                                valor,
                                data,
                                confirmada: true,
                            },
                        },
                        Autor::Regra {
                            regra: format!("vigia:{vigia}"),
                        },
                    )?;
                    resumo.conciliados.push(FeitoPeloVigia {
                        alteracoes: vec![recibo.alteracao_id],
                        ocorrencia,
                        nome,
                        valor: Some(valor),
                        vigia,
                    });
                }
                Acao::Vincular {
                    ocorrencia,
                    sha256,
                    vigia,
                    informar,
                } => {
                    let Some(d) = self.documento_achado(&sha256) else {
                        continue;
                    };
                    let nome = self.nome_de(&ocorrencia.recorrente);
                    let autor = Autor::Regra {
                        regra: format!("vigia:{vigia}"),
                    };
                    let recibos = self.vincular(&d, &ocorrencia, informar, &autor)?;
                    resumo.vinculados.push(FeitoPeloVigia {
                        alteracoes: recibos.into_iter().map(|r| r.alteracao_id).collect(),
                        ocorrencia,
                        nome,
                        valor: d.valor,
                        vigia,
                    });
                }
            }
        }
        Ok(resumo)
    }

    fn documento_achado(&self, sha256: &str) -> Option<DocumentoAchado> {
        self.vigias
            .documentos
            .iter()
            .find(|d| d.sha256 == sha256)
            .cloned()
    }

    fn vincular(
        &mut self,
        d: &DocumentoAchado,
        ocorrencia: &IdOcorrencia,
        informar: Option<(Centavos, Data)>,
        autor: &Autor,
    ) -> Resultado<Vec<Recibo>> {
        let tipo_documento = match d.tipo.as_str() {
            "boleto" => TipoDeDocumento::Boleto,
            "fatura" => TipoDeDocumento::Fatura,
            "contracheque" => TipoDeDocumento::Contracheque,
            _ if d.comprova_pagamento => TipoDeDocumento::Comprovante,
            _ => TipoDeDocumento::Outro,
        };
        let mut recibos = vec![self.aplicar(
            Alteracao::VincularDocumento {
                alvo: AlvoDoDocumento::Ocorrencia {
                    id: ocorrencia.clone(),
                },
                sha256: d.sha256.clone(),
                tipo_documento,
                nome: d.nome.clone(),
                data: d.data,
            },
            autor.clone(),
        )?];
        if let Some((valor, data)) = informar.filter(|(v, _)| v.0 > 0) {
            recibos.push(self.aplicar(
                Alteracao::InformarPagamento {
                    ocorrencia: ocorrencia.clone(),
                    valor,
                    data,
                    prova: Some(d.sha256.clone()),
                    ordem: None,
                    origem: OrigemDoPagamento::Comprovante,
                },
                autor.clone(),
            )?);
        }
        Ok(recibos)
    }

    fn trocar_vigia(
        &mut self,
        ocorrencia: &IdOcorrencia,
        id: &str,
        troca: impl Fn(Vigia) -> Option<Vigia>,
        autor: &Autor,
    ) -> Resultado<Recibo> {
        let lista = self
            .vigias
            .listas
            .iter()
            .filter(|l| l.recorrente == ocorrencia.recorrente && l.desde <= ocorrencia.competencia)
            .max_by_key(|l| l.desde)
            .cloned()
            .ok_or_else(|| invalida("o compromisso não tem vigias"))?;
        let vigias = lista
            .vigias
            .into_iter()
            .filter_map(|v| if v.id == id { troca(v) } else { Some(v) })
            .collect();
        self.aplicar(
            Alteracao::DefinirVigias {
                recorrente: ocorrencia.recorrente.clone(),
                desde: lista.desde,
                vigias: Some(vigias),
            },
            autor.clone(),
        )
    }

    fn ligar(
        &mut self,
        ocorrencia: &IdOcorrencia,
        achado: &Achado,
        hoje: Data,
        autor: &Autor,
    ) -> Resultado<Vec<Recibo>> {
        match achado {
            Achado::Movimento(m) => {
                let valor = Centavos(m.valor.0.abs());
                let o = self
                    .ocorrencia_de(&ocorrencia.recorrente, ocorrencia.competencia, hoje)
                    .ok_or_else(|| invalida("a ocorrência sumiu"))?;
                let mut recibos = vec![self.aplicar(
                    Alteracao::Conciliar {
                        conciliacao: Conciliacao {
                            ocorrencia: ocorrencia.clone(),
                            movimento: m.movimento.clone(),
                            valor,
                            data: m.data,
                            confirmada: true,
                        },
                    },
                    autor.clone(),
                )?];
                // O valor do banco vale no mês (spec 19 §3.2, regra 4).
                if o.previsto.is_some_and(|p| p != valor) {
                    recibos.push(self.aplicar(
                        Alteracao::Excecao {
                            ocorrencia: ocorrencia.clone(),
                            excecao: Excecao::ValorSoDesteMes { valor },
                        },
                        autor.clone(),
                    )?);
                }
                Ok(recibos)
            }
            Achado::Documento(d) => {
                let informar = d
                    .valor
                    .filter(|_| d.comprova_pagamento)
                    .map(|v| (Centavos(v.0.abs()), d.data.unwrap_or(hoje)));
                self.vincular(d, ocorrencia, informar, autor)
            }
        }
    }

    fn compromisso_novo(
        &mut self,
        d: &DocumentoAchado,
        recorrente: NovoRecorrente,
        vigiar: bool,
        hoje: Data,
        autor: &Autor,
    ) -> Resultado<Vec<Recibo>> {
        let desde = recorrente.primeira_versao.desde;
        let mut recibos = vec![self.aplicar(
            Alteracao::CriarRecorrente {
                recorrente,
                origem: None,
            },
            autor.clone(),
        )?];
        let id = recibos[0].alvo.clone();
        let primeira = (0..=12).find_map(|n| self.ocorrencia_de(&id, desde.somar_meses(n), hoje));
        if let Some(o) = primeira {
            let informar = d
                .valor
                .filter(|_| d.comprova_pagamento)
                .map(|v| (Centavos(v.0.abs()), d.data.unwrap_or(hoje)));
            recibos.extend(self.vincular(d, &o.id, informar, autor)?);
        }
        if vigiar && let Some(vigia) = vigia_do_documento(d) {
            recibos.push(self.aplicar(
                Alteracao::DefinirVigias {
                    recorrente: id,
                    desde,
                    vigias: Some(vec![vigia]),
                },
                autor.clone(),
            )?);
        }
        Ok(recibos)
    }

    /// Responde uma pergunta; um Desfazer do recibo devolvido volta a resposta inteira.
    pub(super) fn responder_vigia(
        &mut self,
        pergunta: &str,
        resposta: Resposta,
        hoje: Data,
        autor: &Autor,
    ) -> Resultado<Recibo> {
        if let Some(r) = self.vigias.respondidas.get(pergunta) {
            return Ok(r.clone());
        }
        let p = self
            .perguntas_dos_vigias(hoje)
            .into_iter()
            .find(|p| p.id == pergunta)
            .ok_or_else(|| ErroDoPlanejamento::NaoEncontrado(format!("pergunta {pergunta}")))?;
        let recibos = self.aplicar_resposta(&p, resposta, hoje, autor)?;
        let recibo = recibos
            .first()
            .cloned()
            .ok_or_else(|| invalida("nada a gravar"))?;
        self.juntar_inversos(&recibos);
        self.vigias
            .respondidas
            .insert(pergunta.to_owned(), recibo.clone());
        Ok(recibo)
    }

    fn recusar(
        &mut self,
        p: &Pergunta,
        achados: Vec<String>,
        autor: &Autor,
    ) -> Resultado<Vec<Recibo>> {
        Ok(vec![self.aplicar(
            Alteracao::RecusarNoVigia {
                pergunta: p.id.clone(),
                recorrente: None,
                ocorrencia: p.ocorrencia.clone(),
                achados,
            },
            autor.clone(),
        )?])
    }

    fn aplicar_resposta(
        &mut self,
        p: &Pergunta,
        resposta: Resposta,
        hoje: Data,
        autor: &Autor,
    ) -> Resultado<Vec<Recibo>> {
        let achado = |chave: &str| {
            p.achados
                .iter()
                .find(|a| a.chave() == chave)
                .cloned()
                .ok_or_else(|| invalida("esse achado não é desta pergunta"))
        };
        let ocorrencia = || {
            p.ocorrencia
                .clone()
                .ok_or_else(|| invalida("a pergunta não é de uma ocorrência"))
        };
        let documento = || match p.achados.first() {
            Some(Achado::Documento(d)) => Ok(d.clone()),
            _ => Err(invalida("a pergunta não traz um documento")),
        };
        let serve = match &resposta {
            Resposta::Escolher { .. } => {
                matches!(p.motivo, Motivo::Empate | Motivo::ForaDaFaixa)
            }
            Resposta::Nenhum => p.motivo == Motivo::Empate,
            Resposta::SoNesteMes { .. } | Resposta::AlargarFaixa { .. } | Resposta::NaoE => {
                p.motivo == Motivo::ForaDaFaixa
            }
            Resposta::ValeOBanco | Resposta::ValeOInformado => p.motivo == Motivo::Divergencia,
            Resposta::CompromissoNovo { .. } | Resposta::LigarA { .. } | Resposta::NaoEMeu => {
                p.motivo == Motivo::SemDono
            }
            Resposta::Ativar | Resposta::Descartar => p.motivo == Motivo::Rascunho,
        };
        if !serve {
            return Err(invalida("essa resposta não serve para esta pergunta"));
        }
        match resposta {
            Resposta::Escolher { achado: c } | Resposta::SoNesteMes { achado: c } => {
                let a = achado(&c)?;
                self.ligar(&ocorrencia()?, &a, hoje, autor)
            }
            Resposta::AlargarFaixa { achado: c } => {
                let a = achado(&c)?;
                let o = ocorrencia()?;
                let mut recibos = self.ligar(&o, &a, hoje, autor)?;
                if let (Achado::Movimento(m), Some(vigia)) = (&a, &p.vigia) {
                    let v = Centavos(m.valor.0.abs());
                    recibos.push(self.trocar_vigia(
                        &o,
                        vigia,
                        |mut x| {
                            x.faixa = x.faixa.map(|f| Faixa {
                                de: f.de.min(v),
                                ate: f.ate.max(v),
                            });
                            Some(x)
                        },
                        autor,
                    )?);
                }
                Ok(recibos)
            }
            Resposta::Nenhum | Resposta::NaoE => {
                let achados = p.achados.iter().map(|a| a.chave().to_owned()).collect();
                self.recusar(p, achados, autor)
            }
            Resposta::NaoEMeu => self.recusar(p, Vec::new(), autor),
            Resposta::ValeOBanco => {
                let o = ocorrencia()?;
                let mut recibos = Vec::new();
                for pago in self.pagamentos_informados(&o)? {
                    recibos.push(self.aplicar(
                        Alteracao::DesfazerPagamento { pagamento: pago.id },
                        autor.clone(),
                    )?);
                }
                Ok(recibos)
            }
            Resposta::ValeOInformado => {
                let o = ocorrencia()?;
                let mut recibos = Vec::new();
                for a in &p.achados {
                    recibos.push(self.aplicar(
                        Alteracao::Desconciliar {
                            ocorrencia: o.clone(),
                            movimento: a.chave().to_owned(),
                        },
                        autor.clone(),
                    )?);
                }
                Ok(recibos)
            }
            Resposta::CompromissoNovo { recorrente, vigiar } => {
                let d = documento()?;
                self.compromisso_novo(&d, *recorrente, vigiar, hoje, autor)
            }
            Resposta::LigarA { ocorrencia } => {
                let d = Achado::Documento(documento()?);
                self.ligar(&ocorrencia, &d, hoje, autor)
            }
            Resposta::Ativar | Resposta::Descartar => {
                let vigia = p.vigia.clone().ok_or_else(|| invalida("sem vigia"))?;
                let ativar = matches!(resposta, Resposta::Ativar);
                Ok(vec![self.trocar_vigia(
                    &ocorrencia()?,
                    &vigia,
                    |mut v| {
                        v.estado = EstadoDoVigia::Ativo;
                        ativar.then_some(v)
                    },
                    autor,
                )?])
            }
        }
    }
}

/// O vigia de documento de um compromisso que nasceu de um documento sem dono.
fn vigia_do_documento(d: &DocumentoAchado) -> Option<Vigia> {
    let vigia = Vigia {
        id: String::new(),
        estado: EstadoDoVigia::Ativo,
        procura: Procura::Documento {
            tipo: Some(d.tipo.clone()).filter(|t| !t.is_empty()),
            quem: Quem {
                nome: d.favorecido.clone(),
                ..Quem::default()
            },
        },
        faixa: d.valor.map(|v| {
            let v = v.0.abs();
            let folga = (v / 10).max(500);
            Faixa {
                de: Centavos((v - folga).max(0)),
                ate: Centavos(v + folga),
            }
        }),
    };
    vigia.motivo_de_invalidez().is_none().then_some(vigia)
}
