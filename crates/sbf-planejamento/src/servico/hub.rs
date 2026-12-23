//! O planejamento visto pelo Chico Hub (spec 18, F1): a visão do plano, a revisão de cada
//! ocorrência e as operações idempotentes que o adaptador da ponte chama.
//!
//! - **Idempotência.** O id da ação do Hub e a alteração gravam na MESMA transação: reenviar
//!   o mesmo id devolve [`ResultadoDoHub::JaAplicada`], sem reaplicar. A queda entre o commit
//!   e o `POST result` não duplica na volta.
//! - **Proposta presa à revisão.** A ação leva a [`revisao_da_ocorrencia`] da Tela de onde o
//!   usuário tocou; se a ocorrência mudou, nada grava (F1-CA-14).
//! - **Privacidade (D10).** A visão não leva CPF, conta, chave Pix nem ID do Pix: das
//!   conciliações só vão a data e o valor.
//!
//! Nenhum valor, nome ou conta vai a log.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod decisoes;

pub use decisoes::{
    AchadoDoVigiaNoHub, EscolhaNoHub, JA_RESOLVIDO, LigavelNoHub, MAXIMO_DE_LIGAVEIS,
    MAXIMO_DE_RESPONDIDAS, PerguntaDoVigiaNoHub, RespondidaNoHub, chave_do_achado_no_hub,
};

use super::{PlanejamentoSqlite, banco, fotografar};
use crate::banco::{de_rfc3339, novo_id, rfc3339};
use crate::escrita::aplicar_na;
use crate::modelo::Calculadora;
use crate::{
    Alteracao, AlvoDoDocumento, Autor, Centavos, Ciclo, Competencia, Data, DiaDeCorte,
    EstadoDaOcorrencia, Filtro, HORIZONTE_MESES, IdOcorrencia, Natureza, Ocorrencia,
    OrigemDoPagamento, Periodo, Planejamento, Resultado, TipoDeDocumento,
};

/// O motivo de o Hub ter sido recusado (nada foi gravado, salvo o item de Para resolver da
/// [`MotivoDaRecusa::Conciliada`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotivoDaRecusa {
    /// A ocorrência mudou depois de a Tela ser publicada (previsto, vencimento, estado, soma
    /// informada ou conciliado): "a ocorrência mudou".
    OcorrenciaMudou,
    /// A ocorrência está conciliada: o banco diz que pagou. Abre um item de Para resolver.
    Conciliada,
    /// Valor zero ou negativo.
    ValorInvalido,
    /// Data depois de hoje.
    DataFutura,
    PagamentoNaoEncontrado,
    OcorrenciaNaoEncontrada,
    /// A proposta nasceu de uma ordem e a ocorrência já é outra (F2-CA-05): precisa de nova
    /// revisão. Nada foi gravado.
    PropostaDesatualizada,
    /// Não há proposta com esse id.
    PropostaNaoEncontrada,
    /// A proposta já foi aprovada, descartada ou venceu.
    PropostaJaDecidida,
    /// Não há alteração da Rita com esse id (ou já foi desfeita).
    AlteracaoNaoEncontrada,
    /// O plano não conseguiu aplicar (alteração que já não vale). A recusa com texto próprio vem
    /// em [`ResultadoDoHub::RecusadaComMensagem`].
    NaoAplicavel,
    /// A proposta age sobre um compromisso (pausa, retomada) e ele mudou desde que ela nasceu:
    /// a versão de base já não é a atual. Nada foi gravado; precisa de nova revisão.
    CompromissoMudou,
}

/// O resultado de uma operação do Hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "resultado", rename_all = "snake_case")]
pub enum ResultadoDoHub {
    /// Gravou agora. `pagamento_id` é o pagamento criado (ou o desfeito).
    Aplicada {
        mensagem: String,
        pagamento_id: Option<String>,
    },
    /// O id da ação já tinha sido aplicado: devolve o resultado guardado, sem reaplicar.
    JaAplicada {
        mensagem: String,
    },
    Recusada {
        motivo: MotivoDaRecusa,
    },
    /// Não aplicada, e o plano sabe dizer por quê em uma frase (pausa que se sobrepõe a outra,
    /// ocorrência que já tem pagamento...). Nada foi gravado.
    RecusadaComMensagem {
        motivo: MotivoDaRecusa,
        mensagem: String,
    },
}

/// Um pagamento informado, como o Hub o vê.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagamentoDoHub {
    pub id: String,
    pub valor: Centavos,
    pub data: Data,
    pub origem: OrigemDoPagamento,
    /// A ordem à Rita que informou este pagamento (a Rita só desfaz o que a própria ordem fez).
    pub ordem: Option<String>,
    /// O Hub pode oferecer "Não paguei" para este pagamento. Conciliada não esconde o botão:
    /// a recusa abre o item de Para resolver e a Tela explica.
    pub desfazivel: bool,
}

/// Uma prova da ocorrência, sem dado pessoal: nem CPF, nem conta, nem ID do Pix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo_de_prova", rename_all = "snake_case")]
pub enum ProvaDoHub {
    /// Um documento do cofre ligado à ocorrência (qualquer tipo: quem mostra decide).
    Documento {
        tipo: TipoDeDocumento,
        nome: String,
        data: Option<Data>,
    },
    /// Uma conciliação confirmada: do movimento só a data, o valor e se veio do Pluggy (o id
    /// do movimento nunca sai). O comprovante sem data entra com a data do vínculo.
    Conciliacao {
        data: Data,
        valor: Centavos,
        pluggy: bool,
    },
}

/// Uma ocorrência de saída do ciclo (ou em atraso de antes), como o Hub a vê.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcorrenciaDoHub {
    /// O id estável da ocorrência (`IdOcorrencia` em texto; [`IdOcorrencia::de_texto`] lê).
    pub id: String,
    pub nome: String,
    /// O vencimento com o adiamento aplicado.
    pub vencimento: Data,
    pub previsto: Option<Centavos>,
    /// A soma dos pagamentos informados (0 sem nenhum).
    pub informado: Centavos,
    pub conciliado: Centavos,
    /// D7: `max(0, previsto − max(informado, conciliado))`; 0 sem previsto.
    pub falta: Centavos,
    /// D7: o informado que ainda espera o banco.
    pub a_conferir: Centavos,
    pub estado: EstadoDaOcorrencia,
    pub centro: Option<String>,
    pub grupo: String,
    /// O subgrupo (nível 2), se tem.
    pub subgrupo: Option<String>,
    /// A prioridade da linha dentro do grupo (menor vem antes).
    pub posicao: i64,
    /// Como o dinheiro se move: o card do Hub separa as saídas dos descontos em folha e do resto.
    pub natureza: Natureza,
    /// Sem valor, ou valor só estimado: o total que a inclui é estimativa.
    pub sem_valor_confirmado: bool,
    /// [`revisao_da_ocorrencia`]: a ação do Hub volta com ela.
    pub revisao: String,
    pub pagamentos: Vec<PagamentoDoHub>,
    pub provas: Vec<ProvaDoHub>,
}

/// A visão do plano para a Tela "Falta pagar": as saídas do ciclo e as em atraso de ciclos
/// anteriores, por vencimento. Dispensada fica fora; adiada vale pelo vencimento novo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisaoDoPlano {
    /// O ciclo de hoje (corte no dia 20), `inicio` e `fim` inclusive.
    pub ciclo: Ciclo,
    /// As ocorrências cujo vencimento cai no ciclo.
    pub no_ciclo: Vec<OcorrenciaDoHub>,
    /// As ainda devidas de ciclos anteriores.
    pub em_atraso_de_antes: Vec<OcorrenciaDoHub>,
}

/// O que entra no ciclo: previsto e recebido, o salário à parte do resto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EntradasDoCiclo {
    pub salario_previsto: Centavos,
    pub salario_recebido: Centavos,
    pub outras_previsto: Centavos,
    pub outras_recebido: Centavos,
}

/// Uma ocorrência de saída suprimida por pausa: fica o previsto, a pagar zero, e a pausa que a
/// suprime (de quando e por quê).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PausadaDoHub {
    /// A ocorrência (estado [`EstadoDaOcorrencia::SuprimidaPorPausa`], `falta` 0, previsto mantido).
    pub ocorrencia: OcorrenciaDoHub,
    /// Quando a pausa que a suprime começou.
    pub desde: Competencia,
    /// Quando ela termina (exclusivo); `None` = até retomar.
    pub ate: Option<Competencia>,
    /// O motivo gravado na pausa.
    pub motivo: String,
}

/// A visão de UM ciclo para o card do Hub: as saídas na ordem de prioridade (grupo → subgrupo →
/// linha), as pausadas à parte, o que não é saída de caixa e o resumo das entradas. Sem "em atraso
/// de antes".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisaoDoCicloDoPlano {
    pub ciclo: Ciclo,
    /// As saídas (`Natureza::Saida`), na ordem de prioridade da janela.
    pub saidas: Vec<OcorrenciaDoHub>,
    /// As saídas do ciclo suprimidas por pausa e sem pagamento, na mesma ordem de prioridade. Uma
    /// pausada que já tem pagamento fica nas `saidas` (paga). Cancelada fica fora.
    pub pausadas: Vec<PausadaDoHub>,
    /// Desconto em folha, passagem e compra dentro da fatura, por vencimento.
    pub outras: Vec<OcorrenciaDoHub>,
    pub entradas: EntradasDoCiclo,
}

/// O primeiro e o último ciclo que têm o que mostrar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitesDosCiclos {
    pub primeiro: Ciclo,
    pub ultimo: Ciclo,
}

/// A revisão de uma ocorrência: 12 hexadecimais do sha256 de previsto, vencimento, estado,
/// soma informada, conciliado, centro, grupo e a versão vigente (o que as exceções de centro e
/// de valor e as versões novas mexem). Muda quando qualquer um deles muda; o Hub a leva na ação
/// e o SBF recusa a ação se a ocorrência já é outra (F1-CA-14, F2-CA-05).
#[must_use]
pub fn revisao_da_ocorrencia(o: &Ocorrencia) -> String {
    let valor = |v: Option<Centavos>| v.map_or_else(|| "-".to_owned(), |c| c.0.to_string());
    let estado = serde_json::to_string(&o.estado).unwrap_or_default();
    let texto = format!(
        "previsto={}|vencimento={}|estado={}|informado={}|conciliado={}|centro={}|grupo={}|versao={}",
        valor(o.previsto),
        o.vencimento,
        estado,
        valor(o.pago_informado),
        valor(o.conciliado),
        o.centro.as_deref().unwrap_or("-"),
        o.grupo,
        o.versao,
    );
    Sha256::digest(texto.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// O motivo gravado no item de Para resolver quando "Não paguei" bate numa conciliada.
const MOTIVO_O_BANCO_DIZ_QUE_PAGOU: &str = "o banco diz que pagou";

pub(super) fn acao_ja_aplicada(c: &Connection, acao_id: &str) -> Resultado<Option<String>> {
    let guardado: Option<String> = c
        .query_row(
            "SELECT resultado FROM hub_acao WHERE id = ?1",
            params![acao_id],
            |l| l.get(0),
        )
        .optional()?;
    Ok(guardado.map(|texto| {
        serde_json::from_str::<serde_json::Value>(&texto)
            .ok()
            .and_then(|v| {
                v.get("mensagem")
                    .and_then(|m| m.as_str().map(str::to_owned))
            })
            .unwrap_or(texto)
    }))
}

pub(super) fn guardar_acao(
    c: &Connection,
    acao_id: &str,
    tipo: &str,
    mensagem: &str,
    pagamento_id: Option<&str>,
    agora: &str,
) -> Resultado<()> {
    c.execute(
        "INSERT INTO hub_acao (id, tipo, resultado, em) VALUES (?1, ?2, ?3, ?4)",
        params![
            acao_id,
            tipo,
            serde_json::json!({ "mensagem": mensagem, "pagamento_id": pagamento_id }).to_string(),
            agora
        ],
    )?;
    Ok(())
}

/// A ocorrência como está agora, ou `None` se não existe (ou o compromisso foi excluído).
pub(super) fn ocorrencia_atual(
    c: &Connection,
    calculadora: &Calculadora,
    id: &IdOcorrencia,
    hoje: Data,
) -> Resultado<Option<Ocorrencia>> {
    Ok(fotografar(
        c,
        calculadora,
        Some(&id.recorrente),
        id.competencia,
        1,
        hoje,
    )?
    .ocorrencias
    .into_iter()
    .find(|o| o.id == *id))
}

fn recusada(motivo: MotivoDaRecusa) -> ResultadoDoHub {
    ResultadoDoHub::Recusada { motivo }
}

fn recusada_com(mensagem: &str) -> ResultadoDoHub {
    ResultadoDoHub::RecusadaComMensagem {
        motivo: MotivoDaRecusa::NaoAplicavel,
        mensagem: mensagem.to_owned(),
    }
}

/// O que `pausa_do_hub` faz.
#[derive(Clone, Copy)]
enum PausaPedida<'a> {
    Pausar(&'a str),
    Retomar,
    Desfazer,
}

/// `de MM/AAAA a MM/AAAA` (o fim é o último mês pausado), ou `de MM/AAAA em diante`.
fn periodo_da_pausa(p: &crate::Pausa) -> String {
    let mes = |c: Competencia| format!("{:02}/{:04}", c.mes, c.ano);
    match p.ate {
        Some(ate) => format!("de {} a {}", mes(p.desde), mes(ate.somar_meses(-1))),
        None => format!("de {} em diante", mes(p.desde)),
    }
}

impl PlanejamentoSqlite {
    /// "Paguei", vindo do Hub: soma um pagamento informado à ocorrência, uma vez só por
    /// `acao_id` (F1-CA-12) e só se a ocorrência ainda é a da Tela (`revisao_esperada`,
    /// F1-CA-14). O id da ação e a alteração gravam na mesma transação.
    ///
    /// Recusa valor ≤ 0 e data depois de `hoje`; valor acima do previsto é aceito (a falta
    /// fica em 0). Recusar não grava nada e não guarda o id: o Hub pode mandar de novo.
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado) ou alteração inválida.
    #[allow(clippy::too_many_arguments)]
    pub fn informar_pagamento_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        valor: Centavos,
        data: Data,
        autor: Autor,
        prova: Option<&str>,
        ordem: Option<&str>,
        origem: OrigemDoPagamento,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let calculadora = &self.calculadora;
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        if valor.0 <= 0 {
            return Ok(recusada(MotivoDaRecusa::ValorInvalido));
        }
        if data > hoje {
            return Ok(recusada(MotivoDaRecusa::DataFutura));
        }
        let Some(atual) = ocorrencia_atual(&tx, calculadora, ocorrencia, hoje)? else {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        if revisao_da_ocorrencia(&atual) != revisao_esperada {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaMudou));
        }
        let recibo = aplicar_na(
            &tx,
            &Alteracao::InformarPagamento {
                ocorrencia: ocorrencia.clone(),
                valor,
                data,
                prova: prova.map(str::to_owned),
                ordem: ordem.map(str::to_owned),
                origem,
            },
            &autor,
            &agora,
        )?;
        let resultado = if recibo.alteracao_id.is_empty() {
            // A mesma prova já estava nesta ocorrência: nada mudou.
            let mensagem = "Esse pagamento já estava informado.".to_owned();
            guardar_acao(&tx, acao_id, "informar_pagamento", &mensagem, None, &agora)?;
            ResultadoDoHub::JaAplicada { mensagem }
        } else {
            let pagamento_id: String = tx.query_row(
                "SELECT id FROM pagamento_informado WHERE ocorrencia = ?1
                 ORDER BY rowid DESC LIMIT 1",
                params![ocorrencia.to_string()],
                |l| l.get(0),
            )?;
            let mensagem = "Pagamento informado.".to_owned();
            guardar_acao(
                &tx,
                acao_id,
                "informar_pagamento",
                &mensagem,
                Some(&pagamento_id),
                &agora,
            )?;
            ResultadoDoHub::Aplicada {
                mensagem,
                pagamento_id: Some(pagamento_id),
            }
        };
        tx.commit()?;
        Ok(resultado)
    }

    /// "Não paguei", vindo do Hub: tira só `pagamento_id` (os outros ficam), uma vez só por
    /// `acao_id`, e só se a ocorrência ainda é a da Tela.
    ///
    /// Com a ocorrência Conciliada nada é desfeito (F1-CA-11): grava um item de Para resolver,
    /// "o banco diz que pagou" (um só enquanto aberto), e devolve `Recusada { Conciliada }`. Aí
    /// `pagamento_id` pode vir vazio (conciliada sem pagamento informado). Fora da conciliada,
    /// vazio é `PagamentoNaoEncontrado`.
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado) ou alteração inválida.
    pub fn desfazer_pagamento_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        pagamento_id: &str,
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let calculadora = &self.calculadora;
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let Some(atual) = ocorrencia_atual(&tx, calculadora, ocorrencia, hoje)? else {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        if revisao_da_ocorrencia(&atual) != revisao_esperada {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaMudou));
        }
        // "Não paguei" de uma conciliada chega sem pagamento (o banco pagou; não há o que
        // desfazer): vazio só vale para abrir o item de Para resolver.
        let conciliada = atual.estado == EstadoDaOcorrencia::Conciliada;
        let existe = banco::existe(
            &tx,
            "SELECT 1 FROM pagamento_informado
             WHERE id = ?1 AND ocorrencia = ?2 AND desfeito = 0",
            params![pagamento_id, ocorrencia.to_string()],
        )?;
        if !existe && !(conciliada && pagamento_id.is_empty()) {
            return Ok(recusada(MotivoDaRecusa::PagamentoNaoEncontrado));
        }
        if conciliada {
            let aberto = banco::existe(
                &tx,
                "SELECT 1 FROM para_resolver
                 WHERE ocorrencia = ?1 AND motivo = ?2 AND resolvido_em IS NULL",
                params![ocorrencia.to_string(), MOTIVO_O_BANCO_DIZ_QUE_PAGOU],
            )?;
            if !aberto {
                tx.execute(
                    "INSERT INTO para_resolver (id, ocorrencia, motivo, criado_em)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        novo_id(&tx, "res")?,
                        ocorrencia.to_string(),
                        MOTIVO_O_BANCO_DIZ_QUE_PAGOU,
                        agora
                    ],
                )?;
            }
            tx.commit()?;
            return Ok(recusada(MotivoDaRecusa::Conciliada));
        }
        aplicar_na(
            &tx,
            &Alteracao::DesfazerPagamento {
                pagamento: pagamento_id.to_owned(),
            },
            &autor,
            &agora,
        )?;
        let mensagem = "Pagamento desfeito.".to_owned();
        guardar_acao(
            &tx,
            acao_id,
            "desfazer_pagamento",
            &mensagem,
            Some(pagamento_id),
            &agora,
        )?;
        tx.commit()?;
        Ok(ResultadoDoHub::Aplicada {
            mensagem,
            pagamento_id: Some(pagamento_id.to_owned()),
        })
    }

    /// "Pausar daqui para frente", vindo do Hub: pausa o compromisso da ocorrência a partir da
    /// competência dela, sem data para voltar, uma vez só por `acao_id` e só se a ocorrência
    /// ainda é a da Tela (`revisao_esperada`). A versão de base é a do compromisso lida dentro da
    /// mesma transação. Sem motivo, vale "pausado pelo celular".
    ///
    /// Recusa sem gravar (e sem guardar o id), com a frase do porquê: ocorrência que não existe,
    /// que mudou, que já tem pagamento, que já está suprimida, ou pausa que se sobrepõe a outra
    /// (aberta ou fechada).
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn pausar_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        motivo: &str,
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        self.pausa_do_hub(
            acao_id,
            ocorrencia,
            revisao_esperada,
            PausaPedida::Pausar(motivo),
            autor,
            hoje,
        )
    }

    /// "Retomar a partir deste mês", vindo do Hub: encerra a pausa que cobre a ocorrência na
    /// competência dela (esta volta a gerar o que pagar). Só vale para ocorrência pausada cuja
    /// pausa começou antes do mês dela; se começa neste mês, o caminho é
    /// [`Self::desfazer_pausa_do_hub`]. Mesmas garantias de [`Self::pausar_do_hub`].
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn retomar_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        self.pausa_do_hub(
            acao_id,
            ocorrencia,
            revisao_esperada,
            PausaPedida::Retomar,
            autor,
            hoje,
        )
    }

    /// "Desfazer a pausa", vindo do Hub: remove por inteiro a pausa que começa na competência da
    /// ocorrência (a que o usuário acabou de abrir, talvez por engano). Fica no histórico, com
    /// inversa. Mesmas garantias de [`Self::pausar_do_hub`].
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn desfazer_pausa_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        self.pausa_do_hub(
            acao_id,
            ocorrencia,
            revisao_esperada,
            PausaPedida::Desfazer,
            autor,
            hoje,
        )
    }

    fn pausa_do_hub(
        &mut self,
        acao_id: &str,
        ocorrencia: &IdOcorrencia,
        revisao_esperada: &str,
        pedido: PausaPedida<'_>,
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let calculadora = &self.calculadora;
        let mut tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let Some(atual) = ocorrencia_atual(&tx, calculadora, ocorrencia, hoje)? else {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        if revisao_da_ocorrencia(&atual) != revisao_esperada {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaMudou));
        }
        let Some(rec) = banco::ler_recorrentes(&tx, Some(&ocorrencia.recorrente), true)?
            .into_iter()
            .next()
        else {
            return Ok(recusada(MotivoDaRecusa::OcorrenciaNaoEncontrada));
        };
        let competencia = ocorrencia.competencia;
        let cobre = pausa_que_cobre(&rec.pausas, competencia);
        let alteracao = match pedido {
            PausaPedida::Pausar(motivo) => {
                if atual.estado == EstadoDaOcorrencia::SuprimidaPorCancelamento {
                    return Ok(recusada_com(
                        "Este compromisso está cancelado nesse mês: não há o que pausar.",
                    ));
                }
                if atual.estado == EstadoDaOcorrencia::SuprimidaPorPausa {
                    return Ok(recusada_com("Esta ocorrência já está pausada."));
                }
                if atual.pago().is_some() {
                    return Ok(recusada_com(
                        "Esta ocorrência já tem pagamento; pause a partir do mês seguinte.",
                    ));
                }
                // A nova pausa não tem fim: qualquer pausa que vá além do começo dela a
                // sobrepõe (a vazia, com fim igual ao início, não conta).
                if let Some(p) = rec
                    .pausas
                    .iter()
                    .find(|p| p.ate != Some(p.desde) && p.ate.is_none_or(|a| a > competencia))
                {
                    return Ok(recusada_com(&format!(
                        "Já há uma pausa nesse período ({}).",
                        periodo_da_pausa(p)
                    )));
                }
                Alteracao::Pausar {
                    recorrente: rec.id.clone(),
                    desde: competencia,
                    ate: None,
                    motivo: if motivo.trim().is_empty() {
                        "pausado pelo celular".to_owned()
                    } else {
                        motivo.trim().to_owned()
                    },
                    versao_base: rec.versao_do_registro,
                }
            }
            PausaPedida::Retomar => {
                let Some(p) = cobre else {
                    return Ok(recusada_com("Esta ocorrência não está pausada."));
                };
                if p.desde >= competencia {
                    return Ok(recusada_com(
                        "A pausa começa neste mês: use Desfazer a pausa.",
                    ));
                }
                Alteracao::Retomar {
                    recorrente: rec.id.clone(),
                    desde: competencia,
                    versao_base: rec.versao_do_registro,
                }
            }
            PausaPedida::Desfazer => {
                let Some(p) = cobre else {
                    return Ok(recusada_com("Esta ocorrência não está pausada."));
                };
                if p.desde != competencia {
                    return Ok(recusada_com(
                        "A pausa não começa neste mês: use Retomar a partir deste mês.",
                    ));
                }
                Alteracao::DesfazerPausa {
                    recorrente: rec.id.clone(),
                    desde: competencia,
                    versao_base: rec.versao_do_registro,
                }
            }
        };
        // A alteração roda num ponto de salvamento: se o plano a recusar, nada dela fica.
        let savepoint = tx.savepoint()?;
        match aplicar_na(&savepoint, &alteracao, &autor, &agora) {
            Ok(_) => savepoint.commit()?,
            Err(crate::ErroDoPlanejamento::Banco(m)) => {
                return Err(crate::ErroDoPlanejamento::Banco(m));
            }
            Err(crate::ErroDoPlanejamento::VersaoVelha { .. }) => {
                drop(savepoint);
                return Ok(recusada_com(
                    "O compromisso mudou; confira e tente de novo.",
                ));
            }
            Err(_) => {
                drop(savepoint);
                return Ok(recusada_com(
                    "O plano não aceitou esta alteração; confira na janela.",
                ));
            }
        }
        let mes = format!("{:02}/{:04}", competencia.mes, competencia.ano);
        let (tipo, mensagem) = match pedido {
            PausaPedida::Pausar(_) => ("pausar", format!("Pausado a partir de {mes}.")),
            PausaPedida::Retomar => ("retomar", format!("Retomado a partir de {mes}.")),
            PausaPedida::Desfazer => ("desfazer_pausa", format!("Pausa de {mes} desfeita.")),
        };
        guardar_acao(&tx, acao_id, tipo, &mensagem, None, &agora)?;
        tx.commit()?;
        Ok(ResultadoDoHub::Aplicada {
            mensagem,
            pagamento_id: None,
        })
    }

    /// A visão do plano para a Tela "Falta pagar": o ciclo de `hoje` (corte no dia 20), as
    /// saídas que vencem nele e as saídas em atraso de ciclos anteriores. Dispensada e
    /// suprimida ficam fora; adiada vale pelo vencimento novo.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn visao_para_o_hub(&self, hoje: Data) -> Resultado<VisaoDoPlano> {
        self.visao_para_o_hub_em(Ciclo::da_data(hoje, DiaDeCorte::PADRAO), hoje)
    }

    /// Como [`Self::visao_para_o_hub`], para qualquer `ciclo` (a Rita atende uma ordem que saiu
    /// do card de um ciclo). As atrasadas de antes só vêm no ciclo de `hoje`: o de outro ciclo
    /// lista as ocorrências dele e mais nada.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn visao_para_o_hub_em(&self, ciclo: Ciclo, hoje: Data) -> Resultado<VisaoDoPlano> {
        let e_de_hoje = ciclo == Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        let controle = self.controle(&Periodo::Ciclo(ciclo), Filtro::Todos, None, hoje)?;
        let c = self.banco.conexao();
        let pagamentos = banco::ler_pagamentos(c, None, false)?;
        let conciliacoes = banco::ler_conciliacoes(c, None)?;

        let montar = |linhas: Vec<Ocorrencia>| -> Resultado<Vec<OcorrenciaDoHub>> {
            let mut visiveis: Vec<Ocorrencia> = linhas
                .into_iter()
                .filter(|o| {
                    matches!(o.natureza, Natureza::Saida)
                        && !o.suprimida()
                        && o.estado != EstadoDaOcorrencia::Dispensada
                })
                .collect();
            visiveis.sort_by(|a, b| {
                a.vencimento
                    .cmp(&b.vencimento)
                    .then_with(|| a.nome.cmp(&b.nome))
                    .then_with(|| a.id.cmp(&b.id))
            });
            visiveis
                .iter()
                .map(|o| ocorrencia_do_hub(c, o, &pagamentos, &conciliacoes))
                .collect()
        };
        Ok(VisaoDoPlano {
            ciclo,
            no_ciclo: montar(controle.linhas)?,
            em_atraso_de_antes: if e_de_hoje {
                montar(controle.atrasadas_de_antes)?
            } else {
                Vec::new()
            },
        })
    }

    /// A visão de UM ciclo para o card do Hub: as saídas na ordem de prioridade (grupo →
    /// subgrupo → linha, a mesma regra da janela), as outras naturezas e o resumo das entradas.
    /// Nada de "em atraso de antes": uma ocorrência atrasada conta no ciclo dela. Dispensada e
    /// suprimida ficam fora; adiada vale pelo vencimento novo.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn visao_do_ciclo(&self, ciclo: Ciclo, hoje: Data) -> Resultado<VisaoDoCicloDoPlano> {
        let controle =
            self.controle_completo(&Periodo::Ciclo(ciclo), Filtro::Todos, None, hoje, true)?;
        let c = self.banco.conexao();
        let pagamentos = banco::ler_pagamentos(c, None, false)?;
        let conciliacoes = banco::ler_conciliacoes(c, None)?;

        // Uma projeção só: as suprimidas vêm junto e se separam aqui, em memória.
        let (suprimidas, linhas): (Vec<Ocorrencia>, Vec<Ocorrencia>) =
            controle.linhas.into_iter().partition(Ocorrencia::suprimida);
        let visiveis: Vec<Ocorrencia> = linhas
            .into_iter()
            .filter(|o| o.estado != EstadoDaOcorrencia::Dispensada)
            .collect();
        let pausadas_cruas: Vec<Ocorrencia> = suprimidas
            .into_iter()
            .filter(|o| {
                o.estado == EstadoDaOcorrencia::SuprimidaPorPausa
                    && matches!(o.natureza, Natureza::Saida)
            })
            .collect();
        let saidas_cruas: Vec<Ocorrencia> = visiveis
            .iter()
            .filter(|o| matches!(o.natureza, Natureza::Saida))
            .cloned()
            .collect();
        let mut saidas = Vec::new();
        for g in crate::agrupar_por_prioridade(&controle.grupos, &saidas_cruas) {
            for o in g.linhas() {
                saidas.push(ocorrencia_do_hub(c, o, &pagamentos, &conciliacoes)?);
            }
        }
        let mut pausadas = Vec::new();
        let mut recorrentes_lidos: std::collections::HashMap<String, Option<crate::Recorrente>> =
            std::collections::HashMap::new();
        for g in crate::agrupar_por_prioridade(&controle.grupos, &pausadas_cruas) {
            for o in g.linhas() {
                let dono = &o.id.recorrente;
                if !recorrentes_lidos.contains_key(dono) {
                    let lido = banco::ler_recorrentes(c, Some(dono), true)?
                        .into_iter()
                        .next();
                    recorrentes_lidos.insert(dono.clone(), lido);
                }
                let Some(pausa) = recorrentes_lidos
                    .get(dono)
                    .and_then(Option::as_ref)
                    .and_then(|r| pausa_que_cobre(&r.pausas, o.id.competencia))
                else {
                    continue;
                };
                pausadas.push(PausadaDoHub {
                    ocorrencia: ocorrencia_do_hub(c, o, &pagamentos, &conciliacoes)?,
                    desde: pausa.desde,
                    ate: pausa.ate,
                    motivo: pausa.motivo.clone(),
                });
            }
        }
        let mut outras_cruas: Vec<&Ocorrencia> = visiveis
            .iter()
            .filter(|o| {
                matches!(
                    o.natureza,
                    Natureza::DescontoEmFolha
                        | Natureza::Passagem { .. }
                        | Natureza::DentroDaFatura
                )
            })
            .collect();
        outras_cruas.sort_by(|a, b| {
            a.vencimento
                .cmp(&b.vencimento)
                .then_with(|| a.nome.cmp(&b.nome))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut outras = Vec::new();
        for o in outras_cruas {
            outras.push(ocorrencia_do_hub(c, o, &pagamentos, &conciliacoes)?);
        }
        let mut entradas = EntradasDoCiclo::default();
        for o in visiveis
            .iter()
            .filter(|o| matches!(o.natureza, Natureza::Entrada))
        {
            let previsto = o.previsto.unwrap_or_default();
            let recebido = o
                .pago_informado
                .unwrap_or_default()
                .max(o.conciliado.unwrap_or_default());
            if e_salario(c, o)? {
                entradas.salario_previsto += previsto;
                entradas.salario_recebido += recebido;
            } else {
                entradas.outras_previsto += previsto;
                entradas.outras_recebido += recebido;
            }
        }
        Ok(VisaoDoCicloDoPlano {
            ciclo,
            saidas,
            pausadas,
            outras,
            entradas,
        })
    }

    /// Até onde os ciclos têm o que mostrar: do primeiro (o da menor data entre a primeira
    /// competência de algum compromisso e o início do acompanhamento) ao último do horizonte de projeção (360
    /// meses a partir do ciclo de `hoje`).
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn limites_dos_ciclos(&self, hoje: Data) -> Resultado<LimitesDosCiclos> {
        let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
        let primeira_competencia = self
            .recorrentes(false)?
            .iter()
            .filter_map(|r| r.versoes.first().map(|v| v.desde))
            .min()
            .map(|c| Data {
                ano: c.ano,
                mes: c.mes,
                dia: 1,
            });
        // O início do acompanhamento só amplia a janela: antes dele os cards existem para
        // reconstruir o passado (nada vira atrasada lá), então o primeiro ciclo é o da menor
        // data entre a primeira competência e o início.
        let primeira_data = match (primeira_competencia, self.inicio_do_acompanhamento()?) {
            (Some(c), Some(i)) => Some(c.min(i)),
            (c, i) => c.or(i),
        };
        let primeiro = primeira_data
            .map_or(corrente, |d| Ciclo::da_data(d, DiaDeCorte::PADRAO))
            .min(corrente);
        let fim = Competencia::de_data(hoje).somar_meses(i32::from(HORIZONTE_MESES) - 1);
        let ultimo = Ciclo::do_mes(fim.ano, fim.mes, DiaDeCorte::PADRAO);
        Ok(LimitesDosCiclos { primeiro, ultimo })
    }

    /// "Paguei os marcados", vindo do Hub: informa, numa transação só e uma vez só por
    /// `acao_id`, o que falta de cada ocorrência de `marcadas` (`(id em texto, revisão da Tela)`). A data
    /// é o vencimento (limitado a `hoje`) quando o `ciclo` do card já terminou, e `hoje` no ciclo
    /// corrente: nunca futura. Cada ocorrência é conferida contra a revisão: as que mudaram, as
    /// que já não faltam nada e as que sumiram ficam de fora e a mensagem diz quantas.
    ///
    /// Sem nenhuma aplicada nada é gravado nem guardado (o Hub pode mandar de novo).
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado) ou alteração inválida.
    pub fn informar_marcados_do_hub(
        &mut self,
        acao_id: &str,
        ciclo: Ciclo,
        marcadas: &[(String, String)],
        autor: Autor,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let calculadora = &self.calculadora;
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let ciclo_passou = ciclo.fim < hoje;
        let (mut aplicadas, mut de_fora) = (0_usize, 0_usize);
        for (texto, revisao) in marcadas {
            let Some(id) = IdOcorrencia::de_texto(texto) else {
                de_fora += 1;
                continue;
            };
            let Some(atual) = ocorrencia_atual(&tx, calculadora, &id, hoje)? else {
                de_fora += 1;
                continue;
            };
            // O valor leva o informado até o previsto (previsto − informado), não a falta: o
            // conciliado conta no pago mas não é pagamento informado, e gravar a falta deixaria
            // o informado aquém do previsto (marcar de novo pagaria a mais).
            let falta = atual.falta().unwrap_or_default();
            let valor = atual
                .previsto
                .map_or(0, |p| p.0 - atual.pago_informado.unwrap_or_default().0);
            if revisao_da_ocorrencia(&atual) != *revisao || falta.0 <= 0 || valor <= 0 {
                de_fora += 1;
                continue;
            }
            let data = if ciclo_passou {
                atual.vencimento.min(hoje)
            } else {
                hoje
            };
            let recibo = aplicar_na(
                &tx,
                &Alteracao::InformarPagamento {
                    ocorrencia: id,
                    valor: Centavos(valor),
                    data,
                    prova: None,
                    ordem: None,
                    origem: OrigemDoPagamento::Manual,
                },
                &autor,
                &agora,
            )?;
            if recibo.alteracao_id.is_empty() {
                de_fora += 1;
            } else {
                aplicadas += 1;
            }
        }
        if aplicadas == 0 {
            // Nada foi gravado: a transação some sem commit e o id não é guardado.
            return Ok(recusada(MotivoDaRecusa::OcorrenciaMudou));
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
        guardar_acao(&tx, acao_id, "informar_marcados", &mensagem, None, &agora)?;
        tx.commit()?;
        Ok(ResultadoDoHub::Aplicada {
            mensagem,
            pagamento_id: None,
        })
    }
}

/// A pausa que cobre a competência: de início `<=` a ela e fim depois dela (a vazia, com fim igual
/// ao início, não cobre nada). Se mais de uma cobre, a de início mais recente: é a que a Tela
/// mostra e a que o plano retoma ou desfaz.
pub(crate) fn pausa_que_cobre(pausas: &[crate::Pausa], c: Competencia) -> Option<&crate::Pausa> {
    pausas
        .iter()
        .filter(|p| p.desde <= c && p.ate.is_none_or(|ate| c < ate))
        .max_by_key(|p| p.desde)
}

/// A entrada é salário? A que tem composição de rubricas na competência (contracheque), ou a de
/// nome com o radical "salari" (casa "salário" e "salarial").
fn e_salario(c: &Connection, o: &Ocorrencia) -> Resultado<bool> {
    if banco::ler_composicao(c, &o.id.recorrente, o.id.competencia)?.is_some() {
        return Ok(true);
    }
    Ok(crate::conciliacao::normalizar(&o.nome).contains("salari"))
}

fn ocorrencia_do_hub(
    c: &Connection,
    o: &Ocorrencia,
    pagamentos: &std::collections::HashMap<String, Vec<crate::PagamentoInformado>>,
    conciliacoes: &std::collections::HashMap<String, Vec<crate::Conciliacao>>,
) -> Resultado<OcorrenciaDoHub> {
    let dono = &o.id.recorrente;
    let pagamentos_da_ocorrencia = pagamentos
        .get(dono)
        .into_iter()
        .flatten()
        .filter(|p| p.ocorrencia == o.id)
        .map(|p| PagamentoDoHub {
            id: p.id.clone(),
            valor: p.valor,
            data: p.data,
            origem: p.origem,
            ordem: p.ordem.clone(),
            desfazivel: true,
        })
        .collect();
    let mut provas: Vec<ProvaDoHub> = banco::ler_documentos(c, dono, Some(&o.id.to_string()))?
        .into_iter()
        .filter(|d| matches!(&d.alvo, AlvoDoDocumento::Ocorrencia { id } if *id == o.id))
        .map(|d| ProvaDoHub::Documento {
            tipo: d.tipo,
            nome: d.nome,
            // Sem data no documento, vale o dia (de São Paulo) em que ele foi ligado: a prova
            // não se descarta por falta de data.
            data: d
                .data
                .or_else(|| de_rfc3339(&d.quando).map(Data::de_instante_em_sao_paulo)),
        })
        .collect();
    provas.extend(
        conciliacoes
            .get(dono)
            .into_iter()
            .flatten()
            .filter(|x| x.confirmada && x.ocorrencia == o.id)
            .map(|x| ProvaDoHub::Conciliacao {
                data: x.data,
                valor: x.valor,
                pluggy: x.movimento.starts_with("pluggy:"),
            }),
    );
    Ok(OcorrenciaDoHub {
        id: o.id.to_string(),
        nome: o.nome.clone(),
        vencimento: o.vencimento,
        previsto: o.previsto,
        informado: o.pago_informado.unwrap_or_default(),
        conciliado: o.conciliado.unwrap_or_default(),
        falta: o.falta().unwrap_or_default(),
        a_conferir: o.a_conferir(),
        estado: o.estado,
        centro: o.centro.clone(),
        grupo: o.grupo.clone(),
        subgrupo: o.subgrupo.clone(),
        posicao: o.posicao,
        natureza: o.natureza,
        sem_valor_confirmado: o.e_incerta(),
        revisao: revisao_da_ocorrencia(o),
        pagamentos: pagamentos_da_ocorrencia,
        provas,
    })
}
