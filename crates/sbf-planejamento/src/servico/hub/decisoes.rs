//! As perguntas dos vigias vistas pelo Chico Hub (spec 19 §7).
//!
//! A visão não leva CPF, CNPJ, conta, texto nem nome de arquivo do documento, saldo nem id de
//! movimento: do achado vão a data, o valor, o favorecido (a máscara é de quem monta a Tela) e
//! uma [`chave_do_achado_no_hub`] opaca, com a qual a resposta volta.

use rusqlite::{TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::{PlanejamentoSqlite, ResultadoDoHub, acao_ja_aplicada, guardar_acao, ocorrencia_atual};
use crate::banco::{self, rfc3339};
use crate::escrita::desfazer_na;
use crate::{
    Achado, Autor, Centavos, Certeza, Competencia, Data, ErroDoPlanejamento, Fonte, Frequencia,
    IdOcorrencia, Motivo, Natureza, NovoRecorrente, Pergunta, Planejamento, Prazo, PreTeste,
    Procura, Resposta, Resultado, Versao,
};

/// O tipo gravado em `hub_acao` para uma resposta.
const TIPO_DECIDIR: &str = "decidir_pergunta";
/// Quantos compromissos abertos se oferecem a "ligar a um que já existe" (o limite do seletor).
pub const MAXIMO_DE_LIGAVEIS: usize = 20;
/// Quantas respostas dadas pelo Hub continuam com "Desfazer".
pub const MAXIMO_DE_RESPONDIDAS: usize = 10;
/// Onde entra, no grupo, o compromisso criado pelo celular: no fim.
const POSICAO_NO_FIM: i64 = 1_000;

/// A frase de quando a pergunta já não existe.
pub const JA_RESOLVIDO: &str = "Isto já foi resolvido.";

/// A chave opaca de um achado (o movimento ou o sha256) nas ações do Hub.
#[must_use]
pub fn chave_do_achado_no_hub(chave: &str) -> String {
    Sha256::digest(chave.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Um candidato de uma pergunta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AchadoDoVigiaNoHub {
    pub chave: String,
    pub documento: bool,
    /// A contraparte do movimento (ou a descrição do banco), ou o favorecido do documento.
    pub quem: Option<String>,
    pub data: Option<Data>,
    /// Em módulo.
    pub valor: Option<Centavos>,
}

/// Uma ocorrência em aberto à qual um documento sem dono pode ser ligado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LigavelNoHub {
    pub ocorrencia: String,
    pub nome: String,
    pub vencimento: Data,
    pub previsto: Option<Centavos>,
}

/// Uma pergunta dos vigias, com o que a Tela precisa para perguntar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerguntaDoVigiaNoHub {
    pub id: String,
    pub motivo: Motivo,
    pub ocorrencia: Option<String>,
    pub compromisso: Option<String>,
    pub vencimento: Option<Data>,
    pub previsto: Option<Centavos>,
    pub informado: Option<Centavos>,
    pub achados: Vec<AchadoDoVigiaNoHub>,
    /// O texto ou nome que o vigia procura (nunca o documento).
    pub procura: Option<String>,
    pub pre_teste: Option<PreTeste>,
    /// Só no Sem dono: os grupos para um compromisso novo.
    pub grupos: Vec<String>,
    /// Só no Sem dono: a quem ligar, o mais parecido em valor primeiro.
    pub ligaveis: Vec<LigavelNoHub>,
    /// Havia mais do que [`MAXIMO_DE_LIGAVEIS`].
    pub mais_ligaveis: bool,
}

/// Uma resposta dada pelo Hub que ainda se desfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespondidaNoHub {
    pub pergunta: String,
    /// O id no histórico.
    pub alteracao: String,
    pub resumo: String,
}

/// A resposta como o celular a manda (§5 da spec 19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscolhaNoHub {
    Escolher {
        achado: String,
    },
    Nenhum,
    SoNesteMes {
        achado: String,
    },
    AlargarFaixa {
        achado: String,
    },
    NaoE,
    ValeOBanco,
    ValeOInformado,
    /// `grupo` é a [`chave_do_achado_no_hub`] do nome do grupo (vale também para o repetido).
    NovoUnico {
        nome: String,
        grupo: String,
    },
    NovoRepetido {
        nome: String,
        grupo: String,
        anual: bool,
    },
    LigarA {
        ocorrencia: String,
    },
    NaoEMeu,
    Ativar,
    Descartar,
}

impl EscolhaNoHub {
    fn rotulo(&self) -> &'static str {
        match self {
            Self::Escolher { .. } => "é este",
            Self::Nenhum => "nenhum deles",
            Self::SoNesteMes { .. } => "sim, só neste mês",
            Self::AlargarFaixa { .. } => "sim, e a faixa foi alargada",
            Self::NaoE => "não é",
            Self::ValeOBanco => "vale o banco",
            Self::ValeOInformado => "vale o informado",
            Self::NovoUnico { .. } => "compromisso novo, uma vez só",
            Self::NovoRepetido { .. } => "compromisso novo que se repete",
            Self::LigarA { .. } => "ligado a um compromisso",
            Self::NaoEMeu => "não é meu",
            Self::Ativar => "vigia ativado",
            Self::Descartar => "vigia descartado",
        }
    }
}

fn valor_do_achado(a: &Achado) -> Option<Centavos> {
    match a {
        Achado::Movimento(m) => Some(Centavos(m.valor.0.abs())),
        Achado::Documento(d) => d.valor.map(|v| Centavos(v.0.abs())),
    }
}

fn achado_do_hub(a: &Achado) -> AchadoDoVigiaNoHub {
    let (quem, data) = match a {
        Achado::Movimento(m) => (
            m.contraparte.clone().or_else(|| Some(m.descricao.clone())),
            Some(m.data),
        ),
        Achado::Documento(d) => (d.favorecido.clone(), d.data.or(d.vencimento)),
    };
    AchadoDoVigiaNoHub {
        chave: chave_do_achado_no_hub(a.chave()),
        documento: matches!(a, Achado::Documento(_)),
        quem: quem.filter(|q| !q.trim().is_empty()),
        data,
        valor: valor_do_achado(a),
    }
}

/// O compromisso que "compromisso novo" cria a partir do documento da pergunta.
fn compromisso_do_documento(
    p: &Pergunta,
    nome: &str,
    grupo: &str,
    repete: Option<bool>,
    hoje: Data,
) -> Option<NovoRecorrente> {
    let Some(Achado::Documento(d)) = p.achados.first() else {
        return None;
    };
    let data = d.vencimento.or(d.data).unwrap_or(hoje);
    let desde = Competencia::de_data(data);
    let frequencia = match repete {
        None => Frequencia::Unica { data },
        Some(false) => Frequencia::Mensal { dia: data.dia },
        Some(true) => Frequencia::Anual {
            mes: data.mes,
            dia: data.dia,
        },
    };
    Some(NovoRecorrente {
        nome: nome.to_owned(),
        grupo: grupo.to_owned(),
        subgrupo: None,
        posicao: POSICAO_NO_FIM,
        natureza: if d.tipo == "contracheque" {
            Natureza::Entrada
        } else {
            Natureza::Saida
        },
        prazo: Prazo::SemFim,
        primeira_versao: Versao {
            id: String::new(),
            desde,
            valor: d.valor.map(|v| Centavos(v.0.abs())),
            certeza: Certeza::Confirmado,
            fonte: Fonte::Usuario,
            frequencia,
            conta: None,
            centro: None,
            fornecedor: None,
            categoria: None,
            nota: None,
        },
    })
}

impl PlanejamentoSqlite {
    /// As perguntas abertas, como o Hub as mostra.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn perguntas_para_o_hub(&self, hoje: Data) -> Resultado<Vec<PerguntaDoVigiaNoHub>> {
        let perguntas = self.perguntas(hoje)?;
        if perguntas.is_empty() {
            return Ok(Vec::new());
        }
        let c = self.banco.conexao();
        let sem_dono = perguntas.iter().any(|p| p.motivo == Motivo::SemDono);
        let (grupos, abertas) = if sem_dono {
            let mut grupos = self.grupos()?;
            grupos.sort_by_key(|g| g.posicao);
            let visao = self.visao_para_o_hub(hoje)?;
            let abertas: Vec<LigavelNoHub> = visao
                .em_atraso_de_antes
                .into_iter()
                .chain(visao.no_ciclo)
                .filter(|o| o.informado.0 == 0 && o.conciliado.0 == 0)
                .map(|o| LigavelNoHub {
                    ocorrencia: o.id,
                    nome: o.nome,
                    vencimento: o.vencimento,
                    previsto: o.previsto,
                })
                .collect();
            (grupos.into_iter().map(|g| g.nome).collect(), abertas)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut saida = Vec::with_capacity(perguntas.len());
        for p in perguntas {
            let ocorrencia = match &p.ocorrencia {
                Some(id) => ocorrencia_atual(c, &self.calculadora, id, hoje)?,
                None => None,
            };
            let procura = match (&p.ocorrencia, &p.vigia) {
                (Some(id), Some(vigia)) => banco::ler_vigias(c, Some(&id.recorrente))?
                    .iter()
                    .filter(|l| l.desde <= id.competencia)
                    .max_by_key(|l| l.desde)
                    .and_then(|l| l.vigias.iter().find(|v| v.id == *vigia))
                    .and_then(|v| {
                        let quem = match &v.procura {
                            Procura::Banco { quem, .. } | Procura::Documento { quem, .. } => quem,
                        };
                        quem.nome.clone().or_else(|| quem.texto.clone())
                    }),
                _ => None,
            };
            let achados: Vec<AchadoDoVigiaNoHub> = p.achados.iter().map(achado_do_hub).collect();
            let (mut ligaveis, grupos) = if p.motivo == Motivo::SemDono {
                (abertas.clone(), grupos.clone())
            } else {
                (Vec::new(), Vec::new())
            };
            if let Some(valor) = achados.first().and_then(|a| a.valor) {
                ligaveis.sort_by_key(|l| {
                    l.previsto
                        .map_or(i64::MAX, |p| p.0.saturating_sub(valor.0).saturating_abs())
                });
            }
            let mais_ligaveis = ligaveis.len() > MAXIMO_DE_LIGAVEIS;
            ligaveis.truncate(MAXIMO_DE_LIGAVEIS);
            saida.push(PerguntaDoVigiaNoHub {
                id: p.id,
                motivo: p.motivo,
                ocorrencia: p.ocorrencia.map(|o| o.to_string()),
                compromisso: ocorrencia.as_ref().map(|o| o.nome.clone()),
                vencimento: ocorrencia.as_ref().map(|o| o.vencimento),
                previsto: ocorrencia.as_ref().and_then(|o| o.previsto),
                informado: ocorrencia.as_ref().and_then(|o| o.pago_informado),
                achados,
                procura,
                pre_teste: p.pre_teste,
                grupos,
                ligaveis,
                mais_ligaveis,
            });
        }
        Ok(saida)
    }

    /// Responde uma pergunta, vindo do Hub, com autor `Hub`, uma vez só por `acao_id`. A
    /// pergunta que já não existe devolve [`JA_RESOLVIDO`], sem gravar nada.
    ///
    /// A resposta grava na transação de `responder` (idempotente pelo id da pergunta) e o id da
    /// ação logo depois: se o computador cair entre as duas, o reenvio não acha mais a pergunta
    /// e responde [`JA_RESOLVIDO`] sem aplicar de novo.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn responder_do_hub(
        &mut self,
        acao_id: &str,
        pergunta: &str,
        escolha: &EscolhaNoHub,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        if let Some(mensagem) = acao_ja_aplicada(self.banco.conexao(), acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let Some(p) = self.perguntas(hoje)?.into_iter().find(|p| p.id == pergunta) else {
            return Ok(ResultadoDoHub::JaAplicada {
                mensagem: JA_RESOLVIDO.to_owned(),
            });
        };
        let recusa = |m: &str| {
            Ok(ResultadoDoHub::RecusadaComMensagem {
                motivo: super::MotivoDaRecusa::NaoAplicavel,
                mensagem: m.to_owned(),
            })
        };
        let achado = |chave: &str| {
            p.achados
                .iter()
                .find(|a| chave_do_achado_no_hub(a.chave()) == chave)
                .map(|a| a.chave().to_owned())
        };
        let grupos = self.grupos()?;
        let grupo_de = |chave: &str| {
            grupos
                .iter()
                .find(|g| chave_do_achado_no_hub(&g.nome) == chave)
                .map(|g| g.nome.clone())
        };
        let resposta = match escolha {
            EscolhaNoHub::Escolher { achado: c } => {
                achado(c).map(|achado| Resposta::Escolher { achado })
            }
            EscolhaNoHub::SoNesteMes { achado: c } => {
                achado(c).map(|achado| Resposta::SoNesteMes { achado })
            }
            EscolhaNoHub::AlargarFaixa { achado: c } => {
                achado(c).map(|achado| Resposta::AlargarFaixa { achado })
            }
            EscolhaNoHub::Nenhum => Some(Resposta::Nenhum),
            EscolhaNoHub::NaoE => Some(Resposta::NaoE),
            EscolhaNoHub::ValeOBanco => Some(Resposta::ValeOBanco),
            EscolhaNoHub::ValeOInformado => Some(Resposta::ValeOInformado),
            EscolhaNoHub::NovoUnico { nome, grupo } => grupo_de(grupo)
                .and_then(|g| compromisso_do_documento(&p, nome, &g, None, hoje))
                .map(|r| Resposta::CompromissoNovo {
                    recorrente: Box::new(r),
                    vigiar: false,
                }),
            EscolhaNoHub::NovoRepetido { nome, grupo, anual } => grupo_de(grupo)
                .and_then(|g| compromisso_do_documento(&p, nome, &g, Some(*anual), hoje))
                .map(|r| Resposta::CompromissoNovo {
                    recorrente: Box::new(r),
                    vigiar: true,
                }),
            EscolhaNoHub::LigarA { ocorrencia } => {
                IdOcorrencia::de_texto(ocorrencia).map(|ocorrencia| Resposta::LigarA { ocorrencia })
            }
            EscolhaNoHub::NaoEMeu => Some(Resposta::NaoEMeu),
            EscolhaNoHub::Ativar => Some(Resposta::Ativar),
            EscolhaNoHub::Descartar => Some(Resposta::Descartar),
        };
        let Some(resposta) = resposta else {
            return recusa("A pergunta mudou; abra de novo.");
        };
        let nome = match (&p.ocorrencia, escolha) {
            (Some(id), _) => {
                ocorrencia_atual(self.banco.conexao(), &self.calculadora, id, hoje)?.map(|o| o.nome)
            }
            (
                None,
                EscolhaNoHub::NovoUnico { nome, .. } | EscolhaNoHub::NovoRepetido { nome, .. },
            ) => Some(nome.clone()),
            _ => None,
        };
        let recibo = match self.responder(pergunta, resposta, hoje, &Autor::Hub) {
            Ok(r) => r,
            Err(ErroDoPlanejamento::Banco(m)) => return Err(ErroDoPlanejamento::Banco(m)),
            Err(ErroDoPlanejamento::NaoEncontrado(_)) => {
                return recusa("Isso não existe mais; abra de novo.");
            }
            Err(_) => return recusa("O computador não aceitou esta resposta; confira na janela."),
        };
        let nome = nome.unwrap_or_else(|| "Documento".to_owned());
        let mensagem = format!("{nome}: {}.", escolha.rotulo());
        let agora = rfc3339(self.agora());
        guardar_acao(
            self.banco.conexao(),
            acao_id,
            TIPO_DECIDIR,
            &mensagem,
            Some(&recibo.alteracao_id),
            &agora,
        )?;
        Ok(ResultadoDoHub::Aplicada {
            mensagem,
            pagamento_id: None,
        })
    }

    /// As respostas do Hub que ainda se desfazem, a mais nova primeiro.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn respondidas_no_hub(&self) -> Resultado<Vec<RespondidaNoHub>> {
        let mut st = self.banco.conexao().prepare(
            "SELECT r.pergunta, r.historico_id, json_extract(a.resultado, '$.mensagem')
             FROM hub_acao a
             JOIN vigia_respostas r
               ON r.historico_id = json_extract(a.resultado, '$.pagamento_id')
             WHERE a.tipo = ?1
               AND r.historico_id NOT IN (SELECT original_id FROM desfeitos)
             ORDER BY a.rowid DESC LIMIT ?2",
        )?;
        let linhas = st
            .query_map(
                params![
                    TIPO_DECIDIR,
                    i64::try_from(MAXIMO_DE_RESPONDIDAS).unwrap_or(10)
                ],
                |l| {
                    Ok(RespondidaNoHub {
                        pergunta: l.get(0)?,
                        alteracao: l.get(1)?,
                        resumo: l.get(2)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(linhas)
    }

    /// "Desfazer" uma resposta dada pelo Hub, uma vez só por `acao_id`. Só desfaz o que o
    /// próprio Hub respondeu.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn desfazer_resposta_do_hub(
        &mut self,
        acao_id: &str,
        alteracao: &str,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        if !banco::existe(
            &tx,
            "SELECT 1 FROM hub_acao
             WHERE tipo = ?1 AND json_extract(resultado, '$.pagamento_id') = ?2",
            params![TIPO_DECIDIR, alteracao],
        )? {
            return Ok(ResultadoDoHub::Recusada {
                motivo: super::MotivoDaRecusa::AlteracaoNaoEncontrada,
            });
        }
        if banco::existe(
            &tx,
            "SELECT 1 FROM desfeitos WHERE original_id = ?1",
            params![alteracao],
        )? {
            return Ok(ResultadoDoHub::JaAplicada {
                mensagem: "Isto já foi desfeito.".to_owned(),
            });
        }
        match desfazer_na(&tx, alteracao, &Autor::Hub, &agora) {
            Ok(_) => {}
            Err(ErroDoPlanejamento::Banco(m)) => return Err(ErroDoPlanejamento::Banco(m)),
            Err(_) => {
                return Ok(ResultadoDoHub::RecusadaComMensagem {
                    motivo: super::MotivoDaRecusa::NaoAplicavel,
                    mensagem: "Não deu para desfazer pelo celular; confira na janela.".to_owned(),
                });
            }
        }
        let mensagem = "Resposta desfeita.".to_owned();
        guardar_acao(&tx, acao_id, "desfazer_resposta", &mensagem, None, &agora)?;
        tx.commit()?;
        Ok(ResultadoDoHub::Aplicada {
            mensagem,
            pagamento_id: None,
        })
    }
}
