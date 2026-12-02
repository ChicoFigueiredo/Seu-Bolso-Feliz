//! As propostas da Rita no Hub (spec 18, F2): a revisão presa à proposta, aprovar, descartar e
//! desfazer com o id da ação do Hub como chave de idempotência (`hub_acao`, na mesma transação),
//! e a lista do que a Rita aplicou.
//!
//! - **Proposta presa à revisão (F2-CA-05).** Quando uma proposta nasce de uma ordem, grava-se a
//!   [`revisao_da_ocorrencia`] daquele momento em `proposta_do_hub`. Aprovar com a ocorrência já
//!   diferente não grava nada e devolve [`MotivoDaRecusa::PropostaDesatualizada`]; a proposta
//!   segue pendente e a Tela a marca "precisa revisar".
//! - **Autor.** Aprovar e desfazer pelo Hub gravam autor `hub` (o Rastro mostra quem tocou).
//! - **Só a Rita.** O Hub só desfaz o que a Rita aplicou.
//!
//! Nenhum valor, nome ou conta vai a log.

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::hub::{
    MotivoDaRecusa, ResultadoDoHub, acao_ja_aplicada, guardar_acao, ocorrencia_atual,
    revisao_da_ocorrencia,
};
use super::{PlanejamentoSqlite, proposta_por};
use crate::banco::{de_json, existe, json, rfc3339};
use crate::escrita::{aplicar_na, desfazer_na};
use crate::{
    Alteracao, Autor, Data, EntradaDoHistorico, ErroDoPlanejamento, EstadoDaProposta, IdOcorrencia,
    Resultado,
};

/// O que se guardou de uma proposta que nasceu de uma ordem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropostaDoHubRegistrada {
    pub proposta_id: String,
    /// A ocorrência sobre a qual a proposta age (`IdOcorrencia` em texto).
    pub ocorrencia: String,
    /// A [`revisao_da_ocorrencia`] de quando a proposta nasceu.
    pub revisao: String,
    /// A ordem de onde veio.
    pub ordem: Option<String>,
    pub criada_em: String,
}

/// A ocorrência sobre a qual uma alteração age, se age sobre uma só.
fn ocorrencia_alvo(a: &Alteracao) -> Option<IdOcorrencia> {
    use crate::Escopo;
    match a {
        Alteracao::Excecao { ocorrencia, .. }
        | Alteracao::Desconciliar { ocorrencia, .. }
        | Alteracao::InformarPagamento { ocorrencia, .. } => Some(ocorrencia.clone()),
        Alteracao::Conciliar { conciliacao } => Some(conciliacao.ocorrencia.clone()),
        Alteracao::Editar {
            recorrente,
            escopo: Escopo::SoEsteMes(c) | Escopo::DaquiEmDiante(c),
            ..
        } => Some(IdOcorrencia {
            recorrente: recorrente.clone(),
            competencia: *c,
            parcela: None,
        }),
        _ => None,
    }
}

fn recusada(motivo: MotivoDaRecusa) -> ResultadoDoHub {
    ResultadoDoHub::Recusada { motivo }
}

fn aplicada(mensagem: &str) -> ResultadoDoHub {
    ResultadoDoHub::Aplicada {
        mensagem: mensagem.to_owned(),
        pagamento_id: None,
    }
}

/// Aprova uma proposta dentro de uma transação já aberta (e já sem o id da ação aplicado).
/// `None` = aplicada; `Some(motivo)` = recusada, sem gravar nada dela.
fn aprovar_uma(
    tx: &mut rusqlite::Transaction<'_>,
    calculadora: &crate::modelo::Calculadora,
    proposta_id: &str,
    hoje: Data,
    agora_unix: i64,
    agora: &str,
) -> Resultado<Option<MotivoDaRecusa>> {
    let Some(proposta) = proposta_por(tx, "id", proposta_id, agora_unix)? else {
        return Ok(Some(MotivoDaRecusa::PropostaNaoEncontrada));
    };
    if proposta.estado != EstadoDaProposta::Pendente {
        return Ok(Some(MotivoDaRecusa::PropostaJaDecidida));
    }
    let guardada: Option<(String, String)> = tx
        .query_row(
            "SELECT ocorrencia, revisao FROM proposta_do_hub WHERE proposta_id = ?1",
            params![proposta_id],
            |l| Ok((l.get(0)?, l.get(1)?)),
        )
        .optional()?;
    if let Some((ocorrencia, revisao)) = guardada {
        let mudou = IdOcorrencia::de_texto(&ocorrencia)
            .and_then(|id| ocorrencia_atual(tx, calculadora, &id, hoje).transpose())
            .transpose()?
            .is_none_or(|o| revisao_da_ocorrencia(&o) != revisao);
        if mudou {
            return Ok(Some(MotivoDaRecusa::PropostaDesatualizada));
        }
    }
    // A alteração roda num ponto de salvamento: se falhar, nada dela fica.
    let savepoint = tx.savepoint()?;
    match aplicar_na(&savepoint, &proposta.alteracao, &Autor::Hub, agora) {
        Ok(_) => {
            savepoint.commit()?;
        }
        Err(ErroDoPlanejamento::Banco(m)) => return Err(ErroDoPlanejamento::Banco(m)),
        // Pausa e retomada levam a versão de base do compromisso: se ele mudou, nada se grava.
        Err(ErroDoPlanejamento::VersaoVelha { .. }) => {
            drop(savepoint);
            return Ok(Some(MotivoDaRecusa::CompromissoMudou));
        }
        Err(_) => {
            drop(savepoint);
            return Ok(Some(MotivoDaRecusa::NaoAplicavel));
        }
    }
    tx.execute(
        "UPDATE propostas SET estado = 'confirmada', motivo = NULL WHERE id = ?1",
        params![proposta_id],
    )?;
    Ok(None)
}

impl PlanejamentoSqlite {
    /// Prende a proposta `proposta_id` à revisão atual da ocorrência sobre a qual ela age (a
    /// primeira vez vale; repetir devolve o que já estava). `None` quando a proposta não age
    /// sobre uma ocorrência (compromisso novo, grupo) ou a ocorrência não existe: não há o que
    /// prender, e a proposta nunca "precisa revisar".
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn registrar_proposta_do_hub(
        &mut self,
        proposta_id: &str,
        ordem: Option<&str>,
        hoje: Data,
    ) -> Resultado<Option<PropostaDoHubRegistrada>> {
        let agora = self.agora();
        let Some(proposta) = proposta_por(self.banco.conexao(), "id", proposta_id, agora)? else {
            return Ok(None);
        };
        let Some(id) = ocorrencia_alvo(&proposta.alteracao) else {
            return Ok(None);
        };
        let Some(atual) = ocorrencia_atual(self.banco.conexao(), &self.calculadora, &id, hoje)?
        else {
            return Ok(None);
        };
        self.banco.conexao().execute(
            "INSERT OR IGNORE INTO proposta_do_hub (proposta_id, ocorrencia, revisao, ordem, criada_em)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                proposta_id,
                id.to_string(),
                revisao_da_ocorrencia(&atual),
                ordem,
                rfc3339(agora)
            ],
        )?;
        self.proposta_do_hub(proposta_id)
    }

    /// O que está guardado da proposta, se ela nasceu de uma ordem e agia sobre uma ocorrência.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn proposta_do_hub(&self, proposta_id: &str) -> Resultado<Option<PropostaDoHubRegistrada>> {
        Ok(self
            .banco
            .conexao()
            .query_row(
                "SELECT proposta_id, ocorrencia, revisao, ordem, criada_em
                   FROM proposta_do_hub WHERE proposta_id = ?1",
                params![proposta_id],
                |l| {
                    Ok(PropostaDoHubRegistrada {
                        proposta_id: l.get(0)?,
                        ocorrencia: l.get(1)?,
                        revisao: l.get(2)?,
                        ordem: l.get(3)?,
                        criada_em: l.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// A ocorrência da proposta mudou desde que ela nasceu (ou sumiu)? Sem revisão guardada, não.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn proposta_precisa_revisar(&self, proposta_id: &str, hoje: Data) -> Resultado<bool> {
        let Some(guardada) = self.proposta_do_hub(proposta_id)? else {
            return Ok(false);
        };
        let Some(id) = IdOcorrencia::de_texto(&guardada.ocorrencia) else {
            return Ok(false);
        };
        Ok(
            ocorrencia_atual(self.banco.conexao(), &self.calculadora, &id, hoje)?
                .is_none_or(|o| revisao_da_ocorrencia(&o) != guardada.revisao),
        )
    }

    /// Aprova a proposta como o usuário no celular: aplica o que ela mostra, com autor `hub`,
    /// uma vez só por `acao_id` (o id da ação e a alteração gravam na mesma transação).
    ///
    /// Recusa sem gravar (e sem guardar o id) a proposta que não existe, que já foi decidida,
    /// cuja ocorrência mudou desde que ela nasceu, ou que o plano já não consegue aplicar.
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn aprovar_proposta_do_hub(
        &mut self,
        acao_id: &str,
        proposta_id: &str,
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora_unix = self.agora();
        let agora = rfc3339(agora_unix);
        let calculadora = &self.calculadora;
        let mut tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        if let Some(motivo) =
            aprovar_uma(&mut tx, calculadora, proposta_id, hoje, agora_unix, &agora)?
        {
            return Ok(recusada(motivo));
        }
        let mensagem = "Proposta aprovada e aplicada.";
        guardar_acao(&tx, acao_id, "aprovar_proposta", mensagem, None, &agora)?;
        tx.commit()?;
        Ok(aplicada(mensagem))
    }

    /// Aprova várias propostas de uma vez (as conciliações exatas do "para trás", num toque só),
    /// na mesma operação idempotente: o `acao_id` e todas as alterações gravam na mesma
    /// transação, e repetir o id não aplica de novo.
    ///
    /// Cada proposta é aprovada como em [`Self::aprovar_proposta_do_hub`]: a que não existe, já foi
    /// decidida, cuja ocorrência mudou desde que nasceu ou que o plano não consegue aplicar fica
    /// de fora (segue pendente, a Tela a marca "precisa revisar") e a mensagem diz quantas. Se
    /// nenhuma pôde ser aprovada, recusa sem gravar nem guardar o id (o motivo é o da primeira).
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn aprovar_propostas_do_hub(
        &mut self,
        acao_id: &str,
        propostas: &[String],
        hoje: Data,
    ) -> Resultado<ResultadoDoHub> {
        let agora_unix = self.agora();
        let agora = rfc3339(agora_unix);
        let calculadora = &self.calculadora;
        let mut tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let mut aprovadas = 0_usize;
        let mut desatualizadas = 0_usize;
        let mut outras = 0_usize;
        let mut primeiro_motivo = None;
        for id in propostas {
            match aprovar_uma(&mut tx, calculadora, id, hoje, agora_unix, &agora)? {
                None => aprovadas += 1,
                Some(motivo) => {
                    if motivo == MotivoDaRecusa::PropostaDesatualizada {
                        desatualizadas += 1;
                    } else {
                        outras += 1;
                    }
                    primeiro_motivo.get_or_insert(motivo);
                }
            }
        }
        if aprovadas == 0 {
            // Nada foi gravado: a transação some ao sair e o id da ação não fica guardado.
            return Ok(recusada(
                primeiro_motivo.unwrap_or(MotivoDaRecusa::PropostaNaoEncontrada),
            ));
        }
        let mut mensagem = format!(
            "{aprovadas} {} e aplicada{}.",
            if aprovadas == 1 {
                "aprovada"
            } else {
                "aprovadas"
            },
            if aprovadas == 1 { "" } else { "s" }
        );
        if desatualizadas > 0 {
            mensagem.push_str(&format!(
                " {desatualizadas} {} nova revisão (a ocorrência mudou).",
                if desatualizadas == 1 {
                    "precisa de"
                } else {
                    "precisam de"
                }
            ));
        }
        if outras > 0 {
            mensagem.push_str(&format!(
                " {outras} ficou de fora (já decidida ou não aplicável)."
            ));
        }
        guardar_acao(&tx, acao_id, "aprovar_propostas", &mensagem, None, &agora)?;
        tx.commit()?;
        Ok(aplicada(&mensagem))
    }

    /// Descarta a proposta (como `recusar_proposta`), uma vez só por `acao_id`.
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn descartar_proposta_do_hub(
        &mut self,
        acao_id: &str,
        proposta_id: &str,
    ) -> Resultado<ResultadoDoHub> {
        let agora_unix = self.agora();
        let agora = rfc3339(agora_unix);
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let Some(proposta) = proposta_por(&tx, "id", proposta_id, agora_unix)? else {
            return Ok(recusada(MotivoDaRecusa::PropostaNaoEncontrada));
        };
        if proposta.estado != EstadoDaProposta::Pendente {
            return Ok(recusada(MotivoDaRecusa::PropostaJaDecidida));
        }
        tx.execute(
            "UPDATE propostas SET estado = 'recusada', motivo = ?2 WHERE id = ?1",
            params![proposta_id, "descartada no Chico Hub"],
        )?;
        let mensagem = "Proposta descartada.";
        guardar_acao(&tx, acao_id, "descartar_proposta", mensagem, None, &agora)?;
        tx.commit()?;
        Ok(aplicada(mensagem))
    }

    /// Desfaz uma alteração que a Rita aplicou (autor `hub` no Desfazer), uma vez só por
    /// `acao_id`. Só vale para alteração da Rita ainda não desfeita.
    ///
    /// # Errors
    /// Falha do SQLite (nada foi gravado).
    pub fn desfazer_alteracao_da_rita_do_hub(
        &mut self,
        acao_id: &str,
        alteracao_id: &str,
    ) -> Resultado<ResultadoDoHub> {
        let agora = rfc3339(self.agora());
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mensagem) = acao_ja_aplicada(&tx, acao_id)? {
            return Ok(ResultadoDoHub::JaAplicada { mensagem });
        }
        let da_rita = existe(
            &tx,
            "SELECT 1 FROM historico WHERE id = ?1 AND autor = ?2
               AND id NOT IN (SELECT original_id FROM desfeitos)
               AND id NOT IN (SELECT desfazedor_id FROM desfeitos)",
            params![alteracao_id, json(&Autor::Rita)?],
        )?;
        if !da_rita {
            return Ok(recusada(MotivoDaRecusa::AlteracaoNaoEncontrada));
        }
        match desfazer_na(&tx, alteracao_id, &Autor::Hub, &agora) {
            Ok(_) => {}
            Err(ErroDoPlanejamento::Banco(m)) => return Err(ErroDoPlanejamento::Banco(m)),
            Err(_) => return Ok(recusada(MotivoDaRecusa::NaoAplicavel)),
        }
        let mensagem = "Alteração desfeita.";
        guardar_acao(&tx, acao_id, "desfazer_da_rita", mensagem, None, &agora)?;
        tx.commit()?;
        Ok(aplicada(mensagem))
    }

    /// As `limite` alterações mais novas de `autor` que ainda dá para desfazer (não foram
    /// desfeitas, não são um Desfazer e têm inverso), da mais nova para a mais velha.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn alteracoes_desfaziveis_de(
        &self,
        autor: &Autor,
        limite: u32,
    ) -> Resultado<Vec<EntradaDoHistorico>> {
        let mut q = self.banco.conexao().prepare(
            "SELECT h.id, h.quando, h.autor, h.alvo, h.resumo, h.alteracao
               FROM historico h JOIN inversas i ON i.historico_id = h.id
              WHERE h.autor = ?1
                AND h.id NOT IN (SELECT original_id FROM desfeitos)
                AND h.id NOT IN (SELECT desfazedor_id FROM desfeitos)
              ORDER BY h.sequencia DESC LIMIT ?2",
        )?;
        let linhas = q
            .query_map(params![json(autor)?, limite], |l| {
                Ok((
                    l.get::<_, String>(0)?,
                    l.get::<_, String>(1)?,
                    l.get::<_, String>(2)?,
                    l.get::<_, String>(3)?,
                    l.get::<_, String>(4)?,
                    l.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        linhas
            .into_iter()
            .map(|(id, quando, autor, alvo, resumo, alteracao)| {
                Ok(EntradaDoHistorico {
                    id,
                    quando,
                    autor: de_json(&autor)?,
                    alvo,
                    resumo,
                    alteracao,
                })
            })
            .collect()
    }
}
