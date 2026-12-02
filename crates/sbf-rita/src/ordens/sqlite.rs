//! As ferramentas da ordem sobre o planejamento de verdade ([`PlanejamentoSqlite`]).
//!
//! A regra mora no planejamento: aqui só se escolhe a [`Alteracao`] e o autor. Quem aplica usa
//! `Autor::Rita` (aparece no Rastro, com Desfazer); quem propõe grava com
//! [`Planejamento::propor`] (origem `rita`, chave ordem + alvo, então a mesma ordem repetida
//! devolve a mesma proposta). Nenhuma ferramenta chama `confirmar_proposta`.

use sbf_planejamento::{
    Alteracao, AlvoDoDocumento, Autor, Centavos, Certeza, Ciclo, Competencia, Conciliacao, Data,
    Escopo, EstadoDaOcorrencia, Fonte, Frequencia, IdOcorrencia, MudancaDeVersao, Natureza,
    NovoRecorrente, OcorrenciaDoHub, OrigemDoPagamento, Planejamento, PlanejamentoSqlite, Prazo,
    TipoDeDocumento, Versao, VisaoDoPlano, versao_vigente,
};
use sbf_reconhecimento::para_tras::{self, Achado, Alvo, FOLGA_DE_DIAS, documentos_do_compromisso};
use sbf_reconhecimento::pix::{IdsDoPix, mesma_prova_do_pix};
use sbf_regras::TipoDeEntrada;
use sbf_regras::definicao::{
    Condicao, Definicao, Extracao, FonteDaExtracao, Formato, ModeloDeProposta, normalizar,
};
use serde_json::Value;

use crate::ordens::ferramentas::{
    AchadoParaTras, Aplicacao, BuscaParaTras, CandidatoDeMovimento, CatalogoDaOrdem,
    CompromissoAchado, FerramentasDaOrdem, MESES_DA_PAUSA, NovoAvulso, PedidoDePadrao,
    PedidoDePausa, PedidoDeRetomada, PistaDoDocumento, Proposto, mes_de_referencia,
};
use crate::ordens::formato::{dia, reais};
use crate::ordens::similar::similaridade;

/// Origem das propostas da Rita no planejamento.
pub const ORIGEM_DA_PROPOSTA: &str = "rita";

/// Onde um rascunho de padrão é gravado (o catálogo de padrões de reconhecimento). A ligação
/// com o catálogo real é de quem monta as ferramentas; sem ela, a ferramenta recusa.
pub trait GravadorDePadroes {
    /// Grava o rascunho (autor `ia`, nunca ativo) e devolve `(id, descrição para o usuário)`.
    /// `motivo` é o texto da ordem; `definicao` é a [`Definicao`] em JSON, já montada (o CPF
    /// que ela carrega, se houver, nunca passou pelo modelo).
    ///
    /// # Errors
    /// Texto para o modelo: o rascunho não vale ou não foi possível gravar.
    fn gravar(
        &mut self,
        ordem_id: &str,
        nome: &str,
        motivo: &str,
        definicao: &Value,
    ) -> Result<(String, String), String>;
}

pub struct FerramentasSqlite<'a> {
    plano: &'a mut PlanejamentoSqlite,
    centros: Vec<String>,
    /// O ciclo do card de onde a ordem saiu: as ocorrências listadas são as dele.
    ciclo: Option<Ciclo>,
    padroes: Option<&'a mut dyn GravadorDePadroes>,
    ids_do_pix: Option<&'a dyn IdsDoPix>,
}

impl std::fmt::Debug for FerramentasSqlite<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FerramentasSqlite")
            .field("centros", &self.centros.len())
            .finish_non_exhaustive()
    }
}

impl<'a> FerramentasSqlite<'a> {
    /// `centros` é o catálogo de centros que existem (o chamador o lê do livro).
    pub fn novo(plano: &'a mut PlanejamentoSqlite, centros: Vec<String>) -> Self {
        Self {
            plano,
            centros,
            ciclo: None,
            padroes: None,
            ids_do_pix: None,
        }
    }

    /// Põe o ciclo do card de onde a ordem saiu: `ocorrencias`, `ocorrencia` e
    /// `buscar_compromisso` passam a olhar as ocorrências daquele ciclo (sem as atrasadas de
    /// antes quando ele não é o de `hoje`). Sem ciclo, vale o ciclo de `hoje`, como sempre.
    #[must_use]
    pub fn com_ciclo(mut self, ciclo: Option<Ciclo>) -> Self {
        self.ciclo = ciclo;
        self
    }

    /// Liga de onde vem o ID do Pix dos documentos já ligados (o catálogo de regras): com ele,
    /// `vincular_documento` não liga de novo o comprovante do mesmo Pix (D5).
    #[must_use]
    pub fn com_ids_do_pix(mut self, ids: &'a dyn IdsDoPix) -> Self {
        self.ids_do_pix = Some(ids);
        self
    }

    /// Liga o catálogo de padrões: `propor_padrao` passa a gravar rascunhos.
    #[must_use]
    pub fn com_padroes(mut self, padroes: &'a mut dyn GravadorDePadroes) -> Self {
        self.padroes = Some(padroes);
        self
    }

    /// Os centros que os compromissos do planejamento já usam: um catálogo mínimo para quem
    /// não tem o do livro à mão (a CLI de ensaio).
    ///
    /// # Errors
    /// Falha do planejamento.
    pub fn centros_em_uso(plano: &PlanejamentoSqlite) -> Result<Vec<String>, String> {
        let mut centros: Vec<String> = plano
            .recorrentes(false)
            .map_err(|e| e.to_string())?
            .iter()
            .flat_map(|r| r.versoes.iter().filter_map(|v| v.centro.clone()))
            .collect();
        centros.sort();
        centros.dedup();
        Ok(centros)
    }

    fn visao(&self, hoje: Data) -> Result<VisaoDoPlano, String> {
        match self.ciclo {
            Some(c) => self.plano.visao_para_o_hub_em(c, hoje),
            None => self.plano.visao_para_o_hub(hoje),
        }
        .map_err(|e| e.to_string())
    }

    fn achar(&self, id: &str, hoje: Data) -> Result<OcorrenciaDoHub, String> {
        let v = self.visao(hoje)?;
        v.no_ciclo
            .into_iter()
            .chain(v.em_atraso_de_antes)
            .find(|o| o.id == id)
            .ok_or_else(|| "não achei essa ocorrência no ciclo nem entre as atrasadas".to_owned())
    }

    fn id_de(texto: &str) -> Result<IdOcorrencia, String> {
        IdOcorrencia::de_texto(texto).ok_or_else(|| "id de ocorrência inválido".to_owned())
    }

    fn proposta(
        &mut self,
        alteracao: Alteracao,
        chave: &str,
        descricao: String,
    ) -> Result<Proposto, String> {
        let p = self
            .plano
            .propor(alteracao, ORIGEM_DA_PROPOSTA, chave)
            .map_err(|e| e.to_string())?;
        Ok(Proposto {
            proposta_id: p.id,
            descricao,
        })
    }

    fn centro_canonico(&self, centro: &str) -> Result<String, String> {
        self.centros
            .iter()
            .find(|c| normalizar(c) == normalizar(centro))
            .cloned()
            .ok_or_else(|| "esse centro não existe".to_owned())
    }
}

impl FerramentasDaOrdem for FerramentasSqlite<'_> {
    fn ocorrencias(&mut self, hoje: Data) -> Result<VisaoDoPlano, String> {
        self.visao(hoje)
    }

    fn ocorrencia(&mut self, id: &str, hoje: Data) -> Result<Option<OcorrenciaDoHub>, String> {
        Ok(self.achar(id, hoje).ok())
    }

    fn buscar_compromisso(
        &mut self,
        nome: &str,
        hoje: Data,
    ) -> Result<Vec<CompromissoAchado>, String> {
        let visao = self.visao(hoje)?;
        let todas: Vec<&OcorrenciaDoHub> = visao
            .no_ciclo
            .iter()
            .chain(visao.em_atraso_de_antes.iter())
            .collect();
        let competencia = Competencia::de_data(hoje);
        let mut achados: Vec<CompromissoAchado> = self
            .plano
            .recorrentes(false)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|r| matches!(r.natureza, Natureza::Saida))
            .filter_map(|r| {
                let sim = similaridade(nome, &r.nome);
                (sim >= 50).then(|| {
                    let centro = versao_vigente(&r, competencia)
                        .or_else(|| r.versoes.first())
                        .and_then(|v| v.centro.clone());
                    CompromissoAchado {
                        ocorrencias: todas
                            .iter()
                            .filter(|o| {
                                IdOcorrencia::de_texto(&o.id).is_some_and(|i| i.recorrente == r.id)
                            })
                            .map(|o| (*o).clone())
                            .collect(),
                        recorrente: r.id,
                        nome: r.nome,
                        grupo: r.grupo,
                        centro,
                        similaridade: sim,
                    }
                })
            })
            .collect();
        achados.sort_by(|a, b| {
            b.similaridade
                .cmp(&a.similaridade)
                .then_with(|| a.nome.cmp(&b.nome))
        });
        achados.truncate(5);
        Ok(achados)
    }

    fn catalogo(&mut self) -> Result<CatalogoDaOrdem, String> {
        let grupos = self
            .plano
            .grupos()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|g| g.nome)
            .collect();
        Ok(CatalogoDaOrdem {
            centros: self.centros.clone(),
            grupos,
        })
    }

    fn candidatos_de_conciliacao(
        &mut self,
        ocorrencia: &str,
    ) -> Result<Vec<CandidatoDeMovimento>, String> {
        let id = Self::id_de(ocorrencia)?;
        Ok(self
            .plano
            .candidatos_de_conciliacao(&id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|c| CandidatoDeMovimento {
                movimento: c.movimento.movimento,
                data: c.movimento.data,
                valor: Centavos(c.movimento.valor.0.abs()),
                descricao: c.movimento.descricao,
                contraparte: c.movimento.contraparte,
                diferenca: c.diferenca,
            })
            .collect())
    }

    fn informar_pagamento(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        valor: Centavos,
        data: Data,
        hoje: Data,
        id_do_pix: Option<&str>,
    ) -> Result<Aplicacao, String> {
        if valor.0 <= 0 {
            return Err("o valor deve ser maior que zero".to_owned());
        }
        if data > hoje {
            return Err("a data não pode ser depois do dia da ordem".to_owned());
        }
        let id = Self::id_de(ocorrencia)?;
        let atual = self.achar(ocorrencia, hoje)?;
        if atual.estado == EstadoDaOcorrencia::Conciliada {
            return Err(
                "essa ocorrência já está conciliada: o banco já provou o pagamento".to_owned(),
            );
        }
        // A chave da prova: a mesma ordem na mesma ocorrência não soma de novo, nem por outro
        // provedor, nem depois de o usuário desfazer o pagamento. Com o ID do Pix do
        // comprovante, a chave é o próprio Pix: outra ordem com o mesmo Pix (ou o mesmo
        // comprovante em outro arquivo) devolve o pagamento que já existe (D5).
        let prova = match id_do_pix.and_then(sbf_reconhecimento::pix::id_valido) {
            Some(pix) => format!("pix:{pix}:{ocorrencia}"),
            None => format!("ordem:{ordem_id}:{ocorrencia}"),
        };
        let recibo = self
            .plano
            .aplicar(
                Alteracao::InformarPagamento {
                    ocorrencia: id.clone(),
                    valor,
                    data,
                    prova: Some(prova.clone()),
                    ordem: Some(ordem_id.to_owned()),
                    origem: OrigemDoPagamento::Ordem,
                },
                Autor::Rita,
            )
            .map_err(|e| e.to_string())?;
        let texto = format!(
            "Pagamento informado em {} (vence {}): {} em {}.",
            atual.nome,
            dia(atual.vencimento),
            reais(valor),
            dia(data)
        );
        if !recibo.alteracao_id.is_empty() {
            return Ok(Aplicacao {
                alteracao_id: Some(recibo.alteracao_id),
                descricao: texto,
            });
        }
        // Já estava: acha a alteração da primeira vez, se o pagamento ainda vale.
        let vivo = self
            .plano
            .pagamentos_informados(&id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .any(|p| p.prova.as_deref() == Some(prova.as_str()));
        let anterior = vivo
            .then(|| {
                self.plano
                    .historico(Some(ocorrencia), 500)
                    .ok()?
                    .into_iter()
                    .find(|e| {
                        e.autor == Autor::Rita
                            && matches!(
                                serde_json::from_str::<Alteracao>(&e.alteracao),
                                Ok(Alteracao::InformarPagamento { prova: Some(p), .. }) if p == prova
                            )
                    })
                    .map(|e| e.id)
            })
            .flatten();
        Ok(Aplicacao {
            descricao: if vivo {
                format!("{texto} (já estava registrado)")
            } else {
                "Esse pagamento já foi informado e desfeito: nada foi regravado.".to_owned()
            },
            alteracao_id: anterior,
        })
    }

    fn desfazer_pagamento(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        pagamento: &str,
        hoje: Data,
    ) -> Result<Aplicacao, String> {
        let id = Self::id_de(ocorrencia)?;
        let atual = self.achar(ocorrencia, hoje)?;
        let alvo = atual
            .pagamentos
            .iter()
            .find(|p| p.id == pagamento)
            .ok_or("não achei esse pagamento entre os que valem na ocorrência")?;
        if atual.estado == EstadoDaOcorrencia::Conciliada {
            // O banco diz que pagou: nada se desfaz. Abre o item de Para resolver, como o "Não
            // paguei" do Hub (a recusa é o resultado esperado; só o item importa).
            let _ = self.plano.desfazer_pagamento_do_hub(
                &format!("rita:{ordem_id}:desfazer:{pagamento}"),
                &id,
                &atual.revisao,
                pagamento,
                Autor::Rita,
                hoje,
            );
            return Err("essa ocorrência já está conciliada: o banco diz que pagou. Nada foi desfeito; abri um item em Para resolver para o usuário decidir.".to_owned());
        }
        let texto = format!(
            "Desfiz o pagamento informado de {} em {} ({}).",
            reais(alvo.valor),
            dia(alvo.data),
            atual.nome
        );
        let recibo = self
            .plano
            .aplicar(
                Alteracao::DesfazerPagamento {
                    pagamento: pagamento.to_owned(),
                },
                Autor::Rita,
            )
            .map_err(|e| e.to_string())?;
        Ok(Aplicacao {
            alteracao_id: Some(recibo.alteracao_id).filter(|i| !i.is_empty()),
            descricao: texto,
        })
    }

    fn vincular_documento(
        &mut self,
        _ordem_id: &str,
        ocorrencia: &str,
        sha256: &str,
        nome: &str,
        data: Option<Data>,
        id_do_pix: Option<&str>,
    ) -> Result<Aplicacao, String> {
        let id = Self::id_de(ocorrencia)?;
        // O mesmo Pix, outro arquivo (um print, uma segunda via): é a mesma prova (D5).
        if let Some(ids) = self.ids_do_pix {
            let alvo = AlvoDoDocumento::Ocorrencia { id: id.clone() };
            if mesma_prova_do_pix(&*self.plano, ids, &alvo, sha256, id_do_pix)
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Ok(Aplicacao {
                    alteracao_id: None,
                    descricao: "O mesmo Pix (mesmo ID do Pix) já estava ligado a essa ocorrência por outro comprovante: é a mesma prova, nada foi ligado de novo.".to_owned(),
                });
            }
        }
        let recibo = self
            .plano
            .aplicar(
                Alteracao::VincularDocumento {
                    alvo: AlvoDoDocumento::Ocorrencia { id },
                    sha256: sha256.to_owned(),
                    tipo_documento: TipoDeDocumento::Comprovante,
                    nome: nome.to_owned(),
                    data,
                },
                Autor::Rita,
            )
            .map_err(|e| e.to_string())?;
        Ok(if recibo.alteracao_id.is_empty() {
            Aplicacao {
                alteracao_id: None,
                descricao: "O documento já estava ligado a essa ocorrência.".to_owned(),
            }
        } else {
            Aplicacao {
                alteracao_id: Some(recibo.alteracao_id),
                descricao: "Documento ligado à ocorrência.".to_owned(),
            }
        })
    }

    fn propor_conciliacao(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        movimento: &str,
    ) -> Result<Proposto, String> {
        let id = Self::id_de(ocorrencia)?;
        let candidato = self
            .candidatos_de_conciliacao(ocorrencia)?
            .into_iter()
            .find(|c| c.movimento == movimento)
            .ok_or("esse movimento não é candidato dessa ocorrência")?;
        let descricao = format!(
            "Conciliar a ocorrência com o movimento de {}, {}.",
            dia(candidato.data),
            reais(candidato.valor)
        );
        // Aprovar a proposta É a confirmação do usuário: a conciliação vale confirmada.
        let alt = Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: id,
                movimento: movimento.to_owned(),
                valor: candidato.valor,
                data: candidato.data,
                confirmada: true,
            },
        };
        self.proposta(
            alt,
            &format!("{ORIGEM_DA_PROPOSTA}:{ordem_id}:conciliar:{ocorrencia}:{movimento}"),
            descricao,
        )
    }

    fn propor_compromisso_avulso(
        &mut self,
        ordem_id: &str,
        novo: &NovoAvulso,
        dia_do_pagamento: Data,
    ) -> Result<Proposto, String> {
        let nome = novo.nome.trim();
        if nome.is_empty() || nome.chars().count() > 120 {
            return Err("o nome do compromisso deve ter de 1 a 120 caracteres".to_owned());
        }
        if novo.valor.0 <= 0 {
            return Err("o valor deve ser maior que zero".to_owned());
        }
        let catalogo = self.catalogo()?;
        let grupo = catalogo
            .grupos
            .iter()
            .find(|g| normalizar(g) == normalizar(&novo.grupo))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "esse grupo não existe; os grupos são: {}",
                    catalogo.grupos.join(", ")
                )
            })?;
        let centro = novo
            .centro
            .as_deref()
            .map(|c| self.centro_canonico(c))
            .transpose()?;
        let competencia = Competencia::de_data(dia_do_pagamento);
        let alt = Alteracao::CriarComPagamento {
            recorrente: NovoRecorrente {
                nome: nome.to_owned(),
                grupo: grupo.clone(),
                subgrupo: None,
                posicao: 1000,
                natureza: Natureza::Saida,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde: competencia,
                    valor: Some(novo.valor),
                    certeza: Certeza::Confirmado,
                    fonte: Fonte::Ia,
                    frequencia: Frequencia::Unica {
                        data: dia_do_pagamento,
                    },
                    conta: None,
                    centro: centro.clone(),
                    fornecedor: None,
                    categoria: None,
                    nota: None,
                },
            },
            valor: novo.valor,
            data: dia_do_pagamento,
            ordem: Some(ordem_id.to_owned()),
            origem: OrigemDoPagamento::Ordem,
        };
        let descricao = format!(
            "Criar o compromisso avulso \u{201c}{nome}\u{201d} (grupo {grupo}{}) em {}, já com o pagamento informado de {}.",
            centro
                .as_deref()
                .map_or(String::new(), |c| format!(", centro {c}")),
            dia(dia_do_pagamento),
            reais(novo.valor)
        );
        self.proposta(
            alt,
            &format!(
                "{ORIGEM_DA_PROPOSTA}:{ordem_id}:avulso:{}",
                normalizar(nome).replace(' ', "-")
            ),
            descricao,
        )
    }

    fn propor_mudanca_de_centro(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        centro: &str,
    ) -> Result<Proposto, String> {
        let id = Self::id_de(ocorrencia)?;
        let centro = self.centro_canonico(centro)?;
        let rec = self
            .plano
            .recorrente(&id.recorrente)
            .map_err(|e| e.to_string())?
            .ok_or("não achei o compromisso dessa ocorrência")?;
        let atual = versao_vigente(&rec, id.competencia)
            .or_else(|| rec.versoes.first())
            .and_then(|v| v.centro.clone());
        let alt = Alteracao::Editar {
            recorrente: rec.id.clone(),
            escopo: Escopo::SoEsteMes(id.competencia),
            mudanca: MudancaDeVersao {
                centro: Some(Some(centro.clone())),
                ..MudancaDeVersao::default()
            },
            versao_base: rec.versao_do_registro,
        };
        let descricao = format!(
            "Mudar o centro de {} ({}) de {} para {centro}, só esta ocorrência.",
            rec.nome,
            id.competencia,
            atual.as_deref().unwrap_or("sem centro"),
        );
        self.proposta(
            alt,
            &format!("{ORIGEM_DA_PROPOSTA}:{ordem_id}:centro:{ocorrencia}"),
            descricao,
        )
    }

    fn propor_pausa(&mut self, pedido: &PedidoDePausa<'_>) -> Result<Proposto, String> {
        let rec = self.compromisso_para_pausar(pedido.compromisso, pedido.hoje)?;
        if rec.excluido.is_some() {
            return Err("esse compromisso está excluído: não há o que pausar".to_owned());
        }
        if rec.arquivado {
            return Err("esse compromisso está arquivado: não há o que pausar".to_owned());
        }
        if !matches!(rec.natureza, Natureza::Saida) {
            return Err(format!(
                "{} não é uma saída (pagamento): só se pausa saída",
                rec.nome
            ));
        }
        if let Some(c) = &rec.cancelamento {
            return Err(format!(
                "esse compromisso já está cancelado desde {}: não há o que pausar",
                mes_e_ano(c.desde)
            ));
        }
        // A data tem de fazer sentido: até 24 meses depois do mês do ciclo da ordem (ou de hoje),
        // até 24 meses antes de hoje, e nunca antes de o compromisso existir. A recusa volta à
        // Rita, que pergunta ao usuário em vez de chutar.
        let limite = mes_de_referencia(pedido.ciclo, pedido.hoje).somar_meses(MESES_DA_PAUSA);
        if pedido.desde > limite {
            return Err(format!(
                "o mês {} está a mais de 24 meses à frente (o último possível é {}): confira o ano com o usuário (`perguntar`). Nada foi proposto.",
                mes_e_ano(pedido.desde),
                mes_e_ano(limite)
            ));
        }
        let mais_antigo = Competencia::de_data(pedido.hoje).somar_meses(-MESES_DA_PAUSA);
        if pedido.desde < mais_antigo {
            return Err(format!(
                "o mês {} tem mais de 24 meses: confira o ano com o usuário (`perguntar`). Nada foi proposto.",
                mes_e_ano(pedido.desde)
            ));
        }
        if let Some(primeira) = rec.versoes.first()
            && pedido.desde < primeira.desde
        {
            return Err(format!(
                "o compromisso só existe a partir de {}: pergunte ao usuário o mês. Nada foi proposto.",
                mes_e_ano(primeira.desde)
            ));
        }
        // Sobreposição com outra pausa (a vazia, de fim igual ao início, não conta).
        let fim_novo = pedido.ate;
        if let Some(p) = rec.pausas.iter().find(|p| {
            p.ate != Some(p.desde)
                && fim_novo.is_none_or(|f| p.desde < f)
                && p.ate.is_none_or(|a| a > pedido.desde)
        }) {
            return Err(match p.ate {
                None => format!(
                    "esse compromisso já está pausado desde {} (sem data para voltar). Se a ordem é voltar, use `propor_retomada`; senão, pergunte ao usuário.",
                    mes_e_ano(p.desde)
                ),
                Some(a) => format!(
                    "já há uma pausa nesse período (de {} a {}). Pergunte ao usuário o que fazer.",
                    mes_e_ano(p.desde),
                    mes_e_ano(a.somar_meses(-1))
                ),
            });
        }
        let motivo = pedido.motivo.trim();
        if motivo.is_empty() {
            return Err("falta o motivo da pausa".to_owned());
        }
        let periodo = match pedido.ate {
            None => format!("a partir de {}", mes_e_ano(pedido.desde)),
            Some(ate) => format!(
                "de {} até {} (sem incluir {})",
                mes_e_ano(pedido.desde),
                mes_e_ano(ate),
                mes_e_ano(ate)
            ),
        };
        let descricao = format!(
            "Pausar {} {periodo} — {motivo}. Fica o previsto, a pagar R$ 0.",
            rec.nome
        );
        let alt = Alteracao::Pausar {
            recorrente: rec.id.clone(),
            desde: pedido.desde,
            ate: pedido.ate,
            motivo: motivo.to_owned(),
            versao_base: rec.versao_do_registro,
        };
        // A chave leva o fim: a mesma ordem com outro intervalo é outra proposta, e aceitar aplica
        // exatamente o que foi mostrado.
        let fim = pedido
            .ate
            .map_or_else(|| "aberta".to_owned(), |a| a.to_string());
        self.proposta(
            alt,
            &format!(
                "{ORIGEM_DA_PROPOSTA}:{}:pausar:{}:{}:{fim}",
                pedido.ordem_id, rec.id, pedido.desde
            ),
            descricao,
        )
    }

    fn propor_retomada(&mut self, pedido: &PedidoDeRetomada<'_>) -> Result<Proposto, String> {
        let rec = self.compromisso_para_pausar(pedido.compromisso, pedido.hoje)?;
        // A mesma regra de `Retomar`: a pausa que começou antes da retomada e ainda cobre o mês.
        let pausa = rec
            .pausas
            .iter()
            .filter(|p| p.desde < pedido.desde && p.ate.is_none_or(|a| a > pedido.desde))
            .max_by_key(|p| p.desde)
            .ok_or_else(|| {
                "não há pausa para retomar nesse mês (a retomada precisa ser depois do começo de uma pausa que ainda cobre esse mês)".to_owned()
            })?;
        let descricao = format!(
            "Retomar {} a partir de {} (estava pausado desde {}). Volta a gerar o que pagar.",
            rec.nome,
            mes_e_ano(pedido.desde),
            mes_e_ano(pausa.desde)
        );
        let alt = Alteracao::Retomar {
            recorrente: rec.id.clone(),
            desde: pedido.desde,
            versao_base: rec.versao_do_registro,
        };
        self.proposta(
            alt,
            &format!(
                "{ORIGEM_DA_PROPOSTA}:{}:retomar:{}:{}",
                pedido.ordem_id, rec.id, pedido.desde
            ),
            descricao,
        )
    }

    fn propor_padrao(&mut self, pedido: &PedidoDePadrao<'_>) -> Result<Proposto, String> {
        if self.padroes.is_none() {
            return Err("rascunho de padrão não está disponível nesta instalação".to_owned());
        }
        let definicao = match (pedido.compromisso, pedido.definicao) {
            (Some(compromisso), _) => self.definicao_do_favorecido(compromisso, pedido)?,
            (None, Some(d)) => d.clone(),
            (None, None) => {
                return Err(
                    "informe o `compromisso` a que os Pix do favorecido levam (ou uma `definicao`)"
                        .to_owned(),
                );
            }
        };
        let Some(g) = self.padroes.as_deref_mut() else {
            return Err("rascunho de padrão não está disponível nesta instalação".to_owned());
        };
        let nome = if pedido.nome.trim().is_empty() {
            pedido.descricao
        } else {
            pedido.nome
        };
        let (proposta_id, descricao) =
            g.gravar(pedido.ordem_id, nome, pedido.motivo, &definicao)?;
        Ok(Proposto {
            proposta_id,
            descricao,
        })
    }

    fn procurar_para_tras(
        &mut self,
        alvo: &str,
        pistas: &[PistaDoDocumento],
        hoje: Data,
    ) -> Result<BuscaParaTras, String> {
        let alvo = self.alvo_do_compromisso(alvo, hoje)?;
        let r = para_tras::procurar_para_tras_com_pistas(
            &*self.plano,
            self.plano.movimentos.as_ref(),
            &alvo,
            pistas,
            hoje,
        )?;
        let compromisso = self.nome_do_compromisso(&alvo)?;
        Ok(BuscaParaTras {
            compromisso,
            exatas: r.exatas.into_iter().map(sem_dado_sensivel).collect(),
            ambiguas: r.ambiguas.into_iter().map(sem_dado_sensivel).collect(),
            ja_ligadas: r.ja_ligadas,
        })
    }

    fn propor_conciliacao_de_debito(
        &mut self,
        ordem_id: &str,
        achado: &AchadoParaTras,
    ) -> Result<Proposto, String> {
        let id = Self::id_de(&achado.ocorrencia)?;
        self.plano
            .recorrente(&id.recorrente)
            .map_err(|e| e.to_string())?
            .ok_or("não achei o compromisso dessa ocorrência")?;
        // O débito é revalidado no extrato: nada de id que veio de fora do que a busca achou.
        let movimento = self
            .plano
            .movimentos
            .movimentos(achado.data, achado.data)
            .into_iter()
            .find(|m| {
                m.movimento == achado.movimento
                    && m.valor.0 < 0
                    && m.valor.0.abs() == achado.valor.0
            })
            .ok_or("esse débito não está mais no extrato")?;
        if !self
            .plano
            .conciliacoes_do_movimento(&movimento.movimento)
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Err("esse débito já está ligado a uma ocorrência".to_owned());
        }
        if self
            .plano
            .conciliacao_desfeita(&id, &movimento.movimento)
            .map_err(|e| e.to_string())?
        {
            return Err("o usuário já desfez essa ligação: não se propõe de novo".to_owned());
        }
        let descricao = format!(
            "Conciliar {} de {} com o Pix de {}, {}.",
            achado.nome,
            achado.competencia,
            dia(achado.data),
            reais(achado.valor)
        );
        // Aprovar a proposta É a confirmação do usuário: a conciliação vale confirmada.
        let alt = Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: id,
                movimento: movimento.movimento.clone(),
                valor: achado.valor,
                data: achado.data,
                confirmada: true,
            },
        };
        self.proposta(
            alt,
            &format!(
                "{ORIGEM_DA_PROPOSTA}:{ordem_id}:conciliar:{}:{}",
                achado.ocorrencia, movimento.movimento
            ),
            descricao,
        )
    }
}

/// O achado sem o que não pode chegar ao modelo: some o documento da contraparte e a conta
/// do extrato; fica o id do movimento, que o laço troca por um apelido.
fn sem_dado_sensivel(a: Achado) -> AchadoParaTras {
    AchadoParaTras {
        ocorrencia: a.ocorrencia.to_string(),
        nome: a.nome,
        competencia: a.ocorrencia.competencia.to_string(),
        vencimento: a.vencimento,
        previsto: a.previsto,
        movimento: a.movimento.movimento,
        data: a.movimento.data,
        valor: Centavos(a.movimento.valor.0.abs()),
        favorecido: a.movimento.contraparte.filter(|c| !c.trim().is_empty()),
        debitos_do_conjunto: a.debitos_do_conjunto,
        motivo: a.motivo,
        diferenca: a.diferenca,
    }
}

/// `MM/AAAA`, como a Tela do celular escreve o mês.
fn mes_e_ano(c: Competencia) -> String {
    format!("{:02}/{:04}", c.mes, c.ano)
}

impl FerramentasSqlite<'_> {
    /// O compromisso que a ordem cita (id, id de ocorrência ou nome), lido por inteiro.
    fn compromisso_para_pausar(
        &mut self,
        texto: &str,
        hoje: Data,
    ) -> Result<sbf_planejamento::Recorrente, String> {
        let id = match self.alvo_do_compromisso(texto, hoje)? {
            Alvo::Compromisso(id) => id,
            Alvo::Ocorrencia(o) => o.recorrente,
        };
        self.plano
            .recorrente(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "não achei esse compromisso".to_owned())
    }

    /// O alvo da busca: o id de uma ocorrência, o id de um compromisso ou o nome dele.
    fn alvo_do_compromisso(&mut self, texto: &str, hoje: Data) -> Result<Alvo, String> {
        let texto = texto.trim();
        if let Some(id) = IdOcorrencia::de_texto(texto)
            && self
                .plano
                .recorrente(&id.recorrente)
                .map_err(|e| e.to_string())?
                .is_some()
        {
            return Ok(Alvo::Ocorrencia(id));
        }
        if self
            .plano
            .recorrente(texto)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Ok(Alvo::Compromisso(texto.to_owned()));
        }
        let achados = self.buscar_compromisso(texto, hoje)?;
        match achados.as_slice() {
            [] => Err("não achei um compromisso com esse nome".to_owned()),
            [unico] if unico.similaridade >= 70 => Ok(Alvo::Compromisso(unico.recorrente.clone())),
            [primeiro, segundo, ..]
                if primeiro.similaridade >= 70 && primeiro.similaridade > segundo.similaridade =>
            {
                Ok(Alvo::Compromisso(primeiro.recorrente.clone()))
            }
            varios => Err(format!(
                "mais de um compromisso parecido ({}): use o id de um deles, de `buscar_compromisso`",
                varios
                    .iter()
                    .map(|a| a.nome.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn nome_do_compromisso(&self, alvo: &Alvo) -> Result<String, String> {
        let id = match alvo {
            Alvo::Compromisso(id) => id.as_str(),
            Alvo::Ocorrencia(o) => o.recorrente.as_str(),
        };
        Ok(self
            .plano
            .recorrente(id)
            .map_err(|e| e.to_string())?
            .map(|r| r.nome)
            .unwrap_or_default())
    }

    /// A definição "Pix para o favorecido deste compromisso → este compromisso": o documento
    /// do favorecido é resolvido localmente (os débitos já conciliados ao compromisso, ou o
    /// comprovante da ordem) e só vai para o rascunho no cofre.
    fn definicao_do_favorecido(
        &mut self,
        compromisso: &str,
        pedido: &PedidoDePadrao<'_>,
    ) -> Result<Value, String> {
        let alvo = self.alvo_do_compromisso(compromisso, pedido.hoje)?;
        let nome = self.nome_do_compromisso(&alvo)?;
        let documentos = documentos_do_compromisso(
            &*self.plano,
            self.plano.movimentos.as_ref(),
            &alvo,
            pedido.pistas,
            pedido.hoje,
        )?;
        if documentos.is_empty() {
            return Err("não consegui identificar o favorecido desse compromisso: faltam Pix já conciliados a ele (ou um comprovante com o favorecido)".to_owned());
        }
        let mut d = Definicao::simples("pix-do-favorecido", "x");
        d.aplica_a = vec![TipoDeEntrada::Registro];
        d.detectar.todos = vec![Condicao::ContraparteDoc(documentos.into_iter().collect())];
        d.extrair.insert(
            "favorecido".into(),
            Extracao {
                regex: "(.+)".into(),
                grupo: 1,
                formato: Formato::Texto,
                fonte: FonteDaExtracao::Contraparte,
            },
        );
        d.propor = vec![ModeloDeProposta::ConciliarOcorrencia {
            janela_dias: u32::try_from(FOLGA_DE_DIAS).unwrap_or(5),
            compromisso: Some(nome),
        }];
        serde_json::to_value(d).map_err(|e| e.to_string())
    }
}
