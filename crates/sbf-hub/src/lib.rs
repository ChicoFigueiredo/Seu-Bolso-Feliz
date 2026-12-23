//! A ponte do Seu Bolso Feliz com o Chico Hub (spec 18, ADR-023).
//!
//! O Hub não conhece o SBF: o SBF é um plugin declarativo que o `sbf worker` do PC alimenta e
//! consulta por conexões de saída. Este crate faz a ponte e **não** conhece o planejamento: fala
//! com ele pelo trait estreito [`plano::PlanoDoHub`].
//!
//! | Módulo | O que faz |
//! |---|---|
//! | [`plano`] | o trait e os tipos que o adaptador do planejamento implementa |
//! | [`falso`] | um plano em memória para testes |
//! | [`privacidade`] | a máscara de texto livre (CPF, telefone, e-mail, chave e ID do Pix) |
//! | [`formato`] | "R$ 1.234,56", datas e horas de São Paulo, instantes |
//! | [`telas`] | os cards por ciclo e os detalhes (JSON do contrato do SDK 0.8), funções puras |
//! | [`decidir`] | as Telas das perguntas dos vigias (spec 19 §7) |
//! | [`manifesto`] | o manifesto do plugin e o ícone |
//! | [`cliente`] | o cliente M2M do Gateway (HTTP síncrono) |
//! | [`despacho`] | a ação do Gateway vira chamada ao plano e resultado em português |
//! | [`resumo`] | o alerta das 8h |
//! | [`envio`] | a costura do comprovante compartilhado: o recebedor que grava no cofre |
//! | [`ponte`] | a ponte rodando numa thread, com estado observável |
//!
//! Privacidade (D10): nenhuma Tela, alerta ou log leva CPF, CNPJ, conta, chave nem ID do Pix.

pub mod cliente;
pub mod decidir;
pub mod despacho;
pub mod envio;
pub mod falso;
pub mod formato;
pub mod manifesto;
pub mod plano;
pub mod ponte;
pub mod privacidade;
mod recebimento;
pub mod resumo;
pub mod telas;

pub use envio::{EnvioParaGravar, ErroDoRecebimento, RecebedorDeEnvios};
pub use plano::{
    AUTOR_HUB, AcaoDeDecidir, AcaoDeDesfazer, AcaoDeDesfazerDaRita, AcaoDeDesfazerDecisao,
    AcaoDeDesfazerPausa, AcaoDeEscolher, AcaoDeExatas, AcaoDeInformar, AcaoDeInformarMarcados,
    AcaoDeOrdem, AcaoDePausar, AcaoDeProposta, AcaoDeRetomar, AchadoDoHub, AplicadaDoHub,
    BancoCego, DecisaoDoHub, DecisoesDoHub, EntradasDoHub, ErroDoPlano, EstadoDaLinha,
    LigavelDoHub, LimitesDosCiclos, LinhaDoHub, MotivoDaDecisao, MotivoDaRecusa, NaturezaDaLinha,
    OpcaoDoHub, OrdemRecenteDoHub, PagamentoDoHub, PainelDaRita, PausaDaLinha, PerguntaDoHub,
    PlanoDoHub, PreTesteDoHub, PropostaDoHub, ProvaDoHub, RascunhoDoHub, RespondidaDoHub,
    RespostaDoHub, ResultadoDaAcao, RitaDoHub, SituacaoDaOrdem, VisaoDoCiclo,
};
pub use ponte::{
    Atendimento, Config, Credenciais, EnvioRegistrado, EstadoDaPonte, Ponte, ProcessadorDeOrdens,
    Relogio, RelogioDoSistema,
};
