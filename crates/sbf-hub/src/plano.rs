//! A costura entre a ponte e o controle mensal. A ponte não conhece o planejamento: ela pede a
//! [`VisaoDoCiclo`] e manda as ações do celular por este trait; um adaptador sobre o
//! `sbf-planejamento` o implementa (fora deste crate).
//!
//! Dinheiro é `i64` em centavos. Datas são [`Data`] do `sbf-livro` (dia de São Paulo).

use sbf_livro::Data;

/// O autor das alterações que vêm de um toque no Hub (vai para o Rastro).
pub const AUTOR_HUB: &str = "hub";

/// O estado de uma ocorrência como o plano o enxerga (o estado derivado, não o do banco).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstadoDaLinha {
    /// Ainda não venceu e nada foi pago.
    Prevista,
    /// Pago informado ou conciliado em parte.
    Parcial,
    /// Pago informado cobre o previsto, ainda sem o banco (a conferir).
    PagoInformado,
    /// O banco confirmou.
    Conciliada,
    /// Venceu e falta pagar.
    EmAtraso,
    /// Vencimento movido por exceção; o `vencimento` da linha já é o novo.
    Adiada,
}

/// Um pagamento informado de uma ocorrência.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagamentoDoHub {
    /// Id estável do pagamento informado.
    pub id: String,
    /// Centavos.
    pub valor: i64,
    /// O dia do pagamento.
    pub data: Data,
    /// "manual", "ordem" ou "comprovante".
    pub origem: String,
    /// Pode ser desfeito pelo celular (pagamento já conciliado não pode).
    pub desfazivel: bool,
}

/// Uma prova de pagamento (comprovante, Pluggy, extrato). Nunca leva CPF, conta, chave nem ID do
/// Pix: o adaptador entrega só o tipo, a data e o valor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvaDoHub {
    /// "comprovante", "pluggy" ou "extrato".
    pub tipo: String,
    /// Data da prova.
    pub data: Data,
    /// Valor da prova, se tem.
    pub valor: Option<i64>,
}

/// Uma ocorrência como a Tela a mostra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinhaDoHub {
    /// Id estável da ocorrência (o mesmo entre leituras).
    pub id: String,
    /// O nome do compromisso.
    pub nome: String,
    /// O vencimento (o novo, se foi adiada).
    pub vencimento: Data,
    /// O previsto; `None` quando não há valor confirmado.
    pub previsto: Option<i64>,
    /// A soma dos pagamentos informados.
    pub informado: i64,
    /// A soma dos movimentos conciliados.
    pub conciliado: i64,
    /// `max(0, previsto - max(informado, conciliado))`, calculado pelo plano.
    pub falta: i64,
    /// `max(0, min(previsto, informado) - conciliado)`, calculado pelo plano.
    pub a_conferir: i64,
    /// O estado.
    pub estado: EstadoDaLinha,
    /// O centro, se tem.
    pub centro: Option<String>,
    /// O previsto é projeção sem valor confirmado: o total vira estimativa.
    pub sem_valor_confirmado: bool,
    /// Hash do previsto, vencimento, estado, soma informada e conciliado. Volta nas ações.
    pub revisao: String,
    /// Os pagamentos informados, do mais antigo ao mais novo.
    pub pagamentos: Vec<PagamentoDoHub>,
    /// As provas.
    pub provas: Vec<ProvaDoHub>,
}

/// O que a ponte lê do controle mensal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisaoDoCiclo {
    /// Primeiro dia do ciclo.
    pub inicio: Data,
    /// Último dia do ciclo (inclusive).
    pub fim: Data,
    /// As ocorrências do ciclo, por vencimento.
    pub linhas: Vec<LinhaDoHub>,
    /// As em atraso que vêm de ciclos anteriores, por vencimento.
    pub atrasadas_de_antes: Vec<LinhaDoHub>,
}

/// "Paguei": um pagamento informado novo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeInformar {
    /// O id da ação do Gateway: a chave de idempotência (gravada na mesma transação).
    pub acao_id: String,
    /// A ocorrência.
    pub ocorrencia: String,
    /// A revisão que a Tela mostrava.
    pub revisao: String,
    /// Centavos.
    pub valor: i64,
    /// O dia do pagamento.
    pub data: Data,
    /// Sempre [`AUTOR_HUB`].
    pub autor: &'static str,
}

/// "Não paguei" / "Desfazer este": tira um pagamento informado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeDesfazer {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// A ocorrência.
    pub ocorrencia: String,
    /// A revisão que a Tela mostrava.
    pub revisao: String,
    /// O pagamento a desfazer. Vazio no "Não paguei" de uma ocorrência conciliada, que o plano
    /// recusa com [`MotivoDaRecusa::Conciliada`] (e abre o item em Para resolver).
    pub pagamento: String,
}

/// Por que o plano não aplicou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotivoDaRecusa {
    /// A ocorrência mudou desde a Tela (revisão velha).
    OcorrenciaMudou,
    /// Já conciliada: nada se desfaz; abriu Para resolver.
    Conciliada,
    /// Valor zero ou negativo.
    ValorInvalido,
    /// Data depois de hoje.
    DataFutura,
    /// O pagamento não existe nessa ocorrência.
    PagamentoNaoEncontrado,
    /// A ocorrência não existe mais.
    OcorrenciaNaoEncontrada,
}

/// O que o plano respondeu a uma ação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultadoDaAcao {
    /// Aplicada agora. `mensagem` pode vir vazia: a ponte escreve a frase padrão.
    Aplicada {
        /// Frase em português para o usuário.
        mensagem: String,
    },
    /// O mesmo id já tinha sido aplicado: devolve o resultado guardado, sem reaplicar.
    JaAplicada {
        /// A frase guardada.
        mensagem: String,
    },
    /// Não aplicada.
    Recusada {
        /// Por quê.
        motivo: MotivoDaRecusa,
        /// Frase em português; vazia = a ponte escreve a padrão do motivo.
        mensagem: String,
    },
}

/// Falha do plano (não é recusa: a ação não foi nem avaliada).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ErroDoPlano {
    /// O planejamento não pôde ser aberto ou lido agora.
    #[error("o plano não está disponível")]
    Indisponivel,
    /// Falha interna do plano.
    #[error("falha interna do plano")]
    Interno,
}

/// O controle mensal visto pela ponte. O adaptador real vive fora deste crate.
pub trait PlanoDoHub: Send {
    /// A visão do ciclo de `hoje` (o dia de São Paulo, injetado).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para ler.
    fn visao(&self, hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano>;

    /// Grava um pagamento informado. O id da ação entra na mesma transação da alteração: o mesmo
    /// id duas vezes é um efeito só (a segunda devolve [`ResultadoDaAcao::JaAplicada`]).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn informar_pagamento(&mut self, a: AcaoDeInformar) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Tira um pagamento informado (mesma garantia de idempotência).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn desfazer_pagamento(&mut self, a: AcaoDeDesfazer) -> Result<ResultadoDaAcao, ErroDoPlano>;
}
