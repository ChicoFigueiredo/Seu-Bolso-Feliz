//! As ferramentas da Rita nas ordens (spec 18, D4 e D15): uma lista **fechada**.
//!
//! - **Lê**: ocorrências do ciclo e atrasadas, uma ocorrência com pagamentos e provas (sem
//!   número sensível), compromisso por nome aproximado, centros, candidatos de conciliação e a
//!   busca "para trás" (os outros Pix do favorecido no histórico todo, F4).
//! - **Aplica** (autor `rita`, com Desfazer): informar pagamento (soma), desfazer um pagamento
//!   informado (só o da própria ordem, ou o que o usuário escolheu) e vincular documento.
//! - **Propõe** (grava proposta no planejamento, nada vale até o usuário aprovar): conciliação
//!   (uma ou várias, as retroativas da busca "para trás"), compromisso avulso, mudança de
//!   centro, pausa e retomada de um compromisso, rascunho de padrão. A Rita **nunca** exclui nem
//!   cancela compromisso: tirar um compromisso "a partir de um mês" é propor a pausa.
//! - **Pergunta**: não grava nada; encerra a ordem com as opções.
//!
//! Qualquer outro nome é recusado sem executar. O que muda o planejamento passa pelo trait
//! [`FerramentasDaOrdem`], que a [`crate::ordens::FerramentasSqlite`] implementa sobre o
//! planejamento de verdade.

use sbf_ia::DefinicaoDeFerramenta;
use sbf_planejamento::{Centavos, Ciclo, Competencia, Data, OcorrenciaDoHub, VisaoDoPlano};
use serde_json::{Value, json};

/// Os nomes das ferramentas que o provedor recebe, e só estes. É a tabela "Operações da Rita
/// no Hub" (spec 18, D15); a ordem aqui é a ordem em que aparecem para o modelo.
pub const FERRAMENTAS_DA_ORDEM: [&str; 16] = [
    "listar_ocorrencias",
    "ver_ocorrencia",
    "buscar_compromisso",
    "listar_centros",
    "candidatos_de_conciliacao",
    "procurar_para_tras",
    "informar_pagamento",
    "desfazer_pagamento",
    "vincular_documento",
    "propor_conciliacao",
    "propor_conciliacoes",
    "propor_compromisso_avulso",
    "propor_mudanca_de_centro",
    "propor_pausa",
    "propor_retomada",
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

pub use sbf_reconhecimento::para_tras::Pista as PistaDoDocumento;

/// Um débito do histórico que a busca "para trás" achou para uma ocorrência. **Sem** CPF,
/// CNPJ, conta nem ID do Pix: é o que a Rita pode ver (nível Parcial). O `movimento` é o id
/// real do extrato; o laço o troca por um apelido antes de mostrar ao modelo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AchadoParaTras {
    /// O id da ocorrência a que o débito pertence.
    pub ocorrencia: String,
    /// O nome do compromisso.
    pub nome: String,
    /// `AAAA-MM`.
    pub competencia: String,
    pub vencimento: Data,
    pub previsto: Option<Centavos>,
    /// O id real do movimento do extrato.
    pub movimento: String,
    /// A data do débito.
    pub data: Data,
    /// Em módulo.
    pub valor: Centavos,
    /// O nome que o banco informa para o favorecido.
    pub favorecido: Option<String>,
    /// Quantos débitos formam o conjunto que fecha o valor (1: o débito sozinho).
    pub debitos_do_conjunto: usize,
    /// Só nas ambíguas: por que não é exata.
    pub motivo: Option<String>,
    pub diferenca: Option<Centavos>,
}

/// O que a busca "para trás" devolve: as exatas (aprováveis juntas), as ambíguas (uma a uma)
/// e quantos débitos do favorecido já estavam ligados ao compromisso.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuscaParaTras {
    /// O nome do compromisso.
    pub compromisso: String,
    pub exatas: Vec<AchadoParaTras>,
    pub ambiguas: Vec<AchadoParaTras>,
    pub ja_ligadas: usize,
}

/// O que uma ordem pede de rascunho de padrão. Com `compromisso`, o padrão é "Pix para o
/// favorecido deste compromisso → este compromisso", e o CPF/CNPJ do favorecido é resolvido
/// aqui dentro, nunca pelo modelo.
#[derive(Debug, Clone, Copy)]
pub struct PedidoDePadrao<'a> {
    pub ordem_id: &'a str,
    /// O texto da ordem: o motivo gravado no rascunho.
    pub motivo: &'a str,
    pub nome: &'a str,
    pub descricao: &'a str,
    /// Uma definição montada pelo modelo (sem `compromisso`).
    pub definicao: Option<&'a Value>,
    /// O compromisso (id ou nome) cujo favorecido o padrão reconhece.
    pub compromisso: Option<&'a str>,
    pub hoje: Data,
    /// O que o documento da ordem diz do favorecido.
    pub pistas: &'a [PistaDoDocumento],
}

/// Um compromisso avulso que a ordem pede (D20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovoAvulso {
    pub nome: String,
    pub valor: Centavos,
    pub grupo: String,
    pub centro: Option<String>,
}

/// Uma pausa que a ordem pede: o compromisso deixa de gerar o que pagar a partir de `desde`.
#[derive(Debug, Clone, Copy)]
pub struct PedidoDePausa<'a> {
    pub ordem_id: &'a str,
    /// O compromisso (id, id de uma ocorrência dele ou nome).
    pub compromisso: &'a str,
    pub desde: Competencia,
    /// Exclusivo. `None` = até retomar.
    pub ate: Option<Competencia>,
    /// O motivo, tirado da ordem (já sem dado sensível).
    pub motivo: &'a str,
    /// O ciclo do card de onde a ordem saiu, se saiu de um: é de onde sai o mês de referência
    /// ([`mes_de_referencia`]). `desde` pode estar até 24 meses depois dele.
    pub ciclo: Option<Ciclo>,
    pub hoje: Data,
}

/// Quantos meses a pausa pode olhar para a frente (do mês de referência) e para trás (de hoje).
pub const MESES_DA_PAUSA: i32 = 24;

/// O mês de referência de uma ordem: o mês em que o ciclo do card começa, ou o de hoje quando a
/// ordem não saiu de um card.
#[must_use]
pub fn mes_de_referencia(ciclo: Option<Ciclo>, hoje: Data) -> Competencia {
    Competencia::de_data(ciclo.map_or(hoje, |c| c.inicio))
}

/// O mês dito sem ano (`mes` de 1 a 12) é a ocorrência dele MAIS PRÓXIMA de `referencia`,
/// comparando a distância em meses para trás e para frente; empate vai para o futuro. Com
/// referência em dezembro/2026: agosto é 2026-08 (4 atrás contra 8 à frente), janeiro é 2027-01 e
/// junho é 2027-06 (empate em 6).
#[must_use]
pub fn resolver_mes_sem_ano(mes: u8, referencia: Competencia) -> Option<Competencia> {
    if !(1..=12).contains(&mes) {
        return None;
    }
    let para_frente = (i32::from(mes) - i32::from(referencia.mes)).rem_euclid(12);
    let meses = if para_frente <= 12 - para_frente {
        para_frente
    } else {
        para_frente - 12
    };
    Some(referencia.somar_meses(meses))
}

/// O número do mês (1 a 12) de um texto sem ano: `agosto`, `ago`, `8`, `08` (sem acento e sem
/// distinguir caixa). `None` se não é um mês.
#[must_use]
pub fn mes_do_texto(texto: &str) -> Option<u8> {
    let t = sbf_regras::definicao::normalizar(texto);
    if let Ok(n) = t.parse::<u8>() {
        return (1..=12).contains(&n).then_some(n);
    }
    const NOMES: [&str; 12] = [
        "janeiro",
        "fevereiro",
        "marco",
        "abril",
        "maio",
        "junho",
        "julho",
        "agosto",
        "setembro",
        "outubro",
        "novembro",
        "dezembro",
    ];
    NOMES
        .iter()
        .position(|n| *n == t || (t.len() == 3 && n.starts_with(t.as_str())))
        .and_then(|i| u8::try_from(i + 1).ok())
}

/// Uma retomada que a ordem pede: o compromisso volta a gerar o que pagar a partir de `desde`.
#[derive(Debug, Clone, Copy)]
pub struct PedidoDeRetomada<'a> {
    pub ordem_id: &'a str,
    /// O compromisso (id, id de uma ocorrência dele ou nome).
    pub compromisso: &'a str,
    pub desde: Competencia,
    pub hoje: Data,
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
    /// ordem + ocorrência: repetir a mesma ordem não soma de novo. Quando a ordem trouxe um
    /// comprovante com ID do Pix (`id_do_pix`), a chave é esse ID + ocorrência: o mesmo Pix,
    /// mandado de novo por outra ordem ou em outro arquivo, devolve o pagamento que já existe.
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
        id_do_pix: Option<&str>,
    ) -> Result<Aplicacao, String>;

    /// APLICA: desfaz UM pagamento informado da ocorrência (autor `rita`, com Desfazer; os
    /// outros ficam). Quem decide se pode (o da própria ordem, ou o que o usuário escolheu) é o
    /// despacho. Com a ocorrência conciliada nada é desfeito: abre o item de Para resolver, como
    /// o "Não paguei" do Hub, e devolve erro.
    ///
    /// # Errors
    /// Ocorrência ou pagamento inexistente, ocorrência conciliada.
    fn desfazer_pagamento(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        pagamento: &str,
        hoje: Data,
    ) -> Result<Aplicacao, String>;

    /// APLICA: vincula o documento à ocorrência (autor `rita`, com Desfazer). Se outro
    /// documento já ligado à MESMA ocorrência tem o mesmo ID do Pix (`id_do_pix`, o que o
    /// padrão extraiu do comprovante), é a mesma prova: nada é ligado de novo.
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
        id_do_pix: Option<&str>,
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

    /// PROPÕE: mudar o centro de uma ocorrência. Vale só para ela (exceção do mês): "daqui para
    /// a frente" é edição do compromisso, na janela (R11 da spec 18).
    ///
    /// # Errors
    /// Centro inexistente, ocorrência inexistente.
    fn propor_mudanca_de_centro(
        &mut self,
        ordem_id: &str,
        ocorrencia: &str,
        centro: &str,
    ) -> Result<Proposto, String>;

    /// PROPÕE: pausar o compromisso a partir de uma competência (a versão de base do compromisso
    /// vai na proposta: se ele mudar antes de o usuário aprovar, a aprovação é recusada). Não
    /// exclui nem cancela; as ocorrências ficam com o previsto e a pagar zero.
    ///
    /// # Errors
    /// Compromisso inexistente, ambíguo, excluído ou cancelado; pausa aberta que já existe;
    /// motivo vazio; fim antes do começo.
    fn propor_pausa(&mut self, pedido: &PedidoDePausa<'_>) -> Result<Proposto, String> {
        let _ = pedido;
        Err("pausar compromisso não está disponível nesta instalação".to_owned())
    }

    /// PROPÕE: retomar o compromisso a partir de uma competência (encerra a pausa que está aberta
    /// nela).
    ///
    /// # Errors
    /// Compromisso inexistente ou ambíguo; não há pausa para retomar nessa competência.
    fn propor_retomada(&mut self, pedido: &PedidoDeRetomada<'_>) -> Result<Proposto, String> {
        let _ = pedido;
        Err("retomar compromisso não está disponível nesta instalação".to_owned())
    }

    /// PROPÕE: um rascunho de padrão de reconhecimento (nunca ativa). Quem não tem catálogo
    /// de padrões recusa.
    ///
    /// # Errors
    /// Sem catálogo de padrões, ou o rascunho não vale.
    fn propor_padrao(&mut self, pedido: &PedidoDePadrao<'_>) -> Result<Proposto, String> {
        let _ = pedido;
        Err("rascunho de padrão não está disponível nesta instalação".to_owned())
    }

    /// LÊ: procura, no histórico todo do extrato, os outros Pix do favorecido de um compromisso
    /// e a ocorrência a que cada um pertence. `alvo` é o id do compromisso ou da ocorrência,
    /// ou o nome do compromisso. O CPF/CNPJ do favorecido é resolvido aqui dentro; o resultado
    /// não o leva. Nada é gravado.
    ///
    /// # Errors
    /// Compromisso que não existe ou ambíguo, ou falha do planejamento.
    fn procurar_para_tras(
        &mut self,
        alvo: &str,
        pistas: &[PistaDoDocumento],
        hoje: Data,
    ) -> Result<BuscaParaTras, String> {
        let _ = (alvo, pistas, hoje);
        Err("a busca no histórico não está disponível nesta instalação".to_owned())
    }

    /// PROPÕE: conciliar a ocorrência com um débito achado por [`Self::procurar_para_tras`]
    /// (um par ocorrência/débito, chave da ordem: repetir não grava outra).
    ///
    /// # Errors
    /// O débito não está mais livre no extrato, ou a ocorrência não existe.
    fn propor_conciliacao_de_debito(
        &mut self,
        ordem_id: &str,
        achado: &AchadoParaTras,
    ) -> Result<Proposto, String> {
        let _ = (ordem_id, achado);
        Err("a busca no histórico não está disponível nesta instalação".to_owned())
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
            "procurar_para_tras",
            "Procura no histórico TODO do extrato (não só no ciclo) os outros Pix para o mesmo favorecido de um compromisso e diz a que ocorrência cada um pertence. O favorecido é resolvido localmente: você nunca vê CPF, conta nem ID do Pix. Devolve `exatas` (o valor fecha com o que falta provar; o usuário as aprova juntas), `ambiguas` (mais de um candidato ou valor que não fecha; uma a uma) e quantas já estão ligadas. Cada débito tem um `id` curto. Só lê: nada é gravado.",
            objeto(
                &json!({"alvo": {"type": "string", "description": "O nome do compromisso, ou o id dele ou de uma ocorrência dele (de `buscar_compromisso`)."}}),
                &["alvo"],
            ),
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
            "desfazer_pagamento",
            "APLICA: desfaz UM pagamento informado da ocorrência (o usuário pode desfazer o desfazer). Só desfaz sozinha o pagamento que ESTA ordem informou ou o que o usuário escolheu numa pergunta; de outro, a ferramenta pergunta ao usuário qual. Ocorrência conciliada não se desfaz: o banco diz que pagou. `pagamento` é o `id` de `ver_ocorrencia`; sem ele, vale o único pagamento desta ordem.",
            objeto(
                &json!({
                    "ocorrencia": ocorrencia,
                    "pagamento": {"type": "string", "description": "O `id` do pagamento, de `ver_ocorrencia`."}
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
            "propor_conciliacoes",
            "PROPÕE (nada vale até o usuário aprovar): conciliar cada débito de `procurar_para_tras` com a ocorrência dele (uma proposta por par). As exatas o usuário aprova juntas, com um toque. Uma ambígua só entra se o usuário a escolheu (resposta a uma pergunta); senão, pergunte antes.",
            objeto(
                &json!({"debitos": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 30,
                    "items": {"type": "string"},
                    "description": "Os `id` curtos dos débitos de `procurar_para_tras`."
                }}),
                &["debitos"],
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
            "PROPÕE (nada vale até o usuário aprovar): mudar o centro de uma ocorrência, só dela (para valer dali em diante o usuário edita o compromisso na janela). O centro precisa existir (`listar_centros`); se não existir, pergunte.",
            objeto(
                &json!({
                    "ocorrencia": ocorrencia,
                    "centro": {"type": "string"}
                }),
                &["ocorrencia", "centro"],
            ),
        ),
        ferramenta(
            "propor_pausa",
            "PROPÕE (nada vale até o usuário aprovar): pausar um compromisso a partir de um mês, para a ordem de TIRAR, REMOVER, DELETAR, EXCLUIR ou PARAR um compromisso dali em diante. Você nunca exclui nem cancela: a pausa mantém o compromisso, o previsto e o histórico, e o a pagar fica em R$ 0 nos meses pausados; o usuário a desfaz retomando. `compromisso` é o nome (ou o id de `buscar_compromisso`); `desde` é o primeiro mês pausado (AAAA-MM, ou só o mês quando o usuário não disse o ano); `ate` (opcional, EXCLUSIVO) é o primeiro mês que volta; `motivo` é o porquê, com as palavras da ordem. Se o mês ou o compromisso forem ambíguos, pergunte antes.",
            objeto(
                &json!({
                    "compromisso": {"type": "string", "description": "O nome do compromisso, ou o id dele ou de uma ocorrência dele (de `buscar_compromisso`)."},
                    "desde": {"type": "string", "description": "AAAA-MM: o primeiro mês pausado. Se o usuário disse só o mês, sem ano, passe só o mês (`agosto` ou `08`): a ferramenta escolhe a ocorrência dele mais próxima do mês do ciclo (empate vai para o futuro). Se ele disse o ano, passe AAAA-MM."},
                    "ate": {"type": "string", "description": "AAAA-MM, exclusivo: o primeiro mês que volta a gerar. Omita para pausar até retomar."},
                    "motivo": {"type": "string", "description": "Por que pausar, tirado da ordem (sem CPF, conta nem chave)."}
                }),
                &["compromisso", "desde", "motivo"],
            ),
        ),
        ferramenta(
            "propor_retomada",
            "PROPÕE (nada vale até o usuário aprovar): retomar um compromisso pausado, a partir de um mês: ele volta a gerar o que pagar. `desde` é o primeiro mês que volta (AAAA-MM) e precisa ser depois do começo da pausa.",
            objeto(
                &json!({
                    "compromisso": {"type": "string", "description": "O nome do compromisso, ou o id dele (de `buscar_compromisso`)."},
                    "desde": {"type": "string", "description": "AAAA-MM: o primeiro mês que volta a gerar."}
                }),
                &["compromisso", "desde"],
            ),
        ),
        ferramenta(
            "propor_padrao",
            "PROPÕE: um rascunho de padrão de reconhecimento (nunca ativa; o usuário ativa na janela). Use só se o usuário pediu um padrão. Para \"os Pix deste favorecido vão para este compromisso\", informe só o `compromisso`: a ferramenta resolve o CPF localmente e monta o padrão; você não monta `definicao` nem pergunta o CPF.",
            objeto(
                &json!({
                    "nome": {"type": "string"},
                    "descricao": {"type": "string", "description": "O que o padrão reconhece e a que compromisso leva."},
                    "compromisso": {"type": "string", "description": "O compromisso (nome ou id) a que os Pix do favorecido levam."},
                    "definicao": {"type": "object", "description": "A definição do padrão, só se você a montou e não há `compromisso`."}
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
#[allow(clippy::unwrap_used)]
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
            let aplica = matches!(
                n,
                "informar_pagamento" | "desfazer_pagamento" | "vincular_documento"
            );
            let propoe = n.starts_with("propor_");
            let le = matches!(
                n,
                "listar_ocorrencias"
                    | "ver_ocorrencia"
                    | "buscar_compromisso"
                    | "listar_centros"
                    | "candidatos_de_conciliacao"
                    | "procurar_para_tras"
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod testes_do_mes {
    use super::*;

    fn dez_2026() -> Competencia {
        Competencia::nova(2026, 12).unwrap()
    }

    #[test]
    fn mes_sem_ano_e_a_ocorrencia_mais_proxima_e_o_empate_vai_para_o_futuro() {
        let r = |m| resolver_mes_sem_ano(m, dez_2026()).unwrap().to_string();
        assert_eq!(r(8), "2026-08"); // 4 atrás contra 8 à frente
        assert_eq!(r(1), "2027-01");
        assert_eq!(r(6), "2027-06"); // empate em 6
        assert_eq!(r(12), "2026-12"); // o próprio mês
        assert_eq!(r(5), "2027-05"); // 7 atrás contra 5 à frente
    }

    #[test]
    fn mes_sem_ano_fora_de_1_a_12_nao_resolve() {
        assert!(resolver_mes_sem_ano(0, dez_2026()).is_none());
        assert!(resolver_mes_sem_ano(13, dez_2026()).is_none());
    }

    #[test]
    fn o_texto_do_mes_aceita_nome_abreviacao_e_numero() {
        assert_eq!(mes_do_texto("Agosto"), Some(8));
        assert_eq!(mes_do_texto("março"), Some(3));
        assert_eq!(mes_do_texto("mar"), Some(3));
        assert_eq!(mes_do_texto("08"), Some(8));
        assert_eq!(mes_do_texto("12"), Some(12));
        assert_eq!(mes_do_texto("13"), None);
        assert_eq!(mes_do_texto("2026-08"), None);
        assert_eq!(mes_do_texto("talvez"), None);
    }
}
