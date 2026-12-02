//! As ferramentas da Rita nas ordens (spec 18, D4 e D15): uma lista **fechada**.
//!
//! - **Lê**: ocorrências do ciclo e atrasadas, uma ocorrência com pagamentos e provas (sem
//!   número sensível), compromisso por nome aproximado, centros, candidatos de conciliação.
//! - **Aplica** (autor `rita`, com Desfazer): informar pagamento (soma) e vincular documento.
//! - **Propõe** (grava proposta no planejamento, nada vale até o usuário aprovar): conciliação,
//!   compromisso avulso, mudança de centro, rascunho de padrão.
//! - **Pergunta**: não grava nada; encerra a ordem com as opções.
//!
//! Qualquer outro nome é recusado sem executar. O que muda o planejamento passa pelo trait
//! [`FerramentasDaOrdem`], que a [`crate::ordens::FerramentasSqlite`] implementa sobre o
//! planejamento de verdade.

use sbf_ia::DefinicaoDeFerramenta;
use sbf_planejamento::{Centavos, Data, OcorrenciaDoHub, VisaoDoPlano};
use serde_json::{Value, json};

/// Os nomes das ferramentas que o provedor recebe, e só estes. É a tabela "Operações da Rita
/// no Hub" (spec 18, D15); a ordem aqui é a ordem em que aparecem para o modelo.
pub const FERRAMENTAS_DA_ORDEM: [&str; 11] = [
    "listar_ocorrencias",
    "ver_ocorrencia",
    "buscar_compromisso",
    "listar_centros",
    "candidatos_de_conciliacao",
    "informar_pagamento",
    "vincular_documento",
    "propor_conciliacao",
    "propor_compromisso_avulso",
    "propor_mudanca_de_centro",
    "propor_padrao",
];

/// Além da lista: o laço trata `perguntar` por conta própria (não toca no planejamento).
pub const PERGUNTAR: &str = "perguntar";

/// O que uma aplicação devolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aplicacao {
    /// O id da alteração no histórico; `None` quando nada mudou porque já estava assim (a mesma
    /// ordem repetida, o mesmo documento já vinculado).
    pub alteracao_id: Option<String>,
    pub descricao: String,
}

/// O que uma proposta gravada devolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposto {
    pub proposta_id: String,
    pub descricao: String,
}

/// Um compromisso achado pelo nome, com as ocorrências dele no ciclo e em atraso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompromissoAchado {
    pub recorrente: String,
    pub nome: String,
    pub grupo: String,
    pub centro: Option<String>,
    /// De 0 a 100: quanto o nome se parece com o que foi buscado.
    pub similaridade: u8,
    pub ocorrencias: Vec<OcorrenciaDoHub>,
}

/// Os centros e os grupos de compromisso que existem.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CatalogoDaOrdem {
    pub centros: Vec<String>,
    pub grupos: Vec<String>,
}

/// Um movimento do extrato que poderia provar a ocorrência. Sem conta nem documento da
/// contraparte: só o que a Rita pode ver no nível Parcial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidatoDeMovimento {
    /// O id real do movimento (o laço o troca por um apelido antes de mostrar ao modelo).
    pub movimento: String,
    pub data: Data,
    /// Em módulo.
    pub valor: Centavos,
    pub descricao: String,
    pub contraparte: Option<String>,
    pub diferenca: Option<Centavos>,
}

/// Onde a mudança de centro vale (R11 da spec 18: o padrão é só a ocorrência).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscopoDoCentro {
    /// Só esta ocorrência (vira exceção do mês).
    SoAOcorrencia,
    /// Esta ocorrência e as seguintes (versão nova do compromisso).
    DaquiParaAFrente,
}

/// Um compromisso avulso que a ordem pede (D20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovoAvulso {
    pub nome: String,
    pub valor: Centavos,
    pub grupo: String,
    pub centro: Option<String>,
}

/// O que as ferramentas de uma ordem sabem fazer. Cada método é uma operação **fechada**: o
/// modelo não chega ao planejamento por outro caminho. Os erros são texto para o modelo (a
/// ordem continua); nunca levam dado sensível.
pub trait FerramentasDaOrdem {
    /// As ocorrências de saída do ciclo de `hoje` e as atrasadas de antes.
    ///
    /// # Errors
    /// Falha do planejamento.
    fn ocorrencias(&mut self, hoje: Data) -> Result<VisaoDoPlano, String>;

    /// Uma ocorrência do ciclo ou das atrasadas, com pagamentos e provas.
    ///
    /// # Errors
    /// Falha do planejamento.
    fn ocorrencia(&mut self, id: &str, hoje: Data) -> Result<Option<OcorrenciaDoHub>, String>;

    /// Os compromissos que se parecem com `nome`, do mais ao menos parecido.
    ///
    /// # Errors
    /// Falha do planejamento.
    fn buscar_compromisso(
        &mut self,
        nome: &str,
        hoje: Data,
    ) -> Result<Vec<CompromissoAchado>, String>;

    /// Os centros e os grupos que existem.
    ///
    /// # Errors
    /// Falha do planejamento.
    fn catalogo(&mut self) -> Result<CatalogoDaOrdem, String>;

    /// Os movimentos do extrato candidatos a provar a ocorrência.
    ///
    /// # Errors
    /// Falha do planejamento.
    fn candidatos_de_conciliacao(
        &mut self,
        ocorrencia: &str,
    ) -> Result<Vec<CandidatoDeMovimento>, String>;

    /// APLICA: soma um pagamento informado (autor `rita`, origem `ordem`). A chave é
    /// ordem + ocorrência: repetir a mesma ordem não soma de novo.
    ///
    /// # Errors
    /// Ocorrência inexistente ou conciliada, valor inválido, data futura.
    fn informar_pagamento(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        valor: Centavos,
        data: Data,
        hoje: Data,
    ) -> Result<Aplicacao, String>;

    /// APLICA: vincula o documento à ocorrência (autor `rita`, com Desfazer).
    ///
    /// # Errors
    /// Ocorrência inexistente.
    fn vincular_documento(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        sha256: &str,
        nome: &str,
        data: Option<Data>,
    ) -> Result<Aplicacao, String>;

    /// PROPÕE: conciliar a ocorrência com um movimento candidato.
    ///
    /// # Errors
    /// Movimento que não é candidato, ocorrência inexistente.
    fn propor_conciliacao(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        movimento: &str,
    ) -> Result<Proposto, String>;

    /// PROPÕE: um compromisso avulso no ciclo de `dia`, já com o pagamento informado.
    ///
    /// # Errors
    /// Grupo ou centro inexistente, nome vazio, valor inválido.
    fn propor_compromisso_avulso(
        &mut self,
        ordem_id: &str,
        novo: &NovoAvulso,
        dia: Data,
    ) -> Result<Proposto, String>;

    /// PROPÕE: mudar o centro de uma ocorrência.
    ///
    /// # Errors
    /// Centro inexistente, ocorrência inexistente.
    fn propor_mudanca_de_centro(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        centro: &str,
        escopo: EscopoDoCentro,
    ) -> Result<Proposto, String>;

    /// PROPÕE: um rascunho de padrão de reconhecimento. Quem não tem catálogo de padrões
    /// recusa.
    ///
    /// # Errors
    /// Sem catálogo de padrões, ou o rascunho não vale.
    fn propor_padrao(
        &mut self,
        ordem_id: &str,
        nome: &str,
        descricao: &str,
        definicao: Option<&Value>,
    ) -> Result<Proposto, String> {
        let _ = (ordem_id, nome, descricao, definicao);
        Err("rascunho de padrão não está disponível nesta instalação".to_owned())
    }
}

fn ferramenta(nome: &str, descricao: &str, parametros: Value) -> DefinicaoDeFerramenta {
    DefinicaoDeFerramenta {
        nome: nome.to_owned(),
        descricao: descricao.to_owned(),
        parametros,
    }
}

fn objeto(propriedades: &Value, obrigatorios: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": propriedades,
        "required": obrigatorios,
        "additionalProperties": false,
    })
}

/// As definições que o provedor recebe: a lista fechada mais `perguntar`.
#[must_use]
pub fn definicoes() -> Vec<DefinicaoDeFerramenta> {
    let ocorrencia = json!({"type": "string", "description": "O id da ocorrência, como veio de `listar_ocorrencias`, `ver_ocorrencia` ou `buscar_compromisso`."});
    vec![
        ferramenta(
            "listar_ocorrencias",
            "Lista as ocorrências de saída do ciclo do dia da ordem e as atrasadas de ciclos anteriores: id, nome, vencimento, previsto, o que falta pagar, estado e centro. Só lê.",
            objeto(
                &json!({"so_atrasadas": {"type": "boolean", "description": "true: só as atrasadas de antes."}}),
                &[],
            ),
        ),
        ferramenta(
            "ver_ocorrencia",
            "Mostra uma ocorrência com os pagamentos informados e as provas (documentos e conciliações), sem número de conta, CPF nem ID do Pix. Só lê.",
            objeto(&json!({"ocorrencia": ocorrencia}), &["ocorrencia"]),
        ),
        ferramenta(
            "buscar_compromisso",
            "Procura compromissos pelo nome aproximado (sem acento, com erro de digitação) e devolve as ocorrências abertas de cada um. Comece por aqui quando a ordem cita um compromisso. Só lê.",
            objeto(
                &json!({"nome": {"type": "string", "description": "O nome como o usuário falou."}}),
                &["nome"],
            ),
        ),
        ferramenta(
            "listar_centros",
            "Lista os centros e os grupos de compromisso que existem. Só lê.",
            objeto(&json!({}), &[]),
        ),
        ferramenta(
            "candidatos_de_conciliacao",
            "Lista os movimentos do extrato que poderiam provar a ocorrência (data, valor, descrição, diferença para o esperado). Cada um tem um `id` curto para `propor_conciliacao`. Só lê.",
            objeto(&json!({"ocorrencia": ocorrencia}), &["ocorrencia"]),
        ),
        ferramenta(
            "informar_pagamento",
            "APLICA: soma um pagamento informado à ocorrência (fica a conferir até o banco provar; o usuário pode desfazer). Sem `valor_centavos`, usa o que falta pagar da ocorrência; se ela não tem valor previsto, a ferramenta recusa e você pergunta o valor. A data é o dia do envio da ordem, salvo `data` anterior. Repetir a mesma ordem não soma duas vezes.",
            objeto(
                &json!({
                    "ocorrencia": ocorrencia,
                    "valor_centavos": {"type": "integer", "minimum": 1, "description": "Quanto foi pago, em centavos. Omita para o que falta pagar."},
                    "data": {"type": "string", "description": "AAAA-MM-DD, nunca depois do dia da ordem."}
                }),
                &["ocorrencia"],
            ),
        ),
        ferramenta(
            "vincular_documento",
            "APLICA: liga o documento que veio com a ordem à ocorrência (o usuário pode desfazer). Só existe documento quando a ordem trouxe um.",
            objeto(&json!({"ocorrencia": ocorrencia}), &["ocorrencia"]),
        ),
        ferramenta(
            "propor_conciliacao",
            "PROPÕE (nada vale até o usuário aprovar): conciliar a ocorrência com um movimento de `candidatos_de_conciliacao`.",
            objeto(
                &json!({
                    "ocorrencia": ocorrencia,
                    "movimento": {"type": "string", "description": "O `id` curto do candidato."}
                }),
                &["ocorrencia", "movimento"],
            ),
        ),
        ferramenta(
            "propor_compromisso_avulso",
            "PROPÕE (nada vale até o usuário aprovar): um compromisso avulso no ciclo, já com o pagamento informado, para o pagamento sem ocorrência que case. Só depois de `buscar_compromisso` não achar nada. `grupo` é um dos grupos de `listar_centros`; `centro` é opcional e é um dos centros de `listar_centros`. O que você escolher sem o usuário ter dito vai marcado como sugerido.",
            objeto(
                &json!({
                    "nome": {"type": "string"},
                    "valor_centavos": {"type": "integer", "minimum": 1},
                    "grupo": {"type": "string"},
                    "centro": {"type": "string"}
                }),
                &["nome", "valor_centavos", "grupo"],
            ),
        ),
        ferramenta(
            "propor_mudanca_de_centro",
            "PROPÕE (nada vale até o usuário aprovar): mudar o centro de uma ocorrência. O padrão é só esta ocorrência; use `daqui_para_a_frente` só se o usuário pediu para valer dali em diante. O centro precisa existir (`listar_centros`); se não existir, pergunte.",
            objeto(
                &json!({
                    "ocorrencia": ocorrencia,
                    "centro": {"type": "string"},
                    "escopo": {"type": "string", "enum": ["so_a_ocorrencia", "daqui_para_a_frente"]}
                }),
                &["ocorrencia", "centro"],
            ),
        ),
        ferramenta(
            "propor_padrao",
            "PROPÕE: um rascunho de padrão de reconhecimento (nunca ativa). Use só se o usuário pediu um padrão.",
            objeto(
                &json!({
                    "nome": {"type": "string"},
                    "descricao": {"type": "string", "description": "O que o padrão reconhece e a que compromisso leva."},
                    "definicao": {"type": "object", "description": "A definição do padrão, se você a montou."}
                }),
                &["nome", "descricao"],
            ),
        ),
        ferramenta(
            PERGUNTAR,
            "Pergunta ao usuário e ENCERRA a ordem sem aplicar o que falta. Use quando há mais de uma ocorrência plausível (uma opção por candidato, `id` = id da ocorrência, rótulo com vencimento e valor), centro inexistente (opções: os centros mais próximos), valor faltando ou qualquer dúvida. Duas a seis opções.",
            objeto(
                &json!({
                    "texto": {"type": "string"},
                    "opcoes": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 6,
                        "items": objeto(
                            &json!({"id": {"type": "string"}, "rotulo": {"type": "string"}}),
                            &["id", "rotulo"],
                        )
                    }
                }),
                &["texto", "opcoes"],
            ),
        ),
    ]
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn as_definicoes_sao_a_lista_fechada_mais_perguntar() {
        let nomes: Vec<String> = definicoes().into_iter().map(|d| d.nome).collect();
        let mut esperado: Vec<String> = FERRAMENTAS_DA_ORDEM
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        esperado.push(PERGUNTAR.to_owned());
        assert_eq!(nomes, esperado);
    }

    #[test]
    fn nenhuma_ferramenta_aplica_alem_de_pagamento_e_vinculo() {
        for n in FERRAMENTAS_DA_ORDEM {
            let aplica = matches!(n, "informar_pagamento" | "vincular_documento");
            let propoe = n.starts_with("propor_");
            let le = matches!(
                n,
                "listar_ocorrencias"
                    | "ver_ocorrencia"
                    | "buscar_compromisso"
                    | "listar_centros"
                    | "candidatos_de_conciliacao"
            );
            assert!(aplica || propoe || le, "{n} não está na tabela da D15");
        }
        for proibida in [
            "conciliar",
            "criar_compromisso",
            "ativar_regra",
            "aplicar_alteracao",
            "aprovar_proposta",
            "aplicar_proposta",
            "desfazer",
        ] {
            assert!(!FERRAMENTAS_DA_ORDEM.contains(&proibida));
        }
    }
}
