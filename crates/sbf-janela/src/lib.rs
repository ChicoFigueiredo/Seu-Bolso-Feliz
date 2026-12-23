//! A janela do Seu Bolso Feliz (spec 06, ticket T9, mais as interfaces de Lotes, T10, e
//! de Relatórios, T14; spec 07: as áreas de Dinheiro sobre o livro-caixa e a área
//! Sincronização): áreas, tabela densa, páginas de item, rastro, Ações do §10, lotes,
//! painéis do dock e o modo demonstração.
//!
//! Escrita contra as costuras de `sbf-inventario`: lê por `&dyn Consulta` e escreve por
//! `&mut dyn Comandos`. Roda dentro da `bancada-casca` pelo [`AppSbf`] (o `AppCasca` do
//! SBF, com [`config_da_casca`]); a [`moldura`] provisória fica de reserva, sem a casca.

pub mod acervo_ficticio;
pub mod acoes;
pub mod analise;
pub mod analise_ficticia;
pub mod app;
pub mod areas;
pub mod barra_unica;
mod barra_unica_ui;
pub mod caixa;
pub mod caixa_de_entrada;
pub mod caixa_de_entrada_ui;
pub mod caixa_ui;
pub mod chaves_ia;
pub mod ciclo;
pub mod ciclo_grafico;
pub mod ciclo_ui;
pub mod componentes;
pub mod composta;
pub mod compromisso;
pub mod conexoes_ui;
pub mod contas_ui;
pub mod controle;
pub mod controle_ui;
pub mod decidir;
pub mod decidir_ui;
pub mod demonstracao;
pub mod dinheiro;
pub mod dock;
pub mod email_ui;
pub mod ferramentas;
pub mod formato;
pub mod ia_ui;
pub mod icones;
pub mod janela;
pub mod leitura;
pub mod ligacoes_do_registro;
pub mod livro_ficticio;
pub mod lugares;
pub mod marcacao;
pub mod mensageiros;
pub mod moldura;
pub mod movimentos;
pub mod mudancas;
pub mod navegacao;
pub mod nuvens;
pub mod oficina;
pub mod opcoes_do_worker;
pub mod padroes_visiveis;
pub mod pagina;
pub mod painel;
pub mod planejamento_ficticio;
pub mod preferencias_da_janela;
pub mod previa;
mod prova_ui;
pub mod reconhecimento;
pub mod reconhecimento_ficticio;
pub mod reconhecimento_regras;
pub mod reconhecimento_regras_ui;
pub mod reconhecimento_ui;
pub mod regras;
pub mod regras_ui;
pub mod rita_barra;
pub mod rita_ui;
pub mod ronda;
pub mod roteiros;
pub mod roteiros_escritos;
pub mod rotulos;
pub mod rubricas;
pub mod sem_dono_ui;
pub mod tabela;
pub mod tema;
pub mod triagem;

pub use acoes::{ACOES, Aba, ContextoDasAcoes, DefinicaoDeAcao, Disponibilidade, IdAcao};
pub use app::{AppSbf, config_da_casca, definir_carimbo_de_versao};
pub use composta::ConsultaComposta;
pub use controle_ui::{EstadoDoControle, PedidoDoControle, PlanejamentoLigado};
pub use dinheiro::{AndamentoDoPareamento, EstacaoDoLivro, EstacaoLigada, Pareamento};
pub use dock::PainelDoDock;
pub use janela::{Janela, Ligacoes};
pub use moldura::{EstadoDaBarra, MolduraProvisoria};
pub use navegacao::{Destino, Navegacao, Pedido};
pub mod vigia_edicao;
pub use previa::Previas;
pub use ronda::{ResumoDaRonda, RondaDosVigias, RondaFicticia};
