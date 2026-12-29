//! A janela do SBF: o estado da interface (navegação, seleção, filtros, lote atual,
//! diálogos, mensagens) e as vistas que a casca põe nos seus lugares.
//!
//! Regra do quadro: as vistas só **leem** (`&dyn Consulta`, com cache) e emitem
//! [`Pedido`]s. As escritas acontecem em [`Janela::processar`], depois do desenho, com
//! `&mut dyn Comandos`; nenhuma transação atravessa um quadro (spec 06, LICOES.md).

use bancada_casca::Tom;
use std::collections::HashMap;

use egui::{Align, Context, Id, Layout, RichText, Ui};
use sbf_inventario::comando::{Acao, IdDecisao, PedidoDeDecisao};
use sbf_inventario::consulta::{Area, Celula, Contagens, Filtro, PedidoDeTabela};
use sbf_inventario::{Comandos, Consulta, Ref, Tipo};

use crate::acoes::{self, ContextoDasAcoes, IdAcao};
use crate::areas;
use crate::componentes;
use crate::dock::{self, PainelDoDock};
use crate::formato;
use crate::icones;
use crate::leitura::{Cache, Leitor};
use crate::ligacoes_do_registro::{self, LigacoesDoRegistro, PedidoDeLigacao};
use crate::navegacao::{Destino, Navegacao, Pedido};
use crate::pagina::{self, Vista};
use crate::painel::{self, EstadoDosRelatorios};
use crate::tabela;
use crate::tema;

/// O período do filtro (aba Início).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Periodo {
    CicloAtual,
    CicloAnterior,
    #[default]
    TodosOsCiclos,
    /// Do ciclo ao ciclo de [`Janela::intervalo`].
    Intervalo,
}

/// Uma mensagem curta no topo do centro (resultado da última Ação).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mensagem {
    pub texto: String,
    pub erro: bool,
}

/// O que outros crates ligam à janela (o integrador marca o que existe).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ligacoes {
    pub pdf: bool,
    pub estante: bool,
    pub cofre: bool,
    /// O planejamento (controle mensal) está ligado. O serviço em si mora em
    /// [`Janela::planejamento`] (`Ligacoes` é `Copy`, não guarda `Box`).
    pub planejamento: bool,
}

/// Um diálogo de Ação que pede dados.
#[derive(Debug, Clone, PartialEq)]
pub enum Dialogo {
    Texto {
        acao: IdAcao,
        alvos: Vec<Ref>,
        rotulo: String,
        valor: String,
    },
    DataEValor {
        alvos: Vec<Ref>,
        data: String,
        valor: String,
        erro: Option<String>,
    },
    NovoLote {
        nome: String,
    },
    /// Período › Intervalo…
    Intervalo {
        de: String,
        ate: String,
        erro: Option<String>,
    },
    /// Livro-caixa › Mudar categoria (uma movimentação).
    MudarCategoria {
        movimentacao: Ref,
        rotulo: String,
        atual: Option<String>,
        opcoes: Vec<sbf_inventario::alteracao::OpcaoDeCategoria>,
        /// O índice escolhido em `opcoes`; `None` = sem categoria.
        escolhida: Option<usize>,
    },
    /// Livro-caixa › Revogar estação (confirmação).
    RevogarEstacao {
        estacao: Ref,
        nome: String,
    },
    /// Livro-caixa › Renomear estação.
    RenomearEstacao {
        estacao: Ref,
        nome: String,
    },
    /// Caixa de entrada e edição de movimentações (fatia 3).
    Caixa(crate::caixa_ui::DialogoDaCaixa),
    /// Ferramentas › Regras de senha › Nova regra. Nunca a senha: só como montá-la.
    NovaRegra {
        fornecedor: String,
        tipo_de_documento: String,
        estrategia: String,
        /// Menor é tentada primeiro (padrão 100).
        prioridade: String,
        erro: Option<String>,
    },
}

/// Abre uma leitura nova do inventário. Roda **dentro** da thread da releitura (a leitura
/// criada fica lá, por isso não precisa ser `Send`).
pub type FabricaDeLeitura =
    std::sync::Arc<dyn Fn() -> Result<Box<dyn Consulta>, String> + Send + Sync>;

type RespostaDaReleitura = (u64, Vec<(String, crate::leitura::Resposta)>);

/// De quanto em quanto tempo, no máximo, o inventário é relido por escrita de fora.
pub const INTERVALO_DA_RELEITURA: std::time::Duration = std::time::Duration::from_secs(5);

/// O estado da releitura em segundo plano.
struct Releitura {
    fabrica: Option<FabricaDeLeitura>,
    /// O inventário mudou por fora e ainda não foi relido.
    pendente: bool,
    em_andamento: Option<std::sync::mpsc::Receiver<RespostaDaReleitura>>,
    ultimo_inicio: Option<std::time::Instant>,
    intervalo: std::time::Duration,
    /// Quantas releituras começaram (testes e medição).
    comecadas: u64,
}

impl Default for Releitura {
    fn default() -> Self {
        Self {
            fabrica: None,
            pendente: false,
            em_andamento: None,
            ultimo_inicio: None,
            intervalo: INTERVALO_DA_RELEITURA,
            comecadas: 0,
        }
    }
}

impl std::fmt::Debug for Releitura {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Releitura")
            .field("pendente", &self.pendente)
            .field("em_andamento", &self.em_andamento.is_some())
            .finish_non_exhaustive()
    }
}

/// A janela do SBF.
#[derive(Debug)]
pub struct Janela {
    pub navegacao: Navegacao,
    pub centro: Vista,
    flutuantes: HashMap<u64, Vista>,
    cache: Cache,
    /// A releitura em segundo plano do que o worker mudou no inventário.
    releitura: Releitura,
    /// O rótulo das contas de agora; a `ConsultaRotulada` do app o lê.
    pub rotulos: crate::rotulos::RotulosDasContas,
    /// A geração do Controle em que `rotulos` foi lido.
    rotulos_geracao: Option<u64>,
    pesquisa: String,
    pub periodo: Periodo,
    /// Filtro "Quem decidiu" (aba Início): `None` = todos.
    pub quem_decidiu: Option<sbf_inventario::consulta::Quem>,
    /// Filtros "Estado do achado" e "Tipo" (aba Início): `None` = todos.
    pub estado_do_achado: Option<String>,
    /// Filtro "Conexão": o id da fonte.
    pub fonte: Option<String>,
    /// Período › Intervalo…: do ciclo ao ciclo.
    pub intervalo: Option<(String, String)>,
    pub tipo_do_documento: Option<String>,
    focar_pesquisa: bool,
    relatorios: EstadoDosRelatorios,
    pub lote_atual: Option<Ref>,
    pub paineis_visiveis: Vec<PainelDoDock>,
    pub(crate) pedidos: Vec<Pedido>,
    pub dialogo: Option<Dialogo>,
    pub mensagem: Option<Mensagem>,
    decisoes_da_sessao: Vec<IdDecisao>,
    pub tema: String,
    pub ligacoes: Ligacoes,
    /// "Hoje" em `AAAA-MM-DD` (o ciclo atual sai daqui). Fixável para teste.
    pub hoje: String,
    /// O dia que a tela Ciclo considera hoje, quando difere do resto (a demonstração do
    /// ciclo tem a sua data). `None` vale [`Janela::hoje`].
    pub hoje_do_ciclo: Option<sbf_planejamento::Data>,
    /// Dentro da `bancada-casca`: a navegação é da casca, e os pedidos de navegação vão
    /// para a fila dela.
    pub na_casca: bool,
    /// No arranjo enxuto (os quatro lugares, sem o menu clássico): a casca está no Modo Foco.
    pub enxuta: bool,
    /// A Oficina: as fontes do worker e os vigias.
    pub oficina: crate::oficina::Oficina,
    /// As Ferramentas do inventário real (PDF protegido, estante, cópia, chaveiro).
    /// `None` no modo demonstração.
    pub ferramentas: Option<crate::ferramentas::Ferramentas>,
    /// A prévia do arquivo (painel, aba Arquivo, destacadas e a dica).
    pub previas: crate::previa::Previas,
    chaveiro_trancado: bool,
    visao_geral_pendente:
        Option<std::sync::mpsc::Receiver<Result<sbf_inventario::consulta::Painel, String>>>,
    /// Primeiros pedaços de áreas pedidos numa thread (no inventário real), por pedido.
    pedacos_pendentes: HashMap<String, std::sync::mpsc::Receiver<PaginaPendente>>,
    /// A estação (alterações e sincronização do livro-caixa). `None`: esta máquina ainda
    /// não é uma estação; as áreas de Dinheiro mostram o motivo.
    pub estacao: Option<crate::dinheiro::EstacaoLigada>,
    /// O pareamento da estação (login Google). `None`: a janela não sabe parear.
    pub pareamento: Option<Box<dyn crate::dinheiro::Pareamento>>,
    /// A caixa de entrada, a edição e o envio de lotes (fatia 3). `None`: a área mostra o
    /// selo da fatia e o botão Enviar fica desabilitado com o motivo.
    pub caixa: Option<crate::caixa::CaixaLigada>,
    caixa_ui: crate::caixa_ui::EstadoDaCaixa,
    /// O erro do último Confirmar de um diálogo da caixa (mostrado dentro do diálogo).
    erro_do_dialogo: Option<String>,
    /// A triagem por IA (spec 09): o serviço e o estado da tela.
    pub triagem: crate::triagem::EstadoDaTriagem,
    /// Conexões › Roteiros (spec 10, C1).
    pub roteiros: crate::roteiros::Roteiros,
    /// Conexões: Telegram, Pluggy e pastas do worker.
    pub conexoes: crate::conexoes_ui::Conexoes,
    /// A área Regras de reconhecimento (spec 13, D12). Sem catálogo ligado, mostra o motivo.
    pub regras: crate::regras_ui::Regras,
    /// Rita, a assistente de padrões (spec 15): painel do dock, destacável.
    pub rita: crate::rita_ui::RitaUi,
    /// O item que Rita recebe, guardado enquanto o foco e a área não mudam.
    rita_item: Option<(Ref, String, Option<String>, crate::rita_ui::ItemDaTela)>,
    /// A Caixa de entrada: os documentos que o reconhecimento viu chegar.
    pub caixa_de_entrada: crate::caixa_de_entrada::EstadoDaCaixaDeEntrada,
    /// A marcação verde/âmbar das listas de documentos (spec 15, D3).
    pub marcacao: crate::marcacao::Compartilhada,
    /// Análise (spec 10): Perguntar (RAG local) e Pontos de atenção.
    pub perguntar: crate::analise::EstadoDePerguntar,
    pub pontos: crate::analise::EstadoDePontos,
    /// O planejamento do controle mensal (spec 11). `None`: a área mostra o selo da fatia e
    /// a janela abre onde sempre abriu.
    pub planejamento: Option<crate::controle_ui::PlanejamentoLigado>,
    /// O Decidir aberto, por cima de tudo.
    pub decidir: Option<crate::decidir_ui::EstadoDoDecidir>,
    /// Quem coleta as fontes e guarda o resumo da última rodada dos vigias.
    ronda: Option<Box<dyn crate::ronda::RondaDosVigias>>,
    /// O último resumo lido e quando: a porta lê um arquivo, não a cada quadro.
    ronda_lida: Option<(std::time::Instant, Option<crate::ronda::ResumoDaRonda>)>,
    rodada_vista: Option<u64>,
    /// O arrastar de arquivos para a janela e o reconhecimento deles.
    pub reconhecimento: crate::reconhecimento::Reconhecimento,
    /// O que o Controle mensal guarda entre quadros.
    pub controle: crate::controle_ui::EstadoDoControle,
    /// O que a janela lembra entre aberturas (zoom e o jeito do Controle mensal).
    pub guardador: crate::preferencias_da_janela::Guardador,
    /// A cópia mais recente das preferências da casca (tema, densidade, painéis...). Começa
    /// com o que o arquivo tinha, para nunca gravar `None` por cima do guardado.
    pub casca_guardada: Option<bancada_casca::Preferencias>,
    /// Como a janela do sistema foi deixada (maximizada, tamanho, posição).
    pub estado_da_janela: crate::preferencias_da_janela::EstadoDaJanela,
    /// A largura da lateral no último quadro (ou a guardada, antes de restaurar).
    pub largura_da_lateral: Option<f32>,
    /// Os bancos do cofre que outros processos escrevem (MCP, worker): a janela relê o que
    /// mostra quando um deles muda.
    pub mudancas: crate::mudancas::Mudancas,
    /// "Concilia" e "Reconhecido pela regra" da página de cada registro aberto, com a hora
    /// da leitura (vale por alguns segundos e some quando um banco muda).
    ligacoes_dos_registros: HashMap<Ref, (std::time::Instant, Option<LigacoesDoRegistro>)>,
}

/// Quanto tempo as ligações de um registro valem antes de serem lidas de novo.
const VALIDADE_DAS_LIGACOES: std::time::Duration = std::time::Duration::from_secs(5);

type PaginaPendente = Result<sbf_inventario::consulta::PaginaDeTabela, String>;

/// No inventário real, o primeiro pedaço de uma área é lido numa thread com a própria
/// `LeitorSqlite` (algumas áreas levam segundos na primeira vez). Devolve `true` quando o
/// pedaço já está no cache e a tabela pode ser desenhada; `false` enquanto carrega.
fn pedaco_pronto(
    pendentes: &mut HashMap<String, std::sync::mpsc::Receiver<PaginaPendente>>,
    banco: Option<&std::path::Path>,
    leitor: &mut Leitor<'_>,
    pedido: &PedidoDeTabela,
) -> bool {
    use std::sync::mpsc::TryRecvError;
    if leitor.tem_pedaco(pedido) {
        return true;
    }
    let Some(banco) = banco else { return true };
    let k = crate::leitura::chave(pedido);
    if let Some(rx) = pendentes.get(&k) {
        return match rx.try_recv() {
            Ok(r) => {
                leitor.guardar_pedaco(pedido, r);
                pendentes.remove(&k);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                pendentes.remove(&k);
                true
            }
        };
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let banco = banco.to_path_buf();
    let p = pedido.clone();
    std::thread::spawn(move || {
        let r = sbf_inventario::leitor::LeitorSqlite::abrir(&banco)
            .and_then(|l| l.tabela_paginada(&p, 0, crate::leitura::PEDACO))
            .map_err(|e| e.to_string());
        let _ = tx.send(r);
    });
    pendentes.insert(k, rx);
    false
}

fn carregando(ui: &mut Ui, texto: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new());
        ui.label(texto);
    });
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
}

impl Default for Janela {
    fn default() -> Self {
        Self::nova()
    }
}

impl Janela {
    pub fn nova() -> Self {
        Self {
            navegacao: Navegacao::nova(Destino::Area(Area::VisaoGeral)),
            centro: Vista::default(),
            flutuantes: HashMap::new(),
            cache: Cache::default(),
            releitura: Releitura::default(),
            rotulos: crate::rotulos::RotulosDasContas::default(),
            rotulos_geracao: None,
            pesquisa: String::new(),
            periodo: Periodo::default(),
            quem_decidiu: None,
            estado_do_achado: None,
            fonte: None,
            intervalo: None,
            tipo_do_documento: None,
            focar_pesquisa: false,
            relatorios: EstadoDosRelatorios::default(),
            lote_atual: None,
            paineis_visiveis: vec![
                PainelDoDock::Detalhe,
                PainelDoDock::Previa,
                PainelDoDock::Historico,
            ],
            pedidos: Vec::new(),
            dialogo: None,
            mensagem: None,
            decisoes_da_sessao: Vec::new(),
            tema: tema::TEMA_PADRAO.to_owned(),
            ligacoes: Ligacoes::default(),
            hoje: hoje_em_sao_paulo(),
            hoje_do_ciclo: None,
            na_casca: false,
            enxuta: false,
            oficina: crate::oficina::Oficina::default(),
            ferramentas: None,
            previas: crate::previa::Previas::nova(),
            chaveiro_trancado: false,
            visao_geral_pendente: None,
            pedacos_pendentes: HashMap::new(),
            estacao: None,
            pareamento: None,
            caixa: None,
            caixa_ui: crate::caixa_ui::EstadoDaCaixa::default(),
            erro_do_dialogo: None,
            triagem: crate::triagem::EstadoDaTriagem::default(),
            roteiros: crate::roteiros::Roteiros::default(),
            conexoes: crate::conexoes_ui::Conexoes::default(),
            regras: crate::regras_ui::Regras::default(),
            rita: crate::rita_ui::RitaUi::default(),
            rita_item: None,
            caixa_de_entrada: crate::caixa_de_entrada::EstadoDaCaixaDeEntrada::default(),
            marcacao: crate::marcacao::Compartilhada::default(),
            perguntar: crate::analise::EstadoDePerguntar::default(),
            pontos: crate::analise::EstadoDePontos::default(),
            planejamento: None,
            decidir: None,
            ronda: None,
            ronda_lida: None,
            rodada_vista: None,
            reconhecimento: crate::reconhecimento::Reconhecimento::default(),
            controle: crate::controle_ui::EstadoDoControle::novo(
                sbf_planejamento::Data::hoje_em_sao_paulo(),
            ),
            guardador: crate::preferencias_da_janela::Guardador::default(),
            casca_guardada: None,
            estado_da_janela: crate::preferencias_da_janela::EstadoDaJanela::default(),
            largura_da_lateral: None,
            mudancas: crate::mudancas::Mudancas::default(),
            ligacoes_dos_registros: HashMap::new(),
        }
    }

    /// Quantas vezes cada leitura foi à `Consulta` em vez do cache (testes e medição).
    pub fn faltas_do_cache(&self) -> std::collections::BTreeMap<&'static str, u64> {
        self.cache.faltas()
    }

    /// Vigia os bancos do cofre (`planejamento`, `regras` e `inventario`): quando outro
    /// processo escreve num deles, a janela relê o que mostra.
    pub fn vigiar_cofre(&mut self, cofre: &std::path::Path) {
        self.mudancas
            .vigiar(crate::mudancas::Mudancas::bancos_do_cofre(cofre));
    }

    /// Relê o que depende dos bancos que mudaram por fora, preservando seleção, abas e
    /// rolagem (o egui guarda a rolagem pelo id; aqui só se esquece o que foi lido).
    fn reler_o_que_mudou(&mut self, ctx: &Context) {
        use crate::mudancas::Banco;
        // O desenho do quadro acabou: o que ele leu conta como "desenhado agora há pouco".
        self.cache.proximo_quadro();
        for banco in self.mudancas.mudaram(ctx) {
            self.ligacoes_dos_registros.clear();
            match banco {
                Banco::Planejamento => self.controle.recarregar(),
                Banco::Regras => self.regras.recarregar_de_fora(),
                Banco::Inventario => self.inventario_mudou_por_fora(),
            }
        }
        self.tocar_a_releitura(ctx);
    }

    /// Liga a releitura em segundo plano: `fabrica` abre uma leitura nova do inventário
    /// (outra conexão, para a thread). Sem ela, uma escrita de fora esvazia o cache.
    pub fn ligar_leitura_de_fundo(&mut self, fabrica: FabricaDeLeitura) {
        self.releitura.fabrica = Some(fabrica);
    }

    /// Liga a releitura em segundo plano com o banco do inventário (conexão só de leitura).
    pub fn ligar_leitura_de_fundo_do_banco(&mut self, banco: std::path::PathBuf) {
        self.ligar_leitura_de_fundo(std::sync::Arc::new(move || {
            sbf_inventario::leitor::LeitorSqlite::abrir(&banco)
                .map(|l| Box::new(l) as Box<dyn Consulta>)
                .map_err(|e| e.to_string())
        }));
    }

    /// Outro intervalo mínimo entre releituras (os testes usam um curto).
    pub fn definir_intervalo_da_releitura(&mut self, intervalo: std::time::Duration) {
        self.releitura.intervalo = intervalo;
    }

    /// Quantas releituras em segundo plano já começaram.
    pub fn releituras_comecadas(&self) -> u64 {
        self.releitura.comecadas
    }

    /// Há uma releitura rodando na thread?
    pub fn releitura_ocupada(&self) -> bool {
        self.releitura.em_andamento.is_some()
    }

    /// Há escrita de fora esperando a hora de ser relida?
    pub fn releitura_pendente(&self) -> bool {
        self.releitura.pendente
    }

    /// O worker (ou outro processo) escreveu no inventário.
    pub(crate) fn inventario_mudou_por_fora(&mut self) {
        self.caixa_de_entrada.marcar_suja();
        if self.releitura.fabrica.is_some() {
            self.releitura.pendente = true;
        } else {
            self.cache.limpar();
        }
    }

    /// Recebe o que a thread releu e, se há o que reler e já passou o intervalo, começa outra.
    /// Uma rajada de escritas vira uma releitura só por intervalo.
    fn tocar_a_releitura(&mut self, ctx: &Context) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.releitura.em_andamento {
            match rx.try_recv() {
                Ok((geracao, respostas)) => {
                    self.releitura.em_andamento = None;
                    if self.cache.aplicar(geracao, respostas) > 0 {
                        ctx.request_repaint();
                    }
                }
                Err(TryRecvError::Empty) => return,
                // A thread acabou sem resposta (o banco não abriu): tenta de novo no próximo
                // intervalo, para a tela não ficar com o dado velho.
                Err(TryRecvError::Disconnected) => {
                    self.releitura.em_andamento = None;
                    self.releitura.pendente = true;
                }
            }
        }
        if !self.releitura.pendente {
            return;
        }
        let Some(fabrica) = self.releitura.fabrica.clone() else {
            self.releitura.pendente = false;
            self.cache.limpar();
            return;
        };
        if let Some(inicio) = self.releitura.ultimo_inicio {
            let falta = self.releitura.intervalo.saturating_sub(inicio.elapsed());
            if !falta.is_zero() {
                ctx.request_repaint_after(falta);
                return;
            }
        }
        self.releitura.pendente = false;
        self.releitura.ultimo_inicio = Some(std::time::Instant::now());
        self.releitura.comecadas += 1;
        let pedido = self.cache.para_reler();
        if pedido.leituras.is_empty() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.releitura.em_andamento = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let Ok(consulta) = fabrica() else {
                drop(tx);
                ctx.request_repaint();
                return;
            };
            let respostas = pedido
                .leituras
                .into_iter()
                .map(|(chave, leitura, linhas)| (chave, leitura.ler(consulta.as_ref(), linhas)))
                .collect();
            let _ = tx.send((pedido.geracao, respostas));
            ctx.request_repaint();
        });
    }

    /// As preferências de agora: o jeito do Controle, a casca (com o zoom na escala) etc.
    pub fn preferencias_atuais(&self) -> crate::preferencias_da_janela::PreferenciasDaJanela {
        crate::preferencias_da_janela::PreferenciasDaJanela {
            zoom_antigo: None,
            controle: self.controle.preferencias(),
            casca: self.casca_guardada.clone(),
            largura_da_lateral: self.largura_da_lateral,
            janela: self.estado_da_janela,
            conexoes: crate::preferencias_da_janela::PreferenciasDeConexoes {
                aba: self.conexoes.aba_guardada().to_owned(),
            },
            padroes: self.regras.preferencias(),
            arranjo: crate::preferencias_da_janela::ARRANJO_ATUAL,
        }
    }

    /// Onde guardar as preferências: ao lado das das Ferramentas (pasta de dados do app,
    /// fora do cofre). Sem Ferramentas ligadas (demonstração, capturas), nada é guardado.
    pub fn arquivo_das_preferencias(&self) -> Option<std::path::PathBuf> {
        self.ferramentas
            .as_ref()?
            .arquivo_de_preferencias()
            .map(|a| a.with_file_name(crate::preferencias_da_janela::NOME_DO_ARQUIVO))
    }

    /// Lê o que foi guardado, restaura o Controle e devolve o zoom legado a migrar (se
    /// valer). Chame uma vez, quando o arquivo já puder ser decidido.
    pub fn restaurar_preferencias(&mut self, arquivo: Option<std::path::PathBuf>) -> Option<f32> {
        self.restaurar(arquivo).zoom_a_migrar()
    }

    /// Como `restaurar_preferencias`, mas devolve tudo o que foi lido (a casca e a largura
    /// da lateral também ficam guardadas aqui, para não serem sobrescritas por `None`).
    pub fn restaurar(
        &mut self,
        arquivo: Option<std::path::PathBuf>,
    ) -> crate::preferencias_da_janela::PreferenciasDaJanela {
        let lidas = self.guardador.ligar(arquivo);
        self.controle.aplicar_preferencias(&lidas.controle);
        // O que a casca vai mostrar, não o que estava no arquivo: a migração do arranjo muda o
        // `modo_foco` na abertura, e a casca só avisa de mudanças depois disso. Guardar o
        // `lidas.casca` cru gravaria a versão nova do arranjo com o `modo_foco` velho (foi o
        // que fez o arquivo dizer "clássico" enquanto a tela mostrava o enxuto).
        self.casca_guardada = lidas.casca_para_aplicar();
        self.largura_da_lateral = lidas.largura_valida();
        self.estado_da_janela = lidas.janela;
        self.conexoes.definir_aba(&lidas.conexoes.aba);
        self.regras.aplicar_preferencias(&lidas.padroes);
        lidas
    }

    /// Liga o planejamento (o serviço real, ou o fictício da demonstração). O Controle
    /// mensal passa a ser a primeira tela.
    pub fn ligar_planejamento(&mut self, planejamento: Box<dyn sbf_planejamento::Planejamento>) {
        self.planejamento = Some(crate::controle_ui::PlanejamentoLigado(planejamento));
        self.ligacoes.planejamento = true;
        let hoje = self.hoje_do_controle();
        self.controle = crate::controle_ui::EstadoDoControle::novo(hoje);
        self.controle.ciclo.decidir_disponivel = true;
        self.controle.ciclo.vigia_disponivel = true;
        self.controle.ciclo.coletar_disponivel = self.ronda.is_some();
        self.ronda_lida = None;
        self.rotulos_geracao = None;
        self.atualizar_rotulos();
        self.navegacao = Navegacao::nova(Destino::AreaFutura("controle"));
    }

    /// Os documentos à espera de um dono (o contador do menu).
    pub fn sem_dono(&self) -> u64 {
        crate::sem_dono_ui::quantos(&self.controle.perguntas()) as u64
    }

    /// Mantém as perguntas lidas: o menu as conta antes de alguém abrir o ciclo.
    fn ler_perguntas(&mut self) {
        let hoje = self.hoje_do_controle();
        if let Some(pl) = self.planejamento.as_ref() {
            self.controle.garantir_perguntas(pl.0.as_ref(), hoje);
        }
    }

    fn sem_dono_ui(&mut self, ui: &mut Ui) {
        use crate::sem_dono_ui::PedidoDoSemDono as P;
        if self.planejamento.is_none() {
            ui.label("Abra um inventário: os documentos sem dono aparecem aqui.");
            return;
        }
        let caixa = &self.caixa_de_entrada;
        let da_caixa = crate::sem_dono_ui::DaCaixa {
            ligada: caixa.ligada(),
            selecionada: caixa.selecionada.clone(),
            reconhecendo: caixa.reconhecendo_algum(),
            sem_padrao: caixa.contagens.sem_padrao,
            erro: caixa.erro.clone(),
        };
        for p in crate::sem_dono_ui::area(ui, &self.controle.perguntas(), &da_caixa) {
            match p {
                P::Decidir(id) => self.abrir_decidir(Some(id)),
                P::Caixa(q) => self.caixa_de_entrada.pendentes.push(q),
                P::VerTudoQueChegou => self
                    .pedidos
                    .push(Pedido::Abrir(Destino::AreaFutura("caixa"))),
                P::IrParaATriar => self
                    .pedidos
                    .push(Pedido::Abrir(Destino::Area(Area::ATriar))),
            }
        }
    }

    /// Abre o Decidir; `foco` é a pergunta por onde começar.
    pub fn abrir_decidir(&mut self, foco: Option<String>) {
        if self.planejamento.is_some() {
            self.decidir = Some(crate::decidir_ui::EstadoDoDecidir::novo(foco));
            self.controle.ciclo.decidir_aberto = true;
        }
    }

    fn decidir_ui(&mut self, ctx: &Context, consulta: &dyn Consulta) {
        let Some(mut estado) = self.decidir.take() else {
            self.controle.ciclo.decidir_aberto = false;
            return;
        };
        let hoje = self.hoje_do_controle();
        let Some(pl) = self.planejamento.as_mut() else {
            return;
        };
        let (previas, cache, pedidos) = (&mut self.previas, &mut self.cache, &mut self.pedidos);
        let mut previa = |ui: &mut Ui, sha: &str, altura: f32| {
            let alvo = crate::rubricas::ref_do_documento(sha);
            let mut leitor = Leitor::novo(consulta, cache);
            if previas.resolver(&mut leitor, &alvo).is_err() {
                return false;
            }
            previas.painel_ui(ui, &mut leitor, Some(&alvo), altura, pedidos);
            true
        };
        let saida = crate::decidir_ui::desenhar(
            ctx,
            &mut estado,
            pl.0.as_mut(),
            &mut self.controle,
            hoje,
            &mut previa,
        );
        use crate::decidir_ui::Saida;
        match saida {
            None => self.decidir = Some(estado),
            Some(saida) => {
                self.controle.ciclo.decidir_aberto = false;
                match saida {
                    Saida::Fechar => {}
                    Saida::VoltarAoCiclo => {
                        self.pedidos
                            .push(Pedido::Abrir(Destino::AreaFutura("controle")));
                    }
                    Saida::IrAProva {
                        ocorrencia,
                        ajustar,
                    } => {
                        self.controle.ciclo.ajustar_vigia =
                            ajustar.then(|| ocorrencia.recorrente.clone());
                        self.controle.ciclo.prova_aberta = true;
                        self.controle.selecionada = Some(ocorrencia);
                        self.pedidos
                            .push(Pedido::Abrir(Destino::AreaFutura("controle")));
                    }
                }
            }
        }
    }

    /// Liga quem coleta as fontes: aparece o "Coletar agora" e a frase da última rodada.
    pub fn ligar_ronda(&mut self, ronda: Box<dyn crate::ronda::RondaDosVigias>) {
        self.ronda = Some(ronda);
        self.ronda_lida = None;
        self.controle.ciclo.coletar_disponivel = true;
    }

    /// Traz o resumo novo da última rodada, se mudou (o worker grava de outro processo).
    fn atualizar_a_ronda(&mut self) {
        let Some(porta) = self.ronda.as_ref() else {
            return;
        };
        if self
            .ronda_lida
            .as_ref()
            .is_some_and(|(quando, _)| quando.elapsed() < std::time::Duration::from_secs(5))
        {
            return;
        }
        let nova = porta.ultima();
        let mudou = self.ronda_lida.as_ref().map(|(_, r)| r) != Some(&nova);
        if mudou {
            let r = &mut self.controle.ciclo.ronda;
            r.agora = false;
            r.quando = nova.as_ref().map(|n| n.quando);
            r.achados = nova.as_ref().map(|n| n.achados.clone()).unwrap_or_default();
        }
        let rodada = porta.rodada();
        self.ronda_lida = Some((std::time::Instant::now(), nova));
        // Uma rodada nova do worker: as luzes e as perguntas valem pela anterior.
        if self.rodada_vista.is_some_and(|vista| Some(vista) != rodada) {
            self.controle.recarregar();
        }
        self.rodada_vista = rodada.or(self.rodada_vista);
    }

    /// Relê o rótulo das contas quando o planejamento mudou (a geração do Controle subiu: uma
    /// escrita da janela ou do disco). O que a janela já leu com os nomes de antes é esquecido.
    fn atualizar_rotulos(&mut self) {
        let geracao = self.controle.geracao();
        if self.rotulos_geracao == Some(geracao) {
            return;
        }
        let Some(pl) = self.planejamento.as_ref() else {
            return;
        };
        if let Ok(rotulador) = pl.0.rotulador() {
            self.rotulos.definir(rotulador.clone());
            self.controle.rotulador = rotulador;
            self.cache.limpar();
        }
        self.rotulos_geracao = Some(geracao);
    }

    /// `hoje` (texto `AAAA-MM-DD`) como data; se o texto não serve, o relógio.
    pub fn hoje_como_data(&self) -> sbf_planejamento::Data {
        sbf_planejamento::Data::de_iso(&self.hoje)
            .unwrap_or_else(sbf_planejamento::Data::hoje_em_sao_paulo)
    }

    /// O hoje do planejamento.
    pub fn hoje_do_controle(&self) -> sbf_planejamento::Data {
        self.hoje_do_ciclo.unwrap_or_else(|| self.hoje_como_data())
    }

    /// O Controle mensal está no centro?
    pub fn controle_no_centro(&self) -> bool {
        self.planejamento.is_some() && *self.navegacao.atual() == Destino::AreaFutura("controle")
    }

    /// O centro dispensa o painel de detalhe: o Ciclo (tem a Prova) e o Sem dono sem linha
    /// escolhida.
    pub(crate) fn pagina_sem_painel(&self) -> bool {
        self.controle_no_centro()
            || (*self.navegacao.atual() == Destino::AreaFutura(crate::sem_dono_ui::ROTA)
                && self.foco_da_caixa_de_entrada().is_none())
    }

    /// Se uma Ação do controle vale agora; senão o motivo.
    pub fn controle_disponibilidade(
        &self,
        acao: crate::controle::AcaoDoControle,
    ) -> Result<(), String> {
        use crate::controle::AcaoDoControle as A;
        if self.planejamento.is_none() {
            return Err("O planejamento não está ligado.".into());
        }
        if !self.controle_no_centro() && !matches!(acao, A::Propostas) {
            return Err("Abra o Controle mensal.".into());
        }
        crate::controle::disponibilidade(acao, &self.controle.contexto())
    }

    /// As linhas do ciclo de agora (o mesmo que a tela Ciclo abre), com as atrasadas.
    pub(crate) fn linhas_de_agora(&self) -> Vec<crate::ciclo::LinhaDoCiclo> {
        let hoje = self.hoje_do_controle();
        let Some(pl) = &self.planejamento else {
            return Vec::new();
        };
        let periodo = crate::controle::Navegador::abertura(hoje).periodo();
        match pl
            .0
            .controle(&periodo, sbf_planejamento::Filtro::Todos, None, hoje)
        {
            Ok(c) => crate::ciclo_ui::montar_vm(pl.0.as_ref(), &c, &periodo, hoje).linhas,
            Err(_) => Vec::new(),
        }
    }

    /// Vai ao Ciclo com a ocorrência selecionada e a Prova dela.
    pub(crate) fn abrir_no_ciclo(&mut self, ctx: &Context, id: sbf_planejamento::IdOcorrencia) {
        let hoje = self.hoje_do_controle();
        self.controle.navegador = crate::controle::Navegador::abertura(hoje);
        self.controle.filtro = sbf_planejamento::Filtro::Todos;
        self.controle.busca.clear();
        self.controle.selecionada = Some(id);
        self.controle.ciclo.prova_aberta = true;
        self.controle.ciclo.rolar_para_selecao = true;
        bancada_casca::abrir(ctx, crate::lugares::ROTA_DO_CICLO);
    }

    /// Liga a caixa de entrada e a edição (a real, ou a fictícia da demonstração).
    pub fn ligar_caixa(&mut self, caixa: Box<dyn crate::caixa::Caixa>) {
        self.caixa = Some(crate::caixa::CaixaLigada(caixa));
    }

    /// Liga a estação (a real, ou o livro fictício da demonstração).
    pub fn ligar_estacao(&mut self, estacao: Box<dyn crate::dinheiro::EstacaoDoLivro>) {
        self.estacao = Some(crate::dinheiro::EstacaoLigada(estacao));
    }

    /// Esquece o que a janela guarda dos números e das tabelas: a próxima leitura vai à
    /// `Consulta` (o livro-caixa mudou depois de uma troca da estação).
    pub fn reler(&mut self) {
        self.cache.limpar();
    }

    /// Liga o pareamento (o botão "Parear esta estação" da área Sincronização).
    pub fn ligar_pareamento(&mut self, pareamento: Box<dyn crate::dinheiro::Pareamento>) {
        self.pareamento = Some(pareamento);
    }

    /// O estado da sincronização, se há estação.
    pub fn estado_da_sincronizacao(
        &self,
    ) -> Option<sbf_inventario::alteracao::EstadoDaSincronizacao> {
        self.estacao.as_ref().map(|e| e.0.estado())
    }

    /// Enfileira um pedido (a casca chama isto para os botões do Ribbon e da Paleta).
    pub fn pedir(&mut self, pedido: Pedido) {
        self.pedidos.push(pedido);
    }

    /// Enfileira uma Ação da lista única.
    pub fn executar(&mut self, id: IdAcao) {
        self.pedidos.push(Pedido::Executar(id));
    }

    /// As decisões que você tomou nesta sessão.
    pub fn decisoes_da_sessao(&self) -> &[IdDecisao] {
        &self.decisoes_da_sessao
    }

    /// A janela das Ferramentas (andamento e resultado). Quando uma tarefa termina, relê o
    /// inventário: a rodada de PDF e a aceitação de uma regra mudam o banco.
    pub fn ferramentas_ui(&mut self, ctx: &Context) {
        let Some(f) = self.ferramentas.as_mut() else {
            return;
        };
        let terminou = f.sondar(ctx);
        // Chaveiro trancado: a prévia esquece o PDF decifrado (memória e texturas).
        let trancado = f
            .chaveiro
            .as_ref()
            .is_some_and(|c| c.situacao() == sbf_chaveiro::Situacao::ArquivoTrancado);
        if trancado && !self.chaveiro_trancado {
            self.previas.esquecer_tudo();
        }
        self.chaveiro_trancado = trancado;
        f.janela_ui(ctx, &mut self.pedidos);
        f.primeira_abertura_ui(ctx);
        if terminou {
            self.atualizar();
        }
    }

    /// As conexões do inventário (para o filtro Conexão), lidas da área Coletas: `(id, nome)`.
    pub fn conexoes(&mut self, consulta: &dyn Consulta) -> Vec<(String, String)> {
        let pedido = PedidoDeTabela::Area {
            area: Area::Coletas,
            filtro: Filtro::default(),
        };
        let mut v: Vec<(String, String)> = Vec::new();
        if let Ok(c) =
            Leitor::novo(consulta, &mut self.cache).carregada(&pedido, crate::leitura::PEDACO)
        {
            for l in &c.tabela.linhas {
                for cel in &l.celulas {
                    if let sbf_inventario::consulta::Celula::Link { alvo, texto } = cel
                        && alvo.tipo == Tipo::Conexao
                        && !v.iter().any(|(id, _)| *id == alvo.chave)
                    {
                        v.push((alvo.chave.clone(), texto.clone()));
                    }
                }
            }
        }
        v
    }

    /// As primeiras `n` linhas de uma tabela, lida em pedaços (a Paleta usa).
    pub fn primeiras(
        &mut self,
        consulta: &dyn Consulta,
        pedido: &PedidoDeTabela,
        n: usize,
    ) -> Result<crate::leitura::Carregada, String> {
        Leitor::novo(consulta, &mut self.cache).carregada(pedido, n)
    }

    /// Lê a Visão geral numa thread, com uma conexão própria, para a janela abrir sem
    /// esperar (no inventário real ela leva meio segundo).
    pub fn pre_carregar_visao_geral(&mut self, banco: std::path::PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = sbf_inventario::leitor::LeitorSqlite::abrir(&banco)
                .and_then(|l| l.visao_geral())
                .map_err(|e| e.to_string());
            let _ = tx.send(r);
        });
        self.visao_geral_pendente = Some(rx);
    }

    /// Uma tabela pela leitura com cache (a Paleta usa).
    pub fn tabela(
        &mut self,
        consulta: &dyn Consulta,
        pedido: &PedidoDeTabela,
    ) -> crate::leitura::Lido<sbf_inventario::consulta::Tabela> {
        Leitor::novo(consulta, &mut self.cache).tabela(pedido)
    }

    /// O nome de um item (trilha, títulos).
    pub fn rotulo(&mut self, consulta: &dyn Consulta, alvo: &Ref) -> String {
        Leitor::novo(consulta, &mut self.cache).rotulo(alvo)
    }

    /// A casca abriu um destino no centro (clique, Voltar, Paleta…): acompanha o histórico
    /// da casca, limpa a seleção e, num lote, faz dele o lote atual.
    pub fn ao_abrir_no_centro(&mut self, destino: Destino) {
        if *self.navegacao.atual() != destino {
            self.navegacao.abrir(destino.clone());
            self.centro.selecao.limpar();
        }
        if let Destino::Item(r) = &destino
            && r.tipo == Tipo::Lote
        {
            self.lote_atual = Some(r.clone());
        }
    }

    /// O nome do lote atual, para a faixa de Lotes.
    pub fn rotulo_do_lote_atual(&mut self, consulta: &dyn Consulta) -> Option<String> {
        let lote = self.lote_atual.clone()?;
        Some(Leitor::novo(consulta, &mut self.cache).rotulo(&lote))
    }

    /// O item aberto no centro, se for uma página.
    pub fn item_aberto(&self) -> Option<&Ref> {
        match self.navegacao.atual() {
            Destino::Item(r) => Some(r),
            _ => None,
        }
    }

    /// O item que o dock mostra: a última linha clicada, ou a página aberta.
    pub fn foco(&self) -> Option<Ref> {
        // No Controle mensal, o painel Prévia mostra o documento aberto no detalhe.
        if self.controle_no_centro() {
            return self
                .controle
                .documento_em_previa
                .as_deref()
                .map(crate::rubricas::ref_do_documento);
        }
        // Uma linha da Caixa de entrada escolhida: o dock mostra o arquivo dela.
        if let Some(r) = self.foco_da_caixa_de_entrada() {
            return Some(r);
        }
        self.centro
            .selecao
            .foco
            .clone()
            .or_else(|| self.item_aberto().cloned())
    }

    /// A seleção que as Ações usam: a da tabela ou, sem ela, o item aberto.
    pub fn selecao(&self) -> Vec<Ref> {
        if self.centro.selecao.itens.is_empty() {
            self.item_aberto().cloned().into_iter().collect()
        } else {
            self.centro.selecao.itens.clone()
        }
    }

    /// O contexto para habilitar as Ações (Ribbon, Paleta, faixa provisória).
    pub fn contexto_das_acoes(&self) -> ContextoDasAcoes {
        ContextoDasAcoes {
            selecao: self.selecao(),
            lote_atual: self.lote_atual.clone(),
            pode_voltar: self.navegacao.pode_voltar(),
            pode_avancar: self.navegacao.pode_avancar(),
            item_aberto: self.item_aberto().cloned(),
            pdf_ligado: self.ligacoes.pdf || self.ferramentas.is_some(),
            estante_ligada: self.ligacoes.estante || self.ferramentas.is_some(),
            cofre_aberto: self.ligacoes.cofre || self.ferramentas.is_some(),
            destino_da_estante: self
                .ferramentas
                .as_ref()
                .is_some_and(|f| f.tem_destino_da_estante()),
            destino_da_copia: self
                .ferramentas
                .as_ref()
                .is_some_and(|f| !f.destino_da_copia.trim().is_empty()),
            ferramenta_ocupada: self.ferramentas.as_ref().is_some_and(|f| f.ocupada()),
            estacao_ligada: self.estacao.is_some(),
            estacao_revogada: self.estacao.as_ref().is_some_and(|e| {
                e.0.estado().rede == sbf_inventario::alteracao::EstadoDaRede::EstacaoRevogada
            }),
            alteracao_recusada: self.alteracao_recusada_selecionada().is_some(),
            estacao_ativa: self.estacao_ativa_selecionada().is_some(),
            nas_sugestoes: matches!(
                self.navegacao.atual(),
                Destino::Area(Area::SugestoesDeConciliacao)
            ),
            edicao_ligada: self.caixa.is_some(),
            envio_do_lote: match (&self.caixa, &self.lote_atual) {
                (None, _) => acoes::EnvioNoContexto::NaoLigado,
                (Some(_), None) => {
                    acoes::EnvioNoContexto::Indisponivel("Escolha um lote".to_owned())
                }
                (Some(c), Some(l)) => match c.0.envio_do_lote(l) {
                    crate::caixa::EnvioDoLote::Pronto { .. }
                    | crate::caixa::EnvioDoLote::Falhou { .. } => acoes::EnvioNoContexto::Pronto,
                    crate::caixa::EnvioDoLote::Indisponivel(m) => {
                        acoes::EnvioNoContexto::Indisponivel(m)
                    }
                    crate::caixa::EnvioDoLote::Enviando(_) => {
                        acoes::EnvioNoContexto::Indisponivel("O envio está em andamento".to_owned())
                    }
                    crate::caixa::EnvioDoLote::Enviado { .. } => {
                        acoes::EnvioNoContexto::Indisponivel("O lote já foi enviado".to_owned())
                    }
                },
            },
        }
    }

    /// A alteração recusada selecionada (ou aberta), se houver.
    fn alteracao_recusada_selecionada(&self) -> Option<String> {
        let sel = self.selecao();
        let [r] = sel.as_slice() else { return None };
        if r.tipo != Tipo::Alteracao {
            return None;
        }
        let est = self.estacao.as_ref()?;
        let a = est.0.alteracao(&r.chave).ok().flatten()?;
        (a.estado == sbf_inventario::alteracao::EstadoDaAlteracao::Recusada).then_some(a.id)
    }

    /// A estação ativa selecionada (ou aberta), com o nome.
    fn estacao_ativa_selecionada(&self) -> Option<(Ref, String)> {
        let sel = self.selecao();
        let [r] = sel.as_slice() else { return None };
        if r.tipo != Tipo::Estacao {
            return None;
        }
        let est = self.estacao.as_ref()?;
        est.0
            .estacoes()
            .ok()?
            .into_iter()
            .find(|e| &e.alvo == r && e.credencial == sbf_inventario::alteracao::Credencial::Ativa)
            .map(|e| (e.alvo, e.nome))
    }

    /// O ciclo atual (`AAAA-MM`), pelo dia de corte 20.
    pub fn ciclo_atual(&self) -> String {
        ciclo_de(&self.hoje)
    }

    /// O filtro da aba Início, montado da pesquisa e do período.
    pub fn filtro(&self) -> Filtro {
        let atual = self.ciclo_atual();
        let ciclos = match self.periodo {
            Periodo::TodosOsCiclos => None,
            Periodo::CicloAtual => Some((atual.clone(), atual)),
            Periodo::CicloAnterior => {
                let a = ciclo_anterior(&atual);
                Some((a.clone(), a))
            }
            Periodo::Intervalo => self.intervalo.clone(),
        };
        Filtro {
            texto: Some(self.pesquisa.trim().to_owned()).filter(|t| !t.is_empty()),
            ciclos,
            quem_decidiu: self.quem_decidiu.clone(),
            estados: self.estado_do_achado.iter().cloned().collect(),
            fontes: self.fonte.iter().cloned().collect(),
            tipos: self.tipo_do_documento.iter().cloned().collect(),
            // O rótulo das contas expande a pesquisa na `ConsultaRotulada`, não aqui.
            contas_do_texto: Vec::new(),
        }
    }

    /// Esquece as leituras: a próxima vez vai à `Consulta` (Atualizar, ou depois de
    /// algo que os outros crates mudaram no banco).
    pub fn atualizar(&mut self) {
        self.cache.limpar();
        self.previas.limpar();
    }

    /// As prévias destacadas em janela própria e a dica com a miniatura. Uma vez por quadro,
    /// depois do centro.
    pub fn previas_ui(&mut self, ctx: &Context, consulta: &dyn Consulta) {
        let mut leitor = Leitor::novo(consulta, &mut self.cache);
        self.previas.janelas_ui(ctx, &mut leitor, &mut self.pedidos);
    }

    /// As contagens da barra de status.
    pub fn contagens(&mut self, consulta: &dyn Consulta) -> Option<Contagens> {
        Leitor::novo(consulta, &mut self.cache)
            .contagens()
            .ok()
            .map(|c| *c)
    }

    /// "Seu Bolso Feliz — Energia Exemplo".
    pub fn titulo(&mut self, consulta: &dyn Consulta) -> String {
        let atual = self.navegacao.atual().clone();
        let nome = match &atual {
            Destino::Item(r) => Leitor::novo(consulta, &mut self.cache).rotulo(r),
            outro => areas::rotulo_do_destino(outro),
        };
        format!("Seu Bolso Feliz — {nome}")
    }

    // ------------------------------------------------------------------ vistas

    /// A mensagem da última Ação, no topo da página.
    pub fn mensagem_ui(&mut self, ui: &mut Ui) {
        if let Some(m) = &self.mensagem {
            let (tom, icone) = if m.erro {
                (Tom::Perigo, "error")
            } else {
                (Tom::Sucesso, "check_circle")
            };
            componentes::aviso(ui, icone, &m.texto, tom);
        }
        ui.add_space(4.0);
    }

    /// Desenha um destino: a área, a página do item ou a lista de um total. `vista` é a de
    /// um painel flutuante; `None` é o centro (cuja seleção as Ações usam).
    pub fn desenhar_destino(
        &mut self,
        ui: &mut Ui,
        consulta: &dyn Consulta,
        destino: &Destino,
        vista: Option<&mut Vista>,
    ) {
        if let Some(c) = self.caixa.as_mut()
            && c.0.tique()
        {
            self.cache.limpar();
        }
        self.sondar_triagem(ui.ctx());
        self.sincronizar_marcacao(ui.ctx());
        self.atualizar_a_ronda();
        self.ler_perguntas();
        match vista {
            Some(v) => self.desenhar_destino_em(ui, consulta, destino, v),
            None => {
                let mut centro = std::mem::take(&mut self.centro);
                self.desenhar_destino_em(ui, consulta, destino, &mut centro);
                self.centro = centro;
            }
        }
    }

    /// Liga a marcação ao catálogo de padrões (o mesmo da área Regras) e a publica no
    /// contexto, para as tabelas a acharem. Barato: roda a cada quadro.
    fn sincronizar_marcacao(&mut self, ctx: &egui::Context) {
        if let Ok(mut m) = self.marcacao.lock() {
            m.definir_fonte(self.regras.fonte());
        }
        crate::marcacao::publicar(ctx, &self.marcacao);
    }

    fn desenhar_destino_em(
        &mut self,
        ui: &mut Ui,
        consulta: &dyn Consulta,
        destino: &Destino,
        vista: &mut Vista,
    ) {
        let p = tema::paleta(ui.ctx());
        let filtro = self.filtro();
        let ligacoes = match destino {
            Destino::Item(r) => self.ligacoes_do_registro(consulta, r),
            _ => None,
        };
        let banco = self.ferramentas.as_ref().map(|f| f.banco.clone());
        self.atualizar_a_ronda();
        let descricao_do_filtro_atual = descricao_do_filtro(&filtro, &self.ciclo_atual());
        let hoje = self.hoje.clone();
        let estacao: Option<&dyn crate::dinheiro::EstacaoDoLivro> =
            self.estacao.as_ref().map(|e| e.0.as_ref());
        let sinc = estacao.map(|e| e.estado());
        let caixa: Option<&dyn crate::caixa::FonteDaCaixa> = self
            .caixa
            .as_ref()
            .map(|c| &*c.0 as &dyn crate::caixa::FonteDaCaixa);
        let contexto_da_pagina = pagina::ContextoDaPagina {
            estacao,
            caixa,
            hoje: &hoje,
            ligacoes: ligacoes.as_ref(),
        };
        let mut leitor = Leitor::novo(consulta, &mut self.cache);
        let pedidos = &mut self.pedidos;
        let previas = &mut self.previas;
        let pendentes = &mut self.pedacos_pendentes;
        match destino {
            Destino::Area(Area::TriagemPorIa) => {
                cabecalho_da_area(
                    ui,
                    Area::TriagemPorIa,
                    None,
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                crate::triagem::area(ui, &mut self.triagem, pedidos);
            }
            Destino::Area(Area::Sincronizacao) => {
                cabecalho_da_area(
                    ui,
                    Area::Sincronizacao,
                    None,
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                crate::dinheiro::area_sincronizacao(
                    ui,
                    estacao,
                    self.pareamento.as_deref(),
                    caixa,
                    &hoje,
                    vista,
                    pedidos,
                );
            }
            Destino::Area(area) if area.e_do_livro_caixa() => {
                let pesquisa = if *area == Area::Hoje {
                    None
                } else {
                    Some(&mut self.pesquisa)
                };
                cabecalho_da_area(
                    ui,
                    *area,
                    pesquisa,
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                crate::dinheiro::faixa_da_estacao(ui, sinc.as_ref(), &hoje);
                if let Some(c) = caixa {
                    crate::caixa_ui::faixa_de_pendentes(ui, c, pedidos);
                }
                let hora_da_copia = crate::dinheiro::hora_da_copia(sinc.as_ref(), &hoje);
                let painel = match leitor.painel_da_area(*area, &filtro) {
                    Ok(painel) => painel,
                    Err(e) => {
                        crate::dinheiro::motivo_ou_erro(ui, &e);
                        return;
                    }
                };
                crate::dinheiro::indicadores(ui, &painel, hora_da_copia.as_deref(), pedidos);
                let pedido = PedidoDeTabela::Area {
                    area: *area,
                    filtro,
                };
                let chave = format!("area:{area:?}");
                if *area == Area::Hoje {
                    egui::ScrollArea::vertical()
                        .id_salt("hoje")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            crate::dinheiro::secoes(ui, &painel, *area, vista, pedidos)
                        });
                } else if painel.secoes.is_empty() {
                    if let Err(e) = pagina::tabela_em_pedacos(
                        ui,
                        &mut leitor,
                        &pedido,
                        &chave,
                        vista,
                        pedidos,
                        None,
                        true,
                    ) {
                        crate::dinheiro::motivo_ou_erro(ui, &e);
                    }
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(("dinheiro", *area as u8))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let n = leitor.carregada(&pedido, 0).map(|c| c.total).unwrap_or(0);
                            let altura = tabela::altura_para(ui, n, 340.0);
                            if let Err(e) = pagina::tabela_em_pedacos(
                                ui,
                                &mut leitor,
                                &pedido,
                                &chave,
                                vista,
                                pedidos,
                                Some(altura),
                                true,
                            ) {
                                crate::dinheiro::motivo_ou_erro(ui, &e);
                            }
                            crate::dinheiro::secoes(ui, &painel, *area, vista, pedidos);
                        });
                }
            }
            Destino::Area(Area::VisaoGeral) => {
                cabecalho_da_area(
                    ui,
                    Area::VisaoGeral,
                    None,
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                if let Some(rx) = &self.visao_geral_pendente {
                    match rx.try_recv() {
                        Ok(r) => {
                            leitor.guardar_visao_geral(r);
                            self.visao_geral_pendente = None;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            // As contagens da barra chegam em milissegundos: mostra antes.
                            if let Ok(c) = leitor.contagens() {
                                ui.label(format!(
                                    "{} achados · {} documentos · {} em dúvida · {} a triar",
                                    formato::inteiro(c.achados),
                                    formato::inteiro(c.documentos),
                                    formato::inteiro(c.em_duvida),
                                    formato::inteiro(c.a_triar)
                                ));
                            }
                            carregando(ui, "Carregando a Visão geral…");
                            return;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            self.visao_geral_pendente = None;
                        }
                    }
                }
                painel::visao_geral(ui, &mut leitor, vista, pedidos);
            }
            Destino::Area(Area::Relatorios) => {
                cabecalho_da_area(
                    ui,
                    Area::Relatorios,
                    None,
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                painel::relatorios(
                    ui,
                    &mut leitor,
                    &mut self.relatorios,
                    &filtro,
                    vista,
                    pedidos,
                    estacao.is_some(),
                );
            }
            Destino::Area(area) => {
                cabecalho_da_area(
                    ui,
                    *area,
                    Some(&mut self.pesquisa),
                    &mut self.periodo,
                    &mut self.focar_pesquisa,
                );
                if *area == Area::ATriar {
                    crate::caixa_de_entrada_ui::secao_sem_padrao(ui, &mut self.caixa_de_entrada);
                }
                if *area == Area::Lotes {
                    faixa_do_lote(ui, &mut leitor, self.lote_atual.as_ref(), caixa, pedidos);
                }
                if let Some(outra) = areas::area_complementar(*area) {
                    let pedido = PedidoDeTabela::Area {
                        area: outra,
                        filtro: filtro.clone(),
                    };
                    componentes::rotulo_de_secao(ui, areas::rotulo_da_area(outra));
                    let chave = format!("area:{outra:?}");
                    let pronto = pedaco_pronto(pendentes, banco.as_deref(), &mut leitor, &pedido);
                    let n = if pronto {
                        leitor.carregada(&pedido, 0).map(|c| c.total).unwrap_or(0)
                    } else {
                        0
                    };
                    let altura = tabela::altura_para(ui, n, 220.0);
                    if let Err(e) = pagina::tabela_em_pedacos(
                        ui,
                        &mut leitor,
                        &pedido,
                        &chave,
                        vista,
                        pedidos,
                        Some(altura),
                        false,
                    ) {
                        componentes::aviso(ui, "error", &e, Tom::Perigo);
                    }
                    ui.add_space(6.0);
                    componentes::rotulo_de_secao(ui, areas::rotulo_da_area(*area));
                }
                let pedido = PedidoDeTabela::Area {
                    area: *area,
                    filtro,
                };
                if !pedaco_pronto(pendentes, banco.as_deref(), &mut leitor, &pedido) {
                    carregando(ui, "carregando…");
                    return;
                }
                match leitor.carregada(&pedido, 0) {
                    Ok(c) => {
                        ui.horizontal(|ui| {
                            let n = c.total;
                            let sel = vista.selecao.itens.len();
                            let mut texto = format!("{} {}", formato::inteiro(n as i64), if n == 1 { "linha" } else { "linhas" });
                            if sel > 0 {
                                texto.push_str(&format!(" · {sel} selecionada{}", if sel == 1 { "" } else { "s" }));
                            }
                            ui.label(RichText::new(&descricao_do_filtro_atual).size(12.0).color(p.tinta_suave));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(texto).size(12.0).color(p.tinta_suave))
                                    .on_hover_text("Clique seleciona, Ctrl+clique soma à seleção, Shift+clique seleciona o intervalo, duplo clique abre, ↑/↓ movem.");
                            });
                        });
                        let chave = format!("area:{area:?}");
                        if let Err(e) = pagina::tabela_em_pedacos(
                            ui,
                            &mut leitor,
                            &pedido,
                            &chave,
                            vista,
                            pedidos,
                            None,
                            true,
                        ) {
                            componentes::aviso(ui, "error", &e, Tom::Perigo);
                        }
                    }
                    Err(e) => componentes::aviso(ui, "error", &e, Tom::Perigo),
                }
            }
            Destino::AreaFutura(crate::sem_dono_ui::ROTA) => self.sem_dono_ui(ui),
            // A Caixa de entrada do reconhecimento local; os rascunhos do servidor (spec 08)
            // só aparecem quando ela não está ligada.
            Destino::AreaFutura("caixa") if self.caixa_de_entrada.ligada() => {
                crate::caixa_de_entrada_ui::area(ui, &mut self.caixa_de_entrada);
            }
            Destino::AreaFutura("caixa") if caixa.is_some() => {
                if let Some(c) = caixa {
                    crate::caixa_ui::area(
                        ui,
                        c,
                        &mut self.caixa_ui,
                        previas,
                        &mut leitor,
                        &hoje,
                        pedidos,
                    );
                }
            }
            Destino::AreaFutura("controle") if self.planejamento.is_some() => {
                let hoje = self.hoje_do_ciclo.unwrap_or_else(|| {
                    sbf_planejamento::Data::de_iso(&hoje)
                        .unwrap_or_else(sbf_planejamento::Data::hoje_em_sao_paulo)
                });
                if let Some(pl) = self.planejamento.as_ref() {
                    crate::ciclo_ui::area(ui, pl.0.as_ref(), &mut self.controle, hoje, pedidos);
                }
            }
            Destino::AreaFutura(crate::contas_ui::ROTA) if self.planejamento.is_some() => {
                if let Some(pl) = self.planejamento.as_ref() {
                    crate::contas_ui::area(ui, pl.0.as_ref(), &mut self.controle, pedidos);
                }
            }
            Destino::AreaFutura(crate::lugares::ROTA_DA_OFICINA) => self.oficina_ui(ui),
            Destino::AreaFutura("roteiros") => self.roteiros.area(ui),
            Destino::AreaFutura("conexoes") => self.conexoes.area(ui),
            Destino::AreaFutura(crate::regras_ui::ROTA) => {
                let documento = self.documento_de_referencia_dos_padroes();
                self.regras.definir_documento(documento);
                self.regras.area(ui);
            }
            Destino::AreaFutura("perguntar") => {
                crate::analise::perguntar(ui, &mut self.perguntar, pedidos);
            }
            Destino::AreaFutura("pontos") => {
                crate::analise::pontos(ui, &mut self.pontos, pedidos);
            }
            Destino::AreaFutura(id) => {
                if let Some(a) = areas::area_futura(id) {
                    componentes::fatia_futura(ui, a.icone, a.rotulo, a.fatia, a.motivo);
                }
            }
            Destino::Item(r) => {
                egui::ScrollArea::vertical()
                    .id_salt("pagina")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        pagina::desenhar(
                            ui,
                            &mut leitor,
                            previas,
                            r,
                            vista,
                            pedidos,
                            contexto_da_pagina,
                        )
                    });
            }
            Destino::Total { titulo, pedido } => {
                pagina::desenhar_total(ui, &mut leitor, titulo, pedido, vista, pedidos);
            }
        }
    }

    /// Um painel do dock.
    pub fn dock_ui(&mut self, ui: &mut Ui, consulta: &dyn Consulta, painel: PainelDoDock) {
        // No Controle mensal, o Detalhe é o da linha escolhida na grade.
        if painel == PainelDoDock::Detalhe && self.controle_no_centro() {
            let hoje = self.hoje_do_controle();
            if let Some(pl) = self.planejamento.as_ref() {
                crate::controle_ui::detalhe_no_dock(
                    ui,
                    pl.0.as_ref(),
                    &mut self.controle,
                    hoje,
                    &mut self.pedidos,
                );
            }
            return;
        }
        if painel == PainelDoDock::Reconhecimento {
            self.reconhecimento_ui(ui);
            return;
        }
        if painel == PainelDoDock::Rita {
            self.rita_do_dock_ui(ui, consulta);
            return;
        }
        let foco = self.foco();
        let mut leitor = Leitor::novo(consulta, &mut self.cache);
        if painel == PainelDoDock::Previa {
            let altura = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("dock-previa")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Clicar na miniatura abre a página do item na aba Arquivo.
                    if let Some(achado) = self.previas.painel_ui(
                        ui,
                        &mut leitor,
                        foco.as_ref(),
                        altura,
                        &mut self.pedidos,
                    ) {
                        let destino_ref = foco
                            .clone()
                            .filter(|f| {
                                pagina::abas_de(f.tipo)
                                    .iter()
                                    .any(|a| a.conteudo == pagina::ConteudoDaAba::Arquivo)
                            })
                            .unwrap_or(achado);
                        if let Some(i) = pagina::abas_de(destino_ref.tipo)
                            .iter()
                            .position(|a| a.conteudo == pagina::ConteudoDaAba::Arquivo)
                        {
                            self.centro.abas.insert(destino_ref.clone(), i);
                        }
                        crate::navegacao::pedir_abrir(
                            ui.ctx(),
                            &mut self.pedidos,
                            Destino::Item(destino_ref),
                            false,
                        );
                    }
                });
            return;
        }
        dock::desenhar(
            ui,
            painel,
            &mut leitor,
            foco.as_ref(),
            &self.decisoes_da_sessao,
            &mut self.pedidos,
        );
    }

    /// O item que Rita recebe: o documento (ou registro) em foco, com o texto guardado, a área
    /// e os itens selecionados como lista. Guardado até o foco ou a área mudarem (nada de
    /// consulta ao banco a cada quadro).
    fn item_da_rita(&mut self, consulta: &dyn Consulta) -> Option<crate::rita_ui::ItemDaTela> {
        let cofre = self.rita.cofre()?;
        let foco = self.foco()?;
        let area = areas::rotulo_do_destino(self.navegacao.atual());
        // O filtro ativo da área (período, estado, tipo, conexão, pesquisa): vai a Rita em
        // palavras. A lista visível em si não é lida (só a seleção vira títulos): ver a spec 15, D8.
        let filtro = filtro_para_rita(&self.filtro(), &self.ciclo_atual());
        if let Some((r, a, f, item)) = &self.rita_item
            && *r == foco
            && *a == area
            && *f == filtro
        {
            return Some(item.clone());
        }
        let titulos: Vec<sbf_rita::TituloDaLista> = self
            .centro
            .selecao
            .itens
            .iter()
            .filter(|r| **r != foco)
            .take(30)
            .map(|r| sbf_rita::TituloDaLista {
                id: r.chave.clone(),
                titulo: Leitor::novo(consulta, &mut self.cache).rotulo(r),
            })
            .collect();
        let mut leitor = Leitor::novo(consulta, &mut self.cache);
        let rotulo = leitor.rotulo(&foco);
        let entrada = match foco.tipo {
            Tipo::Achado | Tipo::Documento => {
                let texto = leitor.texto(&foco).ok().and_then(|t| (*t).clone());
                let (nome, mime) =
                    sbf_rita::cofre::nome_e_mime(&cofre, &foco.chave).unwrap_or_default();
                let mut e = sbf_rita::entrada_de_documento(
                    &foco.chave,
                    nome.as_deref().or(Some(rotulo.as_str())),
                    mime.as_deref(),
                    texto.as_deref(),
                );
                e.momento = sbf_rita::cofre::momento_do_documento(&cofre, &foco.chave);
                e
            }
            Tipo::Registro => sbf_rita::entrada_de_registro(&foco.chave, &rotulo),
            _ => return None,
        };
        let item = crate::rita_ui::ItemDaTela {
            chave: foco.to_string(),
            rotulo,
            tela: sbf_rita::DadosDaTela {
                cofre,
                item: entrada,
                area: area.clone(),
                filtro: filtro.clone(),
                titulos,
            },
        };
        self.rita_item = Some((foco, area, filtro, item.clone()));
        Some(item)
    }

    /// O painel Rita no dock.
    fn rita_do_dock_ui(&mut self, ui: &mut Ui, consulta: &dyn Consulta) {
        if self.rita.flutuante {
            ui.add_space(6.0);
            ui.label("Rita está numa janela flutuante.");
            if ui.button("Trazer de volta para o painel").clicked() {
                self.rita.flutuante = false;
            }
            return;
        }
        let item = self.item_da_rita(consulta);
        let acoes = self.rita.desenhar(ui, item.as_ref());
        self.processar_acoes_da_rita(ui.ctx(), acoes);
    }

    /// Rita destacada numa janela flutuante (acompanha a seleção igual ao painel).
    pub fn rita_flutuante_ui(&mut self, ctx: &Context, consulta: &dyn Consulta) {
        if !self.rita.flutuante {
            return;
        }
        let item = self.item_da_rita(consulta);
        let mut acoes = Vec::new();
        let mut aberta = true;
        let p = tema::paleta(ctx);
        egui::Window::new(RichText::new("Rita").strong())
            .id(Id::new("rita-flutuante"))
            .open(&mut aberta)
            .default_size([440.0, 580.0])
            .resizable(true)
            .collapsible(true)
            .frame(egui::Frame::window(&ctx.global_style()).fill(p.superficie_1))
            .show(ctx, |ui| {
                acoes = self.rita.desenhar(ui, item.as_ref());
            });
        if !aberta {
            self.rita.flutuante = false;
        }
        self.processar_acoes_da_rita(ctx, acoes);
    }

    /// O que o painel Rita pediu: ativar (como usuário, pelo caminho da área Padrões) ou abrir
    /// a regra no editor. Depois de uma gravação de Rita, a lista de padrões se relê.
    fn processar_acoes_da_rita(&mut self, ctx: &Context, acoes: Vec<crate::rita_ui::AcaoDeRita>) {
        use crate::rita_ui::AcaoDeRita;
        if self.rita.tomar_gravou() {
            self.regras.recarregar_de_fora();
        }
        for a in acoes {
            match a {
                AcaoDeRita::Ativar { regra, versao } => {
                    let r = match self.regras.fonte() {
                        Some(f) => f.ativar(&regra, versao),
                        None => Err("O catálogo de padrões não está ligado.".to_owned()),
                    };
                    if r.is_ok() {
                        self.regras.recarregar_de_fora();
                    }
                    self.rita.ativacao_feita(&regra, versao, r);
                }
                AcaoDeRita::AbrirNoEditor { regra } => {
                    self.ligacao(
                        ctx,
                        PedidoDeLigacao::Regra {
                            regra,
                            flutuante: false,
                        },
                    );
                }
            }
        }
    }

    /// Os painéis flutuantes (Ctrl+clique), como janelas egui dentro da janela.
    pub fn flutuantes_ui(&mut self, ctx: &Context, consulta: &dyn Consulta) {
        let p = tema::paleta(ctx);
        let lista: Vec<_> = self.navegacao.flutuantes().to_vec();
        let hoje = self.hoje.clone();
        for f in lista {
            let ligacoes = match &f.destino {
                Destino::Item(r) => self.ligacoes_do_registro(consulta, r),
                _ => None,
            };
            let contexto_da_pagina = pagina::ContextoDaPagina {
                estacao: self.estacao.as_ref().map(|e| e.0.as_ref()),
                caixa: self
                    .caixa
                    .as_ref()
                    .map(|c| &*c.0 as &dyn crate::caixa::FonteDaCaixa),
                hoje: &hoje,
                ligacoes: ligacoes.as_ref(),
            };
            let mut leitor = Leitor::novo(consulta, &mut self.cache);
            let titulo = match &f.destino {
                Destino::Item(r) => format!("{} · {}", r.tipo.singular(), leitor.rotulo(r)),
                outro => areas::rotulo_do_destino(outro),
            };
            let mut aberto = true;
            let vista = self.flutuantes.entry(f.id).or_default();
            let pedidos = &mut self.pedidos;
            let previas = &mut self.previas;
            egui::Window::new(RichText::new(titulo).strong())
                .id(Id::new(("flutuante", f.id)))
                .open(&mut aberto)
                .default_size([560.0, 460.0])
                .resizable(true)
                .collapsible(true)
                .frame(egui::Frame::window(&ctx.global_style()).fill(p.superficie_1))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| match &f.destino {
                            Destino::Item(r) => pagina::desenhar(
                                ui,
                                &mut leitor,
                                previas,
                                r,
                                vista,
                                pedidos,
                                contexto_da_pagina,
                            ),
                            Destino::Total { titulo, pedido } => pagina::desenhar_total(
                                ui,
                                &mut leitor,
                                titulo,
                                pedido,
                                vista,
                                pedidos,
                            ),
                            Destino::Area(a) => {
                                let pedido = PedidoDeTabela::Area {
                                    area: *a,
                                    filtro: Filtro::default(),
                                };
                                if let Ok(t) = leitor.tabela(&pedido) {
                                    let mut estado = tabela::EstadoDaTabela::default();
                                    tabela::desenhar(
                                        ui,
                                        ("flutuante-area", f.id),
                                        &t,
                                        &mut estado,
                                        &mut vista.selecao,
                                        pedidos,
                                        Some(380.0),
                                    );
                                }
                            }
                            Destino::AreaFutura(id) => {
                                if let Some(a) = areas::area_futura(id) {
                                    componentes::fatia_futura(
                                        ui, a.icone, a.rotulo, a.fatia, a.motivo,
                                    );
                                }
                            }
                        });
                });
            if !aberto {
                self.pedidos.push(Pedido::FecharFlutuante(f.id));
            }
        }
    }

    /// Os diálogos das Ações que pedem dados (corrigir, rejeitar, sinalizar, novo lote).
    pub fn dialogos_ui(&mut self, ctx: &Context, consulta: &dyn Consulta) {
        // Antes dos diálogos: o que abrir por cima do Decidir fica por cima.
        self.decidir_ui(ctx, consulta);
        if let Some(pl) = self.planejamento.as_ref() {
            let hoje = self.hoje_do_controle();
            crate::controle_ui::desenhar_dialogo(
                ctx,
                pl.0.as_ref(),
                &mut self.controle,
                hoje,
                &mut self.pedidos,
                consulta,
            );
        }
        let Some(mut dialogo) = self.dialogo.take() else {
            return;
        };
        let mut fechar = false;
        let mut confirmar = false;
        let resposta = egui::Modal::new(Id::new("sbf-dialogo")).show(ctx, |ui| {
            ui.set_width(380.0);
            match &mut dialogo {
                Dialogo::Texto {
                    acao,
                    alvos,
                    rotulo,
                    valor,
                } => {
                    let def = acoes::definicao(*acao);
                    componentes::titulo(ui, def.rotulo, 17.0);
                    ui.label(format!(
                        "{} {}",
                        alvos.len(),
                        if alvos.len() == 1 { "item" } else { "itens" }
                    ));
                    ui.add_space(6.0);
                    ui.label(rotulo.as_str());
                    let r = ui.add(egui::TextEdit::singleline(valor).desired_width(f32::INFINITY));
                    r.request_focus();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        confirmar = true;
                    }
                }
                Dialogo::DataEValor {
                    alvos,
                    data,
                    valor,
                    erro,
                } => {
                    componentes::titulo(ui, "Corrigir data e valor", 17.0);
                    ui.label(format!(
                        "{} achado. O ciclo é recalculado pela data.",
                        alvos.len()
                    ));
                    ui.add_space(6.0);
                    ui.label("Data (dd/mm/aaaa), vazio para não mudar");
                    ui.add(egui::TextEdit::singleline(data).desired_width(f32::INFINITY));
                    ui.label("Valor em reais (ex.: -312,44), vazio para não mudar");
                    ui.add(egui::TextEdit::singleline(valor).desired_width(f32::INFINITY));
                    if let Some(e) = erro {
                        ui.colored_label(tema::paleta(ui.ctx()).perigo, e.as_str());
                    }
                }
                Dialogo::Intervalo { de, ate, erro } => {
                    componentes::titulo(ui, "Período: intervalo de ciclos", 17.0);
                    ui.label("Do ciclo (AAAA-MM)");
                    ui.add(egui::TextEdit::singleline(de).desired_width(f32::INFINITY));
                    ui.label("Até o ciclo (AAAA-MM), inclusive");
                    ui.add(egui::TextEdit::singleline(ate).desired_width(f32::INFINITY));
                    if let Some(e) = erro {
                        ui.colored_label(tema::paleta(ui.ctx()).perigo, e.as_str());
                    }
                }
                Dialogo::NovaRegra {
                    fornecedor,
                    tipo_de_documento,
                    estrategia,
                    prioridade,
                    erro,
                } => {
                    componentes::titulo(ui, "Nova regra de senha", 17.0);
                    ui.label(
                        RichText::new("A regra diz só como montar a senha. A senha mesmo fica no chaveiro.")
                            .size(12.0)
                            .color(tema::paleta(ui.ctx()).tinta_suave),
                    );
                    ui.label("Fornecedor (como aparece nos registros)");
                    ui.add(egui::TextEdit::singleline(fornecedor).desired_width(f32::INFINITY));
                    ui.label("Tipo de documento (ex.: fatura, boleto, extrato; * para todos)");
                    ui.add(egui::TextEdit::singleline(tipo_de_documento).desired_width(f32::INFINITY));
                    ui.label("Estratégia");
                    egui::ComboBox::from_id_salt("estrategia-da-regra")
                        .selected_text(estrategia.as_str())
                        .show_ui(ui, |ui| {
                            for e in ESTRATEGIAS_SUGERIDAS {
                                ui.selectable_value(estrategia, (*e).to_owned(), *e);
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(estrategia)
                            .hint_text("cpf_primeiros:5, cpf_ultimos:5, cpf_completo, senha_propria:<rótulo>")
                            .desired_width(f32::INFINITY),
                    );
                    ui.label("Prioridade (menor é tentada primeiro; padrão 100)");
                    ui.add(egui::TextEdit::singleline(prioridade).desired_width(120.0));
                    if let Some(e) = erro {
                        ui.colored_label(tema::paleta(ui.ctx()).perigo, e.as_str());
                    }
                }
                Dialogo::MudarCategoria {
                    rotulo,
                    atual,
                    opcoes,
                    escolhida,
                    ..
                } => {
                    componentes::titulo(ui, "Mudar categoria", 17.0);
                    ui.label(rotulo.as_str());
                    ui.label(
                        RichText::new(format!(
                            "Hoje: {}. A mudança fica aguardando e vai ao servidor na próxima sincronização; ele aplica ou recusa.",
                            atual.as_deref().unwrap_or("Sem categoria")
                        ))
                        .size(12.0)
                        .color(tema::paleta(ui.ctx()).tinta_suave),
                    );
                    ui.add_space(6.0);
                    let texto = escolhida
                        .and_then(|i| opcoes.get(i))
                        .map(|o| o.nome.clone())
                        .unwrap_or_else(|| "Sem categoria".to_owned());
                    egui::ComboBox::from_id_salt("mudar-categoria")
                        .selected_text(texto)
                        .width(300.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(escolhida, None, "Sem categoria");
                            for (i, o) in opcoes.iter().enumerate() {
                                let rotulo = match &o.grupo {
                                    Some(g) => format!("{} · {g}", o.nome),
                                    None => o.nome.clone(),
                                };
                                ui.selectable_value(escolhida, Some(i), rotulo);
                            }
                        });
                }
                Dialogo::RevogarEstacao { nome, .. } => {
                    componentes::titulo(ui, "Revogar estação", 17.0);
                    ui.label(format!(
                        "Revogar a estação \u{201c}{nome}\u{201d}? Ela deixa de sincronizar e, no próximo contato, apaga a cópia do livro-caixa e a credencial. O cofre e o inventário dela ficam. Nada é apagado do servidor."
                    ));
                }
                Dialogo::RenomearEstacao { nome, .. } => {
                    componentes::titulo(ui, "Renomear estação", 17.0);
                    ui.label("Nome da estação");
                    let r = ui.add(egui::TextEdit::singleline(nome).desired_width(f32::INFINITY));
                    r.request_focus();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        confirmar = true;
                    }
                }
                Dialogo::Caixa(d) => {
                    ui.set_width(460.0);
                    if crate::caixa_ui::desenhar_dialogo(ui, d) {
                        confirmar = true;
                    }
                    if let Some(e) = &self.erro_do_dialogo {
                        ui.colored_label(tema::paleta(ui.ctx()).perigo, e.as_str());
                    }
                    ui.add_space(10.0);
                    let rotulo = d.rotulo_do_botao();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(rotulo).clicked() {
                            confirmar = true;
                        }
                        if ui.button("Cancelar").clicked() {
                            fechar = true;
                        }
                    });
                    return;
                }
                Dialogo::NovoLote { nome } => {
                    componentes::titulo(ui, "Novo lote", 17.0);
                    ui.label("Nome do lote");
                    let r = ui.add(egui::TextEdit::singleline(nome).desired_width(f32::INFINITY));
                    r.request_focus();
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        confirmar = true;
                    }
                }
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Confirmar").clicked() {
                    confirmar = true;
                }
                if ui.button("Cancelar").clicked() {
                    fechar = true;
                }
            });
        });
        if resposta.should_close() {
            fechar = true;
        }
        if confirmar {
            match confirmar_dialogo(&dialogo) {
                Ok(pedido) => {
                    self.erro_do_dialogo = None;
                    self.pedidos.push(pedido);
                    return;
                }
                Err(e) if matches!(dialogo, Dialogo::Caixa(_)) => {
                    self.erro_do_dialogo = Some(e);
                }
                Err(e) => {
                    if let Dialogo::DataEValor { erro, .. }
                    | Dialogo::Intervalo { erro, .. }
                    | Dialogo::NovaRegra { erro, .. } = &mut dialogo
                    {
                        *erro = Some(e);
                    } else {
                        self.mensagem = Some(Mensagem {
                            texto: e,
                            erro: true,
                        });
                    }
                }
            }
        }
        if !fechar {
            self.dialogo = Some(dialogo);
        }
    }

    /// Se a pesquisa deve ganhar o foco neste quadro (Ctrl+F).
    pub fn pesquisa(&mut self) -> &mut String {
        &mut self.pesquisa
    }

    // ------------------------------------------------------------------ escrita

    /// Aplica os pedidos do quadro: navegação, Ações e decisões. Chame depois de desenhar.
    pub fn processar(
        &mut self,
        ctx: &Context,
        consulta: &dyn Consulta,
        comandos: &mut dyn Comandos,
    ) {
        self.reler_o_que_mudou(ctx);
        self.atualizar_rotulos();
        // Clicar num lote (na área Lotes ou numa aba) faz dele o lote atual.
        if let Some(r) = &self.centro.selecao.foco
            && r.tipo == Tipo::Lote
            && self.lote_atual.as_ref() != Some(r)
        {
            self.lote_atual = Some(r.clone());
        }
        let pedidos = std::mem::take(&mut self.pedidos);
        for pedido in pedidos {
            if self.na_casca && self.encaminhar_para_a_casca(ctx, &pedido) {
                continue;
            }
            let antes = self.navegacao.atual().clone();
            if self.navegacao.aplicar(&pedido) {
                let depois = self.navegacao.atual().clone();
                if antes != depois {
                    self.centro.selecao.limpar();
                    if let Destino::Item(r) = &depois
                        && r.tipo == Tipo::Lote
                    {
                        self.lote_atual = Some(r.clone());
                    }
                }
                self.flutuantes
                    .retain(|id, _| self.navegacao.flutuantes().iter().any(|f| f.id == *id));
                continue;
            }
            match pedido {
                Pedido::Executar(id) => self.acao(ctx, consulta, comandos, id),
                Pedido::Decidir(d) => self.decidir(comandos, d),
                Pedido::Desfazer(id) => match comandos.desfazer(id) {
                    Ok(nova) => {
                        self.decisoes_da_sessao.push(nova);
                        self.ok(format!("Decisão {id} desfeita pela decisão {nova}."));
                    }
                    Err(e) => self.erro(e.to_string()),
                },
                Pedido::CriarLote(nome) => match comandos.criar_lote(&nome) {
                    Ok(lote) => {
                        self.ok(format!(
                            "Lote \u{201c}{nome}\u{201d} criado. Ele é o lote atual."
                        ));
                        self.lote_atual = Some(lote);
                    }
                    Err(e) => self.erro(e.to_string()),
                },
                Pedido::EscolherLote(r) => self.lote_atual = Some(r),
                Pedido::Triagem(acao) => self.acao_da_triagem(comandos, acao),
                Pedido::NovaRegra {
                    fornecedor,
                    tipo_de_documento,
                } => {
                    self.dialogo = Some(Dialogo::NovaRegra {
                        fornecedor,
                        tipo_de_documento,
                        estrategia: ESTRATEGIAS_SUGERIDAS[0].to_owned(),
                        prioridade: "100".to_owned(),
                        erro: None,
                    });
                }
                Pedido::Intervalo(de, ate) => {
                    self.intervalo = Some((de, ate));
                    self.periodo = Periodo::Intervalo;
                }
                Pedido::Copiar(texto) => {
                    ctx.copy_text(texto);
                    self.mensagem = Some(Mensagem {
                        texto: "Copiado.".to_owned(),
                        erro: false,
                    });
                }
                Pedido::Caixa(p) => self.caixa_pedido(p),
                Pedido::Controle(p) => {
                    self.controle_pedido(p);
                    self.atualizar_rotulos();
                }
                Pedido::Ligacao(p) => self.ligacao(ctx, p),
                Pedido::Alterar(pedido) => self.alterar(pedido),
                Pedido::RefazerAlteracao(id) => self.refazer(&id),
                Pedido::DescartarAlteracao(id) => self.descartar(&id),
                Pedido::Sincronizar => self.sincronizar(),
                Pedido::Parear => {
                    if let Some(p) = self.pareamento.as_mut() {
                        p.iniciar();
                    }
                }
                Pedido::RevogarEstacao(r) => match self.estacao.as_mut().map(|e| e.0.revogar(&r)) {
                    Some(Ok(())) => self.ok(
                        "Estação revogada. O que ela já sincronizou continua no servidor."
                            .to_owned(),
                    ),
                    Some(Err(e)) => self.erro(e.to_string()),
                    None => self.erro(acoes::MOTIVO_SEM_ESTACAO.to_owned()),
                },
                Pedido::RenomearEstacao(r, nome) => {
                    match self.estacao.as_mut().map(|e| e.0.renomear(&r, &nome)) {
                        Some(Ok(())) => {
                            self.ok(format!("Estação renomeada para \u{201c}{nome}\u{201d}."))
                        }
                        Some(Err(e)) => self.erro(e.to_string()),
                        None => self.erro(acoes::MOTIVO_SEM_ESTACAO.to_owned()),
                    }
                }
                // Já tratados pela navegação.
                Pedido::Abrir(_)
                | Pedido::AbrirFlutuante(_)
                | Pedido::FecharFlutuante(_)
                | Pedido::Voltar
                | Pedido::Avancar => {}
            }
        }
    }

    /// Um clique numa ligação do registro.
    fn ligacao(&mut self, ctx: &Context, pedido: PedidoDeLigacao) {
        match pedido {
            PedidoDeLigacao::Registro {
                movimento,
                flutuante,
            } => {
                let Some(banco) = self.ferramentas.as_ref().map(|f| f.banco.clone()) else {
                    self.controle.mensagem = Some((
                        "Sem inventário ligado: não há registro para abrir.".to_owned(),
                        true,
                    ));
                    return;
                };
                match ligacoes_do_registro::registro_do_movimento(&banco, &movimento) {
                    Ok(Some(registro)) => {
                        crate::navegacao::pedir_abrir(
                            ctx,
                            &mut self.pedidos,
                            Destino::Item(registro),
                            flutuante,
                        );
                        ctx.request_repaint();
                    }
                    Ok(None) => {
                        self.controle.mensagem = Some((
                            "Este movimento não está mais no inventário.".to_owned(),
                            true,
                        ));
                    }
                    Err(e) => {
                        self.controle.mensagem =
                            Some((format!("Não deu para achar o registro: {e}"), true));
                    }
                }
            }
            PedidoDeLigacao::Ocorrencia {
                ocorrencia,
                flutuante,
            } => {
                if let Err(e) = self.controle.navegador.ir_para(ocorrencia.competencia) {
                    self.controle.mensagem = Some((e, true));
                }
                self.controle.selecionada = Some(ocorrencia);
                crate::navegacao::pedir_abrir(
                    ctx,
                    &mut self.pedidos,
                    ligacoes_do_registro::destino_do_controle(),
                    flutuante,
                );
                ctx.request_repaint();
            }
            PedidoDeLigacao::Regra { regra, flutuante } => {
                self.regras.abrir(&regra);
                crate::navegacao::pedir_abrir(
                    ctx,
                    &mut self.pedidos,
                    ligacoes_do_registro::destino_das_regras(),
                    flutuante,
                );
                ctx.request_repaint();
            }
        }
    }

    /// As ligações da página de um registro (só no inventário real, com planejamento ou
    /// regras ligados). Guardadas por [`VALIDADE_DAS_LIGACOES`]; um banco que muda por fora
    /// as descarta.
    fn ligacoes_do_registro(
        &mut self,
        consulta: &dyn Consulta,
        alvo: &Ref,
    ) -> Option<LigacoesDoRegistro> {
        if !ligacoes_do_registro::se_aplica(alvo) {
            return None;
        }
        if let Some((quando, l)) = self.ligacoes_dos_registros.get(alvo)
            && quando.elapsed() < VALIDADE_DAS_LIGACOES
        {
            return l.clone();
        }
        let banco = self.ferramentas.as_ref().map(|f| f.banco.clone())?;
        let externo = Leitor::novo(consulta, &mut self.cache)
            .item(alvo)
            .ok()
            .and_then(|i| {
                i.as_ref()
                    .as_ref()
                    .and_then(ligacoes_do_registro::id_externo_do_item)
            });
        let lidas = externo.and_then(|externo| {
            let movimento = ligacoes_do_registro::movimento_do_registro(&banco, &externo)
                .ok()
                .flatten()?;
            Some(ligacoes_do_registro::montar(
                self.planejamento.as_ref().map(|p| p.0.as_ref()),
                self.regras.fonte(),
                &movimento,
            ))
        });
        self.ligacoes_dos_registros
            .insert(alvo.clone(), (std::time::Instant::now(), lidas.clone()));
        lidas
    }

    /// Na casca, os pedidos de navegação vão para a fila dela.
    fn encaminhar_para_a_casca(&mut self, ctx: &Context, pedido: &Pedido) -> bool {
        use bancada_casca::{Local, Pedido as P, Rota};
        let p = match pedido {
            Pedido::Abrir(d) => P::Abrir {
                rota: Rota::nova(d.rota()),
                local: Local::Centro,
            },
            Pedido::AbrirFlutuante(d) => P::AbrirFlutuante(Rota::nova(d.rota())),
            Pedido::Voltar => P::Voltar(Local::Centro),
            Pedido::Avancar => P::Avancar(Local::Centro),
            Pedido::FecharFlutuante(_) => return true,
            _ => return false,
        };
        bancada_casca::pedir(ctx, p);
        true
    }

    /// Liga o serviço de triagem por IA (a fictícia, na demonstração; a do inventário, no
    /// real). Sem ele, a área e Opções → IA dizem que a triagem não está ligada.
    pub fn ligar_triagem(&mut self, servico: Box<dyn sbf_triagem::servico::ServicoDeTriagem>) {
        let chaves = std::mem::take(&mut self.triagem.chaves);
        self.triagem = crate::triagem::EstadoDaTriagem::com_servico(servico);
        self.triagem.chaves = chaves;
    }

    /// Liga Perguntar (RAG local, spec 10): o serviço real ou o da demonstração.
    pub fn ligar_perguntar(&mut self, servico: Box<dyn sbf_indice::perguntar::ServicoDePerguntar>) {
        self.perguntar = crate::analise::EstadoDePerguntar::com_servico(servico);
    }

    /// Liga os Pontos de atenção (spec 10): o serviço real ou o da demonstração.
    pub fn ligar_pontos(&mut self, servico: Box<dyn sbf_pontos::ServicoDePontos>) {
        self.pontos = crate::analise::EstadoDePontos::com_servico(servico);
    }

    /// Liga Opções → IA → Chaves e contas: o chaveiro (ou a guarda da demonstração) e o
    /// `claude` achado. Independe de a triagem estar ligada.
    pub fn ligar_chaves_de_ia(
        &mut self,
        guarda: Option<Box<dyn crate::chaves_ia::GuardaDeChaves>>,
        claude: Option<std::path::PathBuf>,
    ) {
        self.triagem.chaves = crate::chaves_ia::ChavesDeIa::nova(guarda, claude);
    }

    /// Aplica um pedido da triagem por IA. Aceitar grava uma decisão do usuário por item
    /// (pelo `Comandos`), que entra no histórico da sessão e se desfaz como qualquer outra.
    fn acao_da_triagem(
        &mut self,
        comandos: &mut dyn Comandos,
        acao: crate::triagem::AcaoDaTriagem,
    ) {
        use crate::triagem::AcaoDaTriagem as A;
        let Some(servico) = self.triagem.servico.as_deref_mut() else {
            return;
        };
        let resultado: Result<String, String> = match acao {
            A::Iniciar { piloto } => servico.iniciar(piloto).map(|()| {
                if piloto {
                    "Piloto iniciado: 200 itens que você já decidiu.".to_owned()
                } else {
                    "Rodada de triagem iniciada.".to_owned()
                }
            }),
            A::Pausar => {
                servico.pausar();
                Ok("Pausa pedida: vale ao fim do lote em andamento.".to_owned())
            }
            A::Retomar => servico.retomar().map(|()| "Rodada retomada.".to_owned()),
            A::ApagarRegra(id) => servico
                .apagar_regra_do_agente(id)
                .map(|()| "Padrão apagado. Ela só volta com 3 confirmações novas suas.".to_owned()),
            A::Aceitar(ids) => servico.aceitar(&ids, comandos).map(|r| {
                self.decisoes_da_sessao.extend(&r.decisoes);
                let mut texto = format!(
                    "{} sugestões aceitas: uma decisão sua por item (Desfazer decisão desfaz).",
                    r.aceitas.len()
                );
                if !r.ignoradas.is_empty() {
                    texto.push_str(&format!(
                        " {} não viraram decisão: {}.",
                        r.ignoradas.len(),
                        r.ignoradas[0].1
                    ));
                }
                texto
            }),
            A::Recusar(ids) => servico
                .recusar(&ids)
                .map(|n| format!("{n} sugestões recusadas. Nenhuma decisão foi gravada.")),
            // Os dois rodam fora do quadro: o resultado chega por `sondar_triagem`.
            A::SalvarConfiguracao(c) => {
                servico.iniciar_salvamento(c);
                Ok("Salvando as opções de IA…".to_owned())
            }
            A::TestarConexao => {
                servico.iniciar_teste_de_conexao();
                self.triagem.teste = None;
                self.triagem.testando = true;
                Ok("Testando a conexão com o provedor…".to_owned())
            }
        };
        self.triagem.atualizar();
        match resultado {
            Ok(t) => self.ok(t),
            Err(e) => self.erro(e),
        }
    }

    /// Recolhe o que o teste de conexão e o salvamento de Opções → IA terminaram fora do
    /// quadro. Chamado a cada quadro; não bloqueia.
    fn sondar_triagem(&mut self, ctx: &egui::Context) {
        use sbf_triagem::servico::Conclusao;
        let Some(servico) = self.triagem.servico.as_deref_mut() else {
            return;
        };
        let prontas = servico.sondar();
        if servico.ocupado() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        for c in prontas {
            match c {
                Conclusao::Teste(r) => {
                    self.triagem.testando = false;
                    self.triagem.teste = Some(r.clone());
                    match r {
                        Ok(_) => self.ok("Conexão com o provedor verificada.".to_owned()),
                        Err(e) => self.erro(e),
                    }
                }
                Conclusao::Configuracao(Ok(())) => self.ok("Opções de IA salvas.".to_owned()),
                Conclusao::Configuracao(Err(e)) => {
                    self.erro(format!("Não deu para salvar as opções de IA: {e}"));
                }
            }
        }
    }

    fn ok(&mut self, texto: String) {
        self.cache.limpar();
        self.mensagem = Some(Mensagem { texto, erro: false });
    }

    /// Um pedido do Controle mensal: abre o diálogo, aplica com `Autor::Usuario` ou resolve
    /// uma proposta do Claude. É aqui, fora do desenho, que o planejamento recebe escrita.
    pub(crate) fn controle_pedido(&mut self, pedido: crate::controle_ui::PedidoDoControle) {
        use crate::controle::AcaoDoControle as A;
        use crate::controle_ui::{AbaLateral, PedidoDoControle as P, mensagem_de_erro};
        use sbf_planejamento::{Alteracao, Autor};
        // A prévia de documento não escreve no planejamento.
        match &pedido {
            P::PreviaDoDocumento(sha) => {
                self.controle.documento_em_previa = Some(sha.clone());
                return;
            }
            P::DestacarDocumento(sha) => {
                self.previas
                    .destacar(&crate::rubricas::ref_do_documento(sha));
                return;
            }
            P::RevisarContracheque(sha) => {
                let caminho = match self.ferramentas.as_ref() {
                    Some(f) => f.caminho_do_original(sha),
                    None => Err(
                        "Sem inventário ligado: não há cópia do acervo para revisar.".to_owned(),
                    ),
                };
                match caminho {
                    Ok(c) => self.revisar_contracheque(c),
                    Err(e) => self.controle.mensagem = Some((e, true)),
                }
                return;
            }
            _ => {}
        }
        let hoje = self.hoje_do_controle();
        let ligador = self.ligador_de_salario();
        // As regras de reconhecimento e o extrato: o favorecido de um Pix concilia por elas.
        let regras = self.regras.fonte().cloned();
        let inventario = self.ferramentas.as_ref().map(|f| f.banco.clone());
        let Some(pl) = self.planejamento.as_mut() else {
            self.erro("O planejamento ainda não está ligado a esta janela.".to_owned());
            return;
        };
        let plan = pl.0.as_mut();
        let controle = &mut self.controle;
        // O resultado de uma escrita: mensagem no topo e releitura.
        let terminar =
            |controle: &mut crate::controle_ui::EstadoDoControle,
             r: Result<sbf_planejamento::Recibo, sbf_planejamento::ErroDoPlanejamento>,
             ok: &str| {
                controle.recarregar();
                match r {
                    Ok(_) => {
                        controle.mensagem = Some((ok.to_owned(), false));
                        true
                    }
                    Err(e) => {
                        controle.mensagem = Some((mensagem_de_erro(&e), true));
                        false
                    }
                }
            };
        match pedido {
            P::Recarregar => controle.recarregar(),
            P::JaPaguei { ocorrencia, valor } => {
                let r = plan.aplicar(
                    Alteracao::InformarPagamento {
                        ocorrencia,
                        valor,
                        data: hoje,
                        prova: None,
                        ordem: None,
                        origem: sbf_planejamento::OrigemDoPagamento::Manual,
                    },
                    Autor::Usuario,
                );
                let id = r.as_ref().ok().map(|r| r.alteracao_id.clone());
                if terminar(
                    controle,
                    r,
                    "Pago informado. Fica a conferir até cair no banco.",
                ) {
                    controle.desfazivel = id.into_iter().collect();
                }
            }
            P::DesfazerLigacao { ocorrencia } => {
                let conciliados: Vec<String> = plan
                    .conciliacoes_da_ocorrencia(&ocorrencia)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| c.conciliacao.confirmada)
                    .map(|c| c.conciliacao.movimento)
                    .collect();
                let alteracoes: Vec<Alteracao> = if conciliados.is_empty() {
                    plan.pagamentos_informados(&ocorrencia)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| Alteracao::DesfazerPagamento { pagamento: p.id })
                        .collect()
                } else {
                    conciliados
                        .iter()
                        .map(|movimento| Alteracao::Desconciliar {
                            ocorrencia: ocorrencia.clone(),
                            movimento: movimento.clone(),
                        })
                        .collect()
                };
                let mut ids = Vec::new();
                let mut erro = None;
                for a in alteracoes {
                    match plan.aplicar(a, Autor::Usuario) {
                        Ok(r) => ids.push(r.alteracao_id),
                        Err(e) => {
                            erro = Some(mensagem_de_erro(&e));
                            break;
                        }
                    }
                }
                // Uma regra consolidada que conciliou sozinha volta a ser ativa (D4).
                if !ids.is_empty()
                    && let Some(mut catalogo) = regras.as_ref().and_then(|f| f.catalogo.lock().ok())
                {
                    for m in &conciliados {
                        sbf_reconhecimento::favorecido::desfeito(&mut catalogo, m);
                    }
                }
                controle.recarregar();
                controle.mensagem = Some(match erro {
                    Some(e) => (e, true),
                    None if ids.is_empty() => ("Não há o que desfazer.".to_owned(), true),
                    None => (
                        "Desfeito. O vigia não refaz esta ligação.".to_owned(),
                        false,
                    ),
                });
                controle.desfazivel = ids;
            }
            P::Desfazer(ids) => {
                let mut r = Ok(());
                for id in ids.iter().rev() {
                    if let Err(e) = plan.desfazer(id, Autor::Usuario) {
                        r = Err(e);
                        break;
                    }
                }
                controle.recarregar();
                controle.mensagem = Some(match r {
                    Ok(()) => ("Voltou como estava.".to_owned(), false),
                    Err(e) => (mensagem_de_erro(&e), true),
                });
            }
            // Coletar agora: os vigias olham o que já está aqui, e a coleta é pedida.
            P::ColetarAgora => {
                let resumo = plan.rodar_vigias(hoje);
                let coleta = self.ronda.as_ref().map(|r| r.pedir_coleta());
                controle.recarregar();
                match resumo {
                    Ok(r) => {
                        let feitos = || r.conciliados.iter().chain(&r.vinculados);
                        let mut nomes: Vec<String> = Vec::new();
                        for f in feitos() {
                            if !nomes.contains(&f.nome) {
                                nomes.push(f.nome.clone());
                            }
                        }
                        controle.desfazivel = feitos()
                            .flat_map(|f| f.alteracoes.iter().cloned())
                            .filter(|a| !a.is_empty())
                            .collect();
                        let n = nomes.len();
                        controle.ciclo.ronda.agora = true;
                        controle.ciclo.ronda.achados = nomes;
                        controle.mensagem = Some(match coleta {
                            Some(Err(e)) if n > 0 => {
                                (format!("{n} pagamento(s) achado(s) aqui. {e}"), true)
                            }
                            Some(Err(e)) => (e, true),
                            _ if n == 1 => ("1 pagamento achado e conciliado.".to_owned(), false),
                            _ if n > 1 => (format!("{n} pagamentos achados e conciliados."), false),
                            _ => ("Coleta pedida. Nada novo por enquanto.".to_owned(), false),
                        });
                    }
                    Err(e) => controle.mensagem = Some((mensagem_de_erro(&e), true)),
                }
            }
            P::SalvarVigia(alteracao) => match plan.aplicar(*alteracao, Autor::Usuario) {
                Ok(recibo) => {
                    controle.recarregar();
                    controle.ciclo.edicao = None;
                    controle.desfazivel = vec![recibo.alteracao_id];
                    controle.mensagem =
                        Some(("Vigia salvo. Vale deste ciclo em diante.".to_owned(), false));
                }
                Err(e) => controle.mensagem = Some((mensagem_de_erro(&e), true)),
            },
            P::AjustarVigia { recorrente } => {
                controle.ciclo.ajustar_vigia = Some(recorrente);
                controle.ciclo.prova_aberta = true;
            }
            P::Decidir => {
                self.decidir = Some(crate::decidir_ui::EstadoDoDecidir::novo(None));
                controle.ciclo.decidir_aberto = true;
            }
            P::FecharDialogo => controle.dialogo = None,
            P::Acao(A::Propostas) => controle.abrir_lateral(AbaLateral::Propostas),
            P::Acao(A::AdicionarCompromisso) => {
                match crate::controle_ui::abrir_novo_compromisso(controle, &*plan, hoje) {
                    Ok(d) => controle.novo = Some(d),
                    Err(e) => controle.mensagem = Some((e, true)),
                }
            }
            P::Acao(A::AnexarDocumento) => match crate::controle_ui::abrir_anexar(controle) {
                Ok(s) => controle.anexar = Some(s),
                Err(e) => controle.mensagem = Some((e, true)),
            },
            P::AplicarVarias(lista) => {
                let pronto = match lista.last() {
                    Some(Alteracao::CriarRecorrente { .. }) => "Compromisso criado.",
                    Some(Alteracao::VincularDocumento { .. }) => "Documento anexado.",
                    Some(Alteracao::DesvincularDocumento { .. }) => "Documento desvinculado.",
                    Some(Alteracao::MapearConta {
                        conta_do_extrato: Some(_),
                        ..
                    }) => "Par de conta confirmado.",
                    Some(Alteracao::MapearConta { .. }) => "Par de conta desligado.",
                    Some(Alteracao::DefinirApelidoDaConta {
                        apelido: Some(_), ..
                    }) => "Apelido da conta salvo.",
                    Some(Alteracao::DefinirApelidoDaConta { .. }) => "Apelido da conta tirado.",
                    Some(Alteracao::Excecao {
                        excecao: sbf_planejamento::Excecao::QuantidadeSoDesteMes { .. },
                        ..
                    }) => "Quantidade ajustada só neste mês.",
                    _ => "Feito.",
                };
                let mut r = Ok(());
                let mut ultimo = None;
                for alteracao in lista {
                    match plan.aplicar(alteracao, Autor::Usuario) {
                        Ok(recibo) => ultimo = Some(recibo),
                        Err(e) => {
                            r = Err(e);
                            break;
                        }
                    }
                }
                controle.recarregar();
                controle.mensagem = Some(match (r, ultimo) {
                    (Err(e), _) => (mensagem_de_erro(&e), true),
                    (Ok(()), _) => (pronto.to_owned(), false),
                });
            }
            P::PreviaDoDocumento(_) | P::DestacarDocumento(_) | P::RevisarContracheque(_) => {}
            P::Acao(A::BuscarNoExtrato) => {
                let periodo = controle.navegador.periodo();
                controle.recarregar();
                // Primeiro as assinaturas; depois o favorecido de um Pix, nas ocorrências que
                // ainda não têm sugestão.
                let padrao = plan.buscar_conciliacoes(&periodo, hoje);
                let pelas_regras = match &padrao {
                    Ok(_) => buscar_pelas_regras(
                        plan,
                        regras.as_ref(),
                        inventario.as_deref(),
                        &periodo,
                        hoje,
                    ),
                    Err(_) => Ok(0),
                };
                controle.mensagem = Some(match (padrao, pelas_regras) {
                    (Err(e), _) => (mensagem_de_erro(&e), true),
                    (Ok(_), Err(e)) => (format!("Não deu para buscar pelos padrões: {e}"), true),
                    (Ok(n), Ok(m)) => match n + m {
                        0 => ("Nenhuma sugestão nova.".to_owned(), false),
                        1 => ("1 sugestão nova.".to_owned(), false),
                        total => (format!("{total} sugestões novas."), false),
                    },
                });
            }
            P::ConciliarManual {
                conciliacao,
                descricao,
            } => {
                let recorrente = conciliacao.ocorrencia.recorrente.clone();
                let ligar = conciliacao.clone();
                let r = plan.aplicar(Alteracao::Conciliar { conciliacao }, Autor::Usuario);
                if terminar(controle, r, "Conciliação confirmada.") {
                    ligar_o_salario(plan, ligador.as_deref(), controle, &ligar);
                    // Sem assinatura, oferece reconhecer o compromisso pela descrição do banco.
                    controle.oferta_de_assinatura =
                        matches!(plan.assinatura(&recorrente), Ok(None)).then_some(
                            crate::movimentos::OfertaDeAssinatura {
                                recorrente,
                                texto: descricao,
                            },
                        );
                }
            }
            P::Desconciliar {
                ocorrencia,
                movimento,
            } => {
                let desfeito = movimento.clone();
                let r = plan.aplicar(
                    Alteracao::Desconciliar {
                        ocorrencia,
                        movimento,
                    },
                    Autor::Usuario,
                );
                // Uma conciliação que uma regra consolidada fez sozinha: o Desfazer é o
                // retorno que a rebaixa a ativa (D4).
                if r.is_ok()
                    && let Some(mut catalogo) = regras.as_ref().and_then(|f| f.catalogo.lock().ok())
                {
                    sbf_reconhecimento::favorecido::desfeito(&mut catalogo, &desfeito);
                }
                terminar(
                    controle,
                    r,
                    "Conciliação desfeita. Ela volta a ser uma sugestão.",
                );
            }
            P::DefinirAssinatura {
                recorrente,
                assinatura,
            } => {
                // A versão é lida agora: a conciliação ou a edição de antes já a mudou.
                let versao = plan.recorrente(&recorrente);
                let r = match versao {
                    Ok(Some(rec)) => plan.aplicar(
                        Alteracao::DefinirAssinatura {
                            recorrente,
                            assinatura: assinatura.clone(),
                            versao_base: rec.versao_do_registro,
                        },
                        Autor::Usuario,
                    ),
                    Ok(None) => Err(sbf_planejamento::ErroDoPlanejamento::NaoEncontrado(
                        recorrente,
                    )),
                    Err(e) => Err(e),
                };
                let ok = if assinatura.is_some() {
                    "Assinatura guardada."
                } else {
                    "Assinatura retirada."
                };
                if terminar(controle, r, ok) {
                    controle.oferta_de_assinatura = None;
                }
            }
            P::Acao(A::ConfirmarConciliacao) => {
                let Some(o) = controle.linha_selecionada().cloned() else {
                    return;
                };
                // Todas as sugestões pendentes da ocorrência: uma por débito (o favorecido de
                // um Pix pode somar vários). Cada proposta de regra recebe `Aceito`.
                let mut catalogo = regras.as_ref().and_then(|f| f.catalogo.lock().ok());
                let r =
                    sbf_reconhecimento::favorecido::confirmar(plan, catalogo.as_deref_mut(), &o.id);
                drop(catalogo);
                controle.recarregar();
                match r {
                    Ok(feitas) if feitas.is_empty() => {
                        controle.mensagem =
                            Some(("Não há sugestão de conciliação nesta linha.".into(), true));
                    }
                    Ok(feitas) => {
                        controle.mensagem = Some((
                            if feitas.len() == 1 {
                                "Conciliação confirmada.".to_owned()
                            } else {
                                format!(
                                    "{} conciliações confirmadas, uma por débito.",
                                    feitas.len()
                                )
                            },
                            false,
                        ));
                        for confirmada in &feitas {
                            ligar_o_salario(plan, ligador.as_deref(), controle, confirmada);
                        }
                    }
                    Err(e) => controle.mensagem = Some((e, true)),
                }
            }
            P::IgnorarSugestao { ocorrencia } => {
                let mut catalogo = regras.as_ref().and_then(|f| f.catalogo.lock().ok());
                let r = sbf_reconhecimento::favorecido::ignorar(
                    plan,
                    catalogo.as_deref_mut(),
                    &ocorrencia,
                );
                drop(catalogo);
                controle.recarregar();
                controle.mensagem = Some(match r {
                    Ok(0) => (
                        "Não há sugestão de conciliação nesta linha.".to_owned(),
                        true,
                    ),
                    Ok(_) => ("Sugestão ignorada. A regra não a repete.".to_owned(), false),
                    Err(e) => (e, true),
                });
            }
            P::Acao(a @ (A::Subir | A::Descer)) => {
                let Some(o) = controle.linha_selecionada().cloned() else {
                    return;
                };
                let vizinha = controle.vizinha_de(&o.id, a == A::Subir);
                let Some(v) = vizinha else {
                    controle.mensagem = Some(("Já está no limite do grupo.".into(), true));
                    return;
                };
                let (Ok(Some(eu)), Ok(Some(outra))) = (
                    plan.recorrente(&o.id.recorrente),
                    plan.recorrente(&v.id.recorrente),
                ) else {
                    controle.mensagem =
                        Some(("O compromisso não existe mais. Recarregue.".into(), true));
                    return;
                };
                let [a1, a2] = crate::controle::trocar_prioridade(&eu, &outra);
                let r = plan
                    .aplicar(a1, Autor::Usuario)
                    .and_then(|_| plan.aplicar(a2, Autor::Usuario));
                terminar(controle, r, "Prioridade trocada.");
            }
            P::Acao(a) => match crate::controle_ui::abrir_dialogo(a, controle, &*plan, hoje) {
                Ok(d) => controle.dialogo = Some(d),
                Err(e) => controle.mensagem = Some((e, true)),
            },
            P::Aplicar(alteracao) => {
                let r = plan.aplicar(*alteracao, Autor::Usuario);
                let ok = terminar(controle, r, "Aplicado.");
                // Com erro, o diálogo fecha também: a base ficou velha, o certo é reabrir
                // depois de recarregar.
                let _ = ok;
                controle.dialogo = None;
            }
            P::ConfirmarProposta(id) => {
                let r = plan.confirmar_proposta(&id);
                terminar(controle, r, "Proposta confirmada e aplicada.");
            }
            P::RecusarProposta(id, motivo) => {
                controle.recarregar();
                controle.mensagem = Some(match plan.recusar_proposta(&id, &motivo) {
                    Ok(()) => ("Proposta recusada.".to_owned(), false),
                    Err(e) => (mensagem_de_erro(&e), true),
                });
            }
        }
    }

    /// Põe a cópia do acervo de um contracheque na fila do Reconhecimento (a mesma entrada do
    /// arrastar); o app mostra o painel quando `painel_pedido` está ligado.
    pub fn revisar_contracheque(&mut self, caminho: std::path::PathBuf) {
        if !self.reconhecimento.ligado() {
            self.controle.mensagem =
                Some((format!("{}.", crate::reconhecimento::NAO_LIGADO), true));
            return;
        }
        self.soltar_arquivos(vec![caminho], None);
        self.controle.mensagem = Some((
            "Contracheque no Reconhecimento: confira as rubricas e confirme.".to_owned(),
            false,
        ));
    }

    fn erro(&mut self, texto: String) {
        self.mensagem = Some(Mensagem { texto, erro: true });
    }

    /// Confirma em lote os pares sugeridos cujo registro de extrato está selecionado: uma
    /// decisão `UnirConciliados` por par, para que cada uma se desfaça sozinha.
    fn confirmar_conciliacoes(
        &mut self,
        consulta: &dyn Consulta,
        comandos: &mut dyn Comandos,
        sel: &[Ref],
    ) {
        let tabela = match consulta.tabela(&PedidoDeTabela::Area {
            area: Area::SugestoesDeConciliacao,
            filtro: Filtro::default(),
        }) {
            Ok(t) => t,
            Err(e) => return self.erro(e.to_string()),
        };
        let mut gravadas = 0;
        for linha in &tabela.linhas {
            let Some(extrato) = linha.alvo.as_ref().filter(|a| sel.contains(a)) else {
                continue;
            };
            let Some(Celula::Link {
                alvo: documento, ..
            }) = linha.celulas.get(1)
            else {
                continue;
            };
            let pedido = PedidoDeDecisao {
                acao: Acao::UnirConciliados {
                    com: documento.clone(),
                },
                alvos: vec![extrato.clone()],
                motivo: None,
            };
            match comandos.executar(&pedido) {
                Ok(ids) => {
                    self.decisoes_da_sessao.extend(ids.iter().copied());
                    gravadas += 1;
                }
                Err(e) => {
                    self.erro(format!("{gravadas} conciliações gravadas; parou: {e}"));
                    return;
                }
            }
        }
        self.centro.selecao.itens.clear();
        if gravadas == 0 {
            self.erro("Nenhum par selecionado.".to_owned());
        } else {
            self.ok(format!(
                "Confirmar conciliações: {gravadas} {} gravada{}. Desfazer: Ctrl+Z, uma por vez.",
                if gravadas == 1 {
                    "conciliação"
                } else {
                    "conciliações"
                },
                if gravadas == 1 { "" } else { "s" },
            ));
        }
    }

    fn decidir(&mut self, comandos: &mut dyn Comandos, pedido: PedidoDeDecisao) {
        match comandos.executar(&pedido) {
            Ok(ids) => {
                let n = pedido.alvos.len();
                let rotulo = rotulo_da_acao(&pedido.acao);
                self.decisoes_da_sessao.extend(ids.iter().copied());
                self.ok(format!(
                    "{rotulo}: {n} {} · {} decisão{} gravada{}. Desfazer: Ctrl+Z.",
                    if n == 1 { "item" } else { "itens" },
                    ids.len(),
                    if ids.len() == 1 { "" } else { "ões" },
                    if ids.len() == 1 { "" } else { "s" },
                ));
                if matches!(
                    pedido.acao,
                    Acao::MarcarDocumento | Acao::Descartar | Acao::EmDuvida
                ) {
                    self.centro.selecao.itens.clear();
                }
            }
            Err(e) => self.erro(e.to_string()),
        }
    }

    /// Um pedido da caixa de entrada ou da edição: abre o diálogo ou grava na fila pelo
    /// [`Editor`](crate::caixa::Editor). Nada aqui espera a rede.
    fn caixa_pedido(&mut self, pedido: crate::caixa_ui::PedidoDaCaixa) {
        use crate::caixa_ui::{self as ui_caixa, PedidoDaCaixa as P};
        let Some(caixa) = self.caixa.as_mut() else {
            self.erro("A caixa de entrada ainda não está ligada a esta janela.".to_owned());
            return;
        };
        let c = &mut caixa.0;
        let resultado: Result<String, String> = match pedido {
            P::PedirRecusa(id) => {
                let rotulo = c
                    .lotes()
                    .ok()
                    .and_then(|ls| {
                        ls.into_iter()
                            .flat_map(|l| l.rascunhos)
                            .find(|r| r.id == id)
                            .map(|r| r.rotulo)
                    })
                    .unwrap_or_default();
                self.dialogo = Some(Dialogo::Caixa(ui_caixa::DialogoDaCaixa::Recusar {
                    id,
                    rotulo,
                    motivo: String::new(),
                }));
                self.erro_do_dialogo = None;
                return;
            }
            P::PedirAprovarLote(id) => match ui_caixa::dialogo_de_lote(&**c, &id) {
                Ok(d) => {
                    self.dialogo = Some(Dialogo::Caixa(d));
                    self.erro_do_dialogo = None;
                    return;
                }
                Err(e) => Err(e),
            },
            P::PedirEdicao(alvo) => match ui_caixa::dialogo_de_edicao(&**c, &alvo) {
                Ok(d) => {
                    self.dialogo = Some(Dialogo::Caixa(d));
                    self.erro_do_dialogo = None;
                    return;
                }
                Err(e) => Err(e),
            },
            P::PedirRateio(alvo) => match ui_caixa::dialogo_de_rateio(&**c, &alvo) {
                Ok(d) => {
                    self.dialogo = Some(Dialogo::Caixa(d));
                    self.erro_do_dialogo = None;
                    return;
                }
                Err(e) => Err(e),
            },
            P::PedirExclusao(alvo) => match ui_caixa::dialogo_de_exclusao(&**c, &alvo) {
                Ok(d) => {
                    self.dialogo = Some(Dialogo::Caixa(d));
                    self.erro_do_dialogo = None;
                    return;
                }
                Err(e) => Err(e),
            },
            P::Corrigir { id, campos } => c
                .corrigir(&id, campos)
                .map(|e| {
                    format!(
                        "{}: {}. Pendente: vai na próxima sincronização.",
                        e.o_que, e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::Aprovar(id) => c
                .aprovar(&id)
                .map(|e| {
                    format!(
                        "Aprovado: {}. Pendente até o servidor lançar no livro-caixa.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::Recusar { id, motivo } => c
                .recusar(&id, &motivo)
                .map(|e| {
                    format!(
                        "Recusado: {}. Pendente até o servidor aceitar.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::AprovarLote(id) => c
                .aprovar_lote(&id)
                .map(|e| {
                    format!(
                        "Lote aprovado: {}. Pendente: tudo ou nada no servidor.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::Editar { alvo, campos } => c
                .editar_movimentacao(&alvo, campos)
                .map(|e| {
                    format!(
                        "Editada: {}. Pendente até o servidor aceitar.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::Ratear { alvo, linhas } => c
                .ratear(&alvo, linhas)
                .map(|e| {
                    format!(
                        "Rateada: {}. Pendente até o servidor aceitar.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::Excluir(alvo) => c
                .excluir(&alvo)
                .map(|e| {
                    format!(
                        "Exclusão de {} pendente até o servidor aceitar.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::RefazerEscrita(id) => c
                .refazer(&id)
                .map(|e| {
                    format!(
                        "Refeita sobre a versão do servidor: {} pendente.",
                        e.rotulo_do_alvo
                    )
                })
                .map_err(|e| e.to_string()),
            P::DescartarEscrita(id) => c
                .descartar(&id)
                .map(|()| "Escrita descartada: vale a versão do servidor.".to_owned())
                .map_err(|e| e.to_string()),
            P::EnviarLote(lote) => c
                .enviar_lote(&lote)
                .map(|()| "Enviando o lote ao servidor. Acompanhe na barra.".to_owned())
                .map_err(|e| e.to_string()),
        };
        match resultado {
            Ok(t) => self.ok(t),
            Err(e) => self.erro(e),
        }
    }

    /// Grava uma alteração na fila da estação (vai na próxima sincronização).
    fn alterar(&mut self, pedido: sbf_inventario::alteracao::PedidoDeAlteracao) {
        let Some(est) = self.estacao.as_mut() else {
            self.erro(acoes::MOTIVO_SEM_ESTACAO.to_owned());
            return;
        };
        match est.0.propor(&pedido) {
            Ok(a) => self.ok(format!(
                "{}: {} → {}. Aguardando o servidor: vai na próxima sincronização.",
                a.rotulo(),
                a.antes,
                a.depois
            )),
            Err(e) => self.erro(e.to_string()),
        }
    }

    fn refazer(&mut self, id: &str) {
        let Some(est) = self.estacao.as_mut() else {
            return;
        };
        match est.0.refazer(id) {
            Ok(nova) => self.ok(format!(
                "Refeita sobre a versão nova do servidor: {} aguardando a próxima sincronização.",
                nova.rotulo()
            )),
            Err(e) => self.erro(e.to_string()),
        }
    }

    fn descartar(&mut self, id: &str) {
        let Some(est) = self.estacao.as_mut() else {
            return;
        };
        match est.0.descartar(id) {
            Ok(()) => self.ok("Alteração descartada: vale a versão do servidor.".to_owned()),
            Err(e) => self.erro(e.to_string()),
        }
    }

    fn sincronizar(&mut self) {
        let Some(est) = self.estacao.as_mut() else {
            self.erro(acoes::MOTIVO_SEM_ESTACAO.to_owned());
            return;
        };
        est.0.sincronizar_agora();
        let estado = est.0.estado();
        let (texto, _, aviso) = crate::dinheiro::texto_da_barra(&estado, &self.hoje);
        // Releitura: a troca pode ter mudado o livro-caixa.
        self.cache.limpar();
        self.mensagem = Some(Mensagem { texto, erro: aviso });
    }

    fn acao(
        &mut self,
        ctx: &Context,
        consulta: &dyn Consulta,
        comandos: &mut dyn Comandos,
        id: IdAcao,
    ) {
        let contexto = self.contexto_das_acoes();
        if let Some(m) = acoes::disponibilidade(id, &contexto).motivo() {
            self.erro(format!("{}: {m}", acoes::definicao(id).rotulo));
            return;
        }
        let sel = contexto.selecao.clone();
        let simples = |acao: Acao| PedidoDeDecisao {
            acao,
            alvos: sel.clone(),
            motivo: None,
        };
        let texto = |acao: IdAcao, rotulo: &str| Dialogo::Texto {
            acao,
            alvos: sel.clone(),
            rotulo: rotulo.to_owned(),
            valor: String::new(),
        };
        match id {
            IdAcao::Voltar => {
                self.navegacao.voltar();
                self.centro.selecao.limpar();
            }
            IdAcao::Avancar => {
                self.navegacao.avancar();
                self.centro.selecao.limpar();
            }
            IdAcao::Atualizar => {
                self.atualizar();
                self.mensagem = Some(Mensagem {
                    texto: "Inventário relido.".to_owned(),
                    erro: false,
                });
            }
            IdAcao::Pesquisar => self.focar_pesquisa = true,
            IdAcao::Periodo
            | IdAcao::QuemDecidiu
            | IdAcao::EstadoDoAchado
            | IdAcao::TipoDoDocumento
            | IdAcao::FonteDoAchado => {}
            IdAcao::PeriodoIntervalo => {
                let atual = self.ciclo_atual();
                let (de, ate) = self
                    .intervalo
                    .clone()
                    .unwrap_or_else(|| (ciclo_anterior(&ciclo_anterior(&atual)), atual));
                self.dialogo = Some(Dialogo::Intervalo {
                    de,
                    ate,
                    erro: None,
                });
            }
            IdAcao::NovaRegraDeSenha => {
                let fornecedor = sel
                    .first()
                    .filter(|r| r.tipo == Tipo::Fornecedor)
                    .map(|r| r.chave.clone())
                    .unwrap_or_default();
                self.dialogo = Some(Dialogo::NovaRegra {
                    fornecedor,
                    tipo_de_documento: "fatura".to_owned(),
                    estrategia: ESTRATEGIAS_SUGERIDAS[0].to_owned(),
                    prioridade: "100".to_owned(),
                    erro: None,
                });
            }
            IdAcao::EstadoTodos
            | IdAcao::EstadoATriar
            | IdAcao::EstadoDocumento
            | IdAcao::EstadoEmDuvida
            | IdAcao::EstadoDescartado
            | IdAcao::TipoTodos
            | IdAcao::TipoBoleto
            | IdAcao::TipoFatura
            | IdAcao::TipoExtrato
            | IdAcao::TipoComprovante
            | IdAcao::TipoNotaFiscal
            | IdAcao::TipoFoto
            | IdAcao::TipoOutro => {
                if let Some(f) = acoes::filtro_de_estado(id) {
                    self.estado_do_achado = f.map(str::to_owned);
                } else if let Some(f) = acoes::filtro_de_tipo(id) {
                    self.tipo_do_documento = f.map(str::to_owned);
                }
            }
            IdAcao::PeriodoAtual => self.periodo = Periodo::CicloAtual,
            IdAcao::PeriodoAnterior => self.periodo = Periodo::CicloAnterior,
            IdAcao::PeriodoTodos => self.periodo = Periodo::TodosOsCiclos,
            IdAcao::QuemTodos => self.quem_decidiu = None,
            IdAcao::QuemVoce => self.quem_decidiu = Some(sbf_inventario::consulta::Quem::Usuario),
            IdAcao::QuemRegras => {
                // Texto vazio: qualquer rodada de regras.
                self.quem_decidiu = Some(sbf_inventario::consulta::Quem::Automatico(String::new()));
            }
            IdAcao::AbrirEmPainelFlutuante => {
                if let Some(r) = sel.first() {
                    if self.na_casca {
                        bancada_casca::abrir_flutuante(ctx, Destino::Item(r.clone()).rota());
                    } else {
                        self.navegacao.abrir_flutuante(Destino::Item(r.clone()));
                    }
                }
            }
            IdAcao::Documento => self.decidir(comandos, simples(Acao::MarcarDocumento)),
            IdAcao::Descartar => self.decidir(comandos, simples(Acao::Descartar)),
            IdAcao::EmDuvida => self.decidir(comandos, simples(Acao::EmDuvida)),
            IdAcao::CorrigirFornecedor => self.dialogo = Some(texto(id, "Fornecedor")),
            IdAcao::CorrigirCategoria => self.dialogo = Some(texto(id, "Categoria")),
            IdAcao::CorrigirTipo => {
                self.dialogo = Some(texto(id, "Tipo (ex.: boleto, fatura_cartao, compra)"))
            }
            IdAcao::CorrigirDataEValor => {
                self.dialogo = Some(Dialogo::DataEValor {
                    alvos: sel,
                    data: String::new(),
                    valor: String::new(),
                    erro: None,
                });
            }
            IdAcao::MarcarDuplicidade | IdAcao::UnirConciliados => {
                if let [a, b] = sel.as_slice() {
                    let acao = if id == IdAcao::MarcarDuplicidade {
                        Acao::MarcarDuplicidade { com: b.clone() }
                    } else {
                        Acao::UnirConciliados { com: b.clone() }
                    };
                    self.decidir(
                        comandos,
                        PedidoDeDecisao {
                            acao,
                            alvos: vec![a.clone()],
                            motivo: None,
                        },
                    );
                }
            }
            IdAcao::ConfirmarConciliacoes => self.confirmar_conciliacoes(consulta, comandos, &sel),
            IdAcao::ConfirmarRecorrencia => {
                self.decidir(comandos, simples(Acao::ConfirmarRecorrencia))
            }
            IdAcao::Aprovar => self.decidir(comandos, simples(Acao::Aprovar)),
            IdAcao::Rejeitar => self.dialogo = Some(texto(id, "Motivo (obrigatório)")),
            IdAcao::Sinalizar => self.dialogo = Some(texto(id, "A pergunta que trava o item")),
            IdAcao::Responder => self.dialogo = Some(texto(id, "Resposta")),
            IdAcao::Desfazer => match comandos.desfazer_ultima() {
                Ok(Some(nova)) => {
                    self.decisoes_da_sessao.push(nova);
                    self.ok(format!("Última decisão desfeita (decisão {nova})."));
                }
                Ok(None) => self.erro("Nada a desfazer.".to_owned()),
                Err(e) => self.erro(e.to_string()),
            },
            IdAcao::VerDecisoes => {
                if !self.paineis_visiveis.contains(&PainelDoDock::Historico) {
                    self.paineis_visiveis.push(PainelDoDock::Historico);
                }
            }
            IdAcao::NovoLote => {
                self.dialogo = Some(Dialogo::NovoLote {
                    nome: String::new(),
                })
            }
            IdAcao::AdicionarSelecao
            | IdAcao::RemoverDoLote
            | IdAcao::AprovarLote
            | IdAcao::DesaprovarLote => {
                let Some(lote) = self.lote_atual.clone() else {
                    return;
                };
                let r = match id {
                    IdAcao::AdicionarSelecao => comandos.adicionar_ao_lote(&lote, &sel).map(|()| format!("{} itens no lote.", sel.len())),
                    IdAcao::RemoverDoLote => comandos.remover_do_lote(&lote, &sel).map(|()| format!("{} itens tirados do lote.", sel.len())),
                    IdAcao::AprovarLote => comandos.aprovar_lote(&lote).map(|()| "Lote aprovado: os registros dele ficam aprovados. Enviar ao servidor promove os documentos.".to_owned()),
                    _ => comandos.desaprovar_lote(&lote).map(|()| "Lote de volta a editável.".to_owned()),
                };
                match r {
                    Ok(t) => self.ok(t),
                    Err(e) => self.erro(e.to_string()),
                }
            }
            IdAcao::PainelDetalhe
            | IdAcao::PainelOrigens
            | IdAcao::PainelTexto
            | IdAcao::PainelHistorico => {
                let painel = match id {
                    IdAcao::PainelDetalhe => PainelDoDock::Detalhe,
                    IdAcao::PainelOrigens => PainelDoDock::Origens,
                    IdAcao::PainelTexto => PainelDoDock::Texto,
                    _ => PainelDoDock::Historico,
                };
                if let Some(i) = self.paineis_visiveis.iter().position(|x| *x == painel) {
                    self.paineis_visiveis.remove(i);
                } else {
                    self.paineis_visiveis.push(painel);
                }
            }
            IdAcao::VerTexto => {
                if !self.paineis_visiveis.contains(&PainelDoDock::Texto) {
                    self.paineis_visiveis.push(PainelDoDock::Texto);
                }
            }
            IdAcao::TrocarTema => {
                let todos = tema::temas();
                let i = todos
                    .iter()
                    .position(|t| t.id == self.tema)
                    .map_or(0, |i| (i + 1) % todos.len().max(1));
                if let Some(t) = todos.get(i) {
                    self.tema = t.id.clone();
                    tema::aplicar(ctx, &self.tema);
                    self.mensagem = Some(Mensagem {
                        texto: format!("Tema {}.", t.nome),
                        erro: false,
                    });
                }
            }
            IdAcao::CopiarHash => {
                if let Some(r) = sel.first() {
                    ctx.copy_text(r.chave.clone());
                    self.mensagem = Some(Mensagem {
                        texto: "Hash copiado.".to_owned(),
                        erro: false,
                    });
                }
            }
            IdAcao::SincronizarAgora => self.sincronizar(),
            IdAcao::MudarCategoria => {
                let Some(mov) = sel.first().cloned() else {
                    return;
                };
                let opcoes = self
                    .estacao
                    .as_ref()
                    .and_then(|e| e.0.categorias().ok())
                    .unwrap_or_default();
                let mut leitor = Leitor::novo(consulta, &mut self.cache);
                let rotulo = leitor.rotulo(&mov);
                let atual = leitor.item(&mov).ok().and_then(|i| {
                    i.as_ref().as_ref().and_then(|i| {
                        i.campos
                            .iter()
                            .find(|c| c.rotulo == "Categoria")
                            .map(|c| formato::texto_da_celula(&c.valor))
                    })
                });
                let escolhida = atual
                    .as_ref()
                    .and_then(|a| opcoes.iter().position(|o| &o.nome == a));
                self.dialogo = Some(Dialogo::MudarCategoria {
                    movimentacao: mov,
                    rotulo,
                    atual,
                    opcoes,
                    escolhida,
                });
            }
            IdAcao::RefazerAlteracao => {
                if let Some(id) = self.alteracao_recusada_selecionada() {
                    self.refazer(&id);
                }
            }
            IdAcao::DescartarAlteracao => {
                if let Some(id) = self.alteracao_recusada_selecionada() {
                    self.descartar(&id);
                }
            }
            IdAcao::RevogarEstacao => {
                if let Some((estacao, nome)) = self.estacao_ativa_selecionada() {
                    self.dialogo = Some(Dialogo::RevogarEstacao { estacao, nome });
                }
            }
            IdAcao::RenomearEstacao => {
                let Some(r) = sel.first().cloned() else {
                    return;
                };
                let nome = self
                    .estacao
                    .as_ref()
                    .and_then(|e| e.0.estacoes().ok())
                    .and_then(|v| v.into_iter().find(|e| e.alvo == r))
                    .map(|e| e.nome)
                    .unwrap_or_default();
                self.dialogo = Some(Dialogo::RenomearEstacao { estacao: r, nome });
            }
            IdAcao::EditarMovimentacao | IdAcao::RatearMovimentacao => {
                let alvo = self
                    .selecao()
                    .into_iter()
                    .find(|r| r.tipo == Tipo::Movimentacao);
                match alvo {
                    Some(alvo) if self.caixa.is_some() => {
                        use crate::caixa_ui::PedidoDaCaixa as P;
                        self.caixa_pedido(if id == IdAcao::EditarMovimentacao {
                            P::PedirEdicao(alvo)
                        } else {
                            P::PedirRateio(alvo)
                        });
                    }
                    _ => self.erro(format!(
                        "{}: {}",
                        acoes::definicao(id).rotulo,
                        crate::dinheiro::MOTIVO_FATIA_3
                    )),
                }
            }
            IdAcao::CopiarRastro => {
                if let Some(r) = self.item_aberto().cloned() {
                    let mut leitor = Leitor::novo(consulta, &mut self.cache);
                    let rotulo = leitor.rotulo(&r);
                    match leitor.rastro(&r) {
                        Ok(rastro) => {
                            ctx.copy_text(pagina::texto_do_rastro(&r, &rotulo, &rastro));
                            self.mensagem = Some(Mensagem {
                                texto: "Rastro copiado.".to_owned(),
                                erro: false,
                            });
                        }
                        Err(e) => self.erro(e),
                    }
                }
            }
            IdAcao::AbrirPdfProtegido
            | IdAcao::AbrirProtegido
            | IdAcao::RegrasDeSenha
            | IdAcao::AtualizarEstante
            | IdAcao::FazerCopiaDeSeguranca
            | IdAcao::AbrirOriginal
            | IdAcao::MostrarNoCofre
                if self.ferramentas.is_some() =>
            {
                let hash = sel.first().map(|r| r.chave.clone()).unwrap_or_default();
                let Some(f) = self.ferramentas.as_mut() else {
                    return;
                };
                let r = match id {
                    IdAcao::AbrirPdfProtegido => {
                        f.abrir_pdf_protegido();
                        Ok(())
                    }
                    IdAcao::AbrirProtegido => {
                        let so: std::collections::BTreeSet<String> =
                            sel.iter().map(|r| r.chave.clone()).collect();
                        f.abrir_pdf_protegido_de(Some(so));
                        Ok(())
                    }
                    IdAcao::RegrasDeSenha => {
                        f.regras_de_senha();
                        Ok(())
                    }
                    IdAcao::AtualizarEstante => {
                        f.atualizar_estante();
                        Ok(())
                    }
                    IdAcao::FazerCopiaDeSeguranca => {
                        f.pedir_copia();
                        Ok(())
                    }
                    IdAcao::AbrirOriginal => f.abrir_original(&hash),
                    _ => f.mostrar_no_cofre(&hash),
                };
                if let Err(e) = r {
                    self.erro(e);
                }
            }
            IdAcao::EnviarAoServidor => match self.lote_atual.clone() {
                Some(lote) => self.caixa_pedido(crate::caixa_ui::PedidoDaCaixa::EnviarLote(lote)),
                None => self.erro("Escolha um lote".to_owned()),
            },
            IdAcao::AbrirPdfProtegido
            | IdAcao::RegrasDeSenha
            | IdAcao::AtualizarEstante
            | IdAcao::FazerCopiaDeSeguranca
            | IdAcao::AbrirOriginal
            | IdAcao::MostrarNoCofre
            | IdAcao::AbrirProtegido => {
                self.erro(format!(
                    "{}: {}",
                    acoes::definicao(id).rotulo,
                    acoes::MOTIVO_NAO_LIGADO
                ));
            }
        }
    }
}

fn rotulo_da_acao(acao: &Acao) -> &'static str {
    let id = match acao {
        Acao::MarcarDocumento => IdAcao::Documento,
        Acao::Descartar => IdAcao::Descartar,
        Acao::EmDuvida => IdAcao::EmDuvida,
        Acao::CorrigirFornecedor(_) => IdAcao::CorrigirFornecedor,
        Acao::CorrigirCategoria(_) => IdAcao::CorrigirCategoria,
        Acao::CorrigirTipo(_) => IdAcao::CorrigirTipo,
        Acao::CorrigirDataEValor { .. } => IdAcao::CorrigirDataEValor,
        Acao::MarcarDuplicidade { .. } => IdAcao::MarcarDuplicidade,
        Acao::UnirConciliados { .. } => IdAcao::UnirConciliados,
        Acao::ConfirmarRecorrencia => IdAcao::ConfirmarRecorrencia,
        Acao::Aprovar => IdAcao::Aprovar,
        Acao::Rejeitar => IdAcao::Rejeitar,
        Acao::Sinalizar { .. } => IdAcao::Sinalizar,
        Acao::Responder { .. } => IdAcao::Responder,
        Acao::GuardarRegraDeSenha { .. } => return "Guardar regra de senha",
    };
    acoes::definicao(id).rotulo
}

/// As estratégias que o menu da Nova regra sugere (o campo aceita qualquer uma válida).
pub const ESTRATEGIAS_SUGERIDAS: &[&str] = &[
    "cpf_primeiros:5",
    "cpf_primeiros:4",
    "cpf_primeiros:3",
    "cpf_ultimos:5",
    "cpf_ultimos:4",
    "cpf_completo",
    "cpf_pontuado",
];

/// Monta o pedido de um diálogo confirmado.
pub fn confirmar_dialogo(d: &Dialogo) -> Result<Pedido, String> {
    match d {
        Dialogo::MudarCategoria {
            movimentacao,
            atual,
            opcoes,
            escolhida,
            ..
        } => {
            let nova = escolhida.and_then(|i| opcoes.get(i));
            let nome = nova.map(|o| o.nome.as_str()).unwrap_or("Sem categoria");
            if atual.as_deref().unwrap_or("Sem categoria") == nome {
                return Err("A categoria já é essa.".to_owned());
            }
            Ok(Pedido::Alterar(
                sbf_inventario::alteracao::PedidoDeAlteracao::MudarCategoria {
                    movimentacao: movimentacao.clone(),
                    categoria: nova.map(|o| o.alvo.clone()),
                },
            ))
        }
        Dialogo::Caixa(c) => c.confirmar().map(Pedido::Caixa),
        Dialogo::RevogarEstacao { estacao, .. } => Ok(Pedido::RevogarEstacao(estacao.clone())),
        Dialogo::RenomearEstacao { estacao, nome } => {
            let n = nome.trim();
            if n.is_empty() {
                Err("Dê um nome à estação.".to_owned())
            } else {
                Ok(Pedido::RenomearEstacao(estacao.clone(), n.to_owned()))
            }
        }
        Dialogo::Texto {
            acao, alvos, valor, ..
        } => {
            let v = valor.trim().to_owned();
            if v.is_empty() {
                return Err("Preencha o campo.".to_owned());
            }
            let (acao, motivo) = match acao {
                IdAcao::CorrigirFornecedor => (Acao::CorrigirFornecedor(v), None),
                IdAcao::CorrigirCategoria => (Acao::CorrigirCategoria(v), None),
                IdAcao::CorrigirTipo => (Acao::CorrigirTipo(v), None),
                IdAcao::Rejeitar => (Acao::Rejeitar, Some(v)),
                IdAcao::Sinalizar => (Acao::Sinalizar { pergunta: v }, None),
                IdAcao::Responder => (Acao::Responder { resposta: v }, None),
                outra => return Err(format!("{outra:?} não tem diálogo de texto")),
            };
            Ok(Pedido::Decidir(PedidoDeDecisao {
                acao,
                alvos: alvos.clone(),
                motivo,
            }))
        }
        Dialogo::DataEValor {
            alvos, data, valor, ..
        } => {
            let data = if data.trim().is_empty() {
                None
            } else {
                Some(data_iso(data.trim()).ok_or("Data inválida: use dd/mm/aaaa.")?)
            };
            let valor_centavos = if valor.trim().is_empty() {
                None
            } else {
                Some(
                    centavos_de(valor.trim())
                        .ok_or("Valor inválido: use, por exemplo, -312,44.")?,
                )
            };
            if data.is_none() && valor_centavos.is_none() {
                return Err("Preencha a data, o valor ou os dois.".to_owned());
            }
            Ok(Pedido::Decidir(PedidoDeDecisao {
                acao: Acao::CorrigirDataEValor {
                    data,
                    valor_centavos,
                },
                alvos: alvos.clone(),
                motivo: None,
            }))
        }
        Dialogo::Intervalo { de, ate, .. } => {
            let (de, ate) = (de.trim(), ate.trim());
            let valido = |c: &str| {
                c.len() == 7
                    && c.as_bytes()[4] == b'-'
                    && c[..4].parse::<u32>().is_ok()
                    && c[5..].parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
            };
            if !valido(de) || !valido(ate) {
                return Err("Use ciclos no formato AAAA-MM, por exemplo 2026-05.".to_owned());
            }
            if de > ate {
                return Err("O ciclo inicial vem depois do final.".to_owned());
            }
            Ok(Pedido::Intervalo(de.to_owned(), ate.to_owned()))
        }
        Dialogo::NovaRegra {
            fornecedor,
            tipo_de_documento,
            estrategia,
            prioridade,
            ..
        } => {
            let prioridade: i64 = if prioridade.trim().is_empty() {
                100
            } else {
                prioridade
                    .trim()
                    .parse()
                    .map_err(|_| "A prioridade é um número inteiro (padrão 100).".to_owned())?
            };
            let fornecedor = fornecedor.trim();
            if fornecedor.is_empty() {
                return Err("Diga o fornecedor.".to_owned());
            }
            let tipo = if tipo_de_documento.trim().is_empty() {
                "*".to_owned()
            } else {
                tipo_de_documento.trim().to_owned()
            };
            let estrategia = estrategia.trim();
            estrategia
                .parse::<sbf_pdf::Estrategia>()
                .map_err(|_| format!("Estratégia desconhecida: {estrategia}"))?;
            Ok(Pedido::Decidir(PedidoDeDecisao {
                acao: Acao::GuardarRegraDeSenha {
                    tipo_de_documento: tipo,
                    prioridade: Some(prioridade),
                    estrategia: estrategia.to_owned(),
                },
                alvos: vec![Ref::nova(Tipo::Fornecedor, fornecedor)],
                motivo: Some("padrão criado à mão (Ferramentas › Regras de senha)".to_owned()),
            }))
        }
        Dialogo::NovoLote { nome } => {
            let n = nome.trim();
            if n.is_empty() {
                Err("Dê um nome ao lote.".to_owned())
            } else {
                Ok(Pedido::CriarLote(n.to_owned()))
            }
        }
    }
}

/// `28/10/2026` ou `2026-10-28` → `2026-10-28`.
pub fn data_iso(texto: &str) -> Option<String> {
    let (a, m, d) = if let Some((d, resto)) = texto.split_once('/') {
        let (m, a) = resto.split_once('/')?;
        (a, m, d)
    } else {
        let mut it = texto.splitn(3, '-');
        (it.next()?, it.next()?, it.next()?)
    };
    let (a, m, d): (u32, u32, u32) = (a.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1900..=2200).contains(&a) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(format!("{a:04}-{m:02}-{d:02}"))
}

/// `-1.234,56` → `-123456`; `312` → `31200`.
pub fn centavos_de(texto: &str) -> Option<i64> {
    let t = texto.replace("R$", "").replace(['.', ' '], "");
    let negativo = t.starts_with('-');
    let t = t.trim_start_matches(['-', '+']);
    let (inteiro, frac) = t.split_once(',').unwrap_or((t, "0"));
    let frac = format!("{frac:0<2}");
    if frac.len() > 2 {
        return None;
    }
    let v = inteiro.parse::<i64>().ok()? * 100 + frac.parse::<i64>().ok()?;
    Some(if negativo { -v } else { v })
}

/// O ciclo de uma data `AAAA-MM-DD`: dia 20 em diante é o ciclo do mês; antes, o do mês anterior.
pub fn ciclo_de(data: &str) -> String {
    let mut it = data.splitn(3, '-');
    let (a, m, d) = (
        it.next()
            .and_then(|x| x.parse::<i32>().ok())
            .unwrap_or(2026),
        it.next().and_then(|x| x.parse::<i32>().ok()).unwrap_or(1),
        it.next()
            .and_then(|x| x.get(..2))
            .and_then(|x| x.parse::<i32>().ok())
            .unwrap_or(1),
    );
    let ciclo = format!("{a:04}-{m:02}");
    if d >= 20 {
        ciclo
    } else {
        ciclo_anterior(&ciclo)
    }
}

/// `2026-01` → `2025-12`.
pub fn ciclo_anterior(ciclo: &str) -> String {
    let (a, m) = ciclo.split_once('-').unwrap_or(("2026", "01"));
    let (a, m): (i32, i32) = (a.parse().unwrap_or(2026), m.parse().unwrap_or(1));
    if m == 1 {
        format!("{:04}-12", a - 1)
    } else {
        format!("{a:04}-{:02}", m - 1)
    }
}

/// Hoje em America/Sao_Paulo (UTC−3, sem horário de verão desde 2019).
pub fn hoje_em_sao_paulo() -> String {
    let segundos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        - 3 * 3600;
    let dias = segundos.div_euclid(86_400);
    // Algoritmo de dias para data civil (Howard Hinnant).
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// O filtro em uso, em palavras ("Ciclo 2026-10 · decidido por você"), ou o convite.
pub fn descricao_do_filtro(f: &Filtro, ciclo_atual: &str) -> String {
    let mut partes = Vec::new();
    if let Some((de, ate)) = &f.ciclos {
        partes.push(if de == ate {
            if de == ciclo_atual {
                format!("ciclo atual ({de})")
            } else {
                format!("ciclo {de}")
            }
        } else {
            format!("ciclos {de} a {ate}")
        });
    }
    for e in &f.estados {
        partes.push(match e.as_str() {
            "novo" => "a triar".to_owned(),
            "duvida" => "em dúvida".to_owned(),
            outro => outro.to_owned(),
        });
    }
    for t in &f.tipos {
        partes.push(format!("tipo {}", t.replace('_', " ")));
    }
    for c in &f.fontes {
        partes.push(format!("conexão {c}"));
    }
    match &f.quem_decidiu {
        Some(sbf_inventario::consulta::Quem::Usuario) => {
            partes.push("decidido por você".to_owned())
        }
        Some(sbf_inventario::consulta::Quem::Automatico(r)) if r.is_empty() => {
            partes.push("decidido pelos padrões".to_owned());
        }
        Some(q) => partes.push(format!("decidido por {}", q.rotulo())),
        None => {}
    }
    if let Some(t) = &f.texto {
        partes.push(format!("\u{201c}{t}\u{201d}"));
    }
    if partes.is_empty() {
        "Sem filtros. Use Início › Período e Filtros, ou pesquise.".to_owned()
    } else {
        format!("Filtro: {}", partes.join(" · "))
    }
}

/// O filtro ativo em palavras para Rita (sem o convite de "Sem filtros"): `None` sem filtro.
pub fn filtro_para_rita(f: &Filtro, ciclo_atual: &str) -> Option<String> {
    descricao_do_filtro(f, ciclo_atual)
        .strip_prefix("Filtro: ")
        .map(str::to_owned)
}

fn cabecalho_da_area(
    ui: &mut Ui,
    area: Area,
    pesquisa: Option<&mut String>,
    periodo: &mut Periodo,
    focar: &mut bool,
) {
    let p = tema::paleta(ui.ctx());
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            componentes::titulo(ui, areas::rotulo_da_area(area), 20.0);
            ui.label(
                RichText::new(areas::descricao_da_area(area))
                    .size(12.5)
                    .color(p.tinta_suave),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(texto) = pesquisa {
                let r = ui.add(
                    egui::TextEdit::singleline(texto)
                        .hint_text("Pesquisar nesta área (Ctrl+F)")
                        .desired_width(240.0),
                );
                if *focar {
                    r.request_focus();
                    *focar = false;
                }
                ui.label(icones::icone_cor("search", 16.0, p.tinta_suave));
            }
            // Período e filtros ficam no Ribbon (aba Início), como no protótipo.
            let _ = periodo;
        });
    });
    ui.add_space(4.0);
}

fn faixa_do_lote(
    ui: &mut Ui,
    leitor: &mut Leitor<'_>,
    lote_atual: Option<&Ref>,
    caixa: Option<&dyn crate::caixa::FonteDaCaixa>,
    pedidos: &mut Vec<Pedido>,
) {
    let p = tema::paleta(ui.ctx());
    componentes::cartao(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(icones::icone_cor("inventory_2", 16.0, p.tinta));
            ui.label(RichText::new("Lote atual").color(p.tinta_suave));
            match lote_atual {
                Some(l) => {
                    let rotulo = leitor.rotulo(l);
                    componentes::link_item(ui, l, &rotulo, pedidos);
                }
                None => {
                    ui.label(RichText::new("nenhum: crie um (Novo lote) ou abra um da lista").color(p.tinta_suave));
                }
            }
            ui.separator();
            ui.label(
                RichText::new(if caixa.is_some() {
                    "Selecione documentos ou registros em qualquer área e use Lotes › Adicionar seleção. Aprovado o lote, Enviar ao servidor sobe os documentos."
                } else {
                    "Selecione documentos ou registros em qualquer área e use Lotes › Adicionar seleção."
                })
                .size(12.0)
                .color(p.tinta_suave),
            );
            if let (Some(c), Some(l)) = (caixa, lote_atual) {
                ui.separator();
                crate::caixa_ui::envio_do_lote(ui, c, l, pedidos);
            }
        });
    });
    ui.add_space(4.0);
}

/// Depois de uma conciliação confirmada de uma ocorrência com contracheque vinculado, liga o
/// registro do salário ao crédito no inventário. Falha vira aviso discreto; a conciliação fica.
/// A busca pelo favorecido do Pix (regras de reconhecimento sobre o extrato). Sem catálogo ou
/// sem inventário ligados, não há o que buscar.
fn buscar_pelas_regras(
    plan: &mut dyn sbf_planejamento::Planejamento,
    regras: Option<&crate::regras::FonteDasRegras>,
    inventario: Option<&std::path::Path>,
    periodo: &sbf_planejamento::Periodo,
    hoje: sbf_planejamento::Data,
) -> Result<usize, String> {
    let (Some(fonte), Some(inventario)) = (regras, inventario) else {
        return Ok(0);
    };
    let mut catalogo = fonte
        .catalogo
        .lock()
        .map_err(|_| "o catálogo de padrões está ocupado".to_owned())?;
    sbf_reconhecimento::favorecido::buscar(
        plan,
        &mut catalogo,
        fonte.executor.clone(),
        &sbf_planilha::movimentos::MovimentosDaPluggy::novo(inventario),
        periodo,
        hoje,
    )
}

fn ligar_o_salario(
    plan: &dyn sbf_planejamento::Planejamento,
    ligador: Option<&dyn crate::reconhecimento::LigadorDeSalario>,
    controle: &mut crate::controle_ui::EstadoDoControle,
    conciliacao: &sbf_planejamento::Conciliacao,
) {
    let Some(sha) =
        crate::reconhecimento::contracheque_da_ocorrencia(plan, &conciliacao.ocorrencia)
    else {
        return;
    };
    if let Some(aviso) = crate::reconhecimento::ligar_ao_credito(ligador, &sha, conciliacao) {
        controle.mensagem = Some((aviso.to_owned(), false));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn clicar_numa_ocorrencia_do_registro_seleciona_e_abre_o_controle_mensal() {
        use sbf_planejamento::{Competencia, IdOcorrencia};
        let ctx = Context::default();
        let mut j = Janela::nova();
        let id = IdOcorrencia {
            recorrente: "rec_salario".into(),
            competencia: Competencia::nova(2026, 11).expect("competência"),
            parcela: None,
        };
        j.ligacao(
            &ctx,
            PedidoDeLigacao::Ocorrencia {
                ocorrencia: id.clone(),
                flutuante: true,
            },
        );
        assert_eq!(j.controle.selecionada, Some(id));
        assert_eq!(
            j.controle.navegador.ancora(),
            Competencia::nova(2026, 11).expect("competência")
        );
        assert_eq!(
            j.pedidos,
            vec![Pedido::AbrirFlutuante(Destino::AreaFutura("controle"))]
        );
    }

    #[test]
    fn clicar_numa_regra_do_registro_abre_a_area_de_regras() {
        let ctx = Context::default();
        let mut j = Janela::nova();
        j.ligacao(
            &ctx,
            PedidoDeLigacao::Regra {
                regra: "pix-da-diarista".into(),
                flutuante: false,
            },
        );
        assert_eq!(
            j.pedidos,
            vec![Pedido::Abrir(Destino::AreaFutura(crate::regras_ui::ROTA))]
        );
    }

    #[test]
    fn abrir_o_registro_sem_inventario_avisa_em_vez_de_falhar() {
        let ctx = Context::default();
        let mut j = Janela::nova();
        j.ligacao(
            &ctx,
            PedidoDeLigacao::Registro {
                movimento: "pluggy:txn_a".into(),
                flutuante: false,
            },
        );
        assert!(j.pedidos.is_empty());
        assert!(matches!(&j.controle.mensagem, Some((_, true))));
    }

    #[test]
    fn rita_recebe_o_filtro_ativo_em_palavras_e_nada_sem_filtro() {
        assert_eq!(filtro_para_rita(&Filtro::default(), "2026-10"), None);
        let f = Filtro {
            texto: Some("pix".to_owned()),
            ..Filtro::default()
        };
        assert_eq!(
            filtro_para_rita(&f, "2026-10").as_deref(),
            Some("\u{201c}pix\u{201d}")
        );
    }

    #[test]
    fn filtro_em_palavras() {
        assert!(descricao_do_filtro(&Filtro::default(), "2026-10").starts_with("Sem filtros"));
        let f = Filtro {
            ciclos: Some(("2026-10".into(), "2026-10".into())),
            estados: vec!["duvida".into()],
            quem_decidiu: Some(sbf_inventario::consulta::Quem::Usuario),
            ..Filtro::default()
        };
        assert_eq!(
            descricao_do_filtro(&f, "2026-10"),
            "Filtro: ciclo atual (2026-10) · em dúvida · decidido por você"
        );
    }

    #[test]
    fn ciclo_pelo_dia_de_corte() {
        assert_eq!(ciclo_de("2026-11-13"), "2026-10");
        assert_eq!(ciclo_de("2026-11-20"), "2026-11");
        assert_eq!(ciclo_de("2026-01-05"), "2025-12");
        assert_eq!(ciclo_anterior("2026-10"), "2026-09");
    }

    #[test]
    fn hoje_tem_formato_de_data() {
        let h = hoje_em_sao_paulo();
        assert_eq!(h.len(), 10);
        assert!(data_iso(&h).is_some());
    }

    #[test]
    fn valores_e_datas_dos_dialogos() {
        assert_eq!(centavos_de("-312,44"), Some(-31244));
        assert_eq!(centavos_de("1.234,5"), Some(123450));
        assert_eq!(centavos_de("R$ 300"), Some(30000));
        assert_eq!(centavos_de("abc"), None);
        assert_eq!(data_iso("28/10/2026").as_deref(), Some("2026-10-28"));
        assert_eq!(data_iso("2026-10-28").as_deref(), Some("2026-10-28"));
        assert_eq!(data_iso("31/13/2026"), None);
    }

    #[test]
    fn rejeitar_sem_motivo_nao_passa_e_com_motivo_vira_decisao() {
        let alvo = Ref::nova(Tipo::Registro, "7");
        let mut d = Dialogo::Texto {
            acao: IdAcao::Rejeitar,
            alvos: vec![alvo.clone()],
            rotulo: String::new(),
            valor: "  ".into(),
        };
        assert!(confirmar_dialogo(&d).is_err());
        if let Dialogo::Texto { valor, .. } = &mut d {
            *valor = "valor diferente do boleto".into();
        }
        assert_eq!(
            confirmar_dialogo(&d),
            Ok(Pedido::Decidir(PedidoDeDecisao {
                acao: Acao::Rejeitar,
                alvos: vec![alvo],
                motivo: Some("valor diferente do boleto".into())
            }))
        );
    }

    #[test]
    fn testar_conexao_e_salvar_nao_bloqueiam_e_o_resultado_chega_no_quadro() {
        use sbf_triagem::servico::TriagemFicticia;
        let ctx = egui::Context::default();
        let mut j = Janela::nova();
        j.ligar_triagem(Box::new(TriagemFicticia::nova()));
        let servico = j.triagem.servico.as_deref_mut().expect("serviço");
        servico.iniciar_teste_de_conexao();
        let nova = servico.configuracao();
        servico.iniciar_salvamento(nova);
        j.triagem.testando = true;
        j.sondar_triagem(&ctx);
        assert!(!j.triagem.testando);
        assert!(matches!(j.triagem.teste, Some(Ok(_))));
        // A última conclusão (o salvamento) é a que fica na mensagem; nenhuma foi erro.
        let m = j.mensagem.as_ref().expect("mensagem");
        assert!(!m.erro);
        assert!(m.texto.contains("salvas"), "{}", m.texto);
        // Nada sobra para o quadro seguinte.
        j.mensagem = None;
        j.sondar_triagem(&ctx);
        assert!(j.mensagem.is_none());
    }

    // ------------------------------------------------------------ releitura em segundo plano

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A `Consulta` da demonstração que conta as idas e soma `mais` aos achados (para provar de
    /// qual leitura veio o número que a tela mostra).
    struct Contada {
        dentro: crate::demonstracao::ConsultaDemonstracao,
        idas: Arc<AtomicUsize>,
        mais: i64,
    }

    impl Contada {
        fn nova(idas: &Arc<AtomicUsize>, mais: i64) -> Self {
            Self {
                dentro: crate::demonstracao::nova().0,
                idas: Arc::clone(idas),
                mais,
            }
        }
        fn ir(&self) {
            self.idas.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Consulta for Contada {
        fn tabela(
            &self,
            p: &PedidoDeTabela,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<sbf_inventario::consulta::Tabela>
        {
            self.ir();
            self.dentro.tabela(p)
        }
        fn tabela_paginada(
            &self,
            p: &PedidoDeTabela,
            i: usize,
            l: usize,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<sbf_inventario::consulta::PaginaDeTabela>
        {
            self.ir();
            self.dentro.tabela_paginada(p, i, l)
        }
        fn item(
            &self,
            a: &Ref,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<Option<sbf_inventario::consulta::Item>>
        {
            self.ir();
            self.dentro.item(a)
        }
        fn rastro(
            &self,
            a: &Ref,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<sbf_inventario::consulta::Rastro>
        {
            self.ir();
            self.dentro.rastro(a)
        }
        fn por_ciclo(
            &self,
            a: &Ref,
            f: sbf_inventario::consulta::Fonte,
            n: usize,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<
            Vec<sbf_inventario::consulta::TotalDoCiclo>,
        > {
            self.ir();
            self.dentro.por_ciclo(a, f, n)
        }
        fn visao_geral(
            &self,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<sbf_inventario::consulta::Painel>
        {
            self.ir();
            self.dentro.visao_geral()
        }
        fn relatorio(
            &self,
            p: sbf_inventario::consulta::Pergunta,
            f: sbf_inventario::consulta::Fonte,
            filtro: &Filtro,
        ) -> sbf_inventario::consulta::ResultadoDeConsulta<sbf_inventario::consulta::Painel>
        {
            self.ir();
            self.dentro.relatorio(p, f, filtro)
        }
        fn contagens(&self) -> sbf_inventario::consulta::ResultadoDeConsulta<Contagens> {
            self.ir();
            let mut c = self.dentro.contagens()?;
            c.achados += self.mais;
            Ok(c)
        }
        fn texto(&self, a: &Ref) -> sbf_inventario::consulta::ResultadoDeConsulta<Option<String>> {
            self.ir();
            self.dentro.texto(a)
        }
    }

    /// Uma janela com a releitura ligada: a leitura do quadro (`idas_do_quadro`) e a da thread
    /// (`idas_de_fundo`, que soma 1000 aos achados).
    fn janela_com_releitura() -> (Janela, Contada, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let idas_do_quadro = Arc::new(AtomicUsize::new(0));
        let idas_de_fundo = Arc::new(AtomicUsize::new(0));
        let mut j = Janela::nova();
        let de_fundo = Arc::clone(&idas_de_fundo);
        j.ligar_leitura_de_fundo(Arc::new(move || {
            Ok(Box::new(Contada::nova(&de_fundo, 1000)) as Box<dyn Consulta>)
        }));
        j.definir_intervalo_da_releitura(std::time::Duration::from_secs(3600));
        let consulta = Contada::nova(&idas_do_quadro, 0);
        (j, consulta, idas_do_quadro, idas_de_fundo)
    }

    fn pedido_da_area(area: Area) -> PedidoDeTabela {
        PedidoDeTabela::Area {
            area,
            filtro: Filtro::default(),
        }
    }

    /// O que a tela usa: as contagens da barra e o primeiro pedaço da área.
    fn desenhar(j: &mut Janela, c: &Contada) -> i64 {
        let achados = j.contagens(c).expect("contagens").achados;
        j.primeiras(c, &pedido_da_area(Area::ATriar), 0)
            .expect("tabela");
        achados
    }

    /// Dá tempo à thread da releitura e aplica o que ela trouxe.
    fn esperar_a_releitura(j: &mut Janela, ctx: &Context) {
        for _ in 0..500 {
            j.tocar_a_releitura(ctx);
            if !j.releitura_ocupada() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("a releitura não terminou");
    }

    /// O conserto da lentidão: o worker escreve em rajada e a thread do desenho não vai ao
    /// banco nenhuma vez. A tela continua com o que tinha; a thread relê uma vez só, e o número
    /// novo entra depois.
    #[test]
    fn escrita_de_fora_nao_faz_a_thread_do_desenho_reler_nada() {
        let ctx = Context::default();
        let (mut j, c, quadro, fundo) = janela_com_releitura();
        let antes = desenhar(&mut j, &c);
        assert_eq!(quadro.load(Ordering::SeqCst), 2, "contagens e o pedaço");
        j.cache.proximo_quadro();

        // Uma rajada de escritas do worker, cada uma com seus quadros.
        for _ in 0..10 {
            j.inventario_mudou_por_fora();
            j.tocar_a_releitura(&ctx);
            assert_eq!(desenhar(&mut j, &c), antes, "a tela segue com o que tinha");
            j.cache.proximo_quadro();
        }
        esperar_a_releitura(&mut j, &ctx);

        assert_eq!(
            quadro.load(Ordering::SeqCst),
            2,
            "o desenho não foi ao banco depois da abertura"
        );
        assert_eq!(j.releituras_comecadas(), 1, "a rajada virou uma releitura");
        assert_eq!(fundo.load(Ordering::SeqCst), 2, "a thread releu as duas");
        assert_eq!(desenhar(&mut j, &c), antes + 1000, "o número novo entrou");
        assert_eq!(quadro.load(Ordering::SeqCst), 2, "e sem ir ao banco");
    }

    /// Quanto mais escritas, mais releituras só depois do intervalo.
    #[test]
    fn a_releitura_respeita_o_intervalo_minimo() {
        let ctx = Context::default();
        let (mut j, c, _quadro, _fundo) = janela_com_releitura();
        j.definir_intervalo_da_releitura(std::time::Duration::from_millis(150));
        desenhar(&mut j, &c);
        j.cache.proximo_quadro();
        j.inventario_mudou_por_fora();
        esperar_a_releitura(&mut j, &ctx);
        assert_eq!(j.releituras_comecadas(), 1);
        desenhar(&mut j, &c);
        j.cache.proximo_quadro();
        j.inventario_mudou_por_fora();
        j.tocar_a_releitura(&ctx);
        assert_eq!(j.releituras_comecadas(), 1, "ainda dentro do intervalo");
        assert!(j.releitura_pendente(), "e a escrita não foi esquecida");
        std::thread::sleep(std::time::Duration::from_millis(200));
        esperar_a_releitura(&mut j, &ctx);
        assert_eq!(j.releituras_comecadas(), 2);
    }

    /// Escrita do próprio usuário (`limpar`) continua valendo na hora, e uma releitura que
    /// estava a caminho não a desfaz com dado de antes.
    #[test]
    fn escrita_do_usuario_limpa_na_hora_e_a_releitura_antiga_nao_volta() {
        let ctx = Context::default();
        let (mut j, c, quadro, _fundo) = janela_com_releitura();
        let base = desenhar(&mut j, &c);
        j.cache.proximo_quadro();
        j.inventario_mudou_por_fora();
        j.tocar_a_releitura(&ctx);
        // O usuário decide algo antes de a thread responder.
        j.atualizar();
        let antes = quadro.load(Ordering::SeqCst);
        assert_eq!(
            desenhar(&mut j, &c),
            base,
            "a leitura é nova, do banco, na hora"
        );
        assert_eq!(quadro.load(Ordering::SeqCst), antes + 2);
        esperar_a_releitura(&mut j, &ctx);
        assert_eq!(
            desenhar(&mut j, &c),
            base,
            "a resposta de antes da escrita não entra"
        );
    }

    /// O banco não abriu na thread: a releitura fica pendente e a tentativa seguinte traz o
    /// número novo, sem o desenho ir ao banco.
    #[test]
    fn releitura_que_falha_e_tentada_de_novo() {
        let ctx = Context::default();
        let (mut j, c, quadro, fundo) = janela_com_releitura();
        let tentativas = Arc::new(AtomicUsize::new(0));
        let (t, f) = (Arc::clone(&tentativas), Arc::clone(&fundo));
        j.ligar_leitura_de_fundo(Arc::new(move || {
            if t.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err("o banco não abriu".to_owned());
            }
            Ok(Box::new(Contada::nova(&f, 1000)) as Box<dyn Consulta>)
        }));
        let antes = desenhar(&mut j, &c);
        j.cache.proximo_quadro();
        j.inventario_mudou_por_fora();
        esperar_a_releitura(&mut j, &ctx);
        assert!(j.releitura_pendente(), "a falha não esquece a escrita");
        assert_eq!(desenhar(&mut j, &c), antes);

        j.definir_intervalo_da_releitura(std::time::Duration::ZERO);
        j.tocar_a_releitura(&ctx);
        esperar_a_releitura(&mut j, &ctx);
        assert_eq!(tentativas.load(Ordering::SeqCst), 2);
        assert_eq!(desenhar(&mut j, &c), antes + 1000, "o número novo entrou");
        assert_eq!(
            quadro.load(Ordering::SeqCst),
            2,
            "e o desenho não foi ao banco"
        );
    }

    /// Sem a leitura de fundo (demonstração, testes), a escrita de fora esvazia o cache.
    #[test]
    fn sem_leitura_de_fundo_a_escrita_de_fora_esvazia_o_cache() {
        let idas = Arc::new(AtomicUsize::new(0));
        let mut j = Janela::nova();
        let c = Contada::nova(&idas, 0);
        desenhar(&mut j, &c);
        j.inventario_mudou_por_fora();
        desenhar(&mut j, &c);
        assert_eq!(idas.load(Ordering::SeqCst), 4);
    }

    /// O que só é do livro-caixa não é tocado por escrita no inventário; o que é das duas
    /// fontes é esquecido; o que ninguém desenhou há dois quadros sai.
    #[test]
    fn so_o_que_depende_do_inventario_e_refeito() {
        use crate::leitura::{Dependencia, Leitura};
        assert_eq!(
            Leitura::PainelDaArea(Area::ContasECartoes, Filtro::default()).dependencia(),
            Dependencia::Livro
        );
        assert_eq!(
            Leitura::Item(Ref::nova(Tipo::Conta, "Conta Exemplo")).dependencia(),
            Dependencia::Ambas
        );
        assert_eq!(Leitura::Contagens.dependencia(), Dependencia::Inventario);

        let mut cache = Cache::default();
        let idas = Arc::new(AtomicUsize::new(0));
        let c = Contada::nova(&idas, 0);
        {
            let mut l = Leitor::novo(&c, &mut cache);
            let _ = l.contagens();
            let _ = l.item(&Ref::nova(Tipo::Conta, "Conta Exemplo"));
            let _ = l.painel_da_area(Area::ContasECartoes, &Filtro::default());
        }
        cache.proximo_quadro();
        {
            // Só as contagens e o painel continuam sendo desenhados.
            let mut l = Leitor::novo(&c, &mut cache);
            let _ = l.contagens();
            let _ = l.painel_da_area(Area::ContasECartoes, &Filtro::default());
        }
        cache.proximo_quadro();
        cache.proximo_quadro();
        {
            let mut l = Leitor::novo(&c, &mut cache);
            let _ = l.contagens();
        }
        cache.proximo_quadro();
        let pedido = cache.para_reler();
        let nomes: Vec<_> = pedido.leituras.iter().map(|(_, l, _)| l.nome()).collect();
        assert_eq!(nomes, ["contagens"]);
        // O painel do livro ficou no cache (não é refeito, não é esquecido).
        assert_eq!(cache.tamanho(), 2);
    }
}
