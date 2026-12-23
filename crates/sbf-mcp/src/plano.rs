//! As ferramentas do controle mensal (spec 11, AC-30; D15 da spec 13). Falam só com o trait
//! [`Planejamento`]: leem, simulam, **propõem** e, desde a D15, **aplicam direto**, com autor
//! `Mcp` no histórico e Desfazer (`desfazer`). Antes da primeira escrita da sessão o banco é
//! copiado (ver [`crate::backup`]); se o backup falha, a escrita é recusada.
//!
//! Cada chamada abre uma instância nova do serviço (pela [`Fabrica`]), roda, passa o texto
//! livre pelo nível de confiança do cliente e grava uma linha em `saida_ia` (destinatário
//! `mcp:<ferramenta>`), sem o conteúdo. Nada de valor ou nome vai a log.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use rmcp::schemars;
use sbf_ia::NivelDeConfianca;
use sbf_planejamento::{
    Alteracao, Autor, Centavos, Certeza, Ciclo, Competencia, Conciliacao, Data, DiaDeCorte,
    ErroDoPlanejamento, Escopo, Excecao, Filtro, Fonte, Frequencia, HORIZONTE_MESES, IdOcorrencia,
    MudancaDeVersao, Natureza, NovoRecorrente, OrigemDoPagamento, ParametroDeModelo, Periodo,
    Planejamento, Prazo, Sentido, TipoDeParametro, ValorDeParametro, ValorDoParametro, Versao,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::backup::{Backups, Qual};

/// Abre uma instância do serviço de planejamento (uma por chamada).
pub type Fabrica = dyn Fn() -> Result<Box<dyn Planejamento>, String> + Send + Sync;

/// O máximo de itens por página.
pub const POR_PAGINA_MAXIMO: usize = 100;
const POR_PAGINA_PADRAO: usize = 25;
/// O máximo de meses de `projetar_compromissos`.
pub const MESES_MAXIMOS: u16 = HORIZONTE_MESES;
const MAX_NOME: usize = 120;
const MAX_MOTIVO: usize = 200;
const MAX_NOTA: usize = 500;
const MAX_CHAVE: usize = 120;
const MAX_BUSCA: usize = 100;
/// O maior valor aceito, em centavos (1 bilhão de reais).
const MAX_CENTAVOS: i64 = 100_000_000_000;
/// A origem das propostas deste servidor.
pub const ORIGEM: &str = "mcp";
/// O que o Claude lê depois de propor.
pub const AVISO_DE_PROPOSTA: &str = "proposta pendente: confirme na janela do SBF";

/// As ferramentas que **aplicam** (D15). Todas passam pelo backup da primeira escrita e
/// gravam no histórico com autor `Mcp`.
pub const FERRAMENTAS_DE_ESCRITA: [&str; 18] = [
    "aplicar_alteracao",
    "criar_compromisso",
    "pausar",
    "retomar",
    "cancelar",
    "excecao",
    "excluir_logicamente",
    "conciliar",
    "desconciliar",
    "aplicar_proposta",
    "recusar_proposta",
    "desfazer",
    "criar_modelo",
    "aplicar_modelo",
    "definir_parametro",
    "ajustar_quantidade",
    "informar_pagamento",
    "desfazer_pagamento",
];

/// O aviso que o Claude lê depois de aplicar.
pub const AVISO_DE_APLICACAO: &str =
    "aplicado agora, sem confirmação na janela; para voltar atrás use a ferramenta desfazer";

/// Quantos movimentos uma conciliação aceita de uma vez.
pub const MAXIMO_DE_MOVIMENTOS: usize = 20;

/// Os nomes das ferramentas do controle mensal que leem, simulam e propõem.
pub const FERRAMENTAS: [&str; 15] = [
    "listar_compromissos",
    "listar_modelos",
    "resumo_de_caixa",
    "projetar_compromissos",
    "obter_compromisso",
    "simular_mudanca",
    "listar_propostas",
    "propor_compromisso",
    "propor_alteracao",
    "propor_pausa",
    "propor_retomada",
    "propor_cancelamento",
    "propor_exclusao_logica",
    "propor_conciliacao",
    "propor_excecao",
];

type Resultado = Result<Value, String>;

fn pt(e: ErroDoPlanejamento) -> String {
    match e {
        ErroDoPlanejamento::VersaoVelha { atual } => format!(
            "o compromisso mudou desde a sua consulta (versão atual {atual}): consulte de novo e refaça"
        ),
        ErroDoPlanejamento::NaoEncontrado(o) => format!("não encontrei: {o}"),
        ErroDoPlanejamento::Invalida(m) => format!("alteração inválida: {m}"),
        ErroDoPlanejamento::Banco(_) => "falha ao consultar o planejamento".to_owned(),
    }
}

// ---------------------------------------------------------------------------------------
// Pedidos (os esquemas que o Claude vê)
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeLista {
    /// "ciclo" (padrão, corte no dia 20) ou "mes" (mês civil).
    pub periodo: Option<String>,
    /// AAAA-MM do ciclo (o mês em que ele começa) ou do mês. Padrão: o de hoje.
    pub referencia: Option<String>,
    /// todos (padrão), a_pagar, em_atraso, pagos, sem_comprovante, sem_valor ou pausados_e_cancelados.
    pub filtro: Option<String>,
    /// Trecho do nome, do grupo, da conta ou do fornecedor (até 100 caracteres).
    pub busca: Option<String>,
    /// Página, a partir de 1 (padrão 1).
    pub pagina: Option<u32>,
    /// Itens por página, de 1 a 100 (padrão 25).
    pub por_pagina: Option<u32>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDePeriodo {
    /// "ciclo" (padrão) ou "mes".
    pub periodo: Option<String>,
    /// AAAA-MM. Padrão: o de hoje.
    pub referencia: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeProjecao {
    /// AAAA-MM do primeiro mês. Padrão: o mês de hoje.
    pub inicio: Option<String>,
    /// Quantos meses, de 1 a 360 (padrão 12).
    pub meses: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeCompromisso {
    /// O id de uma ocorrência ("rec:AAAA-MM" ou "rec:AAAA-MM:pN") ou o id do recorrente.
    pub id_ocorrencia: String,
    /// Quantos meses de próximas ocorrências, de 1 a 60 (padrão 12).
    pub proximas: Option<u32>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDePropostas {
    /// true (padrão): só as pendentes.
    pub so_pendentes: Option<bool>,
    /// Página, a partir de 1 (padrão 1).
    pub pagina: Option<u32>,
    /// Itens por página, de 1 a 100 (padrão 25).
    pub por_pagina: Option<u32>,
}

/// Um compromisso novo. Valores em centavos; sem `valor_centavos` o valor fica "a conferir".
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoNovoCompromisso {
    pub nome: String,
    /// Grupo de nível 1 (Essencial, Lar...).
    pub grupo: String,
    pub subgrupo: Option<String>,
    /// Posição dentro do grupo (menor vem antes; padrão 1000).
    pub posicao: Option<i64>,
    /// entrada, saida, desconto_em_folha, passagem_entrada ou passagem_saida.
    pub natureza: String,
    /// Valor em centavos, maior ou igual a zero. Sem ele, fica sem valor.
    pub valor_centavos: Option<i64>,
    /// confirmado ou estimado (padrão).
    pub certeza: Option<String>,
    /// AAAA-MM da primeira competência.
    pub desde: String,
    /// mensal (padrão), cada_n_meses, anual ou unica.
    pub frequencia: Option<String>,
    /// Dia do vencimento, de 1 a 31 (obrigatório menos em "unica").
    pub dia: Option<u8>,
    /// Para cada_n_meses: o intervalo, de 2 a 60.
    pub a_cada_n_meses: Option<u8>,
    /// Para anual: o mês, de 1 a 12.
    pub mes_do_ano: Option<u8>,
    /// Para unica: AAAA-MM-DD.
    pub data: Option<String>,
    /// sem_fim (padrão), desconhecido, parcelas ou ate.
    pub prazo: Option<String>,
    /// Para prazo parcelas: quantas, de 1 a 600.
    pub parcelas: Option<u32>,
    /// Para prazo ate: AAAA-MM da primeira competência que já não ocorre.
    pub ate_competencia: Option<String>,
    pub conta: Option<String>,
    pub centro: Option<String>,
    pub fornecedor: Option<String>,
    pub categoria: Option<String>,
    pub nota: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeAlteracao {
    /// O id do recorrente (veja obter_compromisso).
    pub recorrente: String,
    /// so_este_mes (só o valor, só nesta competência) ou daqui_em_diante (versão nova).
    pub escopo: String,
    /// AAAA-MM: o mês (so_este_mes) ou o primeiro mês da versão nova (daqui_em_diante).
    pub competencia: String,
    /// Novo valor em centavos, maior ou igual a zero.
    pub valor_centavos: Option<i64>,
    /// true: passa a "sem valor" (a conferir). Só em daqui_em_diante.
    pub sem_valor: Option<bool>,
    /// confirmado ou estimado. Só em daqui_em_diante.
    pub certeza: Option<String>,
    pub conta: Option<String>,
    pub centro: Option<String>,
    pub fornecedor: Option<String>,
    pub categoria: Option<String>,
    pub nota: Option<String>,
    /// Campos a limpar: conta, centro, fornecedor, categoria, nota. Só em daqui_em_diante.
    pub limpar: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDePausa {
    pub recorrente: String,
    /// AAAA-MM: primeiro mês pausado.
    pub desde: String,
    /// AAAA-MM exclusivo. Sem ele, pausa até retomar.
    pub ate: Option<String>,
    pub motivo: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeRetomada {
    pub recorrente: String,
    /// AAAA-MM: primeiro mês que volta a ocorrer.
    pub desde: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeCancelamento {
    pub recorrente: String,
    /// AAAA-MM: primeiro mês sem ocorrência.
    pub desde: String,
    pub motivo: String,
    /// true só se há documento do fornecedor (padrão false).
    pub comprovado: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeExclusao {
    pub recorrente: String,
    pub motivo: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeConciliacao {
    /// "rec:AAAA-MM" ou "rec:AAAA-MM:pN".
    pub id_ocorrencia: String,
    /// O id do movimento (`pluggy:txn_<id>` ou id da movimentação).
    pub movimento: String,
    pub valor_centavos: i64,
    /// AAAA-MM-DD do movimento.
    pub data: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeExcecao {
    /// "rec:AAAA-MM" ou "rec:AAAA-MM:pN".
    pub id_ocorrencia: String,
    /// adiar, dispensar, pago_informado (grava um pagamento informado, como informar_pagamento)
    /// ou valor_so_deste_mes.
    pub acao: String,
    /// Para adiar: AAAA-MM-DD. Sem ela, adia sem data.
    pub nova_data: Option<String>,
    /// Para dispensar: por quê.
    pub motivo: Option<String>,
    /// Para pago_informado e valor_so_deste_mes: o valor em centavos.
    pub valor_centavos: Option<i64>,
    /// Para pago_informado: AAAA-MM-DD do pagamento.
    pub data: Option<String>,
}

/// Aplica uma alteração agora (D15). Dá para trocar o nome (`nome`), mudar o que vale
/// (valor, certeza, conta...) ou as duas coisas.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeAplicacao {
    /// O id do recorrente (veja obter_compromisso).
    pub recorrente: String,
    /// O novo nome do compromisso (renomear vale para o compromisso inteiro, não por mês).
    pub nome: Option<String>,
    /// so_este_mes (só o valor, só nesta competência) ou daqui_em_diante (versão nova).
    /// Obrigatório se mudar valor, certeza, conta, centro, fornecedor, categoria ou nota.
    pub escopo: Option<String>,
    /// AAAA-MM: o mês (so_este_mes) ou o primeiro mês da versão nova (daqui_em_diante).
    pub competencia: Option<String>,
    /// Novo valor em centavos, maior ou igual a zero.
    pub valor_centavos: Option<i64>,
    /// true: passa a "sem valor" (a conferir). Só em daqui_em_diante.
    pub sem_valor: Option<bool>,
    /// confirmado ou estimado. Só em daqui_em_diante.
    pub certeza: Option<String>,
    pub conta: Option<String>,
    pub centro: Option<String>,
    pub fornecedor: Option<String>,
    pub categoria: Option<String>,
    pub nota: Option<String>,
    /// Campos a limpar: conta, centro, fornecedor, categoria, nota. Só em daqui_em_diante.
    pub limpar: Option<Vec<String>>,
}

impl PedidoDeAplicacao {
    fn muda_algo_da_versao(&self) -> bool {
        self.valor_centavos.is_some()
            || self.sem_valor == Some(true)
            || self.certeza.is_some()
            || self.conta.is_some()
            || self.centro.is_some()
            || self.fornecedor.is_some()
            || self.categoria.is_some()
            || self.nota.is_some()
            || self.limpar.as_ref().is_some_and(|l| !l.is_empty())
    }

    fn como_alteracao(&self) -> Result<PedidoDeAlteracao, String> {
        Ok(PedidoDeAlteracao {
            recorrente: self.recorrente.clone(),
            escopo: self
                .escopo
                .clone()
                .ok_or("diga o escopo: so_este_mes ou daqui_em_diante")?,
            competencia: self
                .competencia
                .clone()
                .ok_or("diga a competencia (AAAA-MM) da mudança")?,
            valor_centavos: self.valor_centavos,
            sem_valor: self.sem_valor,
            certeza: self.certeza.clone(),
            conta: self.conta.clone(),
            centro: self.centro.clone(),
            fornecedor: self.fornecedor.clone(),
            categoria: self.categoria.clone(),
            nota: self.nota.clone(),
            limpar: self.limpar.clone(),
        })
    }
}

/// Um movimento do extrato a ligar a uma ocorrência.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MovimentoParaConciliar {
    /// O id do movimento (`pluggy:txn_<id>` ou id da movimentação).
    pub movimento: String,
    /// O valor do movimento, em centavos.
    pub valor_centavos: i64,
    /// AAAA-MM-DD do movimento.
    pub data: String,
}

/// Concilia (e CONFIRMA) uma ocorrência com um ou vários movimentos.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeConciliar {
    /// "rec:AAAA-MM" ou "rec:AAAA-MM:pN".
    pub id_ocorrencia: String,
    /// De 1 a 20 movimentos (um pagamento dividido em vários débitos, por exemplo).
    pub movimentos: Vec<MovimentoParaConciliar>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeDesconciliar {
    /// "rec:AAAA-MM" ou "rec:AAAA-MM:pN".
    pub id_ocorrencia: String,
    /// O id do movimento a soltar da ocorrência.
    pub movimento: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeAplicarProposta {
    /// O id da proposta pendente (veja listar_propostas).
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeRecusaDeProposta {
    /// O id da proposta pendente.
    pub id: String,
    /// Por que (obrigatório).
    pub motivo: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeDesfazer {
    /// O id da alteração (o `alteracao_id` que a ferramenta devolveu, ou o do histórico em
    /// obter_compromisso). Sem ele, desfaz a última alteração feita pelo MCP que ainda não
    /// foi desfeita. Só se desfaz o que o MCP fez.
    pub alteracao_id: Option<String>,
}

/// Um parâmetro que o modelo declara.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ParametroDeclarado {
    /// Minúsculas sem acento, dígitos e `_` (ex.: diaria, dia_da_semana). É a chave em
    /// `entrada.parametros` do script.
    pub nome: String,
    /// centavos, dia_da_semana, inteiro ou texto.
    pub tipo: String,
}

/// Cria um Modelo de compromisso: o molde que vários compromissos compartilham.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeCriarModelo {
    /// O nome do modelo (único).
    pub nome: String,
    /// De 1 a 20 parâmetros.
    pub parametros: Vec<ParametroDeclarado>,
    /// O Cálculo, em Luau: define `calcular(entrada, ajuda)` e devolve
    /// `{valor_centavos, quantidade?, explicacao}`. `entrada.competencia` é "AAAA-MM",
    /// `entrada.parametros` tem os valores vigentes, `entrada.quantidade_ajustada` é um número
    /// ou nil. `ajuda.dias_da_semana_no_mes(ano, mes, dia_semana)` (1 = segunda ... 7 =
    /// domingo), `ajuda.nome_do_dia_da_semana(n)`, `ajuda.reais(centavos)`,
    /// `ajuda.mul_div_arred(a, b, c)`. Sem io, os, relógio nem aleatório.
    pub calculo: String,
}

/// O valor de um parâmetro, com vigência.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ValorEntrada {
    /// O nome do parâmetro (veja listar_modelos).
    pub parametro: String,
    /// AAAA-MM: vale desta competência em diante, até o próximo valor.
    pub desde: String,
    /// centavos e inteiro: número. dia_da_semana: 1 (segunda) a 7 (domingo) ou o nome
    /// ("sexta"). texto: texto.
    pub valor: Value,
}

/// Liga um compromisso a um modelo e preenche os valores dos parâmetros.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeAplicarModelo {
    /// O id do compromisso (recorrente).
    pub recorrente: String,
    /// O id ou o nome do modelo (veja listar_modelos).
    pub modelo: String,
    /// Os valores iniciais (cada um com a vigência `desde`). Pode ficar vazio ao religar.
    #[serde(default)]
    pub valores: Vec<ValorEntrada>,
}

/// Um valor de parâmetro com vigência num compromisso que já usa um modelo.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeDefinirParametro {
    /// O id do compromisso (recorrente).
    pub recorrente: String,
    pub parametro: String,
    /// AAAA-MM: vale desta competência em diante.
    pub desde: String,
    /// Veja `aplicar_modelo`.
    pub valor: Value,
}

/// A quantidade (as diárias) de UM mês só; o resto segue o cálculo.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeAjustarQuantidade {
    /// "rec:AAAA-MM" (o mês a ajustar).
    pub id_ocorrencia: String,
    /// De 0 a 1000.
    pub quantidade: i64,
}

/// Soma um pagamento informado a uma ocorrência (spec 18, D6).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeInformarPagamento {
    /// "rec:AAAA-MM" ou "rec:AAAA-MM:pN".
    pub id_ocorrencia: String,
    /// Quanto foi pago, em centavos, maior que zero. Soma-se ao que já foi informado.
    pub valor_centavos: i64,
    /// AAAA-MM-DD do pagamento (não pode ser depois de hoje). Padrão: hoje.
    pub data: Option<String>,
}

/// Tira só um pagamento informado (os outros da ocorrência ficam).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeDesfazerPagamento {
    /// O id do pagamento (veja `pagamentos_informados` em obter_compromisso ou a resposta de
    /// informar_pagamento).
    pub id_pagamento: String,
}

/// Qualquer alteração, para `simular_mudanca`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum EntradaDeAlteracao {
    Compromisso(PedidoNovoCompromisso),
    Alteracao(PedidoDeAlteracao),
    Pausa(PedidoDePausa),
    Retomada(PedidoDeRetomada),
    Cancelamento(PedidoDeCancelamento),
    ExclusaoLogica(PedidoDeExclusao),
    Conciliacao(PedidoDeConciliacao),
    Excecao(PedidoDeExcecao),
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeSimulacao {
    /// A mudança, com "tipo": compromisso, alteracao, pausa, retomada, cancelamento,
    /// exclusao_logica, conciliacao ou excecao, mais os campos de cada uma.
    pub alteracao: EntradaDeAlteracao,
}

/// Um pedido de proposta: a chave de idempotência mais os campos da mudança.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ComChave<T> {
    /// Chave de idempotência (até 120 caracteres): a mesma chave devolve a mesma proposta.
    pub chave: String,
    #[serde(flatten)]
    pub pedido: T,
}

// ---------------------------------------------------------------------------------------
// Validação
// ---------------------------------------------------------------------------------------

fn competencia(t: &str, campo: &str) -> Result<Competencia, String> {
    Competencia::de_texto(t.trim())
        .ok_or_else(|| format!("{campo} deve ser AAAA-MM (por exemplo 2026-11)"))
}

fn data(t: &str, campo: &str) -> Result<Data, String> {
    Data::de_iso(t.trim()).ok_or_else(|| format!("{campo} deve ser AAAA-MM-DD"))
}

/// Texto obrigatório, aparado, de 1 a `max` caracteres.
fn texto(t: &str, campo: &str, max: usize) -> Result<String, String> {
    let t = t.trim();
    if t.is_empty() {
        return Err(format!("{campo} não pode ficar vazio"));
    }
    if t.chars().count() > max {
        return Err(format!("{campo} passa de {max} caracteres"));
    }
    Ok(t.to_owned())
}

fn texto_opcional(t: &Option<String>, campo: &str, max: usize) -> Result<Option<String>, String> {
    t.as_deref().map(|t| texto(t, campo, max)).transpose()
}

fn centavos(v: i64, campo: &str) -> Result<Centavos, String> {
    if !(0..=MAX_CENTAVOS).contains(&v) {
        return Err(format!(
            "{campo} deve estar entre 0 e {MAX_CENTAVOS} centavos"
        ));
    }
    Ok(Centavos(v))
}

fn pagina(pagina: Option<u32>, por_pagina: Option<u32>) -> Result<(usize, usize), String> {
    let pg = pagina.unwrap_or(1);
    if pg == 0 {
        return Err("pagina começa em 1".to_owned());
    }
    let por = por_pagina.map_or(POR_PAGINA_PADRAO, |v| v as usize);
    if !(1..=POR_PAGINA_MAXIMO).contains(&por) {
        return Err(format!(
            "por_pagina deve estar entre 1 e {POR_PAGINA_MAXIMO}"
        ));
    }
    Ok((pg as usize, por))
}

fn filtro(t: &Option<String>) -> Result<Filtro, String> {
    Ok(match t.as_deref().map(str::trim).unwrap_or("todos") {
        "todos" => Filtro::Todos,
        "a_pagar" => Filtro::APagar,
        "em_atraso" => Filtro::EmAtraso,
        "pagos" => Filtro::Pagos,
        "sem_comprovante" => Filtro::SemComprovante,
        "sem_valor" => Filtro::SemValor,
        "pausados_e_cancelados" => Filtro::PausadosECancelados,
        _ => {
            return Err("filtro deve ser: todos, a_pagar, em_atraso, pagos, sem_comprovante, sem_valor ou pausados_e_cancelados".to_owned())
        }
    })
}

fn certeza(t: &str) -> Result<Certeza, String> {
    match t.trim() {
        "confirmado" => Ok(Certeza::Confirmado),
        "estimado" => Ok(Certeza::Estimado),
        _ => Err("certeza deve ser confirmado ou estimado".to_owned()),
    }
}

fn natureza(t: &str) -> Result<Natureza, String> {
    Ok(match t.trim() {
        "entrada" => Natureza::Entrada,
        "saida" => Natureza::Saida,
        "desconto_em_folha" => Natureza::DescontoEmFolha,
        "dentro_da_fatura" => Natureza::DentroDaFatura,
        "passagem_entrada" => Natureza::Passagem {
            sentido: Sentido::Entrada,
        },
        "passagem_saida" => Natureza::Passagem {
            sentido: Sentido::Saida,
        },
        _ => {
            return Err("natureza deve ser: entrada, saida, desconto_em_folha, passagem_entrada ou passagem_saida".to_owned())
        }
    })
}

fn dia_do_mes(v: Option<u8>) -> Result<u8, String> {
    match v {
        Some(d) if (1..=31).contains(&d) => Ok(d),
        _ => Err("dia deve estar entre 1 e 31".to_owned()),
    }
}

fn id_de_ocorrencia(t: &str) -> Result<IdOcorrencia, String> {
    IdOcorrencia::de_texto(t.trim())
        .ok_or_else(|| "id_ocorrencia deve ser rec:AAAA-MM ou rec:AAAA-MM:pN".to_owned())
}

fn id_do_recorrente(t: &str) -> Result<String, String> {
    texto(t, "recorrente", MAX_NOME)
}

/// A versão atual do registro, para a concorrência otimista (AC-31 na confirmação).
fn versao_base(p: &dyn Planejamento, id: &str) -> Result<i64, String> {
    match p.recorrente(id).map_err(pt)? {
        Some(r) => Ok(r.versao_do_registro),
        None => {
            Err("não encontrei esse compromisso (confira o id com obter_compromisso)".to_owned())
        }
    }
}

fn tipo_de_parametro(t: &str) -> Result<TipoDeParametro, String> {
    match t.trim() {
        "centavos" => Ok(TipoDeParametro::Centavos),
        "dia_da_semana" => Ok(TipoDeParametro::DiaDaSemana),
        "inteiro" => Ok(TipoDeParametro::Inteiro),
        "texto" => Ok(TipoDeParametro::Texto),
        _ => Err("tipo deve ser centavos, dia_da_semana, inteiro ou texto".to_owned()),
    }
}

/// "sexta", "Sexta-feira", "sábado"... → 1 a 7 (ISO).
fn dia_da_semana_por_nome(t: &str) -> Option<i64> {
    let t = t.trim().to_lowercase().replace("-feira", "");
    let t: String = t
        .chars()
        .map(|c| match c {
            'ç' => 'c',
            'á' | 'à' | 'ã' | 'â' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            outro => outro,
        })
        .collect();
    Some(match t.as_str() {
        "segunda" => 1,
        "terca" => 2,
        "quarta" => 3,
        "quinta" => 4,
        "sexta" => 5,
        "sabado" => 6,
        "domingo" => 7,
        _ => return None,
    })
}

fn valor_de_parametro(
    parametros: &[ParametroDeModelo],
    nome: &str,
    desde: &str,
    v: &Value,
) -> Result<ValorDeParametro, String> {
    let nome = texto(nome, "parametro", MAX_NOME)?;
    let tipo = parametros
        .iter()
        .find(|p| p.nome == nome)
        .map(|p| p.tipo)
        .ok_or_else(|| {
            format!(
                "o modelo não tem o parâmetro {nome} (os dele: {})",
                parametros
                    .iter()
                    .map(|p| p.nome.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    let invalido = || format!("o valor de {nome} não bate com o tipo do parâmetro");
    let valor = match (tipo, v) {
        (TipoDeParametro::Texto, Value::String(t)) => {
            ValorDoParametro::Texto(texto(t, "valor", MAX_NOME)?)
        }
        (TipoDeParametro::DiaDaSemana, Value::String(t)) => ValorDoParametro::Inteiro(
            dia_da_semana_por_nome(t).ok_or("dia da semana desconhecido (use 1 a 7 ou o nome)")?,
        ),
        (
            TipoDeParametro::Centavos | TipoDeParametro::DiaDaSemana | TipoDeParametro::Inteiro,
            n,
        ) if n.is_i64() => ValorDoParametro::Inteiro(n.as_i64().ok_or_else(invalido)?),
        _ => return Err(invalido()),
    };
    Ok(ValorDeParametro {
        parametro: nome,
        desde: competencia(desde, "desde")?,
        valor,
    })
}

/// O modelo pelo id ou pelo nome.
fn achar_modelo(p: &dyn Planejamento, t: &str) -> Result<sbf_planejamento::Modelo, String> {
    let t = texto(t, "modelo", MAX_NOME)?;
    p.modelos()
        .map_err(pt)?
        .into_iter()
        .find(|m| m.id == t || m.nome.eq_ignore_ascii_case(&t))
        .ok_or_else(|| "não encontrei esse modelo (veja listar_modelos)".to_owned())
}

fn montar_novo(p: &PedidoNovoCompromisso) -> Result<Alteracao, String> {
    let desde = competencia(&p.desde, "desde")?;
    let nome = texto(&p.nome, "nome", MAX_NOME)?;
    let grupo = texto(&p.grupo, "grupo", MAX_NOME)?;
    let subgrupo = texto_opcional(&p.subgrupo, "subgrupo", MAX_NOME)?;
    let posicao = p.posicao.unwrap_or(1000);
    if !(0..=100_000).contains(&posicao) {
        return Err("posicao deve estar entre 0 e 100000".to_owned());
    }
    let frequencia = match p.frequencia.as_deref().map(str::trim).unwrap_or("mensal") {
        "mensal" => Frequencia::Mensal {
            dia: dia_do_mes(p.dia)?,
        },
        "cada_n_meses" => {
            let n = p.a_cada_n_meses.unwrap_or(0);
            if !(2..=60).contains(&n) {
                return Err("a_cada_n_meses deve estar entre 2 e 60".to_owned());
            }
            Frequencia::CadaNMeses {
                n,
                dia: dia_do_mes(p.dia)?,
                primeira: desde,
            }
        }
        "anual" => {
            let mes = p.mes_do_ano.unwrap_or(0);
            if !(1..=12).contains(&mes) {
                return Err("mes_do_ano deve estar entre 1 e 12".to_owned());
            }
            Frequencia::Anual {
                mes,
                dia: dia_do_mes(p.dia)?,
            }
        }
        "unica" => Frequencia::Unica {
            data: data(p.data.as_deref().unwrap_or(""), "data")?,
        },
        _ => return Err("frequencia deve ser: mensal, cada_n_meses, anual ou unica".to_owned()),
    };
    let prazo = match p.prazo.as_deref().map(str::trim).unwrap_or("sem_fim") {
        "sem_fim" => Prazo::SemFim,
        "desconhecido" => Prazo::Desconhecido,
        "parcelas" => {
            let total = p.parcelas.unwrap_or(0);
            if !(1..=600).contains(&total) {
                return Err("parcelas deve estar entre 1 e 600".to_owned());
            }
            Prazo::Parcelas {
                total,
                primeira: desde,
            }
        }
        "ate" => {
            let ate = competencia(
                p.ate_competencia.as_deref().unwrap_or(""),
                "ate_competencia",
            )?;
            if ate <= desde {
                return Err("ate_competencia deve vir depois de desde".to_owned());
            }
            Prazo::AteCompetencia(ate)
        }
        _ => return Err("prazo deve ser: sem_fim, desconhecido, parcelas ou ate".to_owned()),
    };
    let valor = p
        .valor_centavos
        .map(|v| centavos(v, "valor_centavos"))
        .transpose()?;
    Ok(Alteracao::CriarRecorrente {
        recorrente: NovoRecorrente {
            nome,
            grupo,
            subgrupo,
            posicao,
            natureza: natureza(&p.natureza)?,
            prazo,
            primeira_versao: Versao {
                id: String::new(),
                desde,
                valor,
                certeza: p
                    .certeza
                    .as_deref()
                    .map_or(Ok(Certeza::Estimado), certeza)?,
                fonte: Fonte::Ia,
                frequencia,
                conta: texto_opcional(&p.conta, "conta", MAX_NOME)?,
                centro: texto_opcional(&p.centro, "centro", MAX_NOME)?,
                fornecedor: texto_opcional(&p.fornecedor, "fornecedor", MAX_NOME)?,
                categoria: texto_opcional(&p.categoria, "categoria", MAX_NOME)?,
                nota: texto_opcional(&p.nota, "nota", MAX_NOTA)?,
            },
        },
        origem: None,
    })
}

fn montar_alteracao(pl: &dyn Planejamento, p: &PedidoDeAlteracao) -> Result<Alteracao, String> {
    let rec = id_do_recorrente(&p.recorrente)?;
    let comp = competencia(&p.competencia, "competencia")?;
    let mut m = MudancaDeVersao::default();
    if p.valor_centavos.is_some() && p.sem_valor == Some(true) {
        return Err("use valor_centavos ou sem_valor, não os dois".to_owned());
    }
    if let Some(v) = p.valor_centavos {
        m.valor = Some(Some(centavos(v, "valor_centavos")?));
    } else if p.sem_valor == Some(true) {
        m.valor = Some(None);
    }
    if let Some(c) = &p.certeza {
        m.certeza = Some(certeza(c)?);
    }
    m.conta = texto_opcional(&p.conta, "conta", MAX_NOME)?.map(Some);
    m.centro = texto_opcional(&p.centro, "centro", MAX_NOME)?.map(Some);
    m.fornecedor = texto_opcional(&p.fornecedor, "fornecedor", MAX_NOME)?.map(Some);
    m.categoria = texto_opcional(&p.categoria, "categoria", MAX_NOME)?.map(Some);
    m.nota = texto_opcional(&p.nota, "nota", MAX_NOTA)?.map(Some);
    for campo in p.limpar.iter().flatten() {
        let alvo = match campo.trim() {
            "conta" => &mut m.conta,
            "centro" => &mut m.centro,
            "fornecedor" => &mut m.fornecedor,
            "categoria" => &mut m.categoria,
            "nota" => &mut m.nota,
            _ => return Err("limpar aceita: conta, centro, fornecedor, categoria, nota".to_owned()),
        };
        if alvo.is_some() {
            return Err(format!("{campo} não pode ser dado e limpo ao mesmo tempo"));
        }
        *alvo = Some(None);
    }
    if m == MudancaDeVersao::default() {
        return Err("diga o que mudar (valor_centavos, certeza, conta...)".to_owned());
    }
    let escopo = match p.escopo.trim() {
        "so_este_mes" => {
            let so_valor = MudancaDeVersao {
                valor: m.valor,
                ..MudancaDeVersao::default()
            };
            if !matches!(m.valor, Some(Some(_))) || m != so_valor {
                return Err("so_este_mes muda apenas o valor (valor_centavos); para o resto use daqui_em_diante".to_owned());
            }
            Escopo::SoEsteMes(comp)
        }
        "daqui_em_diante" => Escopo::DaquiEmDiante(comp),
        _ => return Err("escopo deve ser so_este_mes ou daqui_em_diante".to_owned()),
    };
    Ok(Alteracao::Editar {
        versao_base: versao_base(pl, &rec)?,
        recorrente: rec,
        escopo,
        mudanca: m,
    })
}

fn montar(pl: &dyn Planejamento, e: &EntradaDeAlteracao, hoje: Data) -> Result<Alteracao, String> {
    match e {
        EntradaDeAlteracao::Compromisso(p) => montar_novo(p),
        EntradaDeAlteracao::Alteracao(p) => montar_alteracao(pl, p),
        EntradaDeAlteracao::Pausa(p) => {
            let rec = id_do_recorrente(&p.recorrente)?;
            let desde = competencia(&p.desde, "desde")?;
            let ate = p
                .ate
                .as_deref()
                .map(|a| competencia(a, "ate"))
                .transpose()?;
            if ate.is_some_and(|a| a <= desde) {
                return Err("ate deve vir depois de desde".to_owned());
            }
            Ok(Alteracao::Pausar {
                versao_base: versao_base(pl, &rec)?,
                recorrente: rec,
                desde,
                ate,
                motivo: texto(&p.motivo, "motivo", MAX_MOTIVO)?,
            })
        }
        EntradaDeAlteracao::Retomada(p) => {
            let rec = id_do_recorrente(&p.recorrente)?;
            Ok(Alteracao::Retomar {
                versao_base: versao_base(pl, &rec)?,
                recorrente: rec,
                desde: competencia(&p.desde, "desde")?,
            })
        }
        EntradaDeAlteracao::Cancelamento(p) => {
            let rec = id_do_recorrente(&p.recorrente)?;
            Ok(Alteracao::Cancelar {
                versao_base: versao_base(pl, &rec)?,
                recorrente: rec,
                desde: competencia(&p.desde, "desde")?,
                motivo: texto(&p.motivo, "motivo", MAX_MOTIVO)?,
                comprovado: p.comprovado.unwrap_or(false),
            })
        }
        EntradaDeAlteracao::ExclusaoLogica(p) => {
            let rec = id_do_recorrente(&p.recorrente)?;
            Ok(Alteracao::Excluir {
                versao_base: versao_base(pl, &rec)?,
                recorrente: rec,
                motivo: texto(&p.motivo, "motivo", MAX_MOTIVO)?,
            })
        }
        EntradaDeAlteracao::Conciliacao(p) => Ok(Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: id_de_ocorrencia(&p.id_ocorrencia)?,
                movimento: texto(&p.movimento, "movimento", MAX_NOME)?,
                valor: centavos(p.valor_centavos, "valor_centavos")?,
                data: data(&p.data, "data")?,
                // A IA só sugere; confirmar a conciliação é da janela.
                confirmada: false,
            },
        }),
        EntradaDeAlteracao::Excecao(p) => {
            let ocorrencia = id_de_ocorrencia(&p.id_ocorrencia)?;
            let excecao = match p.acao.trim() {
                "adiar" => Excecao::Adiar {
                    nova_data: p
                        .nova_data
                        .as_deref()
                        .map(|d| data(d, "nova_data"))
                        .transpose()?,
                },
                "dispensar" => Excecao::Dispensar {
                    motivo: texto(p.motivo.as_deref().unwrap_or(""), "motivo", MAX_MOTIVO)?,
                },
                // O pago informado agora soma pagamentos: a ferramenta antiga segue valendo,
                // mas grava um pagamento (ADR-012: uma implementação viva).
                "pago_informado" => {
                    return montar_pagamento(
                        ocorrencia,
                        p.valor_centavos
                            .ok_or("pago_informado pede valor_centavos")?,
                        p.data.as_deref(),
                        hoje,
                    );
                }
                "valor_so_deste_mes" => Excecao::ValorSoDesteMes {
                    valor: centavos(
                        p.valor_centavos
                            .ok_or("valor_so_deste_mes pede valor_centavos")?,
                        "valor_centavos",
                    )?,
                },
                _ => {
                    return Err(
                        "acao deve ser: adiar, dispensar, pago_informado ou valor_so_deste_mes"
                            .to_owned(),
                    );
                }
            };
            Ok(Alteracao::Excecao {
                ocorrencia,
                excecao,
            })
        }
    }
}

/// O pagamento informado que o MCP grava: manual, com a data pedida (ou hoje), nunca no futuro.
fn montar_pagamento(
    ocorrencia: IdOcorrencia,
    valor_centavos: i64,
    quando: Option<&str>,
    hoje: Data,
) -> Result<Alteracao, String> {
    if valor_centavos <= 0 {
        return Err("valor_centavos deve ser maior que zero".to_owned());
    }
    let valor = centavos(valor_centavos, "valor_centavos")?;
    let data = match quando {
        Some(d) => data(d, "data")?,
        None => hoje,
    };
    if data > hoje {
        return Err("data não pode ser depois de hoje".to_owned());
    }
    Ok(Alteracao::InformarPagamento {
        ocorrencia,
        valor,
        data,
        prova: None,
        ordem: None,
        origem: OrigemDoPagamento::Manual,
    })
}

/// Os pagamentos informados vivos de uma ocorrência, para o Claude escolher qual desfazer.
fn pagamentos_json(p: &dyn Planejamento, o: &IdOcorrencia) -> Result<Value, String> {
    let lista = p.pagamentos_informados(o).map_err(pt)?;
    Ok(json!(
        lista
            .iter()
            .map(|x| json!({
                "id": x.id,
                "valor_centavos": x.valor.0,
                "data": x.data.to_string(),
                "origem": x.origem.texto(),
                "autor": x.autor.rotulo(),
            }))
            .collect::<Vec<_>>()
    ))
}

/// Um compromisso novo com o mesmo nome e grupo de um que já existe é quase sempre uma
/// chamada repetida: recusa (não há chave de idempotência nas ferramentas que aplicam).
fn recusar_duplicado(p: &dyn Planejamento, novo: &PedidoNovoCompromisso) -> Result<(), String> {
    let nome = novo.nome.trim().to_lowercase();
    let grupo = novo.grupo.trim().to_lowercase();
    let existe =
        p.recorrentes(false).map_err(pt)?.iter().any(|r| {
            r.nome.trim().to_lowercase() == nome && r.grupo.trim().to_lowercase() == grupo
        });
    if existe {
        return Err(
            "já existe um compromisso com esse nome e grupo: altere o existente (aplicar_alteracao) ou use outro nome"
                .to_owned(),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Saída: nível de confiança e formato
// ---------------------------------------------------------------------------------------

/// Os campos de texto livre (nomes, notas, motivos): passam pelo nível de confiança.
const CHAVES_LIVRES: [&str; 12] = [
    "nome",
    "grupo",
    "subgrupo",
    "conta",
    "centro",
    "fornecedor",
    "categoria",
    "nota",
    "motivo",
    "resumo",
    "conflitos",
    "lacunas",
];

fn eh_competencia(m: &Map<String, Value>) -> Option<String> {
    if m.len() != 2 {
        return None;
    }
    let ano = m.get("ano")?.as_i64()?;
    let mes = m.get("mes")?.as_u64()?;
    Some(format!("{ano:04}-{mes:02}"))
}

/// Mascara o texto livre e deixa as datas e os ids legíveis (`{ano, mes}` vira `AAAA-MM`;
/// um id de ocorrência vira `rec:AAAA-MM[:pN]`).
fn tratar(v: Value, nivel: NivelDeConfianca, livre: bool) -> Value {
    match v {
        Value::String(s) if livre => Value::String(sbf_indice::perguntar::mascarar(&s, nivel)),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| tratar(x, nivel, livre)).collect()),
        Value::Object(m) => {
            let mut novo = Map::new();
            for (k, x) in m {
                let l = CHAVES_LIVRES.contains(&k.as_str());
                novo.insert(k, tratar(x, nivel, l));
            }
            if let Some(c) = eh_competencia(&novo) {
                return Value::String(c);
            }
            if let (Some(Value::String(r)), Some(Value::String(c))) =
                (novo.get("recorrente"), novo.get("competencia"))
                && novo
                    .keys()
                    .all(|k| matches!(k.as_str(), "recorrente" | "competencia" | "parcela"))
            {
                let mut id = format!("{r}:{c}");
                if let Some(n) = novo.get("parcela").and_then(Value::as_u64) {
                    id.push_str(&format!(":p{n}"));
                }
                return Value::String(id);
            }
            Value::Object(novo)
        }
        outro => outro,
    }
}

fn periodo_json(p: &Periodo) -> Value {
    json!({
        "tipo": match p { Periodo::Ciclo(_) => "ciclo", Periodo::MesCivil(_) => "mes" },
        "inicio": p.inicio().to_string(),
        "fim": p.fim().to_string(),
    })
}

fn simulacao_json(s: &sbf_planejamento::Simulacao) -> Value {
    json!({
        "meses_afetados": s.meses_afetados.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "mudancas": s.mudancas.iter().map(|(c, antes, depois)| json!({
            "competencia": c.to_string(),
            "antes_centavos": antes.map(|v| v.0),
            "depois_centavos": depois.map(|v| v.0),
        })).collect::<Vec<_>>(),
        "conflitos": s.conflitos,
    })
}

fn ok_serde<T: serde::Serialize>(v: &T) -> Resultado {
    serde_json::to_value(v).map_err(|_| "falha ao montar a resposta".to_owned())
}

// ---------------------------------------------------------------------------------------
// O núcleo do planejamento
// ---------------------------------------------------------------------------------------

/// O que as ferramentas do controle mensal usam: a fábrica do serviço, o inventário (para
/// `saida_ia`) e o nível de confiança deste cliente.
#[derive(Clone)]
pub struct Plano {
    pub(crate) fabrica: Arc<Fabrica>,
    pub(crate) banco: PathBuf,
    pub(crate) nivel: NivelDeConfianca,
    pub(crate) hoje: Option<Data>,
    pub(crate) backups: Backups,
}

impl fmt::Debug for Plano {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plano").finish_non_exhaustive()
    }
}

impl Plano {
    fn hoje(&self) -> Data {
        self.hoje.unwrap_or_else(Data::hoje_em_sao_paulo)
    }

    /// Abre o serviço, roda, trata o texto no nível do cliente e registra a saída.
    pub(crate) fn executar(
        &self,
        ferramenta: &str,
        f: impl FnOnce(&mut dyn Planejamento, Data) -> Resultado,
    ) -> Resultado {
        let r = (self.fabrica)().and_then(|mut p| f(p.as_mut(), self.hoje()));
        let r = r.map(|v| tratar(v, self.nivel, false));
        let bytes = match &r {
            Ok(v) => v.to_string().len(),
            Err(e) => e.len(),
        } as u64;
        self.registrar(ferramenta, bytes)?;
        r
    }

    /// Como [`Plano::executar`], para o que escreve no planejamento: antes da primeira escrita
    /// da sessão o banco é copiado, e se o backup falha a escrita é recusada.
    pub(crate) fn escrever(
        &self,
        ferramenta: &str,
        f: impl FnOnce(&mut dyn Planejamento, Data) -> Resultado,
    ) -> Resultado {
        self.backups.antes_de_escrever(Qual::Planejamento)?;
        self.executar(ferramenta, f)
    }

    fn registrar(&self, ferramenta: &str, bytes: u64) -> Result<(), String> {
        use sbf_ia::Registro as _;
        let registro = sbf_inventario::sugestao::RegistroDaIa::abrir(&self.banco, None)
            .map_err(|_| "não deu para registrar a saída".to_owned())?;
        registro
            .registrar_saida(&sbf_ia::Saida {
                destinatario: format!("mcp:{ferramenta}"),
                provedor: "mcp".to_owned(),
                modelo: "-".to_owned(),
                nivel: self.nivel,
                bytes_enviados: bytes,
                consumo: sbf_ia::Consumo::default(),
                quando: sbf_ia::agora_rfc3339(),
            })
            .map_err(|_| "não deu para registrar a saída".to_owned())
    }

    fn periodo(
        periodo: &Option<String>,
        referencia: &Option<String>,
        hoje: Data,
    ) -> Result<Periodo, String> {
        let ref_ = referencia
            .as_deref()
            .map(|r| competencia(r, "referencia"))
            .transpose()?;
        match periodo.as_deref().map(str::trim).unwrap_or("ciclo") {
            "ciclo" => Ok(Periodo::Ciclo(match ref_ {
                Some(c) => Ciclo::do_mes(c.ano, c.mes, DiaDeCorte::PADRAO),
                None => Ciclo::da_data(hoje, DiaDeCorte::PADRAO),
            })),
            "mes" => Ok(Periodo::MesCivil(
                ref_.unwrap_or_else(|| Competencia::de_data(hoje)),
            )),
            _ => Err("periodo deve ser ciclo ou mes".to_owned()),
        }
    }

    /// Os compromissos do período, paginados.
    ///
    /// # Errors
    /// Argumento fora dos limites ou falha do serviço.
    pub fn listar_compromissos(&self, a: &PedidoDeLista) -> Resultado {
        self.executar("listar_compromissos", |p, hoje| {
            let periodo = Self::periodo(&a.periodo, &a.referencia, hoje)?;
            let f = filtro(&a.filtro)?;
            let busca = texto_opcional(&a.busca, "busca", MAX_BUSCA)?;
            let (pg, por) = pagina(a.pagina, a.por_pagina)?;
            let c = p
                .controle(&periodo, f, busca.as_deref(), hoje)
                .map_err(pt)?;
            let total = c.linhas.len();
            let itens: Vec<_> = c.linhas.iter().skip((pg - 1) * por).take(por).collect();
            let mut v = json!({
                "periodo": periodo_json(&periodo),
                "filtro": a.filtro.as_deref().unwrap_or("todos"),
                "total": total,
                "pagina": pg,
                "por_pagina": por,
                "total_de_paginas": total.div_ceil(por),
                "itens": ok_serde(&itens)?,
                "valores": "em centavos",
            });
            if pg == 1 {
                v["atrasadas_de_antes"] = ok_serde(&c.atrasadas_de_antes)?;
            }
            Ok(v)
        })
    }

    /// Os números do topo do controle mensal.
    ///
    /// # Errors
    /// Argumento inválido ou falha do serviço.
    pub fn resumo_de_caixa(&self, a: &PedidoDePeriodo) -> Resultado {
        self.executar("resumo_de_caixa", |p, hoje| {
            let periodo = Self::periodo(&a.periodo, &a.referencia, hoje)?;
            let c = p
                .controle(&periodo, Filtro::Todos, None, hoje)
                .map_err(pt)?;
            Ok(json!({
                "periodo": periodo_json(&periodo),
                "resumo": ok_serde(&c.resumo)?,
                "linhas": c.linhas.len(),
                "atrasadas_de_antes": c.atrasadas_de_antes.len(),
                "valores": "em centavos",
            }))
        })
    }

    /// Os totais mês a mês, até 360 meses.
    ///
    /// # Errors
    /// Argumento fora dos limites ou falha do serviço.
    pub fn projetar_compromissos(&self, a: &PedidoDeProjecao) -> Resultado {
        self.executar("projetar_compromissos", |p, hoje| {
            let inicio = match &a.inicio {
                Some(t) => competencia(t, "inicio")?,
                None => Competencia::de_data(hoje),
            };
            let meses = a.meses.unwrap_or(12);
            if !(1..=u32::from(MESES_MAXIMOS)).contains(&meses) {
                return Err(format!("meses deve estar entre 1 e {MESES_MAXIMOS}"));
            }
            let totais = p
                .calendario(inicio, u16::try_from(meses).unwrap_or(MESES_MAXIMOS), hoje)
                .map_err(pt)?;
            let soma = |f: fn(&sbf_planejamento::TotaisDoMes) -> i64| {
                totais.iter().fold(0_i64, |s, t| s.saturating_add(f(t)))
            };
            Ok(json!({
                "inicio": inicio.to_string(),
                "meses": totais.len(),
                "soma": {
                    "entradas_centavos": soma(|t| t.entradas.0),
                    "saidas_de_caixa_centavos": soma(|t| t.saidas_de_caixa.0),
                    "descontos_em_folha_centavos": soma(|t| t.descontos_em_folha.0),
                },
                "totais": ok_serde(&totais)?,
                "valores": "em centavos",
            }))
        })
    }

    /// Um compromisso: regra, versões, próximas ocorrências e histórico curto.
    ///
    /// # Errors
    /// Id inválido, compromisso inexistente ou falha do serviço.
    pub fn obter_compromisso(&self, a: &PedidoDeCompromisso) -> Resultado {
        self.executar("obter_compromisso", |p, hoje| {
            let id = texto(&a.id_ocorrencia, "id_ocorrencia", MAX_NOME)?;
            let meses = a.proximas.unwrap_or(12);
            if !(1..=60).contains(&meses) {
                return Err("proximas deve estar entre 1 e 60".to_owned());
            }
            let ocorrencia = IdOcorrencia::de_texto(&id);
            let (rec_id, desde) = match &ocorrencia {
                Some(o) => (o.recorrente.clone(), o.competencia),
                None => (id.clone(), Competencia::de_data(hoje)),
            };
            let rec = p
                .recorrente(&rec_id)
                .map_err(pt)?
                .ok_or("não encontrei esse compromisso (confira o id)")?;
            let proximas = p
                .proximas(&rec_id, desde, u16::try_from(meses).unwrap_or(60), hoje)
                .map_err(pt)?;
            let historico: Vec<Value> = p
                .historico(Some(&rec_id), 10)
                .map_err(pt)?
                .into_iter()
                .map(|h| {
                    json!({ "id": h.id, "quando": h.quando, "autor": h.autor, "resumo": h.resumo })
                })
                .collect();
            let esta = ocorrencia
                .as_ref()
                .and_then(|o| proximas.iter().find(|x| &x.id == o));
            // Os pagamentos informados (com id, para desfazer_pagamento) das ocorrências que têm.
            let mut pagamentos = Vec::new();
            for o in proximas.iter().filter(|o| o.pago_informado.is_some()) {
                pagamentos.push(json!({
                    "ocorrencia": o.id.to_string(),
                    "pagamentos": pagamentos_json(p, &o.id)?,
                }));
            }
            Ok(json!({
                "compromisso": ok_serde(&rec)?,
                "ocorrencia": esta.map(ok_serde).transpose()?,
                "proximas_ocorrencias": ok_serde(&proximas)?,
                "pagamentos_informados": pagamentos,
                "historico": historico,
                "valores": "em centavos",
            }))
        })
    }

    /// O efeito de uma mudança, sem gravar nada.
    ///
    /// # Errors
    /// Argumento inválido ou falha do serviço.
    pub fn simular_mudanca(&self, a: &PedidoDeSimulacao) -> Resultado {
        self.executar("simular_mudanca", |p, hoje| {
            let alt = montar(p, &a.alteracao, hoje)?;
            let s = p.simular(&alt, hoje).map_err(pt)?;
            Ok(json!({ "simulacao": simulacao_json(&s), "grava": false, "valores": "em centavos" }))
        })
    }

    /// As propostas, mais novas primeiro.
    ///
    /// # Errors
    /// Argumento fora dos limites ou falha do serviço.
    pub fn listar_propostas(&self, a: &PedidoDePropostas) -> Resultado {
        self.executar("listar_propostas", |p, _| {
            let (pg, por) = pagina(a.pagina, a.por_pagina)?;
            let todas = p.propostas(a.so_pendentes.unwrap_or(true)).map_err(pt)?;
            let itens: Vec<_> = todas.iter().skip((pg - 1) * por).take(por).collect();
            Ok(json!({
                "total": todas.len(),
                "pagina": pg,
                "por_pagina": por,
                "itens": ok_serde(&itens)?,
                "valores": "em centavos",
            }))
        })
    }

    /// Guarda uma proposta pendente (nunca aplica).
    ///
    /// # Errors
    /// Argumento inválido, chave inválida ou falha do serviço.
    pub fn propor(&self, ferramenta: &str, chave: &str, e: &EntradaDeAlteracao) -> Resultado {
        self.escrever(ferramenta, |p, hoje| {
            let chave = texto(chave, "chave", MAX_CHAVE)?;
            let alt = montar(p, e, hoje)?;
            let sim = p.simular(&alt, hoje).map_err(pt)?;
            let proposta = p.propor(alt.clone(), ORIGEM, &chave).map_err(pt)?;
            let mut v = json!({
                "mensagem": AVISO_DE_PROPOSTA,
                "proposta": {
                    "id": proposta.id,
                    "estado": ok_serde(&proposta.estado)?,
                    "chave": proposta.chave,
                    "expira_em": proposta.expira_em,
                },
                "simulacao": simulacao_json(&sim),
                "valores": "em centavos",
            });
            if proposta.alteracao != alt {
                v["aviso"] = json!(
                    "essa chave já tinha outra proposta: nada novo foi criado; use outra chave para uma proposta diferente"
                );
            }
            Ok(v)
        })
    }

    // ---------------------------------------------------------------------------------
    // D15: o MCP aplica direto
    // ---------------------------------------------------------------------------------

    /// Aplica **uma** alteração agora, com autor `Mcp`, e monta a resposta com a simulação, o
    /// recibo e o jeito de desfazer.
    fn aplicar_uma(
        p: &mut dyn Planejamento,
        hoje: Data,
        alt: Alteracao,
    ) -> Result<(sbf_planejamento::Recibo, Value), String> {
        let sim = p.simular(&alt, hoje).map_err(pt)?;
        let recibo = p.aplicar(alt, Autor::Mcp).map_err(pt)?;
        Ok((recibo, simulacao_json(&sim)))
    }

    fn resposta_de_aplicacao(recibo: &sbf_planejamento::Recibo, simulacao: Value) -> Value {
        json!({
            "aplicado": true,
            "mensagem": AVISO_DE_APLICACAO,
            "alteracao_id": recibo.alteracao_id,
            "alvo": recibo.alvo,
            "versao_nova": recibo.versao_nova,
            "quando": recibo.quando,
            "autor": "mcp",
            "simulacao": simulacao,
            "desfazer": { "ferramenta": "desfazer", "alteracao_id": recibo.alteracao_id },
            "valores": "em centavos",
        })
    }

    /// Aplica uma mudança de uma só alteração (compromisso novo, pausa, retomada,
    /// cancelamento, exclusão lógica, exceção, mudança de versão). Sem chave de idempotência:
    /// a alteração já vale, e repetir uma chamada repete o efeito (use `desfazer`).
    ///
    /// # Errors
    /// Argumento inválido, backup que falhou ou falha do serviço.
    pub fn aplicar(&self, ferramenta: &str, e: &EntradaDeAlteracao) -> Resultado {
        self.escrever(ferramenta, |p, hoje| {
            if let EntradaDeAlteracao::Compromisso(novo) = e {
                recusar_duplicado(p, novo)?;
            }
            let alt = montar(p, e, hoje)?;
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            Ok(Self::resposta_de_aplicacao(&recibo, sim))
        })
    }

    /// `aplicar_alteracao`: renomeia e/ou muda o que vale (valor só neste mês ou daqui em
    /// diante, conta, centro, fornecedor, categoria, nota, certeza).
    ///
    /// # Errors
    /// Pedido vazio ou inválido, backup que falhou ou falha do serviço.
    pub fn aplicar_alteracao(&self, a: &PedidoDeAplicacao) -> Resultado {
        self.escrever("aplicar_alteracao", |p, hoje| {
            let rec = id_do_recorrente(&a.recorrente)?;
            let novo_nome = texto_opcional(&a.nome, "nome", MAX_NOME)?;
            let versao = a.muda_algo_da_versao();
            if novo_nome.is_none() && !versao {
                return Err("diga o que mudar (nome, valor_centavos, certeza, conta...)".to_owned());
            }
            // Valida tudo antes de gravar qualquer coisa.
            let edicao = if versao {
                Some(montar_alteracao(p, &a.como_alteracao()?)?)
            } else {
                None
            };
            let mut alteracoes = Vec::new();
            let mut simulacao = Value::Null;
            if let Some(alt) = edicao {
                let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
                simulacao = sim;
                alteracoes.push(recibo);
            }
            if let Some(nome) = novo_nome {
                let alt = Alteracao::Renomear {
                    versao_base: versao_base(p, &rec)?,
                    recorrente: rec,
                    nome,
                };
                let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
                if simulacao.is_null() {
                    simulacao = sim;
                }
                alteracoes.push(recibo);
            }
            let ultimo = alteracoes
                .last()
                .ok_or("nada foi aplicado")?
                .clone();
            let mut v = Self::resposta_de_aplicacao(&ultimo, simulacao);
            v["alteracoes"] = json!(
                alteracoes
                    .iter()
                    .map(|r| json!({ "alteracao_id": r.alteracao_id }))
                    .collect::<Vec<_>>()
            );
            if alteracoes.len() > 1 {
                v["desfazer"] = json!({
                    "ferramenta": "desfazer",
                    "observacao": "foram duas alterações (valor e nome): chame desfazer duas vezes, a última primeiro",
                });
            }
            Ok(v)
        })
    }

    /// `conciliar`: liga a ocorrência a um ou vários movimentos, confirmados.
    ///
    /// # Errors
    /// Argumento inválido, backup que falhou ou falha do serviço (o que já tinha sido ligado
    /// é desfeito).
    pub fn conciliar(&self, a: &PedidoDeConciliar) -> Resultado {
        self.escrever("conciliar", |p, _| {
            let ocorrencia = id_de_ocorrencia(&a.id_ocorrencia)?;
            if a.movimentos.is_empty() || a.movimentos.len() > MAXIMO_DE_MOVIMENTOS {
                return Err(format!(
                    "diga de 1 a {MAXIMO_DE_MOVIMENTOS} movimentos (recebi {})",
                    a.movimentos.len()
                ));
            }
            let mut alts = Vec::new();
            for m in &a.movimentos {
                let movimento = texto(&m.movimento, "movimento", MAX_NOME)?;
                if alts.iter().any(|x: &Conciliacao| x.movimento == movimento) {
                    return Err(format!("o movimento {movimento} veio duas vezes"));
                }
                alts.push(Conciliacao {
                    ocorrencia: ocorrencia.clone(),
                    movimento,
                    valor: centavos(m.valor_centavos, "valor_centavos")?,
                    data: data(&m.data, "data")?,
                    confirmada: true,
                });
            }
            let mut feitos: Vec<(String, String)> = Vec::new();
            for c in alts {
                let movimento = c.movimento.clone();
                match p.aplicar(Alteracao::Conciliar { conciliacao: c }, Autor::Mcp) {
                    Ok(r) => feitos.push((movimento, r.alteracao_id)),
                    Err(e) => {
                        // Tudo ou nada: o que já foi ligado volta atrás.
                        for (_, id) in feitos.iter().rev() {
                            let _ = p.desfazer(id, Autor::Mcp);
                        }
                        return Err(pt(e));
                    }
                }
            }
            Ok(json!({
                "aplicado": true,
                "mensagem": AVISO_DE_APLICACAO,
                "ocorrencia": ocorrencia.to_string(),
                "conciliacoes": feitos
                    .iter()
                    .map(|(m, id)| json!({ "movimento": m, "alteracao_id": id }))
                    .collect::<Vec<_>>(),
                "autor": "mcp",
                "desfazer": {
                    "ferramenta": "desfazer",
                    "observacao": "uma chamada por movimento (o último primeiro), ou use desconciliar",
                },
            }))
        })
    }

    /// `desconciliar`: solta um movimento da ocorrência (exclusão lógica, com histórico).
    ///
    /// # Errors
    /// Argumento inválido, conciliação inexistente, backup que falhou ou falha do serviço.
    pub fn desconciliar(&self, a: &PedidoDeDesconciliar) -> Resultado {
        self.escrever("desconciliar", |p, hoje| {
            let alt = Alteracao::Desconciliar {
                ocorrencia: id_de_ocorrencia(&a.id_ocorrencia)?,
                movimento: texto(&a.movimento, "movimento", MAX_NOME)?,
            };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            Ok(Self::resposta_de_aplicacao(&recibo, sim))
        })
    }

    /// `aplicar_proposta`: confirma uma proposta pendente **como MCP** (autor `Mcp` no
    /// histórico). A versão de base é revalidada, como na janela.
    ///
    /// # Errors
    /// Proposta inexistente, já decidida ou expirada, versão velha, backup que falhou.
    pub fn aplicar_proposta(&self, a: &PedidoDeAplicarProposta) -> Resultado {
        self.escrever("aplicar_proposta", |p, _| {
            let id = texto(&a.id, "id", MAX_CHAVE)?;
            let recibo = p.confirmar_proposta_como(&id, Autor::Mcp).map_err(pt)?;
            let mut v = Self::resposta_de_aplicacao(&recibo, Value::Null);
            v["proposta"] = json!({ "id": id, "estado": "confirmada" });
            Ok(v)
        })
    }

    /// `recusar_proposta`: recusa uma proposta pendente, com motivo.
    ///
    /// # Errors
    /// Proposta inexistente ou já decidida, motivo vazio, backup que falhou.
    pub fn recusar_proposta(&self, a: &PedidoDeRecusaDeProposta) -> Resultado {
        self.escrever("recusar_proposta", |p, _| {
            let id = texto(&a.id, "id", MAX_CHAVE)?;
            let motivo = texto(&a.motivo, "motivo", MAX_MOTIVO)?;
            p.recusar_proposta(&id, &motivo).map_err(pt)?;
            Ok(json!({ "recusada": true, "proposta": { "id": id, "estado": "recusada" } }))
        })
    }

    /// `listar_modelos`: os modelos de compromisso, com os parâmetros, o Cálculo e quem usa.
    ///
    /// # Errors
    /// Falha do serviço.
    pub fn listar_modelos(&self) -> Resultado {
        self.executar("listar_modelos", |p, _| {
            let ligacoes = p.ligacoes_de_modelo().map_err(pt)?;
            let modelos: Vec<Value> = p
                .modelos()
                .map_err(pt)?
                .into_iter()
                .map(|m| {
                    let usado_por: Vec<Value> = ligacoes
                        .iter()
                        .filter(|l| l.modelo_id == m.id)
                        .map(|l| {
                            let nome = p.recorrente(&l.recorrente).ok().flatten().map(|r| r.nome);
                            json!({
                                "recorrente": l.recorrente,
                                "nome": nome,
                                "versao_do_calculo": l.versao_do_calculo,
                                "valores": l.valores.iter().map(|v| json!({
                                    "parametro": v.parametro,
                                    "desde": v.desde.to_string(),
                                    "valor": v.valor,
                                })).collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    json!({
                        "id": m.id,
                        "nome": m.nome,
                        "de_fabrica": m.de_fabrica,
                        "parametros": m.parametros,
                        "versao_do_calculo": m.versao_do_calculo,
                        "checksum": m.checksum,
                        "calculo": m.calculo,
                        "usado_por": usado_por,
                    })
                })
                .collect();
            Ok(json!({ "modelos": modelos, "valores": "em centavos" }))
        })
    }

    /// `criar_modelo`: cria o modelo e a versão 1 do Cálculo (o script é conferido antes).
    ///
    /// # Errors
    /// Argumento inválido, script que não compila ou não define `calcular`, backup que falhou.
    pub fn criar_modelo(&self, a: &PedidoDeCriarModelo) -> Resultado {
        self.escrever("criar_modelo", |p, hoje| {
            let nome = texto(&a.nome, "nome", MAX_NOME)?;
            let parametros = a
                .parametros
                .iter()
                .map(|x| {
                    Ok(ParametroDeModelo {
                        nome: texto(&x.nome, "nome do parâmetro", MAX_NOME)?,
                        tipo: tipo_de_parametro(&x.tipo)?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let alt = Alteracao::CriarModelo {
                nome,
                parametros,
                calculo: a.calculo.clone(),
            };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            let mut v = Self::resposta_de_aplicacao(&recibo, sim);
            v["modelo"] = json!({ "id": recibo.alvo });
            Ok(v)
        })
    }

    /// `aplicar_modelo`: liga o compromisso ao modelo e grava os valores, com vigência.
    ///
    /// # Errors
    /// Modelo ou compromisso inexistente, valor de tipo errado, backup que falhou.
    pub fn aplicar_modelo(&self, a: &PedidoDeAplicarModelo) -> Resultado {
        self.escrever("aplicar_modelo", |p, hoje| {
            let rec = id_do_recorrente(&a.recorrente)?;
            let modelo = achar_modelo(p, &a.modelo)?;
            let valores = a
                .valores
                .iter()
                .map(|v| valor_de_parametro(&modelo.parametros, &v.parametro, &v.desde, &v.valor))
                .collect::<Result<Vec<_>, String>>()?;
            let alt = Alteracao::AplicarModelo {
                versao_base: versao_base(p, &rec)?,
                recorrente: rec,
                modelo: modelo.id,
                valores,
            };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            Ok(Self::resposta_de_aplicacao(&recibo, sim))
        })
    }

    /// `definir_parametro`: um valor de parâmetro com vigência.
    ///
    /// # Errors
    /// Compromisso sem modelo, parâmetro desconhecido, valor de tipo errado, backup que falhou.
    pub fn definir_parametro(&self, a: &PedidoDeDefinirParametro) -> Resultado {
        self.escrever("definir_parametro", |p, hoje| {
            let rec = id_do_recorrente(&a.recorrente)?;
            let ligacao = p
                .ligacao_de_modelo(&rec)
                .map_err(pt)?
                .ok_or("o compromisso não usa um modelo (veja aplicar_modelo)")?;
            let valor = valor_de_parametro(&ligacao.parametros, &a.parametro, &a.desde, &a.valor)?;
            let alt = Alteracao::DefinirParametro {
                versao_base: versao_base(p, &rec)?,
                recorrente: rec,
                valor,
            };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            Ok(Self::resposta_de_aplicacao(&recibo, sim))
        })
    }

    /// `ajustar_quantidade`: a quantidade de um mês só (exceção daquele mês).
    ///
    /// # Errors
    /// Compromisso sem modelo, quantidade fora de 0 a 1000, backup que falhou.
    pub fn ajustar_quantidade(&self, a: &PedidoDeAjustarQuantidade) -> Resultado {
        self.escrever("ajustar_quantidade", |p, hoje| {
            let ocorrencia = id_de_ocorrencia(&a.id_ocorrencia)?;
            let alt = Alteracao::Excecao {
                ocorrencia,
                excecao: Excecao::QuantidadeSoDesteMes {
                    quantidade: a.quantidade,
                },
            };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            Ok(Self::resposta_de_aplicacao(&recibo, sim))
        })
    }

    /// `informar_pagamento`: soma um pagamento informado à ocorrência (D6). Vários somam; para
    /// tirar um, `desfazer_pagamento`.
    ///
    /// # Errors
    /// Ocorrência que não existe, valor ≤ 0, data futura, backup que falhou.
    pub fn informar_pagamento(&self, a: &PedidoDeInformarPagamento) -> Resultado {
        self.escrever("informar_pagamento", |p, hoje| {
            let ocorrencia = id_de_ocorrencia(&a.id_ocorrencia)?;
            let alt = montar_pagamento(
                ocorrencia.clone(),
                a.valor_centavos,
                a.data.as_deref(),
                hoje,
            )?;
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            let mut v = Self::resposta_de_aplicacao(&recibo, sim);
            v["pagamentos_informados"] = pagamentos_json(p, &ocorrencia)?;
            Ok(v)
        })
    }

    /// `desfazer_pagamento`: tira só um pagamento informado (exclusão lógica; os outros da
    /// ocorrência ficam).
    ///
    /// # Errors
    /// Pagamento que não existe ou já desfeito, backup que falhou.
    pub fn desfazer_pagamento(&self, a: &PedidoDeDesfazerPagamento) -> Resultado {
        self.escrever("desfazer_pagamento", |p, hoje| {
            let id = texto(&a.id_pagamento, "id_pagamento", MAX_NOME)?;
            let alt = Alteracao::DesfazerPagamento { pagamento: id };
            let (recibo, sim) = Self::aplicar_uma(p, hoje, alt)?;
            let mut v = Self::resposta_de_aplicacao(&recibo, sim);
            if let Some(o) = IdOcorrencia::de_texto(&recibo.alvo) {
                v["pagamentos_informados"] = pagamentos_json(p, &o)?;
            }
            Ok(v)
        })
    }

    /// `desfazer`: volta atrás a última alteração do MCP (ou a de `alteracao_id`, que tem de
    /// ser do MCP). O Desfazer tem histórico próprio, com autor `Mcp`.
    ///
    /// # Errors
    /// Nada a desfazer, alteração de outro autor, já desfeita, sem inverso, backup que falhou.
    pub fn desfazer(&self, a: &PedidoDeDesfazer) -> Resultado {
        self.escrever("desfazer", |p, _| {
            let alvo = match a.alteracao_id.as_deref().map(str::trim) {
                Some(id) if !id.is_empty() => {
                    let entrada = p
                        .entrada_do_historico(id)
                        .map_err(pt)?
                        .ok_or_else(|| format!("não achei a alteração {id} no histórico"))?;
                    if entrada.autor != Autor::Mcp {
                        return Err(
                            "só se desfaz o que o MCP fez; o resto é do usuário, na janela"
                                .to_owned(),
                        );
                    }
                    entrada
                }
                _ => p
                    .ultima_desfazivel(&Autor::Mcp)
                    .map_err(pt)?
                    .ok_or("não há nada do MCP para desfazer")?,
            };
            let recibo = p.desfazer(&alvo.id, Autor::Mcp).map_err(pt)?;
            Ok(json!({
                "desfeito": true,
                "mensagem": "desfeito; o Desfazer ficou no histórico com autor mcp",
                "alteracao_desfeita": { "id": alvo.id, "resumo": alvo.resumo },
                "alteracao_id": recibo.alteracao_id,
                "alvo": recibo.alvo,
                "versao_nova": recibo.versao_nova,
                "autor": "mcp",
            }))
        })
    }
}
