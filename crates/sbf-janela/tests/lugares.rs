//! Os quatro lugares e a barra única (spec 19, §6), com eventos de teclado e de ponteiro
//! injetados em `egui::Context::run_ui`.

use bancada_casca::Casca;
use bancada_casca::notificacoes::Alvo;
use sbf_janela::demonstracao;
use sbf_janela::lugares::{self, Lugar};
use sbf_janela::planejamento_ficticio::{HOJE_DO_CICLO, PlanejamentoFicticio};
use sbf_janela::{AppSbf, EstadoDaBarra, Janela};
use sbf_planejamento::{Centavos, Data, Filtro, Periodo};

struct Banco {
    ctx: egui::Context,
    casca: Casca<AppSbf>,
    hoje: Data,
    tempo: f64,
    /// Quantas vezes a janela pediu perguntas, luzes ou a rodada.
    leituras: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Os widgets com nome do último quadro, pela árvore de acessibilidade.
    nomes: Vec<(String, egui::Pos2)>,
}

impl Banco {
    fn novo() -> Self {
        Self::com(PlanejamentoFicticio::do_ciclo(
            Data::de_iso(HOJE_DO_CICLO).expect("data"),
        ))
    }

    fn com(plano: PlanejamentoFicticio) -> Self {
        Self::montar(plano, true)
    }

    /// A janela como abre: o menu clássico, completo.
    fn classico() -> Self {
        Self::montar(
            PlanejamentoFicticio::do_ciclo(Data::de_iso(HOJE_DO_CICLO).expect("data")),
            false,
        )
    }

    fn montar(plano: PlanejamentoFicticio, enxuto: bool) -> Self {
        let (consulta, comandos) = demonstracao::nova();
        let ctx = egui::Context::default();
        sbf_janela::tema::instalar_fontes(&ctx);
        ctx.enable_accesskit();
        let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
        let mut janela = Janela::nova();
        janela.hoje_do_ciclo = Some(hoje);
        let leituras = plano.contador_de_leituras();
        janela.ligar_planejamento(Box::new(plano));
        janela.ligar_ronda(Box::new(sbf_janela::RondaFicticia::de_demonstracao(hoje)));
        let mut app = AppSbf::novo(
            janela,
            Box::new(consulta),
            Box::new(comandos),
            EstadoDaBarra::default(),
        );
        app.barra_unica
            .rita
            .ligar(Box::new(sbf_janela::rita_barra::RitaFicticia));
        let mut casca = Casca::nova(app, sbf_janela::config_da_casca()).expect("temas");
        if enxuto {
            lugares::enxugar(&mut casca);
        }
        let mut b = Self {
            ctx,
            casca,
            hoje,
            tempo: 0.0,
            leituras,
            nomes: Vec::new(),
        };
        b.quadros(4);
        b
    }

    fn quadro(&mut self, eventos: Vec<egui::Event>) {
        self.tempo += 0.1;
        let entrada = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            time: Some(self.tempo),
            events: eventos,
            ..Default::default()
        };
        let Banco { ctx, casca, .. } = self;
        let mut saida = ctx.run_ui(entrada, |ui| lugares::quadro(casca, ui));
        saida.textures_delta.clear();
        if let Some(arvore) = saida.platform_output.accesskit_update.take() {
            self.nomes = arvore
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let r = n.bounds()?;
                    let centro =
                        egui::pos2(((r.x0 + r.x1) / 2.0) as f32, ((r.y0 + r.y1) / 2.0) as f32);
                    Some((n.label().or_else(|| n.value())?.to_owned(), centro))
                })
                .collect();
        }
    }

    fn quadros(&mut self, n: usize) {
        for _ in 0..n {
            self.quadro(Vec::new());
        }
    }

    fn tecla(&mut self, tecla: egui::Key, m: egui::Modifiers) {
        self.quadro(vec![egui::Event::Key {
            key: tecla,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: m,
        }]);
        self.quadros(2);
    }

    fn ctrl_k(&mut self) {
        self.tecla(egui::Key::K, egui::Modifiers::COMMAND);
    }

    fn digitar(&mut self, texto: &str) {
        self.quadro(vec![egui::Event::Text(texto.to_owned())]);
        self.quadros(1);
    }

    fn clicar(&mut self, em: egui::Pos2) {
        let botao = |pressed| egui::Event::PointerButton {
            pos: em,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.quadro(vec![egui::Event::PointerMoved(em)]);
        self.quadro(vec![botao(true)]);
        self.quadro(vec![botao(false)]);
        self.quadros(2);
    }

    fn rota(&self) -> String {
        self.casca.estado.historico.atual().como_texto().to_owned()
    }

    fn pago_informado(&self, recorrente: &str) -> Option<Centavos> {
        let janela = self.casca.app.janela();
        let periodo: Periodo = sbf_janela::controle::Navegador::abertura(self.hoje).periodo();
        let controle = janela
            .planejamento
            .as_ref()
            .expect("planejamento")
            .0
            .controle(&periodo, Filtro::Todos, None, self.hoje)
            .expect("controle");
        controle
            .linhas
            .iter()
            .find(|o| o.id.recorrente == recorrente)
            .expect("ocorrência")
            .pago_informado
    }
}

#[test]
fn ctrl_k_abre_e_fecha_de_qualquer_lugar() {
    let mut b = Banco::novo();
    for lugar in Lugar::TODOS {
        bancada_casca::abrir(&b.ctx, lugar.rota());
        b.quadros(3);
        b.ctrl_k();
        assert!(b.casca.app.barra_unica.aberta(), "{lugar:?}");
        // Ctrl+K não abre junto a paleta da casca.
        assert!(!b.casca.estado.paleta.aberta, "{lugar:?}");
        b.ctrl_k();
        assert!(!b.casca.app.barra_unica.aberta(), "{lugar:?}");
        b.ctrl_k();
        b.tecla(egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!b.casca.app.barra_unica.aberta(), "{lugar:?}");
    }
}

#[test]
fn paguei_a_agua_informa_o_pagamento_certo_e_o_desfazer_volta() {
    let mut b = Banco::novo();
    let outros = b.pago_informado("rec_internet");
    assert_eq!(b.pago_informado("rec_agua"), None);
    b.ctrl_k();
    b.digitar("paguei a agua");
    assert_eq!(b.pago_informado("rec_agua"), None, "nada sem Enter");
    b.tecla(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(!b.casca.app.barra_unica.aberta());
    assert_eq!(b.pago_informado("rec_agua"), Some(Centavos(9630)));
    assert_eq!(b.pago_informado("rec_internet"), outros);
    assert_eq!(b.rota(), Lugar::Ciclo.rota());

    // O aviso oferece Desfazer.
    b.quadros(4);
    let botao = b
        .casca
        .estado
        .notificacoes
        .alvos()
        .iter()
        .find(|(a, _)| matches!(a, Alvo::Botao(_, 0)))
        .map(|(_, r)| r.center())
        .expect("botão Desfazer");
    b.clicar(botao);
    assert_eq!(b.pago_informado("rec_agua"), None);
}

#[test]
fn os_quatro_destinos_da_barra_do_alto_trocam_de_lugar() {
    let mut b = Banco::novo();
    for lugar in [
        Lugar::SemDono,
        Lugar::Dinheiro,
        Lugar::Oficina,
        Lugar::Ciclo,
    ] {
        let alvo = b
            .nomes
            .iter()
            .find(|(n, p)| p.y < lugares::ALTURA_DA_BARRA && n.starts_with(lugar.rotulo()))
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("{lugar:?} na barra: {:?}", b.nomes));
        b.clicar(alvo);
        assert_eq!(b.rota(), lugar.rota(), "{lugar:?}");
    }
}

#[test]
fn a_barra_leva_aos_quatro_lugares() {
    let mut b = Banco::novo();
    for (nome, lugar) in [
        ("oficina", Lugar::Oficina),
        ("sem dono", Lugar::SemDono),
        ("dinheiro", Lugar::Dinheiro),
        ("ciclo", Lugar::Ciclo),
    ] {
        b.ctrl_k();
        b.digitar(nome);
        b.tecla(egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(b.rota(), lugar.rota(), "{nome}");
    }
}

#[test]
fn a_seta_escolhe_o_segundo_item() {
    let mut b = Banco::novo();
    b.ctrl_k();
    // "Oficina" é o primeiro; o segundo é a tela das opções, na mesma rota.
    b.digitar("of");
    b.tecla(egui::Key::ArrowDown, egui::Modifiers::NONE);
    assert_eq!(b.casca.app.barra_unica.selecionado, 1);
    b.tecla(egui::Key::ArrowUp, egui::Modifiers::NONE);
    assert_eq!(b.casca.app.barra_unica.selecionado, 0);
}

#[test]
fn o_que_nao_casa_vai_a_rita_e_a_resposta_fica_na_barra() {
    let mut b = Banco::novo();
    b.ctrl_k();
    b.digitar("pause a assinatura de filmes");
    b.tecla(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(b.casca.app.barra_unica.aberta());
    let resposta = b.casca.app.barra_unica.rita.resposta().expect("resposta");
    assert!(resposta.is_ok());
    // Fechar e reabrir não perde a conversa.
    b.ctrl_k();
    b.ctrl_k();
    assert!(b.casca.app.barra_unica.rita.resposta().is_some());
}

#[test]
fn o_menu_classico_volta_com_f10_e_os_lugares_continuam() {
    let mut b = Banco::novo();
    assert!(b.casca.estado.modo_foco);
    b.tecla(egui::Key::F10, egui::Modifiers::NONE);
    assert!(!b.casca.estado.modo_foco);
    b.ctrl_k();
    assert!(b.casca.app.barra_unica.aberta());
}

#[test]
fn com_o_decidir_aberto_ctrl_k_e_f10_nao_agem() {
    let mut b = Banco::novo();
    b.casca.app.janela().abrir_decidir(None);
    b.quadros(3);
    b.ctrl_k();
    assert!(!b.casca.app.barra_unica.aberta(), "ctrl+k");
    b.tecla(egui::Key::F10, egui::Modifiers::NONE);
    assert!(b.casca.estado.modo_foco, "f10");
    b.tecla(egui::Key::ArrowLeft, egui::Modifiers::ALT);
    assert!(b.casca.app.janela().decidir.is_some());
    // As teclas sem modificador continuam dele: Esc sai.
    b.tecla(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(b.casca.app.janela().decidir.is_none());
    b.ctrl_k();
    assert!(b.casca.app.barra_unica.aberta());
}

#[test]
fn quadros_parados_nao_releem_o_extrato() {
    let mut b = Banco::novo();
    let ler = |b: &Banco| b.leituras.load(std::sync::atomic::Ordering::Relaxed);
    for lugar in Lugar::TODOS {
        bancada_casca::abrir(&b.ctx, lugar.rota());
        b.quadros(4);
        let antes = ler(&b);
        b.quadros(60);
        assert_eq!(ler(&b), antes, "{lugar:?}");
    }
    // Com a barra aberta e com o Decidir, também não.
    b.ctrl_k();
    let antes = ler(&b);
    b.quadros(60);
    assert_eq!(ler(&b), antes, "barra");
    b.ctrl_k();
    b.casca.app.janela().abrir_decidir(None);
    b.quadros(4);
    let antes = ler(&b);
    b.quadros(60);
    assert_eq!(ler(&b), antes, "decidir");
    assert!(antes > 0);
}

impl Banco {
    fn achar(&self, trecho: &str) -> egui::Pos2 {
        self.nomes
            .iter()
            .find(|(n, _)| n.contains(trecho))
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("sem {trecho:?} em {:?}", self.nomes))
    }

    fn selecionada(&self) -> String {
        let janela = self.casca.app.janela();
        janela
            .controle
            .selecionada
            .as_ref()
            .map(|i| i.recorrente.clone())
            .unwrap_or_default()
    }
}

#[test]
fn ciclo_cheio_nao_empurra_a_planilha_e_o_mais_n_leva_a_linha() {
    let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
    let mut b = Banco::com(PlanejamentoFicticio::ciclo_cheio(hoje));
    b.quadros(4);
    // A faixa da ronda vem logo abaixo da faixa verde: 45% da janela mais a barra do alto.
    let ronda = b.achar("Coletar agora");
    assert!(ronda.y < 900.0 * 0.45 + 60.0 + 45.0, "{ronda:?}");

    let vencidas = b.achar("contas vencidas sem prova");
    b.clicar(vencidas);
    assert_eq!(b.selecionada(), "rec_mercado");

    let mais = b.achar("mais 21 em 28/12");
    b.clicar(mais);
    let ultima = b.achar("Contador  ·");
    b.clicar(ultima);
    assert!(
        b.selecionada().starts_with("rec_cheio_"),
        "{}",
        b.selecionada()
    );
}

/// O padrão é o menu clássico, completo, e cada tela do menu abre. As novas (Ciclo e Sem dono)
/// estão nele: o Ciclo como "Controle mensal", o Sem dono em Documentos.
#[test]
fn a_janela_abre_no_menu_classico_e_cada_tela_do_menu_abre() {
    use bancada_casca::AppCasca;
    let mut b = Banco::classico();
    assert!(!b.casca.estado.modo_foco, "o padrão é o menu clássico");
    assert!(!b.casca.app.janela().enxuta);

    let grupos = b.casca.app.navegacao();
    let itens: Vec<(String, String, bool)> = grupos
        .iter()
        .flat_map(|g| g.itens.iter())
        .map(|i| {
            (
                i.rota.to_string(),
                i.rotulo.clone(),
                i.indisponivel.is_some(),
            )
        })
        .collect();
    let rotas: Vec<&str> = itens.iter().map(|(r, _, _)| r.as_str()).collect();
    for esperada in [
        lugares::ROTA_DO_CICLO,
        sbf_janela::sem_dono_ui::ROTA,
        lugares::ROTA_DA_OFICINA,
        "conexoes",
        "roteiros",
    ] {
        assert!(rotas.contains(&esperada), "{esperada} no menu: {rotas:?}");
    }
    // Os três do Dinheiro e o que se abre de dentro de Movimentações também.
    for (area, _) in lugares::ABAS_DO_DINHEIRO {
        let rota = sbf_janela::Destino::Area(area).rota();
        assert!(rotas.contains(&rota.as_str()), "{rota} no menu: {rotas:?}");
    }

    // Cada item que não está marcado como "chega depois" abre, no centro, sem travar.
    let mut abertas = 0;
    for (rota, rotulo, indisponivel) in &itens {
        if *indisponivel {
            continue;
        }
        bancada_casca::abrir(&b.ctx, rota.clone());
        b.quadros(4);
        assert_eq!(&b.rota(), rota, "{rotulo} abre");
        assert!(
            !b.casca.estado.modo_foco,
            "{rotulo}: segue no menu clássico"
        );
        abertas += 1;
    }
    assert!(abertas >= 15, "só {abertas} telas abriram: {itens:?}");
}

/// F10 troca entre o menu clássico e o enxuto, e a janela guarda a escolha para gravar.
#[test]
fn o_f10_troca_de_arranjo_e_a_janela_guarda_a_escolha() {
    let mut b = Banco::classico();
    assert!(b.casca.app.janela().casca_guardada.is_none());
    b.tecla(egui::Key::F10, egui::Modifiers::NONE);
    assert!(b.casca.estado.modo_foco, "F10 leva ao enxuto");
    let guardada = b.casca.app.janela().casca_guardada.clone();
    assert!(guardada.expect("guardada").modo_foco);
    b.quadros(2);
    assert!(b.casca.app.janela().enxuta);
    b.tecla(egui::Key::F10, egui::Modifiers::NONE);
    assert!(!b.casca.estado.modo_foco, "F10 de novo volta ao clássico");
    let guardada = b.casca.app.janela().casca_guardada.clone();
    assert!(!guardada.expect("guardada").modo_foco);
}
