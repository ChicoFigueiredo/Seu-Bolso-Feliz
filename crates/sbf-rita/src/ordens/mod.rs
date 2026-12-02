//! O motor de ordens da Rita (spec 18, F2).
pub(crate) mod despacho;
pub mod ferramentas;
pub mod formato;
pub mod laco;
pub mod mascara;
pub mod padroes;
pub mod prompt;
pub mod provedores;
pub(crate) mod similar;
pub mod sqlite;
pub mod tipos;

pub use tipos::*;

pub use ferramentas::{
    AchadoParaTras, Aplicacao, BuscaParaTras, CandidatoDeMovimento, CatalogoDaOrdem,
    CompromissoAchado, FERRAMENTAS_DA_ORDEM, FerramentasDaOrdem, MESES_DA_PAUSA, NovoAvulso,
    PedidoDePadrao, PedidoDePausa, PedidoDeRetomada, PistaDoDocumento, Proposto, definicoes,
    mes_de_referencia, mes_do_texto, resolver_mes_sem_ano,
};
pub use laco::{DESTINATARIO_DAS_ORDENS, RegistroDeSaida, processar};
pub use padroes::PadroesDoCofre;
pub use prompt::TETO_DE_CHAMADAS;
pub use provedores::{CadeiaDeProvedores, ConfiguracaoDasOrdens};
pub use sqlite::{FerramentasSqlite, GravadorDePadroes};
