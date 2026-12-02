//! A fila de ordens do Hub (spec 18, D13, F3): a nota de um envio do celular, ou uma busca "para
//! trás", vira uma **Ordem** que a Rita atende depois (F2). Esta camada só enfileira, lista e
//! marca; quem atende é outro.
//!
//! - **Idempotente por id.** O id de um envio é `envio:<shareId>`: o Gateway reentrega o mesmo
//!   envio até o `ack`, e a volta de uma queda reenfileira sem duplicar.
//! - **Sem DELETE.** A exclusão é lógica (gatilho no banco); uma ordem só muda de estado.
//! - **Privacidade.** O texto é do usuário e não vai a log. O banco é do cofre (0600).

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::PlanejamentoSqlite;
use crate::banco::{de_rfc3339, rfc3339};
use crate::{Data, ErroDoPlanejamento, Resultado};

/// De onde veio a ordem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrigemDaOrdem {
    /// O campo de busca do Hub (F2): "procura para trás os outros Pix da Josi".
    Busca,
    /// A nota de um compartilhamento (F3): "paguei a diarista Josi".
    Envio,
}

impl OrigemDaOrdem {
    /// O valor gravado na coluna `origem`.
    #[must_use]
    pub fn codigo(self) -> &'static str {
        match self {
            Self::Busca => "busca",
            Self::Envio => "envio",
        }
    }

    fn de_codigo(c: &str) -> Option<Self> {
        match c {
            "busca" => Some(Self::Busca),
            "envio" => Some(Self::Envio),
            _ => None,
        }
    }
}

/// O estado de uma ordem que acabou de entrar.
pub const ESTADO_NOVA: &str = "nova";

/// Uma ordem da fila.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrdemDoHub {
    /// `envio:<shareId>` ou `busca:<id>`: a chave de idempotência.
    pub id: String,
    /// De onde veio.
    pub origem: OrigemDaOrdem,
    /// O texto que o usuário escreveu ou ditou (até 2000 caracteres; nunca vai a log).
    pub texto: String,
    /// O dia, em São Paulo, em que o usuário mandou.
    pub dia_do_envio: Data,
    /// A ocorrência que o usuário já tinha aberta na Tela, se a ordem veio de um detalhe.
    pub ocorrencia: Option<String>,
    /// O documento que veio junto (o `sha256` do achado), se veio.
    pub documento_sha256: Option<String>,
    /// Quando entrou na fila (UTC, `AAAA-MM-DDTHH:MM:SSZ`).
    pub criada_em: String,
    /// `nova` até alguém atender; depois, o que o atendente gravar (`em_andamento`,
    /// `respondida`, `falhou`...).
    pub estado: String,
    /// A resposta em JSON, quando há.
    pub resposta: Option<String>,
    /// `(id da pergunta, id da opção)`: a ordem é a resposta do usuário a uma pergunta da Rita.
    pub responde_a: Option<(String, String)>,
    /// O ciclo do card de onde a ordem saiu (`AAAA-MM`), se saiu de um.
    pub ciclo: Option<String>,
}

const LIMITE_DO_TEXTO: usize = 2000;

const COLUNAS: &str = "id, origem, texto, dia_do_envio, ocorrencia, documento_sha256, criada_em,
                    estado, resposta, responde_a_pergunta, responde_a_opcao, ciclo";

fn estado_valido(estado: &str) -> bool {
    !estado.is_empty()
        && estado.len() <= 32
        && estado
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl PlanejamentoSqlite {
    /// Põe uma ordem na fila, no estado `nova`. Devolve `true` se entrou agora e `false` se o id
    /// já estava lá (nada muda: a primeira vez vale).
    ///
    /// # Errors
    /// [`ErroDoPlanejamento::Invalida`] se o id ou o texto estão vazios ou o texto passa de 2000
    /// caracteres; falha do SQLite.
    pub fn enfileirar_ordem_do_hub(
        &mut self,
        id: &str,
        origem: OrigemDaOrdem,
        texto: &str,
        dia_do_envio: Data,
        ocorrencia: Option<&str>,
        documento_sha256: Option<&str>,
    ) -> Resultado<bool> {
        self.inserir_ordem(
            id,
            origem,
            texto,
            dia_do_envio,
            ocorrencia,
            documento_sha256,
            None,
            None,
        )
    }

    /// Como [`Self::enfileirar_ordem_do_hub`], para uma ordem que saiu do card de um ciclo
    /// (`AAAA-MM`): a Rita a atende com aquele ciclo como contexto.
    ///
    /// # Errors
    /// Como [`Self::enfileirar_ordem_do_hub`].
    #[allow(clippy::too_many_arguments)]
    pub fn enfileirar_ordem_do_hub_no_ciclo(
        &mut self,
        id: &str,
        origem: OrigemDaOrdem,
        texto: &str,
        dia_do_envio: Data,
        ocorrencia: Option<&str>,
        ciclo: Option<&str>,
        documento_sha256: Option<&str>,
    ) -> Resultado<bool> {
        self.inserir_ordem(
            id,
            origem,
            texto,
            dia_do_envio,
            ocorrencia,
            documento_sha256,
            None,
            ciclo,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn inserir_ordem(
        &mut self,
        id: &str,
        origem: OrigemDaOrdem,
        texto: &str,
        dia_do_envio: Data,
        ocorrencia: Option<&str>,
        documento_sha256: Option<&str>,
        responde_a: Option<(&str, &str)>,
        ciclo: Option<&str>,
    ) -> Resultado<bool> {
        let texto = texto.trim();
        if id.trim().is_empty() || texto.is_empty() {
            return Err(ErroDoPlanejamento::Invalida(
                "a ordem precisa de id e de texto".to_owned(),
            ));
        }
        if texto.chars().count() > LIMITE_DO_TEXTO {
            return Err(ErroDoPlanejamento::Invalida(
                "a ordem passa de 2000 caracteres".to_owned(),
            ));
        }
        let agora = rfc3339(self.agora());
        let linhas = self.banco.conexao().execute(
            "INSERT OR IGNORE INTO ordem_do_hub
               (id, origem, texto, dia_do_envio, ocorrencia, documento_sha256, criada_em, estado,
                responde_a_pergunta, responde_a_opcao, ciclo)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                origem.codigo(),
                texto,
                dia_do_envio.to_string(),
                ocorrencia,
                documento_sha256,
                agora,
                ESTADO_NOVA,
                responde_a.map(|r| r.0),
                responde_a.map(|r| r.1),
                ciclo
            ],
        )?;
        Ok(linhas == 1)
    }

    /// As ordens no estado `nova`, da mais antiga para a mais nova.
    ///
    /// # Errors
    /// Falha do SQLite ou linha com dado que o código não entende.
    pub fn ordens_do_hub_novas(&self) -> Resultado<Vec<OrdemDoHub>> {
        self.ordens_do_hub_em(ESTADO_NOVA)
    }

    /// As ordens num estado (`nova`, `em_andamento`, `respondida`, `falhou`...), da mais antiga
    /// para a mais nova.
    ///
    /// # Errors
    /// Falha do SQLite ou linha com dado que o código não entende.
    pub fn ordens_do_hub_em(&self, estado: &str) -> Resultado<Vec<OrdemDoHub>> {
        self.ler_ordens(
            &format!(
                "SELECT {COLUNAS} FROM ordem_do_hub WHERE estado = ?1 ORDER BY criada_em, rowid"
            ),
            params![estado],
        )
    }

    /// As `limite` ordens mais novas, em qualquer estado, da mais nova para a mais velha.
    ///
    /// # Errors
    /// Falha do SQLite ou linha com dado que o código não entende.
    pub fn ordens_do_hub_recentes(&self, limite: u32) -> Resultado<Vec<OrdemDoHub>> {
        self.ler_ordens(
            &format!(
                "SELECT {COLUNAS} FROM ordem_do_hub ORDER BY criada_em DESC, rowid DESC LIMIT ?1"
            ),
            params![limite],
        )
    }

    /// Uma ordem pelo id.
    ///
    /// # Errors
    /// Falha do SQLite ou linha com dado que o código não entende.
    pub fn ordem_do_hub(&self, id: &str) -> Resultado<Option<OrdemDoHub>> {
        Ok(self
            .ler_ordens(
                &format!("SELECT {COLUNAS} FROM ordem_do_hub WHERE id = ?1"),
                params![id],
            )?
            .into_iter()
            .next())
    }

    fn ler_ordens(
        &self,
        sql: &str,
        parametros: impl rusqlite::Params,
    ) -> Resultado<Vec<OrdemDoHub>> {
        let mut q = self.banco.conexao().prepare(sql)?;
        let linhas = q
            .query_map(parametros, |l| {
                Ok((
                    l.get::<_, String>(0)?,
                    l.get::<_, String>(1)?,
                    l.get::<_, String>(2)?,
                    l.get::<_, String>(3)?,
                    l.get::<_, Option<String>>(4)?,
                    l.get::<_, Option<String>>(5)?,
                    l.get::<_, String>(6)?,
                    l.get::<_, String>(7)?,
                    l.get::<_, Option<String>>(8)?,
                    l.get::<_, Option<String>>(9)?,
                    l.get::<_, Option<String>>(10)?,
                    l.get::<_, Option<String>>(11)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        linhas
            .into_iter()
            .map(
                |(
                    id,
                    origem,
                    texto,
                    dia,
                    ocorrencia,
                    documento_sha256,
                    criada_em,
                    estado,
                    resposta,
                    pergunta,
                    opcao,
                    ciclo,
                )| {
                    Ok(OrdemDoHub {
                        id,
                        origem: OrigemDaOrdem::de_codigo(&origem).ok_or_else(|| {
                            ErroDoPlanejamento::Banco("origem de ordem desconhecida".to_owned())
                        })?,
                        texto,
                        dia_do_envio: crate::banco::ler_data(&dia)?,
                        ocorrencia,
                        documento_sha256,
                        criada_em,
                        estado,
                        resposta,
                        responde_a: pergunta.zip(opcao),
                        ciclo,
                    })
                },
            )
            .collect()
    }

    /// Põe na fila a **resposta do usuário a uma pergunta da Rita** (spec 18, F2-H2): uma nova
    /// ordem de origem `busca` que carrega `(id da pergunta, id da opção)`. Idempotente por `id`.
    ///
    /// # Errors
    /// [`ErroDoPlanejamento::Invalida`] se o id ou o texto estão vazios; falha do SQLite.
    pub fn enfileirar_resposta_do_hub(
        &mut self,
        id: &str,
        texto: &str,
        dia_do_envio: Data,
        ocorrencia: Option<&str>,
        responde_a: (&str, &str),
    ) -> Resultado<bool> {
        self.inserir_ordem(
            id,
            OrigemDaOrdem::Busca,
            texto,
            dia_do_envio,
            ocorrencia,
            None,
            Some(responde_a),
            None,
        )
    }

    /// Como [`Self::enfileirar_resposta_do_hub`], para uma resposta que saiu do card de um ciclo.
    ///
    /// # Errors
    /// Como [`Self::enfileirar_resposta_do_hub`].
    pub fn enfileirar_resposta_do_hub_no_ciclo(
        &mut self,
        id: &str,
        texto: &str,
        dia_do_envio: Data,
        ocorrencia: Option<&str>,
        ciclo: Option<&str>,
        responde_a: (&str, &str),
    ) -> Resultado<bool> {
        self.inserir_ordem(
            id,
            OrigemDaOrdem::Busca,
            texto,
            dia_do_envio,
            ocorrencia,
            None,
            Some(responde_a),
            ciclo,
        )
    }

    /// A ordem entrou na fila há menos de `minutos` minutos (pelo relógio do plano)? Ordem que
    /// não existe, ou com data ilegível, não é recente.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn ordem_do_hub_e_recente(&self, id: &str, minutos: i64) -> Resultado<bool> {
        let Some(ordem) = self.ordem_do_hub(id)? else {
            return Ok(false);
        };
        Ok(de_rfc3339(&ordem.criada_em)
            .is_some_and(|criada| self.agora() - criada < minutos.saturating_mul(60)))
    }

    /// Alguma ordem já responde a esta pergunta (o usuário já escolheu)?
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn pergunta_ja_respondida(&self, pergunta: &str) -> Resultado<bool> {
        crate::banco::existe(
            self.banco.conexao(),
            "SELECT 1 FROM ordem_do_hub WHERE responde_a_pergunta = ?1",
            params![pergunta],
        )
    }

    /// Muda o estado de uma ordem e guarda a resposta (JSON). Quem atende a ordem (a Rita, F2)
    /// chama isto; a ordem nunca é apagada.
    ///
    /// `estado` é uma palavra em minúsculas (`a-z`, `0-9`, `_`, até 32): `em_andamento`,
    /// `respondida`, `falhou`... Voltar a `nova` põe a ordem de novo na fila.
    ///
    /// # Errors
    /// [`ErroDoPlanejamento::Invalida`] se o estado não é uma palavra, a resposta não é JSON ou a
    /// ordem não existe; falha do SQLite.
    pub fn marcar_ordem_do_hub(
        &mut self,
        id: &str,
        estado: &str,
        resposta_json: &str,
    ) -> Resultado<()> {
        if !estado_valido(estado) {
            return Err(ErroDoPlanejamento::Invalida(
                "estado de ordem inválido".to_owned(),
            ));
        }
        if serde_json::from_str::<serde_json::Value>(resposta_json).is_err() {
            return Err(ErroDoPlanejamento::Invalida(
                "a resposta da ordem precisa ser JSON".to_owned(),
            ));
        }
        let tx = self
            .banco
            .conexao_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existe = tx
            .query_row(
                "SELECT 1 FROM ordem_do_hub WHERE id = ?1",
                params![id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !existe {
            return Err(ErroDoPlanejamento::Invalida(
                "a ordem não está na fila".to_owned(),
            ));
        }
        tx.execute(
            "UPDATE ordem_do_hub SET estado = ?2, resposta = ?3 WHERE id = ?1",
            params![id, estado, resposta_json],
        )?;
        tx.commit()?;
        Ok(())
    }
}
