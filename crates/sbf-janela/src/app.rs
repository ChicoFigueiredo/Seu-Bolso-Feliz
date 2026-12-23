//! A janela do SBF sobre a `bancada-casca` (ADR-018): o [`AppSbf`] implementa `AppCasca`.
//!
//! - **Ações:** a lista única de [`crate::acoes`] vira a lista de Ações da casca (id =
//!   `codigo`), com os grupos do Ribbon; Voltar e Avançar são os da casca.
//! - **Rotas:** cada [`Destino`] vira uma rota de texto ([`Destino::rota`]); a casca guarda o
//!   histórico do centro e de cada painel flutuante.
//! - **Desenho:** as páginas, as áreas e os painéis do dock são os mesmos da [`Janela`]; as
//!   escritas continuam fora do desenho, em [`Janela::processar`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use bancada_casca::{
    Aba as AbaCasca, Acao as AcaoCasca, AppCasca, Atalho as AtalhoCasca, ConfigCasca,
    Destino as DestinoPaleta, Elo, FamiliaDeIcones, Grupo, GrupoNavegacao, ItemNavegacao, Local,
    Notificacao, PainelDock, Preferencias, Resposta, Rota, SecaoBastidores, SegmentoStatus, Textos,
    TipoResposta, Tom, ids,
};
use egui::{RichText, Ui};
use sbf_inventario::consulta::{Area, Filtro, PedidoDeTabela};
use sbf_inventario::{Comandos, Consulta, Tipo};

use crate::acoes::{self, ACOES, Aba, IdAcao};
use crate::areas;
use crate::barra_de_status::EstadoDaBarra;
use crate::componentes;
use crate::dock::PainelDoDock;
use crate::formato;
use crate::janela::{Janela, Mensagem};
use crate::navegacao::{self, Destino};
use crate::pagina::Vista;
use crate::tema;

const TOKENS: &str = include_str!("../../../docs/design/desktop/tokens.json");
const TEMAS: &str = include_str!("../../../docs/design/desktop/temas.json");
const SIMBOLOS: &[u8] = include_bytes!("../assets/fontes/MaterialSymbolsRounded-subconjunto.ttf");

/// Os nomes dos ícones que a casca usa, ligados aos do Material Symbols Rounded.
const ICONES_DA_CASCA: &[(&str, &str)] = &[
    ("voltar", "arrow_back"),
    ("avancar", "arrow_forward"),
    ("paleta", "search"),
    ("atalhos", "keyboard"),
    ("recolher", "expand_less"),
    ("expandir", "expand_more"),
    ("ribbon-classico", "view_agenda"),
    ("ribbon-simples", "view_stream"),
    ("densidade", "density_medium"),
    ("fechar", "close"),
    ("tela-cheia", "fullscreen"),
    ("foco", "center_focus_strong"),
];

/// A configuração da casca para o SBF: tokens e temas do SBF, sálvia, os ícones Material
/// (todos os do subconjunto, pelo nome, mais os nomes da casca) e o título.
pub fn config_da_casca() -> ConfigCasca {
    let mut config = ConfigCasca::nova("Seu Bolso Feliz", TOKENS, TEMAS);
    config.tema_inicial = tema::TEMA_PADRAO.to_owned();
    let mut glifos: Vec<(String, String)> = crate::icones::todos()
        .map(|(n, c)| (n.to_owned(), c.to_string()))
        .collect();
    for (casca, material) in ICONES_DA_CASCA {
        if let Some(c) = crate::icones::caractere(material) {
            glifos.push(((*casca).to_owned(), c.to_string()));
        }
    }
    config.icones = FamiliaDeIcones::com_fonte(SIMBOLOS.to_vec())
        .glifos(glifos.iter().map(|(a, b)| (a.as_str(), b.as_str())));
    config
}

/// O app do SBF dentro da casca.
pub struct AppSbf {
    pub(crate) janela: RefCell<Janela>,
    consulta: Box<dyn Consulta>,
    comandos: Box<dyn Comandos>,
    pub barra: EstadoDaBarra,
    /// A barra "Procurar ou mandar" (Ctrl+K).
    pub barra_unica: crate::barra_unica::BarraUnica,
    vistas_flutuantes: HashMap<u64, Vista>,
    paineis_visiveis: BTreeMap<String, bool>,
    tema_atual: String,
    textos: Textos,
    /// As preferências da casca lidas do arquivo, à espera de o integrador aplicá-las.
    casca_a_aplicar: Option<Preferencias>,
    /// Já passou um quadro (antes disso a casca ainda lê os painéis para as preferências).
    desenhou: bool,
    /// Onde a casca foi desenhada no arranjo enxuto, e a que altura dela a página começa:
    /// com isso a faixa verde do Ciclo encosta na barra de cima.
    pub(crate) topo_da_casca: f32,
    pub(crate) topo_da_pagina: Option<f32>,
    /// A contagem de Sem dono, lida uma vez por geração do planejamento.
    sem_dono: Option<(u64, usize)>,
    /// O painel lateral do arranjo enxuto: a aba escolhida e se a pessoa o fechou.
    lateral_ativa: Option<PainelDoDock>,
    lateral_fechada: bool,
}

impl std::fmt::Debug for AppSbf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppSbf")
            .field("barra", &self.barra)
            .finish_non_exhaustive()
    }
}

/// Ações geradas dos dados (fora da lista estática): o filtro por conexão e a escolha do tema.
const PREFIXO_FONTE: &str = "inicio.fonte.";
const PREFIXO_FONTE_TODAS: &str = "inicio.fonte-todas";
const PREFIXO_TEMA: &str = "exibir.tema.";

/// O Botão da Notificação do Controle que recarrega a grade (linha mudada por fora).
const BOTAO_RECARREGAR_CONTROLE: &str = "controle.recarregar";
/// O Botão "Desfazer" da Notificação: o prefixo, seguido dos ids das alterações.
const BOTAO_DESFAZER_CONTROLE: &str = "controle.desfazer:";

/// O id (egui) do painel lateral que a casca desenha.
const ID_DA_LATERAL: &str = "casca.dock";

/// O id do painel do dock na casca.
pub fn id_do_painel(p: PainelDoDock) -> &'static str {
    match p {
        PainelDoDock::Detalhe => "detalhe",
        PainelDoDock::Origens => "origens",
        PainelDoDock::Texto => "texto",
        PainelDoDock::Historico => "historico",
        PainelDoDock::Previa => "previa",
        PainelDoDock::Reconhecimento => "reconhecimento",
        PainelDoDock::Rita => "rita",
    }
}

fn painel_do_id(id: &str) -> Option<PainelDoDock> {
    PainelDoDock::TODOS
        .into_iter()
        .find(|p| id_do_painel(*p) == id)
}

/// O id da Ação da lista única pelo código (`triagem.documento`).
pub fn acao_do_codigo(codigo: &str) -> Option<IdAcao> {
    ACOES.iter().find(|d| d.codigo == codigo).map(|d| d.id)
}

fn atalho_da_casca(a: acoes::Atalho) -> AtalhoCasca {
    AtalhoCasca {
        ctrl: a.ctrl,
        alt: a.alt,
        shift: a.shift,
        tecla: a.tecla,
    }
}

/// As Ações que a casca já tem (Voltar e Avançar) ou que viram Ações da casca (painéis).
fn fica_de_fora(id: IdAcao) -> bool {
    matches!(
        id,
        IdAcao::Voltar
            | IdAcao::Avancar
            | IdAcao::PainelDetalhe
            | IdAcao::PainelOrigens
            | IdAcao::PainelTexto
            | IdAcao::PainelHistorico
    )
}

/// Com o Decidir ou um diálogo na frente, nenhum atalho da casca ou da janela age (Ctrl+K,
/// F10, os das Ações, os botões de voltar do mouse). As teclas sem modificador continuam: são
/// deles. Num campo de texto ficam também as de edição.
fn calar_os_atalhos(ctx: &egui::Context) {
    use egui::Key;
    let escrevendo = ctx.egui_wants_keyboard_input();
    ctx.input_mut(|i| {
        i.events.retain(|e| match e {
            egui::Event::Key { key, modifiers, .. } => {
                let de_edicao = escrevendo
                    && matches!(
                        key,
                        Key::A
                            | Key::Z
                            | Key::Y
                            | Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::Home
                            | Key::End
                            | Key::Backspace
                            | Key::Delete
                    );
                let de_funcao = (Key::F1..=Key::F12).contains(key);
                let atalho = modifiers.command || modifiers.alt || de_funcao;
                let apagar = *key == Key::Delete && !escrevendo;
                de_edicao || !(atalho || apagar)
            }
            egui::Event::PointerButton { button, .. } => !matches!(
                button,
                egui::PointerButton::Extra1 | egui::PointerButton::Extra2
            ),
            _ => true,
        });
    });
}

impl AppSbf {
    pub fn novo(
        janela: Janela,
        consulta: Box<dyn Consulta>,
        comandos: Box<dyn Comandos>,
        barra: EstadoDaBarra,
    ) -> Self {
        let mut janela = janela;
        janela.na_casca = true;
        // A leitura mostra o rótulo das contas; o planejamento da janela o mantém em dia.
        let consulta: Box<dyn Consulta> = Box::new(crate::rotulos::ConsultaRotulada::nova(
            consulta,
            janela.rotulos.clone(),
        ));
        let paineis_visiveis = PainelDoDock::TODOS
            .into_iter()
            .map(|p| {
                (
                    id_do_painel(p).to_owned(),
                    matches!(p, PainelDoDock::Detalhe | PainelDoDock::Previa),
                )
            })
            .collect();
        Self {
            janela: RefCell::new(janela),
            consulta,
            comandos,
            barra,
            barra_unica: crate::barra_unica::BarraUnica::default(),
            vistas_flutuantes: HashMap::new(),
            paineis_visiveis,
            tema_atual: tema::TEMA_PADRAO.to_owned(),
            textos: Textos::pt_br(),
            casca_a_aplicar: None,
            desenhou: false,
            topo_da_casca: 0.0,
            topo_da_pagina: None,
            sem_dono: None,
            lateral_ativa: None,
            lateral_fechada: false,
        }
    }

    /// Lembra entre aberturas a janela e o jeito do Controle mensal (o zoom é a escala da casca). Roda a cada quadro do
    /// centro; só toca o disco quando algo mudou.
    fn guardar_preferencias(&mut self, ctx: &egui::Context) {
        let j = self.janela.get_mut();
        if !j.guardador.resolvido() {
            // Sem as Ferramentas (demonstração, capturas) não há pasta de dados: nada a guardar.
            if j.ferramentas.is_none() {
                return;
            }
            let arquivo = j.arquivo_das_preferencias();
            let lidas = j.restaurar(arquivo);
            // Arquivo antigo: o zoom guardado fora da casca entra na escala (uma vez só).
            let zoom_antigo = lidas.zoom_a_migrar();
            self.casca_a_aplicar = lidas.casca_para_aplicar();
            if let Some(l) = lidas.largura_valida() {
                // A casca lê este estado ao desenhar a lateral no próximo quadro.
                ctx.data_mut(|d| {
                    d.insert_persisted(
                        egui::Id::new(ID_DA_LATERAL),
                        egui::containers::panel::PanelState {
                            outer_rect: egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(l, 0.0),
                            ),
                        },
                    );
                });
                ctx.request_repaint();
                if let Some(z) = zoom_antigo {
                    bancada_casca::pedir(ctx, bancada_casca::Pedido::Escala(z));
                }
                return;
            }
            if let Some(z) = zoom_antigo {
                bancada_casca::pedir(ctx, bancada_casca::Pedido::Escala(z));
                ctx.request_repaint();
                return;
            }
        }
        if let Some(estado) =
            egui::containers::panel::PanelState::load(ctx, egui::Id::new(ID_DA_LATERAL))
            && let Some(l) =
                crate::preferencias_da_janela::limitar_largura(estado.outer_rect.width())
        {
            j.largura_da_lateral = Some(l);
        }
        let (obs, botao) = ctx.input(|i| {
            let v = i.viewport();
            (
                crate::preferencias_da_janela::Observacao {
                    maximizada: v.maximized.unwrap_or(false),
                    tela_cheia: v.fullscreen.unwrap_or(false),
                    minimizada: v.minimized.unwrap_or(false),
                    tamanho: v.inner_rect.map(|r| [r.width(), r.height()]),
                    posicao: v.outer_rect.map(|r| [r.min.x, r.min.y]),
                },
                i.pointer.any_down(),
            )
        });
        j.estado_da_janela = j.estado_da_janela.depois_de(&obs);
        let atual = j.preferencias_atuais();
        let gravou = j
            .guardador
            .quadro_com_espera(&atual, std::time::Instant::now(), botao);
        if j.guardador.tem_pendente() {
            // Sem entrada nenhuma não vem outro quadro: peça o da hora de gravar.
            ctx.request_repaint_after(crate::preferencias_da_janela::ESPERA_DE_GRAVACAO);
        }
        if gravou.is_err() {
            j.mensagem = Some(Mensagem {
                texto: "Não deu para guardar as preferências da janela.".to_owned(),
                erro: true,
            });
        }
    }

    /// Na casca, as mensagens guardadas (da Janela, do Controle e das Regras) viram
    /// Notificações, com o Assunto da área. Os pontos que não têm o `ctx` (comandos, integrador,
    /// `avisar`) só deixam a mensagem nos campos: esta é a fila, despachada no desenho.
    fn despachar_mensagens(&mut self, ctx: &egui::Context, destino: &Destino) {
        let j = self.janela.get_mut();
        let tom = |erro: bool| if erro { Tom::Perigo } else { Tom::Sucesso };
        if let Some(m) = j.mensagem.take() {
            let assunto = areas::assunto_do_destino(destino);
            bancada_casca::notificar(ctx, Notificacao::nova(assunto, tom(m.erro), m.texto));
        }
        if let Some((texto, erro)) = j.controle.mensagem.take() {
            let mut n = Notificacao::nova("Controle", tom(erro), texto.clone());
            if erro && texto.contains("recarregue") {
                n = n.botao(BOTAO_RECARREGAR_CONTROLE, "Recarregar");
            }
            let ids = std::mem::take(&mut j.controle.desfazivel);
            if !erro && !ids.is_empty() {
                n = n.botao(
                    format!("{BOTAO_DESFAZER_CONTROLE}{}", ids.join(",")),
                    "Desfazer",
                );
            }
            bancada_casca::notificar(ctx, n);
        }
        if let Some((erro, texto)) = j.regras.tomar_mensagem() {
            bancada_casca::notificar(ctx, Notificacao::nova("Regras", tom(erro), texto));
        }
    }

    /// O arrastar de arquivos: lê o input do quadro, e ao soltar faz o painel Reconhecimento
    /// aparecer (a casca alterna painéis; só pede quando ele está fechado).
    fn arrastar(&mut self, ctx: &egui::Context) {
        let j = self.janela.get_mut();
        j.arrastar_ui(ctx);
        if std::mem::take(&mut j.reconhecimento.painel_pedido) {
            let id = id_do_painel(PainelDoDock::Reconhecimento);
            self.paineis_visiveis.insert(id.to_owned(), true);
            self.lateral_ativa = Some(PainelDoDock::Reconhecimento);
            self.lateral_fechada = false;
            // Mostra o painel E o deixa como a aba ativa da pilha (antes ele só aparecia,
            // atrás da aba aberta). O pedido é idempotente.
            bancada_casca::mostrar_painel(ctx, id);
        }
    }

    /// As preferências da casca lidas do arquivo, uma vez: o integrador as passa a
    /// `Casca::aplicar_preferencias` depois de desenhar.
    pub fn tomar_preferencias_da_casca(&mut self) -> Option<Preferencias> {
        self.casca_a_aplicar.take()
    }

    /// O app vai fechar: grava as preferências que ainda esperavam a hora (mexer e fechar em
    /// menos de um segundo não perde a mudança).
    pub fn ao_fechar(&mut self) {
        let _ = self.janela.get_mut().guardador.descarregar();
    }

    /// A janela (estado da interface), para testes e para o integrador.
    pub fn janela(&self) -> std::cell::RefMut<'_, Janela> {
        self.janela.borrow_mut()
    }

    /// Quantas perguntas Sem dono esperam (a etiqueta da barra). `None` sem planejamento.
    pub fn contagem_sem_dono(&mut self) -> Option<usize> {
        let j = self.janela.get_mut();
        let hoje = j.hoje_do_controle();
        let geracao = j.controle.geracao();
        if let Some((g, n)) = self.sem_dono
            && g == geracao
        {
            return Some(n);
        }
        let n = j
            .planejamento
            .as_ref()?
            .0
            .perguntas(hoje)
            .map(|p| {
                p.iter()
                    .filter(|p| p.motivo == sbf_planejamento::Motivo::SemDono)
                    .count()
            })
            .unwrap_or(0);
        self.sem_dono = Some((geracao, n));
        Some(n)
    }

    /// A Oficina é a tela da [`Janela`] mais o que é desta máquina: o estado, o chaveiro, a
    /// cópia e as opções (que no menu clássico ficam na aba Arquivo).
    fn pagina_da_oficina(&mut self, ui: &mut Ui, destino: &Destino, local: Local) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical()
            .id_salt("oficina")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let livre = ui.available_rect_before_wrap();
                let mut coluna = crate::lugares::coluna(livre);
                coluna.max.x = coluna.max.x.min(coluna.min.x + 900.0);
                let externo = ui;
                let mut filho = externo.new_child(egui::UiBuilder::new().max_rect(coluna));
                let ui = &mut filho;
                ui.add_space(14.0);
                let AppSbf {
                    janela, consulta, ..
                } = self;
                janela
                    .get_mut()
                    .desenhar_destino(ui, consulta.as_ref(), destino, None);
                ui.add_space(18.0);
                componentes::rotulo_de_secao(ui, "Esta estação");
                let p = tema::paleta(ui.ctx());
                for s in self.status() {
                    let cor = match s.tom {
                        Tom::Aviso | Tom::Perigo => p.aviso,
                        _ => p.tinta_suave,
                    };
                    let resposta = ui.label(RichText::new(&s.texto).color(cor));
                    if !s.dica.is_empty() {
                        resposta.on_hover_text(s.dica);
                    }
                }
                for secao in self.secoes_bastidores() {
                    egui::CollapsingHeader::new(secao.rotulo.clone())
                        .id_salt(("oficina", secao.id.clone()))
                        .show(ui, |ui| self.desenhar_bastidores(ui, &secao.id));
                }
                ui.add_space(24.0);
                // A coluna é um filho: o rolo precisa saber até onde ela foi.
                externo.expand_to_include_rect(ui.min_rect());
            });
        if local == Local::Centro {
            let j = self.janela.get_mut();
            j.dialogos_ui(&ctx, self.consulta.as_ref());
            j.ferramentas_ui(&ctx);
            self.processar(&ctx);
            self.despachar_mensagens(&ctx, destino);
        }
    }

    /// O que a janela faz antes de a casca ler o teclado: a barra única fica com o Ctrl+K e,
    /// aberta, com as setas, o Enter e o Esc.
    pub fn antes_da_casca(&mut self, ctx: &egui::Context) {
        let j = self.janela.get_mut();
        if j.decidir.is_some() || j.dialogo.is_some() {
            self.barra_unica.fechar();
            calar_os_atalhos(ctx);
            return;
        }
        self.barra_unica.teclado(ctx);
    }

    /// O que se desenha por cima da casca.
    pub fn depois_da_casca(&mut self, ctx: &egui::Context) {
        self.barra_unica_ui(ctx);
    }

    /// Sem o menu clássico não há dock: os painéis que ele mostrava (Detalhe, Prévia,
    /// Reconhecimento...) vão num painel à direita, só quando há o que mostrar.
    fn lateral(&mut self, ui: &mut egui::Ui, destino: &Destino) {
        let visivel = |p: &PainelDoDock| {
            self.paineis_visiveis
                .get(id_do_painel(*p))
                .copied()
                .unwrap_or(false)
        };
        let chamados = [PainelDoDock::Reconhecimento, PainelDoDock::Rita]
            .into_iter()
            .any(|p| visivel(&p));
        let cabe = ui.available_width() >= 900.0;
        // O Ciclo tem a sua Prova.
        let ciclo = *destino == Destino::AreaFutura(crate::lugares::ROTA_DO_CICLO);
        let ha_foco = self.janela.borrow().foco().is_some();
        if !cabe || !(chamados || (ha_foco && !ciclo)) {
            return;
        }
        let documento = matches!(destino, Destino::Item(_) | Destino::Area(Area::Documentos));
        let abas: Vec<PainelDoDock> = PainelDoDock::TODOS
            .into_iter()
            .filter(|p| visivel(p) || (documento && *p == PainelDoDock::Rita))
            .collect();
        let Some(&primeira) = abas.first() else {
            return;
        };
        if self.lateral_fechada {
            egui::Panel::right("sbf.lateral.fechada")
                .resizable(false)
                .default_size(36.0)
                .show(ui, |ui| {
                    if ui
                        .button("\u{2039}")
                        .on_hover_text("Painel lateral")
                        .clicked()
                    {
                        self.lateral_fechada = false;
                    }
                });
            return;
        }
        let mut ativa = self
            .lateral_ativa
            .filter(|p| abas.contains(p))
            .unwrap_or(primeira);
        egui::Panel::right("sbf.lateral")
            .resizable(true)
            .default_size(360.0)
            .size_range(280.0..=560.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for p in &abas {
                        if ui.selectable_label(*p == ativa, p.titulo()).clicked() {
                            ativa = *p;
                        }
                    }
                    if ui
                        .button("\u{2715}")
                        .on_hover_text("Fechar o painel")
                        .clicked()
                    {
                        self.lateral_fechada = true;
                    }
                });
                ui.separator();
                self.lateral_ativa = Some(ativa);
                self.janela
                    .get_mut()
                    .dock_ui(ui, self.consulta.as_ref(), ativa);
            });
    }

    pub fn consulta(&self) -> &dyn Consulta {
        self.consulta.as_ref()
    }

    pub(crate) fn processar(&mut self, ctx: &egui::Context) {
        let AppSbf {
            janela,
            consulta,
            comandos,
            ..
        } = self;
        janela
            .get_mut()
            .processar(ctx, consulta.as_ref(), comandos.as_mut());
    }

    fn preparar(&self, ctx: &egui::Context) {
        navegacao::marcar_na_casca(ctx);
        tema::sincronizar_com_a_casca(ctx);
    }

    fn keytips(lista: &[&acoes::DefinicaoDeAcao]) -> HashMap<IdAcao, String> {
        let mut usados: Vec<String> = Vec::new();
        let mut v = HashMap::new();
        for d in lista {
            let letras: Vec<char> = d
                .rotulo
                .chars()
                .filter(|c| c.is_alphabetic())
                .map(|c| tirar_acento(c).to_ascii_uppercase())
                .collect();
            let mut escolhido = None;
            for c in &letras {
                let k = c.to_string();
                if !usados.contains(&k) {
                    escolhido = Some(k);
                    break;
                }
            }
            // Sem letra livre no rótulo: qualquer letra livre (KeyTips de uma letra só, sem
            // prefixo ambíguo).
            if escolhido.is_none() {
                escolhido = ('A'..='Z')
                    .map(|c| c.to_string())
                    .find(|k| !usados.contains(k));
            }
            if let Some(k) = escolhido {
                usados.push(k.clone());
                v.insert(d.id, k);
            }
        }
        v
    }
}

fn tirar_acento(c: char) -> char {
    match c {
        'á' | 'à' | 'ã' | 'â' | 'Á' | 'À' | 'Ã' | 'Â' => 'A',
        'é' | 'ê' | 'É' | 'Ê' => 'E',
        'í' | 'Í' => 'I',
        'ó' | 'ô' | 'õ' | 'Ó' | 'Ô' | 'Õ' => 'O',
        'ú' | 'Ú' => 'U',
        'ç' | 'Ç' => 'C',
        outra => outra,
    }
}

/// As Ações que só aparecem dentro de um menu (Período, Filtros), não como botão.
fn filho_de_menu(id: IdAcao) -> bool {
    matches!(
        id,
        IdAcao::PeriodoAtual
            | IdAcao::PeriodoAnterior
            | IdAcao::PeriodoTodos
            | IdAcao::PeriodoIntervalo
            | IdAcao::QuemTodos
            | IdAcao::QuemVoce
            | IdAcao::QuemRegras
    ) || crate::acoes::e_filtro_de_menu(id)
}

/// Os grupos de uma aba do Ribbon, com as Ações do SBF, na ordem da lista única. É a mesma
/// composição para montar as abas e para gerar os KeyTips (únicos e sem prefixo por aba).
pub fn grupos_da_aba(aba: Aba) -> Vec<(&'static str, Vec<IdAcao>)> {
    let mut grupos: Vec<(&'static str, Vec<IdAcao>)> = Vec::new();
    for d in ACOES
        .iter()
        .filter(|d| d.aba == aba && !fica_de_fora(d.id) && !filho_de_menu(d.id))
    {
        match grupos.iter_mut().find(|(g, _)| *g == d.grupo) {
            Some((_, ids)) => ids.push(d.id),
            None => grupos.push((d.grupo, vec![d.id])),
        }
    }
    if aba == Aba::Triagem
        && let Some((_, ids)) = grupos.iter_mut().find(|(g, _)| *g == "Histórico")
    {
        ids.insert(0, IdAcao::Desfazer);
    }
    if aba == Aba::Inicio {
        grupos.push(("Dados", vec![IdAcao::Atualizar]));
    }
    grupos
}

/// Os KeyTips das Ações do SBF: uma letra, única dentro de cada aba.
pub fn keytips_das_acoes() -> HashMap<IdAcao, String> {
    let mut v = HashMap::new();
    for (aba, ..) in ABAS {
        let ids: Vec<&acoes::DefinicaoDeAcao> = grupos_da_aba(aba)
            .into_iter()
            .flat_map(|(_, ids)| ids)
            .map(acoes::definicao)
            .collect();
        v.extend(AppSbf::keytips(&ids));
    }
    v
}

/// O ícone do botão em que um grupo do Ribbon se recolhe (nomes do conjunto Material Symbols
/// embutido). Grupo novo sem entrada aqui cai em "tune", nunca no círculo neutro.
pub fn icone_do_grupo(grupo: &str) -> &'static str {
    match grupo {
        "Navegar" => "arrow_back",
        "Histórico" => "history",
        "Dados" => "refresh",
        "Pesquisa" => "search",
        "Período" => "date_range",
        "Filtros" => "filter_alt",
        "Triagem" => "fact_check",
        "Corrigir" => "edit",
        "Relacionar" => "link",
        "Interpretação" => "lightbulb",
        "Pendência" => "flag",
        "Lote" => "inventory_2",
        "Aprovação" => "verified",
        "Promoção" => "upload_file",
        "PDF protegido" => "lock",
        "Estante e cópia" => "backup",
        "Painéis" => "view_agenda",
        "Layout de tela" => "dashboard",
        "Aparência" => "palette",
        "Original" => "description",
        "Identidade" => "fingerprint",
        "Janela" => "computer",
        "Rastro" => "account_tree",
        "Sincronização" => "sync",
        "Movimentação" => "receipt_long",
        "Alterações" => "edit_note",
        "Estações" => "computer",
        "Novo" => "add_circle",
        "Compromisso" => "event",
        "Prioridade" => "flag",
        "Linha" => "table_rows",
        "Esta ocorrência" => "schedule",
        "Extrato" => "receipt_long",
        "Documentos" => "description",
        "Propostas" => "request_quote",
        _ => "tune",
    }
}

const ABAS: [(Aba, &str, &str, &str); 8] = [
    (Aba::Inicio, "inicio", "Início", "I"),
    (Aba::LivroCaixa, "livro", "Livro-caixa", "K"),
    (Aba::Triagem, "triagem", "Triagem", "T"),
    (Aba::Lotes, "lotes", "Lotes", "L"),
    (Aba::Ferramentas, "ferramentas", "Ferramentas", "F"),
    (Aba::Exibir, "exibir", "Exibir", "E"),
    (Aba::Achado, "achado", "Achado", "C"),
    (Aba::Pagina, "pagina", "Página", "P"),
];

impl AppCasca for AppSbf {
    fn acoes(&self) -> Vec<AcaoCasca> {
        let contexto = self.janela.borrow().contexto_das_acoes();
        let mut v = Vec::new();
        let conexoes = self.janela.borrow_mut().conexoes(self.consulta.as_ref());
        let todas: Vec<&acoes::DefinicaoDeAcao> =
            ACOES.iter().filter(|d| !fica_de_fora(d.id)).collect();
        let keytips = keytips_das_acoes();
        for d in todas {
            let disp = acoes::disponibilidade(d.id, &contexto);
            let mut a = AcaoCasca::nova(d.codigo, d.rotulo)
                .icone(d.icone)
                .dica(d.dica);
            if let Some(at) = d.atalho {
                a = a.atalho(atalho_da_casca(at));
            }
            if let Some(k) = keytips.get(&d.id) {
                a = a.keytip(k.clone());
            }
            if let Some(m) = disp.motivo() {
                a = a.desabilitada(m);
            }
            let j = self.janela.borrow();
            a = match d.id {
                IdAcao::Periodo => a.menu(&[
                    "inicio.periodo.atual",
                    "inicio.periodo.anterior",
                    "inicio.periodo.todos",
                    "inicio.periodo.intervalo",
                ]),
                IdAcao::PeriodoIntervalo => {
                    a.alternancia(j.periodo == crate::janela::Periodo::Intervalo)
                }
                IdAcao::FonteDoAchado => {
                    let menu: Vec<String> = std::iter::once(PREFIXO_FONTE_TODAS.to_owned())
                        .chain(
                            conexoes
                                .iter()
                                .map(|(id, _)| format!("{PREFIXO_FONTE}{id}")),
                        )
                        .collect();
                    let refs: Vec<&str> = menu.iter().map(String::as_str).collect();
                    a.menu(&refs)
                }
                IdAcao::TrocarTema => {
                    let menu: Vec<String> = tema::temas()
                        .iter()
                        .map(|t| format!("{PREFIXO_TEMA}{}", t.id))
                        .collect();
                    let refs: Vec<&str> = menu.iter().map(String::as_str).collect();
                    a.menu(&refs)
                }
                IdAcao::EstadoDoAchado => a.menu(&[
                    "inicio.estado.todos",
                    "inicio.estado.a-triar",
                    "inicio.estado.documento",
                    "inicio.estado.em-duvida",
                    "inicio.estado.descartado",
                ]),
                IdAcao::TipoDoDocumento => a.menu(&[
                    "inicio.tipo.todos",
                    "inicio.tipo.boleto",
                    "inicio.tipo.fatura",
                    "inicio.tipo.extrato",
                    "inicio.tipo.comprovante",
                    "inicio.tipo.nota-fiscal",
                    "inicio.tipo.foto",
                    "inicio.tipo.outro",
                ]),
                id if acoes::filtro_de_estado(id).is_some() => a.alternancia(
                    acoes::filtro_de_estado(id).flatten() == j.estado_do_achado.as_deref(),
                ),
                id if acoes::filtro_de_tipo(id).is_some() => a.alternancia(
                    acoes::filtro_de_tipo(id).flatten() == j.tipo_do_documento.as_deref(),
                ),
                IdAcao::QuemDecidiu => a.menu(&[
                    "inicio.quem.todos",
                    "inicio.quem.voce",
                    "inicio.quem.regras",
                ]),
                IdAcao::PeriodoAtual => {
                    a.alternancia(j.periodo == crate::janela::Periodo::CicloAtual)
                }
                IdAcao::PeriodoAnterior => {
                    a.alternancia(j.periodo == crate::janela::Periodo::CicloAnterior)
                }
                IdAcao::PeriodoTodos => {
                    a.alternancia(j.periodo == crate::janela::Periodo::TodosOsCiclos)
                }
                IdAcao::QuemTodos => a.alternancia(j.quem_decidiu.is_none()),
                IdAcao::QuemVoce => {
                    a.alternancia(j.quem_decidiu == Some(sbf_inventario::consulta::Quem::Usuario))
                }
                IdAcao::QuemRegras => a.alternancia(matches!(
                    j.quem_decidiu,
                    Some(sbf_inventario::consulta::Quem::Automatico(_))
                )),
                _ => a,
            };
            drop(j);
            v.push(a);
        }
        // As Ações do Controle mensal (só com o planejamento ligado).
        if self.janela.borrow().planejamento.is_some() {
            for d in &crate::controle::ACOES_DO_CONTROLE {
                let disp = self.janela.borrow().controle_disponibilidade(d.id);
                let mut a = AcaoCasca::nova(d.codigo, d.rotulo)
                    .icone(d.icone)
                    .dica(d.dica)
                    .keytip(d.keytip)
                    .atalho(AtalhoCasca {
                        ctrl: d.atalho.ctrl,
                        alt: d.atalho.alt,
                        shift: d.atalho.shift,
                        tecla: d.atalho.tecla,
                    });
                if let Err(m) = disp {
                    a = a.desabilitada(m);
                }
                v.push(a);
            }
        }
        // As Ações geradas dos dados: uma por conexão (filtro) e uma por tema.
        let fonte_atual = self.janela.borrow().fonte.clone();
        v.push(
            AcaoCasca::nova(PREFIXO_FONTE_TODAS, "Todas as conexões")
                .icone("list_alt")
                .alternancia(fonte_atual.is_none()),
        );
        for (id, nome) in &conexoes {
            v.push(
                AcaoCasca::nova(format!("{PREFIXO_FONTE}{id}"), nome.clone())
                    .icone("cable")
                    .dica(format!("Só o que veio de {nome}"))
                    .alternancia(fonte_atual.as_deref() == Some(id.as_str())),
            );
        }
        for t in tema::temas() {
            v.push(
                AcaoCasca::nova(
                    format!("{PREFIXO_TEMA}{}", t.id),
                    format!("{} · {}", t.nome, t.familia),
                )
                .icone("palette")
                .alternancia(t.id == self.tema_atual),
            );
        }
        v
    }

    fn abas(&self) -> Vec<AbaCasca> {
        let contexto = self.janela.borrow().contexto_das_acoes();
        let achado = contexto.selecao.len() == 1
            && matches!(contexto.selecao[0].tipo, Tipo::Achado | Tipo::Documento);
        let pagina = contexto.item_aberto.is_some();
        let mut abas = Vec::new();
        for (aba, id, rotulo, keytip) in ABAS {
            let mut a = AbaCasca::nova(id, rotulo, keytip);
            match aba {
                Aba::Achado => a = a.contextual(achado),
                Aba::Pagina => a = a.contextual(pagina),
                _ => {}
            }
            let grupos: Vec<(&str, Vec<&str>)> = grupos_da_aba(aba)
                .into_iter()
                .map(|(g, ids)| {
                    (
                        g,
                        ids.into_iter()
                            .map(|i| acoes::definicao(i).codigo)
                            .collect(),
                    )
                })
                .collect();
            let mut painel_ids: Vec<String> = Vec::new();
            let mut ribbon_ids: Vec<&str> = Vec::new();
            if aba == Aba::Exibir {
                // A Rita saiu do menu: fala-se com ela pela barra (Ctrl+K).
                painel_ids = self
                    .paineis()
                    .iter()
                    .filter(|p| p.id != id_do_painel(PainelDoDock::Rita))
                    .map(|p| ids::painel(&p.id))
                    .collect();
                ribbon_ids = vec![
                    ids::RIBBON_CLASSICO,
                    ids::RIBBON_SIMPLES,
                    ids::RIBBON_RECOLHER,
                    ids::DENSIDADE_COMPACTA,
                    ids::TELA_CHEIA,
                    ids::MODO_FOCO,
                ];
            }
            if !painel_ids.is_empty() {
                let refs: Vec<&str> = painel_ids.iter().map(String::as_str).collect();
                a = a.grupo(
                    Grupo::novo("exibir.paineis", "Painéis", &refs)
                        .icone(icone_do_grupo("Painéis")),
                );
                a = a.grupo(
                    Grupo::novo("exibir.layout", "Layout de tela", &ribbon_ids)
                        .icone(icone_do_grupo("Layout de tela")),
                );
            }
            for (g, ids_do_grupo) in &grupos {
                let id_grupo = format!("{id}.{}", g.to_lowercase().replace(' ', "-"));
                a = a.grupo(Grupo::novo(id_grupo, *g, ids_do_grupo).icone(icone_do_grupo(g)));
            }
            abas.push(a);
        }
        if self.janela.borrow().planejamento.is_some() {
            let mut a = AbaCasca::nova("controle", "Controle", "M");
            let mut grupos: Vec<(&str, Vec<&str>)> = Vec::new();
            for d in &crate::controle::ACOES_DO_CONTROLE {
                match grupos.iter_mut().find(|(g, _)| *g == d.grupo) {
                    Some((_, ids)) => ids.push(d.codigo),
                    None => grupos.push((d.grupo, vec![d.codigo])),
                }
            }
            for (g, ids_do_grupo) in &grupos {
                let id_grupo = format!("controle.{}", g.to_lowercase().replace(' ', "-"));
                a = a.grupo(Grupo::novo(id_grupo, *g, ids_do_grupo).icone(icone_do_grupo(g)));
            }
            // A aba do Controle vai primeiro: é a primeira tela.
            abas.insert(0, a);
        }
        abas
    }

    fn acesso_rapido(&self) -> Vec<String> {
        vec![
            acoes::definicao(IdAcao::Desfazer).codigo.to_owned(),
            acoes::definicao(IdAcao::Atualizar).codigo.to_owned(),
            ids::PALETA.to_owned(),
        ]
    }

    fn navegacao(&self) -> Vec<GrupoNavegacao> {
        let contagens = {
            let mut j = self.janela.borrow_mut();
            j.contagens(self.consulta.as_ref())
        };
        let sem_dono = self.janela.borrow().sem_dono();
        let futura = |id: &str| {
            areas::area_futura(id).map(|a| {
                ItemNavegacao::novo(a.id, a.rotulo, a.icone)
                    .indisponivel(format!("fatia {}", a.fatia), a.motivo)
            })
        };
        let futuras = |ids: &[&str]| ids.iter().filter_map(|i| futura(i)).collect::<Vec<_>>();
        let real = |a: Area| {
            ItemNavegacao::novo(
                areas::rota_da_area(a),
                areas::rotulo_da_area(a),
                areas::icone_da_area(a),
            )
        };
        // Hoje e Recorrentes saíram do menu: o Ciclo os absorve (spec 19, §6).
        let mut dinheiro: Vec<ItemNavegacao> = areas::AREAS_DE_DINHEIRO
            .iter()
            .filter(|a| !matches!(a, Area::Hoje | Area::Recorrentes))
            .map(|a| real(*a))
            .collect();
        dinheiro.push(real(Area::Relatorios));
        let estacao = {
            let mut item = real(Area::Sincronizacao);
            let recusadas = self
                .janela
                .borrow()
                .estacao
                .as_ref()
                .and_then(|e| e.0.alteracoes(true).ok())
                .map(|v| {
                    v.iter()
                        .filter(|a| {
                            a.estado == sbf_inventario::alteracao::EstadoDaAlteracao::Recusada
                        })
                        .count()
                })
                .unwrap_or(0);
            if recusadas > 0 {
                item = item.contagem(recusadas as u64);
            }
            vec![item]
        };
        let sugestoes = {
            let mut j = self.janela.borrow_mut();
            j.primeiras(
                self.consulta.as_ref(),
                &PedidoDeTabela::Area {
                    area: Area::SugestoesDeConciliacao,
                    filtro: Filtro::default(),
                },
                1000,
            )
            .map(|c| c.total as i64)
            .unwrap_or(0)
        };
        let inventario = areas::AREAS_DO_INVENTARIO
            .iter()
            .map(|a| {
                let mut item = ItemNavegacao::novo(
                    areas::rota_da_area(*a),
                    areas::rotulo_da_area(*a),
                    areas::icone_da_area(*a),
                );
                let n = contagens.as_ref().and_then(|c| match a {
                    Area::ATriar => Some(c.a_triar),
                    Area::EmDuvida => Some(c.em_duvida),
                    Area::Documentos => Some(c.documentos),
                    _ => None,
                });
                let n = n.or((*a == Area::SugestoesDeConciliacao).then_some(sugestoes));
                if let Some(n) = n {
                    item = item.contagem(n.max(0) as u64);
                }
                item
            })
            .collect();
        let mut grupos = vec![
            GrupoNavegacao::novo("Dinheiro", dinheiro)
                .selo("fatia 2")
                .recolhivel(),
            GrupoNavegacao::novo("Documentos", {
                // As Regras de reconhecimento (spec 13) já funcionam: sem selo de fatia.
                // Sem dono substitui a Caixa de entrada (spec 19 §6), que segue
                // alcançável por lá ("Ver tudo o que chegou").
                let mut v = vec![
                    ItemNavegacao::novo(crate::sem_dono_ui::ROTA, "Sem dono", "help")
                        .contagem(sem_dono),
                ];
                v.push(ItemNavegacao::novo(
                    crate::regras_ui::ROTA,
                    "Padrões de reconhecimento",
                    "rule",
                ));
                v
            })
            .recolhivel(),
            GrupoNavegacao::novo("Inventário", inventario)
                .selo("fatia 1")
                .recolhivel(),
            GrupoNavegacao::novo("Fontes", {
                // Conexões (Telegram, Pluggy, pastas) e Roteiros (spec 10, C1) já funcionam: os
                // itens não levam o selo de fatia.
                let mut v = vec![ItemNavegacao::novo("conexoes", "Conexões", "hub")];
                v.extend(futuras(&["alertas"]));
                v.push(ItemNavegacao::novo("roteiros", "Roteiros", "route"));
                v
            })
            .recolhivel(),
            GrupoNavegacao::novo("Estação", estacao).recolhivel(),
            GrupoNavegacao::novo("Análise", {
                // Perguntar e Pontos de atenção funcionam (spec 10); Destinatários chega depois.
                let mut v: Vec<ItemNavegacao> = ["perguntar", "pontos"]
                    .iter()
                    .filter_map(|id| areas::area_futura(id))
                    .map(|a| ItemNavegacao::novo(a.id, a.rotulo, a.icone))
                    .collect();
                v.extend(futuras(&["destinatarios"]));
                v
            })
            .recolhivel(),
        ];
        grupos.push(GrupoNavegacao::novo(
            "Oficina",
            vec![ItemNavegacao::novo(
                crate::lugares::ROTA_DA_OFICINA,
                "Oficina",
                "tune",
            )],
        ));
        // O Controle mensal é o primeiro grupo quando o planejamento está ligado.
        if self.janela.borrow().planejamento.is_some() {
            grupos.insert(
                0,
                GrupoNavegacao::novo(
                    "Controle",
                    vec![
                        ItemNavegacao::novo("controle", "Controle mensal", "calendar_month"),
                        ItemNavegacao::novo(
                            crate::contas_ui::ROTA,
                            "Contas do planejamento",
                            "account_balance",
                        ),
                    ],
                )
                .recolhivel(),
            );
        }
        grupos
    }

    fn destinos(&self) -> Vec<DestinoPaleta> {
        // A Paleta acha também fornecedores e lotes pelo nome.
        let mut v = Vec::new();
        let mut j = self.janela.borrow_mut();
        let consulta = self.consulta.as_ref();
        for (area, tipo) in [
            (Area::Fornecedores, "Fornecedor"),
            (Area::Lotes, "Lote"),
            (Area::Pendencias, "Pendência"),
        ] {
            let Ok(c) = j.primeiras(
                consulta,
                &PedidoDeTabela::Area {
                    area,
                    filtro: Filtro::default(),
                },
                500,
            ) else {
                continue;
            };
            for l in c.tabela.linhas.iter().take(500) {
                if let Some(alvo) = &l.alvo {
                    let rotulo = l
                        .celulas
                        .first()
                        .map(formato::texto_da_celula)
                        .unwrap_or_else(|| alvo.chave.clone());
                    let mut d =
                        DestinoPaleta::novo(Destino::Item(alvo.clone()).rota(), rotulo, tipo);
                    d.icone = alvo.tipo.icone().to_owned();
                    v.push(d);
                }
            }
        }
        v
    }

    fn rota_inicial(&self) -> Rota {
        if self.janela.borrow().planejamento.is_some() {
            return Rota::nova(Destino::AreaFutura("controle").rota());
        }
        Rota::nova(Destino::Area(Area::VisaoGeral).rota())
    }

    fn trilha(&self, rota: &Rota) -> Vec<Elo> {
        let Some(destino) = Destino::da_rota(rota.como_texto()) else {
            return vec![Elo::texto(rota.como_texto())];
        };
        match &destino {
            Destino::Item(r) => {
                let mut v = Vec::new();
                if let Some(d) = areas::destino_do_tipo(r.tipo) {
                    v.push(Elo::texto(areas::grupo_de(&d)));
                    v.push(Elo::link(areas::rotulo_do_destino(&d), d.rota()));
                }
                let rotulo = self.janela.borrow_mut().rotulo(self.consulta.as_ref(), r);
                v.push(Elo::texto(rotulo));
                v
            }
            Destino::Total { titulo, .. } => vec![Elo::texto("Total"), Elo::texto(titulo.clone())],
            outro => vec![
                Elo::texto(areas::grupo_de(outro)),
                Elo::texto(areas::rotulo_do_destino(outro)),
            ],
        }
    }

    fn desenhar_pagina(&mut self, ui: &mut Ui, rota: &Rota, local: Local) {
        self.preparar(ui.ctx());
        let ctx = ui.ctx().clone();
        if local == Local::Centro {
            self.processar(&ctx);
        }
        let Some(destino) = Destino::da_rota(rota.como_texto()) else {
            componentes::aviso(
                ui,
                "help",
                &format!("Página desconhecida: {rota}"),
                Tom::Aviso,
            );
            return;
        };
        if local == Local::Centro {
            let topo = ui.cursor().top() - self.topo_da_casca;
            if self.topo_da_pagina != Some(topo) {
                self.topo_da_pagina = Some(topo);
                ctx.request_repaint();
            }
            self.guardar_preferencias(&ctx);
            self.arrastar(&ctx);
            self.despachar_mensagens(&ctx, &destino);
        }
        if destino == Destino::AreaFutura(crate::lugares::ROTA_DA_OFICINA) {
            self.pagina_da_oficina(ui, &destino, local);
            return;
        }
        if local == Local::Centro && self.janela.get_mut().enxuta {
            self.lateral(ui, &destino);
        }
        let AppSbf {
            janela,
            consulta,
            vistas_flutuantes,
            desenhou,
            ..
        } = self;
        let janela = janela.get_mut();
        // No Ciclo sem o menu clássico, a página vai de borda a borda, como no protótipo.
        let mut borda_a_borda;
        let ui = if local == Local::Centro
            && janela.enxuta
            && destino == Destino::AreaFutura(crate::lugares::ROTA_DO_CICLO)
        {
            let livre = ui.available_rect_before_wrap();
            let cheia = egui::Rect::from_min_max(
                livre.min - egui::vec2(12.0, 0.0),
                livre.max + egui::vec2(12.0, 6.0),
            );
            borda_a_borda = ui.new_child(egui::UiBuilder::new().max_rect(cheia));
            borda_a_borda.set_clip_rect(cheia);
            &mut borda_a_borda
        } else if local == Local::Centro
            && janela.enxuta
            && matches!(destino, Destino::Area(a) if crate::lugares::aba_do_dinheiro(a).is_some())
        {
            // O Dinheiro fica na mesma coluna centrada do Ciclo.
            let coluna = crate::lugares::coluna(ui.available_rect_before_wrap());
            borda_a_borda = ui.new_child(egui::UiBuilder::new().max_rect(coluna));
            borda_a_borda.add_space(14.0);
            &mut borda_a_borda
        } else {
            ui
        };
        match local {
            Local::Centro => {
                *desenhou = true;
                if let Destino::Area(a) = destino {
                    crate::lugares::abas(ui, a);
                }
                janela.desenhar_destino(ui, consulta.as_ref(), &destino, None);
                janela.dialogos_ui(&ctx, consulta.as_ref());
                janela.ferramentas_ui(&ctx);
                janela.previas_ui(&ctx, consulta.as_ref());
                janela.rita_flutuante_ui(&ctx, consulta.as_ref());
            }
            Local::Flutuante(id) => {
                let vista = vistas_flutuantes.entry(id).or_default();
                janela.desenhar_destino(ui, consulta.as_ref(), &destino, Some(vista));
            }
        }
        if local == Local::Centro {
            self.processar(&ctx);
            self.despachar_mensagens(&ctx, &destino);
        }
    }

    fn paineis(&self) -> Vec<PainelDock> {
        // A tela Ciclo tem a sua Prova: o dock só aparece nela quando o Reconhecimento ou a
        // Rita foram chamados. Lista vazia não desmonta o dock, só não o desenha.
        let aberto = |p| {
            self.paineis_visiveis
                .get(id_do_painel(p))
                .copied()
                .unwrap_or(false)
        };
        if self.desenhou
            && self.janela.borrow().controle_no_centro()
            && !aberto(PainelDoDock::Reconhecimento)
            && !aberto(PainelDoDock::Rita)
        {
            return Vec::new();
        }
        PainelDoDock::TODOS
            .into_iter()
            .map(|p| {
                // Três pilhas, uma embaixo da outra: Detalhe (com Origens e Texto), Prévia
                // e Histórico.
                let pilha = match p {
                    PainelDoDock::Previa => 1,
                    PainelDoDock::Historico => 2,
                    _ => 0,
                };
                let mut d = PainelDock::novo(id_do_painel(p), p.titulo(), pilha).icone(p.icone());
                // O Histórico de decisões abre fechado: o Detalhe do Controle mensal (tabelas
                // de rubricas, documentos) precisa da altura, e `Ver decisões` o abre.
                if matches!(
                    p,
                    PainelDoDock::Origens
                        | PainelDoDock::Texto
                        | PainelDoDock::Historico
                        | PainelDoDock::Reconhecimento
                        | PainelDoDock::Rita
                ) {
                    d = d.escondido();
                }
                d
            })
            .collect()
    }

    fn desenhar_painel(&mut self, ui: &mut Ui, id: &str) {
        self.preparar(ui.ctx());
        if let Some(p) = painel_do_id(id) {
            let AppSbf {
                janela, consulta, ..
            } = self;
            janela.get_mut().dock_ui(ui, consulta.as_ref(), p);
        }
    }

    fn status(&self) -> Vec<SegmentoStatus> {
        let contagens = self.janela.borrow_mut().contagens(self.consulta.as_ref());
        let traco = |v: &Option<String>| v.clone().unwrap_or_else(|| "—".to_owned());
        let mut v = vec![
            SegmentoStatus::novo("inventario", self.barra.inventario.clone()).icone("inventory_2"),
        ];
        if let Some(c) = contagens {
            v.push(
                SegmentoStatus::novo(
                    "achados",
                    format!("{} achados", formato::inteiro(c.achados)),
                )
                .icone("find_in_page"),
            );
            v.push(
                SegmentoStatus::novo(
                    "documentos",
                    format!("{} documentos", formato::inteiro(c.documentos)),
                )
                .icone("task_alt"),
            );
            v.push(
                SegmentoStatus::novo(
                    "em-duvida",
                    format!("{} em dúvida", formato::inteiro(c.em_duvida)),
                )
                .icone("help"),
            );
            v.push(
                SegmentoStatus::novo(
                    "a-triar",
                    format!("{} a triar", formato::inteiro(c.a_triar)),
                )
                .icone("schedule")
                .clicavel(),
            );
        }
        let (sinc, hoje) = {
            let j = self.janela.borrow();
            (j.estado_da_sincronizacao(), j.hoje.clone())
        };
        let segmento = match &sinc {
            Some(e) => {
                let (texto, icone, aviso) = crate::dinheiro::texto_da_barra(e, &hoje);
                let mut s = SegmentoStatus::novo("sincronizacao", texto)
                    .icone(icone)
                    .clicavel();
                if aviso {
                    s = s.tom(Tom::Aviso);
                }
                if let Some(x) = crate::dinheiro::explicacao(e) {
                    s = s.dica(x);
                }
                s
            }
            None => SegmentoStatus::novo("sincronizacao", "Estação não pareada")
                .icone("cloud_off")
                .clicavel()
                .dica(crate::acoes::MOTIVO_SEM_ESTACAO),
        };
        v.push(segmento);
        let (chaveiro, ultima_copia) = {
            let j = self.janela.borrow();
            match &j.ferramentas {
                Some(f) => (
                    f.texto_do_chaveiro()
                        .or_else(|| self.barra.chaveiro.clone()),
                    f.ultima_copia
                        .clone()
                        .or_else(|| self.barra.ultima_copia.clone()),
                ),
                None => (self.barra.chaveiro.clone(), self.barra.ultima_copia.clone()),
            }
        };
        v.push(
            SegmentoStatus::novo("chaveiro", format!("Chaveiro {}", traco(&chaveiro))).icone("key"),
        );
        let disco = format!("Disco cifrado: {}", traco(&self.barra.disco_cifrado));
        v.push(match &self.barra.aviso_de_disco {
            Some(aviso) => SegmentoStatus::novo("disco", disco)
                .icone("warning")
                .tom(Tom::Aviso)
                .dica(aviso.clone()),
            None => SegmentoStatus::novo("disco", disco).icone("hard_drive"),
        });
        v.push(
            SegmentoStatus::novo("copia", format!("Última cópia: {}", traco(&ultima_copia)))
                .icone("backup"),
        );
        if let Some(w) = &self.barra.worker {
            let parado = w.ends_with("parado");
            v.push(
                SegmentoStatus::novo("worker", w.clone())
                    .icone(if parado { "sync_disabled" } else { "sync" })
                    .dica(
                        "O worker local coleta pastas e nuvens e roda a triagem com a janela \
                         fechada. `sbf worker instalar` o liga como serviço do usuário.",
                    ),
            );
        }
        if let Some(s) = &self.barra.selo {
            v.push(
                SegmentoStatus::novo("selo", s.clone())
                    .icone("info")
                    .tom(Tom::Info)
                    .a_direita(),
            );
        }
        v.push(
            SegmentoStatus::novo("versao", format!("sbf {}", env!("CARGO_PKG_VERSION")))
                .a_direita(),
        );
        v
    }

    fn secoes_bastidores(&self) -> Vec<SecaoBastidores> {
        vec![
            SecaoBastidores::nova("inventario", "Inventário", "inventory_2"),
            SecaoBastidores::nova("chaveiro", "Chaveiro", "key"),
            SecaoBastidores::nova("estante", "Estante e cópia de segurança", "backup"),
            SecaoBastidores::nova("opcoes", "Opções", "tune"),
            SecaoBastidores::nova("sobre", "Sobre", "info"),
        ]
    }

    fn desenhar_bastidores(&mut self, ui: &mut Ui, id: &str) {
        self.preparar(ui.ctx());
        let p = tema::paleta(ui.ctx());
        let linha = |ui: &mut Ui, rotulo: &str, valor: String| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(rotulo).color(p.tinta_suave));
                ui.label(valor);
            });
        };
        match id {
            "inventario" => {
                componentes::titulo(ui, "Inventário", 18.0);
                linha(ui, "Aberto", self.barra.inventario.clone());
                if let Some(c) = self.janela.get_mut().contagens(self.consulta.as_ref()) {
                    linha(ui, "Achados", formato::inteiro(c.achados));
                    linha(ui, "Documentos", formato::inteiro(c.documentos));
                }
            }
            "chaveiro" if self.janela.get_mut().ferramentas.is_some() => {
                componentes::titulo(ui, "Chaveiro", 18.0);
                if let Some(f) = self.janela.get_mut().ferramentas.as_mut() {
                    f.chaveiro_ui(ui);
                }
            }
            "estante" if self.janela.get_mut().ferramentas.is_some() => {
                componentes::titulo(ui, "Estante e cópia de segurança", 18.0);
                if let Some(f) = self.janela.get_mut().ferramentas.as_mut() {
                    f.destinos_ui(ui);
                    linha(
                        ui,
                        "Última cópia",
                        f.ultima_copia.clone().unwrap_or_else(|| "—".into()),
                    );
                }
            }
            "chaveiro" => {
                componentes::titulo(ui, "Chaveiro", 18.0);
                linha(
                    ui,
                    "Estado",
                    self.barra.chaveiro.clone().unwrap_or_else(|| "—".into()),
                );
                ui.label(RichText::new("Os rótulos dos segredos aparecem aqui; os valores, nunca. Importar o cofre.enc chega quando o chaveiro for ligado a esta janela.").color(p.tinta_suave));
                if !self
                    .janela
                    .get_mut()
                    .roteiros
                    .rotulos_da_demonstracao()
                    .is_empty()
                {
                    ui.add_space(12.0);
                    self.janela.get_mut().roteiros.senhas_da_demonstracao_ui(ui);
                }
            }
            "estante" => {
                componentes::titulo(ui, "Estante e cópia de segurança", 18.0);
                linha(
                    ui,
                    "Última cópia",
                    self.barra
                        .ultima_copia
                        .clone()
                        .unwrap_or_else(|| "—".into()),
                );
                ui.label(RichText::new("Configure o destino no Google Drive para habilitar Atualizar estante e Fazer cópia de segurança.").color(p.tinta_suave));
            }
            "opcoes" => {
                componentes::titulo(ui, "Opções", 18.0);
                carimbo_de_versao_ui(ui);
                ui.add_space(12.0);
                bancada_casca::vista::opcoes_de_aparencia(ui, &self.textos);
                ui.add_space(12.0);
                opcoes_da_previa(ui, &mut self.janela.get_mut().previas);
                if let Some(f) = self.janela.get_mut().ferramentas.as_mut() {
                    ui.add_space(12.0);
                    f.nuvens_ui(ui);
                    ui.add_space(12.0);
                    f.worker_ui(ui);
                    ui.add_space(12.0);
                    f.mensageiros_ui(ui);
                }
                ui.add_space(12.0);
                let janela = self.janela.get_mut();
                let mut pedidos = Vec::new();
                crate::triagem::opcoes_ia(ui, &mut janela.triagem, &mut pedidos);
                ui.add_space(12.0);
                crate::triagem::opcoes_chaves(ui, &mut janela.triagem, &mut pedidos);
                for p in pedidos {
                    janela.pedir(p);
                }
            }
            _ => {
                componentes::titulo(ui, "Seu Bolso Feliz", 18.0);
                linha(ui, "Versão", env!("CARGO_PKG_VERSION").to_owned());
                carimbo_de_versao_ui(ui);
                ui.label(RichText::new("Fatia 2: o inventário e o livro-caixa (só leitura, mais mudar a categoria) no desktop. Fontes Manrope e Instrument Serif (OFL) e Material Symbols Rounded (Apache-2.0).").color(p.tinta_suave));
            }
        }
    }

    fn ao_executar(&mut self, ctx: &egui::Context, id: &str) {
        if id == PREFIXO_FONTE_TODAS {
            self.janela.get_mut().fonte = None;
            return;
        }
        if let Some(fonte) = id.strip_prefix(PREFIXO_FONTE) {
            self.janela.get_mut().fonte = Some(fonte.to_owned());
            return;
        }
        if let Some(t) = id.strip_prefix(PREFIXO_TEMA) {
            bancada_casca::pedir(ctx, bancada_casca::Pedido::Tema(t.to_owned()));
            return;
        }
        if let Some(a) = crate::controle::acao_do_codigo(id) {
            self.janela
                .get_mut()
                .pedir(crate::navegacao::Pedido::Controle(
                    crate::controle_ui::PedidoDoControle::Acao(a),
                ));
            self.processar(ctx);
            return;
        }
        let Some(acao) = acao_do_codigo(id) else {
            return;
        };
        match acao {
            IdAcao::VerDecisoes | IdAcao::VerTexto => {
                let painel = if acao == IdAcao::VerDecisoes {
                    "historico"
                } else {
                    "texto"
                };
                if !self.paineis_visiveis.get(painel).copied().unwrap_or(false) {
                    bancada_casca::executar(ctx, ids::painel(painel));
                }
            }
            IdAcao::TrocarTema => {
                let todos = tema::temas();
                let i = todos
                    .iter()
                    .position(|t| t.id == self.tema_atual)
                    .map_or(0, |i| (i + 1) % todos.len().max(1));
                if let Some(t) = todos.get(i) {
                    bancada_casca::pedir(ctx, bancada_casca::Pedido::Tema(t.id.clone()));
                }
            }
            outra => {
                self.janela.get_mut().executar(outra);
                self.processar(ctx);
            }
        }
    }

    fn ao_abrir_rota(&mut self, ctx: &egui::Context, rota: &Rota, local: Local) {
        if local != Local::Centro {
            return;
        }
        if let Some(d) = Destino::da_rota(rota.como_texto()) {
            // O Ribbon mostra as Ações da área aberta (ADR-018).
            let aba = match &d {
                Destino::Area(
                    Area::ATriar | Area::EmDuvida | Area::Documentos | Area::Registros,
                ) => Some("triagem"),
                Destino::Area(Area::Lotes) => Some("lotes"),
                Destino::Area(a) if a.e_do_livro_caixa() || *a == Area::Sincronizacao => {
                    Some("livro")
                }
                Destino::Item(r)
                    if matches!(r.tipo, Tipo::Movimentacao | Tipo::Estacao | Tipo::Alteracao) =>
                {
                    Some("livro")
                }
                Destino::Item(r)
                    if matches!(r.tipo, Tipo::Achado | Tipo::Documento | Tipo::Registro) =>
                {
                    Some("triagem")
                }
                Destino::Item(r) if r.tipo == Tipo::Lote => Some("lotes"),
                Destino::AreaFutura("controle" | crate::contas_ui::ROTA) => Some("controle"),
                _ => None,
            };
            if let Some(aba) = aba {
                bancada_casca::pedir(ctx, bancada_casca::Pedido::AbrirAba(aba.to_owned()));
            }
            self.janela.get_mut().ao_abrir_no_centro(d);
        }
    }

    fn ao_responder_notificacao(&mut self, _ctx: &egui::Context, resposta: Resposta) {
        let TipoResposta::Botao(id) = resposta.tipo else {
            return;
        };
        if id == BOTAO_RECARREGAR_CONTROLE {
            self.janela.get_mut().controle.recarregar();
        } else if let Some(ids) = id.strip_prefix(BOTAO_DESFAZER_CONTROLE) {
            let ids = ids.split(',').map(str::to_owned).collect();
            self.janela
                .get_mut()
                .controle_pedido(crate::controle_ui::PedidoDoControle::Desfazer(ids));
        }
    }

    fn ao_mudar_preferencias(&mut self, preferencias: &Preferencias) {
        // Enquanto as lidas esperam para ser aplicadas, o que chega é o de fábrica.
        if self.casca_a_aplicar.is_none() {
            self.janela.get_mut().casca_guardada = Some(preferencias.clone());
        }
        self.paineis_visiveis = preferencias.paineis_visiveis.clone();
        self.tema_atual = preferencias.tema.clone();
    }

    fn ao_clicar_status(&mut self, ctx: &egui::Context, id: &str) {
        if id == "a-triar" {
            bancada_casca::abrir(ctx, Destino::Area(Area::ATriar).rota());
        }
        if id == "sincronizacao" {
            bancada_casca::abrir(ctx, Destino::Area(Area::Sincronizacao).rota());
        }
    }
}

/// O carimbo do binário: a linha de versão e o aviso de build com alterações.
#[derive(Debug, Clone)]
struct CarimboDeVersao {
    linha: String,
    aviso: Option<String>,
}

static CARIMBO_DE_VERSAO: std::sync::OnceLock<CarimboDeVersao> = std::sync::OnceLock::new();

/// Registra o carimbo de versão do binário (commit do SBF e da bancada, data) para Opções e
/// Sobre mostrarem. O `build.rs` do binário `sbf` é quem sabe; a janela só exibe. Só a
/// primeira chamada vale.
pub fn definir_carimbo_de_versao(linha: String, aviso: Option<String>) {
    let _ = CARIMBO_DE_VERSAO.set(CarimboDeVersao { linha, aviso });
}

/// A linha de versão e, em destaque, o aviso se o build tinha alterações não commitadas.
fn carimbo_de_versao_ui(ui: &mut Ui) {
    let Some(c) = CARIMBO_DE_VERSAO.get() else {
        return;
    };
    let p = tema::paleta(ui.ctx());
    ui.label(RichText::new(&c.linha).color(p.tinta_suave));
    if let Some(a) = &c.aviso {
        ui.label(RichText::new(format!("Atenção: {a}")).color(p.aviso));
    }
}

/// Opções › Prévia do arquivo: os limites do cache (só em memória).
pub fn opcoes_da_previa(ui: &mut Ui, previas: &mut crate::previa::Previas) {
    let p = tema::paleta(ui.ctx());
    componentes::rotulo_de_secao(ui, "Prévia do arquivo");
    ui.label(
        RichText::new(
            "As prévias abertas ficam só na memória, nunca em disco. Guarda as últimas N ou até o limite de memória, o que vier primeiro.",
        )
        .color(p.tinta_suave),
    );
    let (mut documentos, bytes) = previas.limites();
    let mut mb = (bytes / (1024 * 1024)) as u32;
    let mut mudou = false;
    egui::Grid::new("opcoes-da-previa")
        .num_columns(2)
        .spacing(egui::vec2(12.0, 6.0))
        .show(ui, |ui| {
            ui.label("Prévias guardadas");
            mudou |= ui
                .add(
                    egui::DragValue::new(&mut documentos)
                        .range(1..=500)
                        .suffix(" documentos"),
                )
                .changed();
            ui.end_row();
            ui.label("Memória das prévias");
            mudou |= ui
                .add(egui::DragValue::new(&mut mb).range(16..=4096).suffix(" MB"))
                .changed();
            ui.end_row();
        });
    if mudou {
        previas.definir_limites(documentos, mb as usize * 1024 * 1024);
    }
}

/// Mensagem curta para o integrador mostrar um aviso seu: fica na fila da janela e vira
/// Notificação no próximo desenho (o integrador não tem o `ctx`).
pub fn avisar(app: &AppSbf, texto: impl Into<String>, erro: bool) {
    app.janela().mensagem = Some(Mensagem {
        texto: texto.into(),
        erro,
    });
}

#[cfg(test)]
mod testes_icone_do_grupo {
    use super::*;

    #[test]
    fn todo_grupo_do_ribbon_tem_icone_proprio_no_conjunto() {
        let mut grupos: Vec<&str> = ACOES.iter().map(|d| d.grupo).collect();
        grupos.extend(["Dados", "Painéis", "Layout de tela"]);
        grupos.extend(crate::controle::ACOES_DO_CONTROLE.iter().map(|d| d.grupo));
        for g in grupos {
            let nome = icone_do_grupo(g);
            assert_ne!(nome, "tune", "o grupo {g} ficou sem ícone próprio");
            assert!(
                crate::icones::caractere(nome).is_some(),
                "falta {nome} ({g})"
            );
        }
    }
}
