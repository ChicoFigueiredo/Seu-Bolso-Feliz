//! A costura entre a ponte e o controle mensal. A ponte não conhece o planejamento: ela pede a
//! [`VisaoDoCiclo`] e manda as ações do celular por este trait; um adaptador sobre o
//! `sbf-planejamento` o implementa (fora deste crate).
//!
//! Dinheiro é `i64` em centavos. Datas são [`Data`] do `sbf-livro` (dia de São Paulo).

use sbf_livro::{Ciclo, Data};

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
    /// Suprimida por pausa do compromisso: fica o previsto, a pagar zero (a linha leva [`PausaDaLinha`]).
    Pausada,
}

/// Como o dinheiro da linha se move (só as saídas têm o que pagar; as outras são informativas).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NaturezaDaLinha {
    /// Sai da conta ou do cartão: despesa, assinatura, parcela.
    Saida,
    /// Retido no contracheque.
    DescontoEmFolha,
    /// Dinheiro de passagem (bolão).
    Passagem,
    /// Compra no cartão, já dentro da fatura.
    DentroDaFatura,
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

/// A pausa que suprime uma ocorrência: de quando, até quando e por quê.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PausaDaLinha {
    /// O mês em que a pausa começou, `MM/AAAA`.
    pub desde: String,
    /// O mês em que ela termina (exclusivo), `MM/AAAA`; `None` = até retomar.
    pub ate: Option<String>,
    /// O motivo que o usuário deu (texto livre: a Tela o mascara).
    pub motivo: String,
    /// A pausa começa no mês desta ocorrência: o botão é "Desfazer a pausa" (remove a pausa
    /// inteira); nos meses seguintes ao começo é "Retomar a partir deste mês".
    pub comeca_neste_mes: bool,
}

/// Há quanto tempo o banco não traz dado; `dias` é `None` se nunca trouxe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BancoCego {
    pub dias: Option<u32>,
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
    /// O grupo (nível 1 do controle mensal): o card arruma as saídas por ele.
    pub grupo: String,
    /// O subgrupo (nível 2), se tem.
    pub subgrupo: Option<String>,
    /// Como o dinheiro se move.
    pub natureza: NaturezaDaLinha,
    /// O previsto é projeção sem valor confirmado: o total vira estimativa.
    pub sem_valor_confirmado: bool,
    /// Hash do previsto, vencimento, estado, soma informada e conciliado. Volta nas ações.
    pub revisao: String,
    /// Os pagamentos informados, do mais antigo ao mais novo.
    pub pagamentos: Vec<PagamentoDoHub>,
    /// As provas.
    pub provas: Vec<ProvaDoHub>,
    /// A pausa que a suprime: só nas linhas de [`VisaoDoCiclo::pausadas`] (`estado` Pausada).
    pub pausa: Option<PausaDaLinha>,
    /// A luz do banco está cega (spec 19 §7): a falta de movimento não diz que há atraso.
    pub banco_cego: Option<BancoCego>,
}

/// O que entra no ciclo: previsto e recebido, o salário à parte do resto (centavos).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntradasDoHub {
    /// O previsto do salário.
    pub salario_previsto: i64,
    /// O salário já recebido.
    pub salario_recebido: i64,
    /// O previsto das outras entradas.
    pub outras_previsto: i64,
    /// O que já entrou das outras.
    pub outras_recebido: i64,
}

/// O que a ponte lê do controle mensal para UM ciclo (um card).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisaoDoCiclo {
    /// O ciclo.
    pub ciclo: Ciclo,
    /// As saídas do ciclo, na ordem de prioridade da janela: grupo, subgrupo, linha. Uma
    /// ocorrência em atraso de outro ciclo conta no ciclo dela, nunca neste.
    pub linhas: Vec<LinhaDoHub>,
    /// Desconto em folha, passagem e compra na fatura: aparecem, mas não são o que falta pagar.
    pub outras: Vec<LinhaDoHub>,
    /// As saídas do ciclo suprimidas por pausa e sem pagamento, na ordem de prioridade (cada uma
    /// com `pausa`). Ficam o previsto e a pagar zero; não entram no Falta pagar nem no checklist.
    /// Uma pausada que já tem pagamento está em `linhas`, como paga.
    pub pausadas: Vec<LinhaDoHub>,
    /// O resumo das entradas.
    pub entradas: EntradasDoHub,
}

impl VisaoDoCiclo {
    /// As linhas que têm Tela de detalhe: as saídas e as pausadas.
    pub fn com_detalhe(&self) -> impl Iterator<Item = &LinhaDoHub> {
        self.linhas.iter().chain(self.pausadas.iter())
    }

    /// Primeiro dia do ciclo.
    #[must_use]
    pub fn inicio(&self) -> Data {
        self.ciclo.inicio
    }

    /// Último dia do ciclo (inclusive).
    #[must_use]
    pub fn fim(&self) -> Data {
        self.ciclo.fim
    }
}

/// O primeiro e o último ciclo que têm o que mostrar: as bordas do carrossel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitesDosCiclos {
    /// O primeiro ciclo com dado: o da menor data entre a primeira competência dos compromissos e o
    /// início do acompanhamento.
    pub primeiro: Ciclo,
    /// O último do horizonte de projeção.
    pub ultimo: Ciclo,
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

/// "Paguei os marcados": informa o que falta de cada ocorrência marcada de um card, numa
/// operação só. O valor é o que falta da ocorrência; a data é o vencimento (ciclo passado) ou
/// hoje (ciclo corrente), nunca futura; o autor é [`AUTOR_HUB`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeInformarMarcados {
    /// O id da ação do Gateway: a chave de idempotência do conjunto inteiro.
    pub acao_id: String,
    /// O ciclo do card de onde veio.
    pub ciclo: Ciclo,
    /// `(id da ocorrência, revisão que a Tela mostrava)`. A que mudou fica de fora.
    pub marcadas: Vec<(String, String)>,
    /// O "hoje" do pedido (o dia de São Paulo, injetado).
    pub hoje: Data,
}

/// "Pausar daqui para frente": pausa o compromisso da ocorrência a partir do mês dela, sem data
/// para voltar. Decisão direta do usuário (sem proposta da Rita), autor [`AUTOR_HUB`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDePausar {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// A ocorrência de onde o usuário tocou.
    pub ocorrencia: String,
    /// A revisão que a Tela mostrava.
    pub revisao: String,
    /// O motivo, em texto livre (vazio: o plano escreve um padrão).
    pub motivo: String,
    /// O "hoje" do pedido (o dia de São Paulo, injetado).
    pub hoje: Data,
}

/// "Retomar a partir deste mês": encerra a pausa que cobre a ocorrência, a partir do mês dela.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeRetomar {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// A ocorrência pausada de onde o usuário tocou.
    pub ocorrencia: String,
    /// A revisão que a Tela mostrava.
    pub revisao: String,
    /// O "hoje" do pedido (o dia de São Paulo, injetado).
    pub hoje: Data,
}

/// "Desfazer a pausa": remove por inteiro a pausa que começa no mês da ocorrência.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeDesfazerPausa {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// A ocorrência pausada de onde o usuário tocou.
    pub ocorrencia: String,
    /// A revisão que a Tela mostrava.
    pub revisao: String,
    /// O "hoje" do pedido (o dia de São Paulo, injetado).
    pub hoje: Data,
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
    /// A proposta nasceu de uma ordem e a ocorrência já é outra: precisa de nova revisão.
    PropostaDesatualizada,
    /// A proposta não existe.
    PropostaNaoEncontrada,
    /// A proposta já foi aprovada, descartada ou venceu.
    PropostaJaDecidida,
    /// Não há alteração da Rita com esse id (ou já foi desfeita).
    AlteracaoNaoEncontrada,
    /// O plano não conseguiu aplicar.
    NaoAplicavel,
    /// A proposta é sobre um compromisso (pausa, retomada) e ele mudou desde que ela nasceu.
    CompromissoMudou,
    /// Este plano não sabe fazer isso.
    NaoSuportada,
}

/// "Ordem" do campo de busca: o texto que o usuário escreveu ou ditou, para a Rita atender depois.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeOrdem {
    /// O id da ação do Gateway (a ordem entra na fila com `busca:<id>`).
    pub acao_id: String,
    /// O texto (até 200 caracteres no campo).
    pub texto: String,
    /// O dia, em São Paulo, em que o usuário enviou (o `createdAt` da ação): o "hoje" da ordem.
    pub dia_do_envio: Data,
    /// A ocorrência da Tela de onde o usuário partiu, se partiu de uma.
    pub ocorrencia: Option<String>,
    /// O ciclo do card de onde o usuário partiu, se partiu de um: a Rita o recebe como contexto.
    pub ciclo: Option<Ciclo>,
}

/// A escolha de um botão de pergunta da Rita: vira uma nova ordem que responde à pergunta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeEscolher {
    /// O id da ação do Gateway.
    pub acao_id: String,
    /// O id da pergunta da Rita.
    pub pergunta: String,
    /// O id da opção escolhida.
    pub opcao: String,
    /// O dia do envio (o `createdAt` da ação).
    pub dia_do_envio: Data,
}

/// Aprovar ou descartar uma proposta da Rita.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeProposta {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// O id da proposta.
    pub proposta: String,
}

/// Aprovar de uma vez as conciliações exatas de uma busca "para trás".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeExatas {
    /// O id da ação do Gateway: a chave de idempotência do conjunto inteiro.
    pub acao_id: String,
    /// O id da ordem de origem do conjunto (o `exatas_da_ordem` da proposta).
    pub ordem: String,
}

/// Desfazer uma alteração que a Rita aplicou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeDesfazerDaRita {
    /// O id da ação do Gateway: a chave de idempotência.
    pub acao_id: String,
    /// O id da alteração no histórico.
    pub alteracao: String,
}

/// Uma opção de pergunta da Rita.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcaoDoHub {
    /// O id da opção (volta no `escolher`).
    pub id: String,
    /// O rótulo do botão.
    pub rotulo: String,
}

/// Uma pergunta da Rita ainda sem resposta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerguntaDoHub {
    /// O id da pergunta.
    pub id: String,
    /// O texto da pergunta.
    pub texto: String,
    /// A ordem de onde veio (o texto que o usuário mandou).
    pub ordem: String,
    /// Um botão por opção.
    pub opcoes: Vec<OpcaoDoHub>,
}

/// Uma proposta da Rita à espera de aprovação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropostaDoHub {
    /// O id (curto) da proposta.
    pub id: String,
    /// O que ela faz, em português, com ocorrência, valor, data e centro.
    pub descricao: String,
    /// Os campos que a Rita sugeriu por conta própria (`centro`, `grupo`).
    pub sugeridos: Vec<String>,
    /// A ocorrência mudou desde que a proposta nasceu: não se aprova, precisa de nova revisão.
    pub precisa_revisar: bool,
    /// A ordem de onde veio.
    pub ordem: Option<String>,
    /// O id do conjunto das conciliações exatas do "para trás" a que ela pertence (o id da ordem
    /// de origem): as do mesmo conjunto se aprovam juntas, com um toque (`aprovar-exatas`).
    /// `None` = proposta que se aprova sozinha.
    pub exatas_da_ordem: Option<String>,
    /// Quando precisa revisar: o que a ocorrência é agora (falta, centro), para o usuário
    /// decidir sem voltar à Rita. `None` = o adaptador não soube dizer.
    pub estado_atual: Option<String>,
}

/// Um rascunho de padrão que a Rita criou. Não se aprova no celular: só a janela o ativa. A Tela
/// diz só que ele foi criado (o padrão pode carregar CPF, que nunca sai do computador).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RascunhoDoHub {
    /// A ordem de onde veio.
    pub ordem: String,
}

/// Uma alteração que a Rita aplicou e que ainda dá para desfazer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AplicadaDoHub {
    /// O id da alteração no histórico (volta no `desfazer-rita`).
    pub alteracao: String,
    /// O que foi feito, em português.
    pub descricao: String,
}

/// Como está uma ordem recente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SituacaoDaOrdem {
    /// Na fila ou em andamento.
    Aguardando,
    /// A Rita respondeu.
    Respondida,
    /// Não foi possível atender (sem provedor, sem rede...).
    Falhou,
}

/// Uma ordem recente, para a Tela mostrar o que a Rita entendeu ou por que não atendeu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrdemRecenteDoHub {
    /// O texto que o usuário mandou.
    pub texto: String,
    /// A situação.
    pub situacao: SituacaoDaOrdem,
    /// O que a Rita respondeu, ou o motivo curto de não ter atendido.
    pub mensagem: String,
}

/// O que a Tela de propostas mostra.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PainelDaRita {
    /// As perguntas abertas.
    pub perguntas: Vec<PerguntaDoHub>,
    /// As propostas pendentes de origem Rita (todas; a Tela mostra até 12).
    pub propostas: Vec<PropostaDoHub>,
    /// Os rascunhos de padrão que a Rita criou nas ordens recentes (só texto, sem botão).
    pub rascunhos: Vec<RascunhoDoHub>,
    /// As últimas alterações que a Rita aplicou (até 10).
    pub aplicadas: Vec<AplicadaDoHub>,
    /// As últimas ordens, da mais nova para a mais velha.
    pub ordens: Vec<OrdemRecenteDoHub>,
}

impl PainelDaRita {
    /// Propostas pendentes e perguntas abertas, para o item da Tela inicial.
    #[must_use]
    pub fn a_decidir(&self) -> (usize, usize) {
        (self.propostas.len(), self.perguntas.len())
    }

    /// Não há nada para mostrar.
    #[must_use]
    pub fn vazio(&self) -> bool {
        self.perguntas.is_empty()
            && self.propostas.is_empty()
            && self.rascunhos.is_empty()
            && self.aplicadas.is_empty()
            && self.ordens.is_empty()
    }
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
/// Por que um vigia pergunta (spec 19 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotivoDaDecisao {
    Empate,
    ForaDaFaixa,
    Divergencia,
    SemDono,
    Rascunho,
}

/// Um candidato de uma pergunta. Não há campo para CPF, CNPJ, conta nem texto de documento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AchadoDoHub {
    /// Chave opaca, com a qual a resposta volta.
    pub chave: String,
    pub documento: bool,
    /// O favorecido (ou a descrição do banco); a Tela mascara.
    pub quem: Option<String>,
    pub data: Option<Data>,
    pub valor: Option<i64>,
}

/// Uma ocorrência em aberto à qual um documento sem dono pode ser ligado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LigavelDoHub {
    pub ocorrencia: String,
    pub nome: String,
    pub vencimento: Data,
    pub previsto: Option<i64>,
}

/// Como o vigia em rascunho teria se saído nos meses já pagos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreTesteDoHub {
    pub meses: u32,
    pub achados: u32,
    pub empates: u32,
}

/// Uma pergunta dos vigias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisaoDoHub {
    pub id: String,
    pub motivo: MotivoDaDecisao,
    pub ocorrencia: Option<String>,
    pub compromisso: Option<String>,
    pub vencimento: Option<Data>,
    pub previsto: Option<i64>,
    pub informado: Option<i64>,
    pub achados: Vec<AchadoDoHub>,
    /// O texto ou nome que o vigia procura (nunca o documento).
    pub procura: Option<String>,
    pub pre_teste: Option<PreTesteDoHub>,
    /// Só no Sem dono: os grupos para um compromisso novo.
    pub grupos: Vec<String>,
    /// Só no Sem dono: a quem ligar.
    pub ligaveis: Vec<LigavelDoHub>,
    pub mais_ligaveis: bool,
}

/// Uma resposta dada pelo celular que ainda se desfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespondidaDoHub {
    pub pergunta: String,
    pub alteracao: String,
    pub resumo: String,
}

/// O que há para decidir.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecisoesDoHub {
    pub perguntas: Vec<DecisaoDoHub>,
    pub respondidas: Vec<RespondidaDoHub>,
}

/// A resposta tocada no celular.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RespostaDoHub {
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

/// A ação `decidir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeDecidir {
    pub acao_id: String,
    pub pergunta: String,
    pub resposta: RespostaDoHub,
    pub hoje: Data,
}

/// A ação `desfazer-decisao`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcaoDeDesfazerDecisao {
    pub acao_id: String,
    pub alteracao: String,
}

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
    /// A visão de UM ciclo (`hoje` é o dia de São Paulo, injetado).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para ler.
    fn visao_do_ciclo(&self, ciclo: Ciclo, hoje: Data) -> Result<VisaoDoCiclo, ErroDoPlano>;

    /// As bordas do carrossel: o primeiro ciclo com dado e o último do horizonte.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para ler.
    fn limites_dos_ciclos(&self, hoje: Data) -> Result<LimitesDosCiclos, ErroDoPlano>;

    /// "Paguei os marcados": uma operação idempotente (o id da ação entra na mesma transação)
    /// que respeita a revisão de cada ocorrência; as que mudaram ficam de fora e a mensagem diz
    /// quantas.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn informar_marcados(
        &mut self,
        a: AcaoDeInformarMarcados,
    ) -> Result<ResultadoDaAcao, ErroDoPlano>;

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

    /// As perguntas dos vigias e o que o celular respondeu. Sem vigias, nada.
    fn decisoes(&self, hoje: Data) -> Result<DecisoesDoHub, ErroDoPlano> {
        let _ = hoje;
        Ok(DecisoesDoHub::default())
    }

    /// Responde uma pergunta.
    fn decidir(&mut self, a: AcaoDeDecidir) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let _ = a;
        Ok(ResultadoDaAcao::Recusada {
            motivo: MotivoDaRecusa::NaoSuportada,
            mensagem: String::new(),
        })
    }

    /// Desfaz uma resposta dada pelo celular.
    fn desfazer_decisao(
        &mut self,
        a: AcaoDeDesfazerDecisao,
    ) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let _ = a;
        Ok(ResultadoDaAcao::Recusada {
            motivo: MotivoDaRecusa::NaoSuportada,
            mensagem: String::new(),
        })
    }

    /// Pausa o compromisso da ocorrência daqui para frente (mesma garantia de idempotência e
    /// conferência da revisão). Um plano que não sabe pausar recusa com `NaoSuportada`.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn pausar(&mut self, a: AcaoDePausar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let _ = a;
        Ok(ResultadoDaAcao::Recusada {
            motivo: MotivoDaRecusa::NaoSuportada,
            mensagem: String::new(),
        })
    }

    /// Remove a pausa que começa no mês da ocorrência (mesmas garantias).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn desfazer_pausa(&mut self, a: AcaoDeDesfazerPausa) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let _ = a;
        Ok(ResultadoDaAcao::Recusada {
            motivo: MotivoDaRecusa::NaoSuportada,
            mensagem: String::new(),
        })
    }

    /// Retoma o compromisso da ocorrência pausada a partir do mês dela (mesmas garantias).
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn retomar(&mut self, a: AcaoDeRetomar) -> Result<ResultadoDaAcao, ErroDoPlano> {
        let _ = a;
        Ok(ResultadoDaAcao::Recusada {
            motivo: MotivoDaRecusa::NaoSuportada,
            mensagem: String::new(),
        })
    }
}

/// A Rita no Hub (F2): a Tela de propostas e as ações que ela recebe. Injetada à parte do
/// [`PlanoDoHub`] (`Option`): sem ela a ponte atende o controle mensal e responde "o computador
/// ainda não sabe fazer isso" às ações da Rita.
pub trait RitaDoHub: Send {
    /// O que a Tela de propostas mostra.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para ler.
    fn painel(&self, hoje: Data) -> Result<PainelDaRita, ErroDoPlano>;

    /// Põe a ordem do campo de busca na fila da Rita e responde na hora; nunca espera o modelo.
    /// Idempotente por [`AcaoDeOrdem::acao_id`].
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para gravar.
    fn enfileirar_ordem(&mut self, a: AcaoDeOrdem) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Põe na fila a resposta do usuário a uma pergunta da Rita.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para gravar.
    fn escolher(&mut self, a: AcaoDeEscolher) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Aprova a proposta (a mesma operação do MCP `aplicar_proposta`, autor `hub`), uma vez só por
    /// id de ação; recusa se a ocorrência mudou desde que a proposta nasceu.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn aprovar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Aprova as propostas do conjunto da `ordem` (as conciliações exatas do "para trás") na
    /// mesma operação idempotente: cada uma como em [`Self::aprovar_proposta`]; as cuja
    /// ocorrência mudou ficam "precisa revisar" e a mensagem diz quantas.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn aprovar_exatas(&mut self, a: AcaoDeExatas) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Descarta a proposta (como `recusar_proposta`), uma vez só por id de ação.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn descartar_proposta(&mut self, a: AcaoDeProposta) -> Result<ResultadoDaAcao, ErroDoPlano>;

    /// Desfaz uma alteração que a Rita aplicou (autor `hub` no Desfazer), uma vez só por id de
    /// ação.
    ///
    /// # Errors
    /// [`ErroDoPlano`] se não deu para avaliar.
    fn desfazer_da_rita(&mut self, a: AcaoDeDesfazerDaRita)
    -> Result<ResultadoDaAcao, ErroDoPlano>;
}
