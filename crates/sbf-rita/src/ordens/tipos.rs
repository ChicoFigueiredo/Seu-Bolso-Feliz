//! A API pública do motor de ordens (spec 18, F2). Estável: o pacote das Telas do Hub depende
//! dela.

use std::collections::BTreeMap;

use sbf_ia::NaturezaDoCusto;
use sbf_planejamento::{Ciclo, Data};

/// Uma ordem à Rita: o que o usuário pediu pelo celular, escrito ou ditado.
///
/// Uma **resposta a uma pergunta** é uma nova ordem: o `texto` cita a escolha ("escolho:
/// <rótulo>") e `responde_a` leva `(id da pergunta, id da opção)`. Quem guarda o id da pergunta
/// é o chamador (o Hub o publicou no botão); o motor só lê o par. Com ele, a opção escolhida
/// desfaz a ambiguidade da ocorrência de mesmo id: aplica só aquela.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ordem {
    /// O id da ordem (da ação durável do Hub). Entra na chave de idempotência dos pagamentos
    /// e das propostas: repetir a mesma ordem, por qualquer provedor, não soma duas vezes.
    pub id: String,
    pub texto: String,
    /// O dia em que o usuário enviou: o "hoje" da ordem, mesmo que o PC a processe depois.
    pub dia_do_envio: Data,
    /// A ocorrência que a Tela do usuário mostrava, se ele partiu dela.
    pub ocorrencia: Option<String>,
    /// O ciclo do card de onde o usuário partiu, se partiu de um: as ferramentas listam as
    /// ocorrências daquele ciclo, e a data do pagamento de um ciclo já encerrado é o vencimento.
    pub ciclo: Option<Ciclo>,
    pub documento: Option<DocumentoDaOrdem>,
    /// `(id da pergunta, id da opção escolhida)`, quando a ordem responde a uma pergunta.
    pub responde_a: Option<(String, String)>,
    /// A pergunta aberta da Rita a que esta ordem, escrita em texto livre, pode estar
    /// respondendo (só quando havia UMA aberta há pouco: F2-CA-03). O motor a lê como contexto
    /// e pode tratar o texto como resposta; as opções dela valem como "o usuário escolheu".
    pub pergunta_aberta: Option<PerguntaAberta>,
}

/// O texto e as opções de uma pergunta da Rita que ainda espera resposta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerguntaAberta {
    pub id: String,
    pub texto: String,
    pub opcoes: Vec<Opcao>,
}

impl Ordem {
    /// Uma ordem só com o texto (sem ocorrência, documento nem resposta).
    #[must_use]
    pub fn nova(id: impl Into<String>, texto: impl Into<String>, dia_do_envio: Data) -> Self {
        Self {
            id: id.into(),
            texto: texto.into(),
            dia_do_envio,
            ocorrencia: None,
            ciclo: None,
            documento: None,
            responde_a: None,
            pergunta_aberta: None,
        }
    }
}

/// O documento que veio junto da ordem: o hash e os campos que o padrão de reconhecimento já
/// extraiu (`valor_centavos`, `data`, `favorecido`...). Nunca CPF nem ID do Pix em claro; o que
/// vier assim é mascarado antes de sair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentoDaOrdem {
    pub sha256: String,
    pub campos: BTreeMap<String, String>,
}

/// O que a Rita fez com a ordem.
#[derive(Debug, Clone, PartialEq)]
pub struct RespostaDaOrdem {
    /// O texto para o usuário: o que foi aplicado, o que espera aprovação e o que a Rita
    /// pergunta. Montado do que de fato aconteceu, não do que o modelo diz.
    pub mensagem: String,
    pub aplicadas: Vec<Aplicada>,
    pub propostas: Vec<PropostaDaOrdem>,
    pub perguntas: Vec<Pergunta>,
    pub custo: CustoDaOrdem,
}

/// Uma alteração que a Rita aplicou (autor `rita`, com Desfazer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aplicada {
    /// O id da alteração no histórico do planejamento: o Desfazer a usa.
    pub alteracao_id: String,
    pub descricao: String,
}

/// Como a Tela de propostas mostra uma proposta (spec 18, F4-CA-08 e F4-CA-09).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NaturezaDaProposta {
    /// Uma proposta do planejamento, aprovada sozinha.
    #[default]
    Individual,
    /// Uma das conciliações exatas de uma busca "para trás": o celular as mostra juntas, com
    /// uma action que aprova as exatas com um toque.
    Exata,
    /// Um rascunho de padrão de reconhecimento. Não se aprova no celular: só quem ativa é o
    /// usuário, na janela. O celular mostra "rascunho criado; ative na janela".
    RascunhoDePadrao,
}

/// Uma proposta que a Rita gravou e que espera a aprovação do usuário.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropostaDaOrdem {
    /// O id da proposta gravada no planejamento (ou o id do padrão, num rascunho).
    pub proposta_id: String,
    pub descricao: String,
    /// Os campos que a Rita sugeriu por conta própria (não estavam na ordem): `centro`,
    /// `grupo`. A Tela os marca "sugerido".
    pub sugeridos: Vec<String>,
    pub natureza: NaturezaDaProposta,
}

/// Uma pergunta da Rita, com um botão por opção.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pergunta {
    pub id: String,
    pub texto: String,
    pub opcoes: Vec<Opcao>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opcao {
    pub id: String,
    pub rotulo: String,
}

/// Quanto a ordem consumiu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustoDaOrdem {
    pub tokens_entrada: u64,
    pub tokens_saida: u64,
    /// Dezmilésimos de dólar (inteiro, sem ponto flutuante).
    pub custo_dezmilesimos_usd: u64,
    pub natureza: NaturezaDoCusto,
    /// O provedor que respondeu por último (`anthropic`, `openrouter`...).
    pub provedor: String,
    pub modelo: String,
    /// O primeiro provedor falhou e a ordem seguiu pela reserva.
    pub usou_reserva: bool,
    /// Quantas vezes o modelo foi chamado.
    pub chamadas_ao_modelo: u32,
    /// Quantas chamadas de ferramenta a ordem fez (o teto é [`crate::ordens::TETO_DE_CHAMADAS`]).
    pub chamadas_de_ferramenta: u32,
}

/// Por que a ordem não pôde ser processada (nada aplicado, proposto ou perguntado).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ErroDaOrdem {
    #[error("ordem inválida: {0}")]
    Invalida(String),
    /// O registro do que sai (`saida_ia`, ADR-015) não gravou: nada foi enviado.
    #[error("{0}")]
    SemRegistro(String),
    /// Nenhum provedor respondeu (erro, limite, tempo esgotado ou sem chave).
    #[error("nenhum provedor respondeu: {0}")]
    Provedor(String),
    #[error("a ordem foi interrompida")]
    Interrompida,
}
