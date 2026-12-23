//! A tela Ciclo e o Decidir usados de verdade: teclado e ponteiro injetados em
//! `egui::Context::run_ui`, com o ciclo fictício. Os alvos são achados pelo rótulo que o
//! leitor de tela veria.

use bancada_casca::Casca;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use sbf_janela::planejamento_ficticio::{HOJE_DO_CICLO, PlanejamentoFicticio};
use sbf_janela::{AppSbf, EstadoDaBarra, Janela, RondaFicticia, demonstracao};
use sbf_planejamento::Data;

struct Banco {
    ctx: egui::Context,
    casca: Casca<AppSbf>,
    /// Rótulo e centro de cada coisa que o último quadro descreveu.
    nos: Vec<(String, Pos2)>,
}

impl Banco {
    fn novo() -> Self {
        let (consulta, comandos) = demonstracao::nova();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        sbf_janela::tema::instalar_fontes(&ctx);
        let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
        let mut janela = Janela::nova();
        janela.hoje_do_ciclo = Some(hoje);
        janela.ligar_planejamento(Box::new(PlanejamentoFicticio::do_ciclo(hoje)));
        janela.ligar_ronda(Box::new(RondaFicticia::de_demonstracao(hoje)));
        let app = AppSbf::novo(
            janela,
            Box::new(consulta),
            Box::new(comandos),
            EstadoDaBarra::default(),
        );
        let casca = Casca::nova(app, sbf_janela::config_da_casca()).expect("temas");
        let mut b = Self {
            ctx,
            casca,
            nos: Vec::new(),
        };
        b.assentar();
        b
    }

    fn quadro(&mut self, eventos: Vec<Event>) {
        let entrada = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 1900.0))),
            events: eventos,
            ..Default::default()
        };
        let casca = &mut self.casca;
        let mut saida = self.ctx.run_ui(entrada, |ui| casca.desenhar(ui));
        saida.textures_delta.clear();
        if let Some(arvore) = saida.platform_output.accesskit_update {
            self.nos = arvore
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let rotulo = n.label().or_else(|| n.value())?;
                    let r = n.bounds()?;
                    let centro = pos2(((r.x0 + r.x1) / 2.0) as f32, ((r.y0 + r.y1) / 2.0) as f32);
                    Some((rotulo.to_owned(), centro))
                })
                .collect();
        }
    }

    fn assentar(&mut self) {
        for _ in 0..4 {
            self.quadro(Vec::new());
        }
    }

    fn procurar(&self, comeco: &str) -> Option<Pos2> {
        self.nos
            .iter()
            .find(|(r, _)| r.starts_with(comeco))
            .map(|(_, p)| *p)
    }

    fn clicar_em(&mut self, onde: Pos2) {
        self.quadro(vec![Event::PointerMoved(onde)]);
        for pressed in [true, false] {
            self.quadro(vec![Event::PointerButton {
                pos: onde,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.assentar();
    }

    fn clicar(&mut self, comeco: &str) {
        let onde = self.procurar(comeco).unwrap_or_else(|| {
            let vistos: Vec<&str> = self.nos.iter().map(|(r, _)| r.as_str()).collect();
            panic!("não achei {comeco:?} em {vistos:#?}")
        });
        self.clicar_em(onde);
    }

    fn tecla(&mut self, key: Key) {
        self.quadro(vec![apertar(key, true, false)]);
        self.quadro(vec![apertar(key, false, false)]);
        self.assentar();
    }

    /// Os botões das Notificações da casca não têm rótulo para o leitor de tela: valem os
    /// ids estáveis deles.
    fn botao_da_notificacao(&self) -> Pos2 {
        (1..20u64)
            .find_map(|n| {
                self.ctx
                    .read_response(egui::Id::new(("casca.notificacoes.botao", n, 0usize)))
            })
            .expect("a notificação com Desfazer")
            .rect
            .center()
    }

    fn selecionada(&self) -> Option<String> {
        let janela = self.casca.app.janela();
        janela
            .controle
            .selecionada
            .as_ref()
            .map(|o| o.recorrente.clone())
    }

    fn respondidas(&self) -> Option<usize> {
        self.casca
            .app
            .janela()
            .decidir
            .as_ref()
            .map(|d| d.respondidas())
    }
}

fn apertar(key: Key, pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn ponto_do_grafico_linha_ja_paguei_e_desfazer() {
    let mut b = Banco::novo();
    b.clicar("Internet, R$ 149,90");
    assert_eq!(b.selecionada().as_deref(), Some("rec_internet"));

    b.clicar("Água, ");
    assert_eq!(b.selecionada().as_deref(), Some("rec_agua"));

    assert!(b.procurar("Não é este, desfazer").is_none());
    b.clicar("Já paguei");
    assert!(
        b.procurar("Não é este, desfazer").is_some(),
        "a linha ficou informada"
    );
    let desfazer = b.botao_da_notificacao();
    b.clicar_em(desfazer);
    assert!(
        b.procurar("Não é este, desfazer").is_none(),
        "o desfazer da notificação voltou a linha"
    );
    assert!(b.procurar("Já paguei").is_some());
}

#[test]
fn o_decidir_se_responde_inteiro_pelo_teclado_e_nada_vaza() {
    let mut b = Banco::novo();
    b.clicar("Internet, R$ 149,90");
    assert_eq!(b.casca.app.janela().sem_dono(), 2);
    b.clicar("Decidir 5 perguntas");
    assert_eq!(b.respondidas(), Some(0));

    // As setas são do Decidir: a seleção de baixo não se mexe.
    b.tecla(Key::ArrowDown);
    b.tecla(Key::ArrowDown);
    assert_eq!(b.selecionada().as_deref(), Some("rec_internet"));

    // Espaço adia sem responder.
    b.tecla(Key::Space);
    assert_eq!(b.respondidas(), Some(0));

    // Segurar a tecla responde uma vez só.
    b.quadro(vec![apertar(Key::Num1, true, false)]);
    b.quadro(vec![apertar(Key::Num1, true, true)]);
    b.quadro(vec![apertar(Key::Num1, true, true)]);
    b.quadro(vec![apertar(Key::Num1, false, false)]);
    b.assentar();
    assert_eq!(b.respondidas(), Some(1));

    b.tecla(Key::Z);
    assert_eq!(b.respondidas(), Some(0));

    // Sem dono: "Não é meu" é a 4; nas outras três, a primeira resposta.
    for _ in 0..10 {
        if b.procurar("4. Não é meu").is_some() {
            b.tecla(Key::Num4);
        } else if b.procurar("1. ").is_some() {
            b.tecla(Key::Num1);
        } else {
            break;
        }
    }
    assert_eq!(b.respondidas(), Some(5));
    assert!(b.procurar("Voltar ao ciclo").is_some(), "a tela final");
    assert_eq!(b.casca.app.janela().sem_dono(), 0);

    b.tecla(Key::Escape);
    assert_eq!(b.respondidas(), None, "Esc sai");
    assert!(b.procurar("Decidir 5 perguntas").is_none());
}

#[test]
fn sem_dono_abre_o_decidir_no_item_e_o_clique_responde() {
    let mut b = Banco::novo();
    b.clicar("Sem dono");
    b.clicar("Decidir");
    assert!(
        b.procurar("4. Não é meu").is_some(),
        "começa pela pergunta do item"
    );
    b.clicar("4. Não é meu");
    assert_eq!(b.respondidas(), Some(1));
    b.clicar("Sair");
    assert_eq!(b.respondidas(), None);
    assert_eq!(b.casca.app.janela().sem_dono(), 1);
}

#[test]
fn ligar_a_um_e_compromisso_novo_abrem_por_cima_e_respondem() {
    let mut b = Banco::novo();
    b.clicar("Sem dono");
    b.clicar("Decidir");
    b.clicar("3. Ligar a um que já existe");
    b.clicar("Água, ");
    assert_eq!(b.respondidas(), Some(1), "ligou");
    assert_eq!(b.casca.app.janela().sem_dono(), 1);

    b.clicar("Sair");
    b.clicar("Decidir");
    b.clicar("2. Compromisso que se repete");
    b.clicar("Criar compromisso");
    assert_eq!(b.respondidas(), Some(1), "criou com o que o documento diz");
    assert_eq!(b.casca.app.janela().sem_dono(), 0);
    b.tecla(Key::Z);
    assert_eq!(b.casca.app.janela().sem_dono(), 1, "o desfazer devolve");
}

#[test]
fn ajustar_antes_vai_a_prova_com_o_vigia_em_edicao_e_salva() {
    let mut b = Banco::novo();
    b.clicar("Decidir 5 perguntas");
    for _ in 0..5 {
        if b.procurar("2. Ajustar antes").is_some() {
            break;
        }
        b.tecla(Key::Space);
    }
    b.clicar("2. Ajustar antes");
    assert_eq!(b.respondidas(), None, "o Decidir fechou");
    assert_eq!(b.selecionada().as_deref(), Some("rec_academia"));
    b.clicar("Salvar vigia");
    assert!(b.procurar("Salvar vigia").is_none(), "a edição fechou");
    assert!(
        b.procurar("Decidir 4 perguntas").is_some(),
        "salvar ativou o vigia: o rascunho saiu da fila"
    );
}
