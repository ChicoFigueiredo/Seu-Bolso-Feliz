//! A tela do **Decidir** (spec 19 §5): cobre a janela, o documento à esquerda, a pergunta e
//! as respostas numeradas à direita. Teclas 1 a 9, Z desfaz, Espaço deixa para depois, Esc
//! sai; setas e Enter para quem prefere. A ordem e os textos vêm de [`crate::decidir`].

use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use sbf_planejamento::{
    Achado, Alteracao, Autor, Data, Filtro, IdOcorrencia, Motivo, Pergunta, Planejamento, Resposta,
    vigentes,
};

use crate::ciclo::{dia_mes, reais};
use crate::ciclo_ui::{botao_primario, botao_secundario, com_alfa};
use crate::compromisso::FrequenciaEscolhida;
use crate::controle_ui::{self, EstadoDoControle, NovoDialogo, mensagem_de_erro};
use crate::decidir::{self, Cartao, Escolha, Fila, Item, Sobre};
use crate::tema::{self, Paleta};

/// Quanto o aviso de "Respondido" fica na tela.
const DURACAO_DO_AVISO: Duration = Duration::from_millis(6500);

/// Uma resposta dada, com o que a desfaz.
#[derive(Debug, Clone)]
struct Feito {
    /// A parada da fila que foi respondida.
    item: String,
    /// Os recibos, na ordem em que foram gravados.
    recibos: Vec<String>,
}

/// Uma caixa por cima do Decidir.
#[derive(Debug, Clone)]
enum Sub {
    Ligar {
        pergunta: String,
        busca: String,
        abertas: Vec<(IdOcorrencia, String)>,
    },
    Novo {
        pergunta: String,
        dialogo: Box<NovoDialogo>,
    },
}

/// O papel da esquerda.
#[derive(Debug, Clone, Default)]
struct Papel {
    titulo: String,
    linhas: Vec<String>,
    valor: String,
    /// O documento do acervo, quando há prévia dele.
    sha: Option<String>,
}

/// A parada atual já escrita.
#[derive(Debug, Clone)]
struct Tela {
    chave: (String, u64),
    cartao: Cartao,
    papeis: Vec<Papel>,
}

/// O estado de uma sessão do Decidir.
#[derive(Debug, Clone, Default)]
pub struct EstadoDoDecidir {
    fila: Fila,
    /// A resposta marcada por quem anda de seta; só aparece depois da primeira.
    cursor: Option<usize>,
    feitos: Vec<Feito>,
    aviso: Option<(String, Instant)>,
    erro: Option<String>,
    sub: Option<Sub>,
    tela: Option<Tela>,
}

impl EstadoDoDecidir {
    /// Abre a fila; `foco` é a pergunta por onde começar.
    pub fn novo(foco: Option<String>) -> Self {
        Self {
            fila: Fila::com_foco(foco),
            ..Self::default()
        }
    }

    /// Quantas respostas foram dadas e ainda valem.
    pub fn respondidas(&self) -> usize {
        self.feitos.len()
    }
}

/// Para onde ir ao sair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saida {
    Fechar,
    /// Ao ciclo, com a fila vazia.
    VoltarAoCiclo,
    /// À Prova do compromisso, com o vigia em edição quando `ajustar`.
    IrAProva {
        ocorrencia: IdOcorrencia,
        ajustar: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comando {
    Sair,
    Desfazer,
    Adiar,
    Escolher(usize),
    Cursor(i8),
    Confirmar,
}

fn comando_da_tecla(k: Key) -> Option<Comando> {
    const NUMEROS: [Key; 9] = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    if let Some(n) = NUMEROS.iter().position(|x| *x == k) {
        return Some(Comando::Escolher(n));
    }
    match k {
        Key::Escape => Some(Comando::Sair),
        Key::Z => Some(Comando::Desfazer),
        Key::Space => Some(Comando::Adiar),
        Key::ArrowDown => Some(Comando::Cursor(1)),
        Key::ArrowUp => Some(Comando::Cursor(-1)),
        Key::Enter => Some(Comando::Confirmar),
        _ => None,
    }
}

/// Tira do quadro as teclas do Decidir (nada vaza para a tela de baixo nem ativa o botão
/// focado) e devolve a primeira apertada. Segurar a tecla não repete; num campo de texto
/// elas são só texto.
fn teclas(ctx: &egui::Context) -> Option<Comando> {
    if ctx.egui_wants_keyboard_input() {
        return None;
    }
    let mut comando = None;
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            let egui::Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } = e
            else {
                return true;
            };
            let Some(c) = comando_da_tecla(*key).filter(|_| modifiers.is_none()) else {
                return true;
            };
            if *pressed && !*repeat && comando.is_none() {
                comando = Some(c);
            }
            false
        });
    });
    comando
}

/// Mostra a prévia do documento do acervo; `false` quando não há o que mostrar.
pub(crate) type Previa<'a> = dyn FnMut(&mut Ui, &str, f32) -> bool + 'a;

/// Desenha o Decidir e executa o que foi respondido.
pub(crate) fn desenhar(
    ctx: &egui::Context,
    estado: &mut EstadoDoDecidir,
    plan: &mut dyn Planejamento,
    controle: &mut EstadoDoControle,
    hoje: Data,
    previa: &mut Previa<'_>,
) -> Option<Saida> {
    controle.garantir_perguntas(plan, hoje);
    let perguntas = controle.perguntas();
    let abertas: Vec<Pergunta> = perguntas
        .iter()
        .filter(|p| {
            !estado
                .feitos
                .iter()
                .any(|f| f.item == p.id && f.item != decidir::CERTEIROS)
        })
        .cloned()
        .collect();
    let itens = estado.fila.itens(&abertas);
    let item = itens.first().cloned();
    escrever(estado, plan, item.as_ref(), controle.geracao());

    let com_sub = estado.sub.is_some();
    let mut comando = if com_sub { None } else { teclas(ctx) };
    let p = tema::paleta(ctx);
    let janela = ctx.content_rect();
    let margem = (janela.width() * 0.02).clamp(14.0, 28.0);
    egui::Modal::new(Id::new("sbf-decidir"))
        .frame(
            Frame::new()
                .fill(p.superficie_0)
                .inner_margin(Margin::same(margem as i8)),
        )
        .backdrop_color(Color32::TRANSPARENT)
        .show(ctx, |ui| {
            let tamanho = janela.size() - vec2(margem, margem) * 2.0;
            let (area, _) = ui.allocate_exact_size(tamanho, Sense::hover());
            let topo = Rect::from_min_size(area.min, vec2(area.width(), 44.0));
            let rodape = Rect::from_min_max(pos2(area.left(), area.bottom() - 52.0), area.max);
            let meio = Rect::from_min_max(
                pos2(area.left(), topo.bottom() + 8.0),
                pos2(area.right(), rodape.top() - 8.0),
            );
            barra(ui, topo, estado, itens.len(), &p, &mut comando);
            match estado.tela.clone() {
                Some(tela) => {
                    pergunta(ui, meio, estado, &tela, previa, &p, &mut comando);
                    acoes(ui, rodape, estado, &p, &mut comando);
                }
                None => fim(ui, meio, estado, &p, &mut comando),
            }
            aviso(ui, area, estado, &p, &mut comando);
        });

    if com_sub {
        caixa_de_cima(ctx, estado, plan, controle, hoje);
        return None;
    }
    let comando = comando?;
    executar(comando, estado, plan, controle, hoje, item)
}

fn barra(
    ui: &mut Ui,
    r: Rect,
    estado: &EstadoDoDecidir,
    faltam: usize,
    p: &Paleta,
    comando: &mut Option<Comando>,
) {
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            if botao_secundario(ui, "Sair", p).clicked() {
                *comando = Some(Comando::Sair);
            }
            let contador = if faltam == 0 {
                "fim".to_owned()
            } else if faltam == 1 {
                "falta 1".to_owned()
            } else {
                format!("faltam {faltam}")
            };
            let largura = (ui.available_width() - 96.0).max(60.0);
            let (b, _) = ui.allocate_exact_size(vec2(largura, 6.0), Sense::hover());
            ui.painter().rect_filled(b, CornerRadius::same(3), p.borda);
            let feito = decidir::progresso(estado.respondidas(), faltam);
            ui.painter().rect_filled(
                Rect::from_min_size(b.min, vec2(b.width() * feito, b.height())),
                CornerRadius::same(3),
                p.destaque,
            );
            ui.label(RichText::new(contador).size(15.0).color(p.tinta_suave));
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn pergunta(
    ui: &mut Ui,
    r: Rect,
    estado: &mut EstadoDoDecidir,
    tela: &Tela,
    previa: &mut Previa<'_>,
    p: &Paleta,
    comando: &mut Option<Comando>,
) {
    let largura = r.width().min(1100.0);
    let r = Rect::from_center_size(r.center(), vec2(largura, r.height()));
    let estreita = largura < 760.0;
    let vao = (largura * 0.06).clamp(24.0, 90.0);
    let esquerda = if estreita {
        0.0
    } else {
        (largura - vao) / 2.15
    };
    if !estreita {
        let lado = Rect::from_min_size(r.min, vec2(esquerda, r.height()));
        ui.scope_builder(UiBuilder::new().max_rect(lado), |ui| {
            ScrollArea::vertical()
                .id_salt("decidir-documento")
                .show(ui, |ui| {
                    let sha = tela.papeis.first().and_then(|x| x.sha.clone());
                    if let Some(sha) = sha
                        && previa(ui, &sha, (r.height() - 16.0).max(200.0))
                    {
                        return;
                    }
                    let altura: f32 = tela.papeis.iter().map(altura_do_papel).sum();
                    ui.add_space(((r.height() - altura) / 2.0).max(8.0));
                    for papel in &tela.papeis {
                        folha(ui, papel);
                        ui.add_space(16.0);
                    }
                });
        });
    }
    let inicio = if estreita {
        r.left()
    } else {
        r.left() + esquerda + vao
    };
    let lado = Rect::from_min_max(pos2(inicio, r.top()), r.max);
    // Centraliza na altura, pelo tamanho do quadro anterior.
    let id_altura = Id::new(("decidir-altura", &tela.chave.0));
    let anterior: f32 = ui
        .ctx()
        .data(|d| d.get_temp(id_altura))
        .unwrap_or(lado.height());
    ui.scope_builder(UiBuilder::new().max_rect(lado), |ui| {
        ScrollArea::vertical()
            .id_salt("decidir-pergunta")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(((lado.height() - anterior) / 2.0).max(0.0));
                let topo = ui.cursor().top();
                let corpo = (largura * 0.042).clamp(30.0, 50.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&tela.cartao.titulo)
                            .font(FontId::new(corpo, tema::familia_serifa()))
                            .color(p.tinta),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&tela.cartao.explicacao)
                            .size(16.0)
                            .color(p.tinta_suave),
                    )
                    .wrap(),
                );
                if let Some(erro) = &estado.erro {
                    ui.add_space(8.0);
                    ui.label(RichText::new(erro).size(15.0).color(p.perigo));
                }
                ui.add_space(20.0);
                for (n, o) in tela.cartao.opcoes.iter().enumerate() {
                    if resposta(ui, n, o, estado.cursor == Some(n), p).clicked() {
                        *comando = Some(Comando::Escolher(n));
                    }
                    ui.add_space(10.0);
                }
                let altura = ui.cursor().top() - topo;
                if (altura - anterior).abs() > 0.5 {
                    ui.ctx().data_mut(|d| d.insert_temp(id_altura, altura));
                    ui.ctx().request_repaint();
                }
            });
    });
}

/// O id estável da resposta `n` (os testes clicam por ele).
pub fn id_da_resposta(n: usize) -> Id {
    Id::new(("sbf-decidir-resposta", n))
}

fn resposta(
    ui: &mut Ui,
    n: usize,
    o: &decidir::Opcao,
    no_cursor: bool,
    p: &Paleta,
) -> egui::Response {
    let largura = ui.available_width() - 4.0;
    let texto = largura - 74.0;
    let titulo = ui.painter().layout(
        o.titulo.clone(),
        FontId::new(17.0, tema::familia_forte()),
        p.tinta,
        texto,
    );
    let sub = ui.painter().layout(
        o.sub.clone(),
        FontId::proportional(14.0),
        p.tinta_suave,
        texto,
    );
    let altura = (titulo.size().y + sub.size().y + 22.0).max(58.0);
    let (r, _) = ui.allocate_exact_size(vec2(largura, altura), Sense::hover());
    let resposta = ui.interact(r, id_da_resposta(n), Sense::click());
    let rotulo = format!("{}. {}", n + 1, o.titulo);
    resposta.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &rotulo));
    let aceso = resposta.hovered() || no_cursor;
    ui.painter().rect(
        r,
        CornerRadius::same(14),
        if aceso {
            p.destaque_sutil
        } else {
            p.superficie_1
        },
        Stroke::new(1.0, if aceso { p.destaque } else { p.borda }),
        StrokeKind::Inside,
    );
    let tecla = Rect::from_center_size(pos2(r.left() + 30.0, r.center().y), vec2(30.0, 30.0));
    ui.painter().rect_stroke(
        tecla,
        CornerRadius::same(8),
        Stroke::new(1.0, p.borda_forte),
        StrokeKind::Inside,
    );
    ui.painter().text(
        tecla.center(),
        Align2::CENTER_CENTER,
        (n + 1).to_string(),
        FontId::new(15.0, tema::familia_forte()),
        p.tinta,
    );
    let topo = r.center().y - (titulo.size().y + sub.size().y) / 2.0;
    let x = r.left() + 62.0;
    let abaixo = topo + titulo.size().y;
    ui.painter().galley(pos2(x, topo), titulo, p.tinta);
    ui.painter().galley(pos2(x, abaixo), sub, p.tinta_suave);
    resposta.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn altura_do_papel(p: &Papel) -> f32 {
    150.0 + 22.0 * p.linhas.len() as f32
}

/// A folha de papel: clara nos dois temas, um pouco torta, com as barras do boleto.
fn folha(ui: &mut Ui, d: &Papel) {
    let papel = Color32::from_rgb(0xff, 0xfd, 0xf6);
    let tinta = Color32::from_rgb(0x26, 0x30, 0x2b);
    let largura = ui.available_width().min(380.0);
    let x = ui.cursor().left() + (ui.available_width() - largura) / 2.0;
    let topo = ui.cursor().top() + 8.0;
    let r = Rect::from_min_size(pos2(x, topo), vec2(largura, altura_do_papel(d)));
    ui.allocate_rect(r.expand2(vec2(0.0, 8.0)), Sense::hover());
    let pintor = ui.painter();
    // -1,2 graus: a folha largada na mesa.
    let (s, c) = (-1.2_f32).to_radians().sin_cos();
    let girar = |q: egui::Pos2| {
        let v = q - r.center();
        r.center() + vec2(v.x * c - v.y * s, v.x * s + v.y * c)
    };
    let cantos = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ];
    pintor.add(egui::Shape::convex_polygon(
        cantos.iter().map(|q| girar(*q) + vec2(0.0, 3.0)).collect(),
        com_alfa(Color32::BLACK, 20),
        Stroke::NONE,
    ));
    pintor.add(egui::Shape::convex_polygon(
        cantos.map(girar).to_vec(),
        papel,
        Stroke::NONE,
    ));
    let texto = |y: f32, t: &str, fonte: FontId| {
        let galley = pintor.layout(t.to_owned(), fonte, tinta, largura - 52.0);
        pintor.add(
            egui::epaint::TextShape::new(girar(pos2(r.left() + 26.0, y)), galley, tinta)
                .with_angle((-1.2_f32).to_radians()),
        );
    };
    let mut y = r.top() + 22.0;
    texto(y, &d.titulo, FontId::new(15.0, tema::familia_forte()));
    y += 24.0;
    for l in &d.linhas {
        texto(y, l, FontId::proportional(15.0));
        y += 22.0;
    }
    texto(y + 4.0, &d.valor, FontId::new(26.0, tema::familia_serifa()));
    let base = r.bottom() - 24.0;
    let mut bx = r.left() + 26.0;
    while bx + 10.0 <= r.right() - 26.0 {
        for (de, l) in [(0.0, 2.0), (5.0, 1.0)] {
            let barra = Rect::from_min_size(pos2(bx + de, base - 30.0), vec2(l, 30.0));
            pintor.add(egui::Shape::convex_polygon(
                [
                    barra.left_top(),
                    barra.right_top(),
                    barra.right_bottom(),
                    barra.left_bottom(),
                ]
                .map(girar)
                .to_vec(),
                tinta,
                Stroke::NONE,
            ));
        }
        bx += 10.0;
    }
}

fn acoes(
    ui: &mut Ui,
    r: Rect,
    estado: &EstadoDoDecidir,
    p: &Paleta,
    comando: &mut Option<Comando>,
) {
    let id_largura = Id::new("decidir-rodape-largura");
    let largura: f32 = ui.ctx().data(|d| d.get_temp(id_largura)).unwrap_or(360.0);
    let dentro = Rect::from_center_size(r.center(), vec2(largura, r.height()));
    let resposta = ui.scope_builder(
        UiBuilder::new()
            .max_rect(dentro)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let desfazer = ui.add_enabled_ui(estado.respondidas() > 0, |ui| {
                botao_secundario(ui, "Desfazer  Z", p)
            });
            if desfazer.inner.clicked() {
                *comando = Some(Comando::Desfazer);
            }
            if botao_secundario(ui, "Deixar para depois  Espaço", p).clicked() {
                *comando = Some(Comando::Adiar);
            }
        },
    );
    let medida = resposta.response.rect.width();
    if (medida - largura).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(id_largura, medida));
    }
}

fn fim(ui: &mut Ui, r: Rect, estado: &EstadoDoDecidir, p: &Paleta, comando: &mut Option<Comando>) {
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::top_down(Align::Center)),
        |ui| {
            let lado = (r.width() * 0.4).min(r.height() * 0.4).min(200.0);
            ui.add_space(((r.height() - lado - 190.0) / 2.0).max(0.0));
            let (c, _) = ui.allocate_exact_size(vec2(lado, lado), Sense::hover());
            ui.painter()
                .circle_filled(c.center(), lado / 2.0, p.destaque_sutil);
            let q = |x: f32, y: f32| c.min + vec2(x * lado, y * lado);
            ui.painter().add(egui::Shape::line(
                vec![q(0.30, 0.52), q(0.44, 0.66), q(0.71, 0.37)],
                Stroke::new(lado * 0.055, p.destaque),
            ));
            ui.add_space(18.0);
            ui.label(
                RichText::new("Acabou. Os vigias cuidam do resto.")
                    .font(FontId::new(34.0, tema::familia_serifa()))
                    .color(p.tinta),
            );
            let texto = if estado.respondidas() > 0 {
                "Você respondeu tudo. A próxima pergunta só aparece se alguma coisa sair do \
                 padrão."
            } else {
                "Não há nada para decidir agora."
            };
            ui.label(RichText::new(texto).size(16.0).color(p.tinta_suave));
            ui.add_space(18.0);
            if botao_primario(ui, "Voltar ao ciclo", p).clicked() {
                *comando = Some(Comando::Confirmar);
            }
            if estado.respondidas() > 0 {
                ui.add_space(8.0);
                if botao_secundario(ui, "Desfazer a última  Z", p).clicked() {
                    *comando = Some(Comando::Desfazer);
                }
            }
        },
    );
}

/// O aviso fica dentro do Decidir: o da janela ficaria por baixo.
fn aviso(
    ui: &mut Ui,
    area: Rect,
    estado: &mut EstadoDoDecidir,
    p: &Paleta,
    comando: &mut Option<Comando>,
) {
    let Some((texto, desde)) = estado.aviso.clone() else {
        return;
    };
    let passou = desde.elapsed();
    if passou >= DURACAO_DO_AVISO {
        estado.aviso = None;
        return;
    }
    ui.ctx().request_repaint_after(DURACAO_DO_AVISO - passou);
    let fim = estado.tela.is_none();
    let y = area.bottom() - if fim { 24.0 } else { 80.0 };
    egui::Area::new(Id::new("sbf-decidir-aviso"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos2(area.center().x, y))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(p.tinta)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(
                            RichText::new(texto).size(15.0).color(p.superficie_0),
                        ));
                        if estado.respondidas() > 0
                            && ui
                                .button(
                                    RichText::new("Desfazer")
                                        .font(FontId::new(15.0, tema::familia_forte()))
                                        .color(p.tinta),
                                )
                                .clicked()
                        {
                            *comando = Some(Comando::Desfazer);
                        }
                    });
                });
        });
}

/// Escreve a parada atual, uma vez por parada e geração dos dados.
fn escrever(
    estado: &mut EstadoDoDecidir,
    plan: &dyn Planejamento,
    item: Option<&Item>,
    geracao: u64,
) {
    let Some(item) = item else {
        estado.tela = None;
        return;
    };
    let chave = (item.id().to_owned(), geracao);
    if estado.tela.as_ref().is_some_and(|t| t.chave == chave) {
        return;
    }
    if estado.tela.as_ref().is_none_or(|t| t.chave.0 != chave.0) {
        estado.cursor = None;
        estado.erro = None;
    }
    let (cartao, papeis) = match item {
        Item::Certeiros(perguntas) => {
            let nomes: Vec<String> = perguntas.iter().map(|p| sobre(plan, p).nome).collect();
            let papel = Papel {
                titulo: "Vigias prontos".to_owned(),
                linhas: nomes.clone(),
                valor: format!("{} de uma vez", nomes.len()),
                sha: None,
            };
            (decidir::cartao_dos_certeiros(&nomes), vec![papel])
        }
        Item::Uma(p) => {
            let s = sobre(plan, p);
            (decidir::cartao(p, &s), papeis(p, &s))
        }
    };
    estado.tela = Some(Tela {
        chave,
        cartao,
        papeis,
    });
}

fn sobre(plan: &dyn Planejamento, p: &Pergunta) -> Sobre {
    let Some(o) = &p.ocorrencia else {
        return Sobre::default();
    };
    let nome = plan.recorrente(&o.recorrente).map_or_else(
        |_| "este compromisso".to_owned(),
        |r| r.map_or_else(|| "este compromisso".to_owned(), |r| r.nome),
    );
    let listas = plan.vigias(&o.recorrente).unwrap_or_default();
    let faixa = vigentes(&listas, &o.recorrente, o.competencia)
        .iter()
        .find(|v| p.vigia.as_deref() == Some(v.id.as_str()))
        .and_then(|v| v.faixa);
    Sobre {
        nome,
        faixa,
        previsto: None,
    }
}

/// O que a pergunta mostra em papel: os achados, ou o vigia que se quer ativar.
fn papeis(p: &Pergunta, s: &Sobre) -> Vec<Papel> {
    if p.motivo == Motivo::Rascunho {
        return vec![Papel {
            titulo: "Vigia".to_owned(),
            linhas: vec![s.nome.clone()],
            valor: s.faixa.map_or_else(String::new, |f| {
                format!("{} a {}", reais(f.de), reais(f.ate))
            }),
            sha: None,
        }];
    }
    p.achados
        .iter()
        .take(3)
        .map(|a| match a {
            Achado::Movimento(m) => Papel {
                titulo: "Extrato".to_owned(),
                linhas: vec![
                    decidir::quem_do_movimento(m),
                    format!("{} em {}", m.conta_do_extrato, dia_mes(m.data)),
                ],
                valor: reais(sbf_planejamento::Centavos(m.valor.0.abs())),
                sha: None,
            },
            Achado::Documento(d) => {
                let quando = d.vencimento.map_or_else(
                    || {
                        d.data
                            .map_or_else(String::new, |x| format!("de {}", dia_mes(x)))
                    },
                    |x| format!("vence {}", dia_mes(x)),
                );
                let titulo = match d.tipo.as_str() {
                    "boleto" => "Boleto",
                    "fatura" => "Fatura",
                    "contracheque" => "Contracheque",
                    _ if d.comprova_pagamento => "Comprovante",
                    _ => "Documento",
                };
                Papel {
                    titulo: titulo.to_owned(),
                    linhas: [
                        d.favorecido.clone().unwrap_or_else(|| d.nome.clone()),
                        quando,
                    ]
                    .into_iter()
                    .filter(|l| !l.is_empty())
                    .collect(),
                    valor: d.valor.map_or_else(String::new, reais),
                    sha: Some(d.sha256.clone()),
                }
            }
        })
        .collect()
}

fn executar(
    comando: Comando,
    estado: &mut EstadoDoDecidir,
    plan: &mut dyn Planejamento,
    controle: &mut EstadoDoControle,
    hoje: Data,
    item: Option<Item>,
) -> Option<Saida> {
    let quantas = estado.tela.as_ref().map_or(0, |t| t.cartao.opcoes.len());
    let escolha = |estado: &EstadoDoDecidir, n: usize| {
        estado
            .tela
            .as_ref()
            .and_then(|t| t.cartao.opcoes.get(n))
            .map(|o| (o.titulo.clone(), o.escolha.clone()))
    };
    let escolhida = match comando {
        Comando::Sair => return Some(Saida::Fechar),
        Comando::Desfazer => {
            desfazer(estado, plan, controle);
            return None;
        }
        Comando::Adiar => {
            if let Some(item) = &item {
                estado.fila.adiar(item.id());
                estado.aviso = None;
            }
            return None;
        }
        Comando::Cursor(d) => {
            if quantas > 0 {
                let n = quantas as i64;
                let novo = match estado.cursor {
                    Some(c) => (c as i64 + i64::from(d)).rem_euclid(n),
                    None if d > 0 => 0,
                    None => n - 1,
                };
                estado.cursor = Some(novo as usize);
            }
            return None;
        }
        Comando::Confirmar if item.is_none() => return Some(Saida::VoltarAoCiclo),
        Comando::Confirmar => estado.cursor.and_then(|c| escolha(estado, c)),
        Comando::Escolher(n) => escolha(estado, n),
    };
    let (rotulo, escolha) = escolhida?;
    let item = item?;
    estado.erro = None;
    match escolha {
        Escolha::UmPorUm => estado.fila.um_por_um = true,
        Escolha::AtivarCerteiros => {
            if let Item::Certeiros(perguntas) = &item {
                let respostas = perguntas.iter().map(|p| (p.id.clone(), Resposta::Ativar));
                responder(estado, plan, controle, hoje, item.id(), respostas, &rotulo);
            }
        }
        Escolha::Responder(r) => {
            let uma = [(item.id().to_owned(), r)];
            responder(estado, plan, controle, hoje, item.id(), uma, &rotulo);
        }
        Escolha::AjustarAntes | Escolha::AbrirProva => {
            if let Item::Uma(p) = &item
                && let Some(ocorrencia) = p.ocorrencia.clone()
            {
                return Some(Saida::IrAProva {
                    ocorrencia,
                    ajustar: escolha == Escolha::AjustarAntes,
                });
            }
        }
        Escolha::LigarAUm => match ocorrencias_abertas(plan, controle, hoje) {
            Ok(abertas) => {
                estado.sub = Some(Sub::Ligar {
                    pergunta: item.id().to_owned(),
                    busca: String::new(),
                    abertas,
                });
            }
            Err(e) => estado.erro = Some(e),
        },
        Escolha::CompromissoNovo { repete } => {
            match formulario_do_documento(plan, controle, hoje, &item, repete) {
                Ok(dialogo) => {
                    estado.sub = Some(Sub::Novo {
                        pergunta: item.id().to_owned(),
                        dialogo: Box::new(dialogo),
                    });
                }
                Err(e) => estado.erro = Some(e),
            }
        }
    }
    None
}

/// Grava as respostas de uma parada; um Desfazer volta todas.
fn responder(
    estado: &mut EstadoDoDecidir,
    plan: &mut dyn Planejamento,
    controle: &mut EstadoDoControle,
    hoje: Data,
    item: &str,
    respostas: impl IntoIterator<Item = (String, Resposta)>,
    rotulo: &str,
) {
    if estado.feitos.iter().any(|f| f.item == item) {
        return;
    }
    let mut recibos = Vec::new();
    let mut erro = None;
    for (pergunta, resposta) in respostas {
        match plan.responder(&pergunta, resposta, hoje, &Autor::Usuario) {
            Ok(r) => recibos.push(r.alteracao_id),
            Err(e) => {
                erro = Some(mensagem_de_erro(&e));
                break;
            }
        }
    }
    controle.recarregar();
    if !recibos.is_empty() {
        estado.feitos.push(Feito {
            item: item.to_owned(),
            recibos,
        });
        estado.aviso = Some((
            format!("Respondido: {}", rotulo.to_lowercase()),
            Instant::now(),
        ));
    }
    estado.erro = erro;
}

fn desfazer(
    estado: &mut EstadoDoDecidir,
    plan: &mut dyn Planejamento,
    controle: &mut EstadoDoControle,
) {
    let Some(mut feito) = estado.feitos.pop() else {
        return;
    };
    while let Some(recibo) = feito.recibos.pop() {
        if let Err(e) = plan.desfazer(&recibo, Autor::Usuario) {
            // O que não voltou continua na pilha.
            feito.recibos.push(recibo);
            estado.erro = Some(mensagem_de_erro(&e));
            estado.feitos.push(feito);
            controle.recarregar();
            return;
        }
    }
    controle.recarregar();
    estado.fila.trazer(&feito.item);
    estado.aviso = Some(("Resposta desfeita.".to_owned(), Instant::now()));
}

fn ocorrencias_abertas(
    plan: &dyn Planejamento,
    controle: &EstadoDoControle,
    hoje: Data,
) -> Result<Vec<(IdOcorrencia, String)>, String> {
    let c = plan
        .controle(&controle.periodo_atual(), Filtro::Todos, None, hoje)
        .map_err(|e| mensagem_de_erro(&e))?;
    Ok(c.atrasadas_de_antes
        .into_iter()
        .chain(c.linhas)
        .filter(|o| o.conciliado.is_none() && o.pago_informado.is_none())
        .map(|o| {
            let valor = o.previsto.map_or_else(|| "sem valor".to_owned(), reais);
            let quando = dia_mes(o.vencimento);
            (o.id, format!("{}, {valor}, {quando}", o.nome))
        })
        .collect())
}

/// O formulário de compromisso novo com o que o documento diz.
fn formulario_do_documento(
    plan: &dyn Planejamento,
    controle: &EstadoDoControle,
    hoje: Data,
    item: &Item,
    repete: bool,
) -> Result<NovoDialogo, String> {
    let Item::Uma(p) = item else {
        return Err("Não há documento.".to_owned());
    };
    let Some(Achado::Documento(d)) = p.achados.first() else {
        return Err("Não há documento.".to_owned());
    };
    let mut dialogo = controle_ui::abrir_novo_compromisso(controle, plan, hoje)?;
    let f = &mut dialogo.formulario;
    f.nome = d.favorecido.clone().unwrap_or_default();
    if let Some(v) = d.valor {
        f.valor = reais(sbf_planejamento::Centavos(v.0.abs()))
            .replace("R$", "")
            .trim()
            .to_owned();
    }
    f.frequencia = if repete {
        FrequenciaEscolhida::Mensal
    } else {
        FrequenciaEscolhida::Unica
    };
    if let Some(data) = d.vencimento.or(d.data) {
        f.dia = data.dia.to_string();
        f.mes_do_ano = data.mes.to_string();
        f.data_unica = format!("{:02}/{:02}/{:04}", data.dia, data.mes, data.ano);
        f.desde = crate::controle::competencia_texto(sbf_planejamento::Competencia::de_data(data));
    }
    Ok(dialogo)
}

/// A lista para ligar ou o formulário de compromisso novo.
fn caixa_de_cima(
    ctx: &egui::Context,
    estado: &mut EstadoDoDecidir,
    plan: &mut dyn Planejamento,
    controle: &mut EstadoDoControle,
    hoje: Data,
) {
    let Some(mut sub) = estado.sub.take() else {
        return;
    };
    let p = tema::paleta(ctx);
    let mut fechar = false;
    let mut escolhida: Option<(String, Resposta, String)> = None;
    let mut criar = false;
    let resposta = egui::Modal::new(Id::new("sbf-decidir-sub")).show(ctx, |ui| match &mut sub {
        Sub::Ligar {
            pergunta,
            busca,
            abertas,
        } => {
            ui.set_width(480.0);
            crate::componentes::titulo(ui, "Ligar a um que já existe", 17.0);
            let campo = ui.add(
                egui::TextEdit::singleline(busca)
                    .hint_text("Procurar pelo nome")
                    .desired_width(f32::INFINITY),
            );
            if ui.memory(|m| m.focused().is_none()) {
                campo.request_focus();
            }
            ui.add_space(8.0);
            let procurado = busca.to_lowercase();
            // O mínimo igual ao máximo: senão a caixa cresce aos poucos, quadro a quadro.
            let altura = (ctx.content_rect().height() - 260.0).max(160.0);
            ScrollArea::vertical()
                .id_salt("decidir-ligar")
                .max_height(altura)
                .min_scrolled_height(altura)
                .show(ui, |ui| {
                    let mut achou = false;
                    for (id, rotulo) in abertas
                        .iter()
                        .filter(|(_, r)| r.to_lowercase().contains(&procurado))
                    {
                        achou = true;
                        if botao_secundario(ui, rotulo, &p).clicked() {
                            escolhida = Some((
                                pergunta.clone(),
                                Resposta::LigarA {
                                    ocorrencia: id.clone(),
                                },
                                format!("ligar a {}", rotulo.split(',').next().unwrap_or(rotulo)),
                            ));
                        }
                    }
                    if !achou {
                        ui.label(
                            RichText::new("Nenhum compromisso aberto com esse nome.")
                                .color(p.tinta_suave),
                        );
                    }
                });
            ui.add_space(8.0);
            fechar |= ui.button("Cancelar").clicked();
        }
        Sub::Novo { dialogo, .. } => {
            ui.set_width(560.0);
            crate::componentes::titulo(ui, "Compromisso novo", 17.0);
            dialogo.atualizar_previa(plan, hoje);
            let altura = (ctx.content_rect().height() - 330.0).max(180.0);
            ScrollArea::vertical()
                .id_salt("decidir-novo")
                .max_height(altura)
                .min_scrolled_height(altura)
                .show(ui, |ui| controle_ui::formulario_do_compromisso(ui, dialogo));
            ui.add_space(8.0);
            ui.separator();
            controle_ui::previa_do_novo(ui, dialogo);
            ui.add_space(10.0);
            if let Some(erro) = &estado.erro {
                ui.label(RichText::new(erro).color(p.perigo));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let motivo = dialogo
                    .alteracao()
                    .err()
                    .unwrap_or_else(|| "Sem prévia válida.".to_owned());
                if ui
                    .add_enabled(dialogo.pode_criar(), egui::Button::new("Criar compromisso"))
                    .on_disabled_hover_text(motivo)
                    .clicked()
                {
                    criar = true;
                }
                fechar |= ui.button("Cancelar").clicked();
            });
        }
    });
    fechar |= resposta.should_close();
    if criar && let Sub::Novo { pergunta, dialogo } = &sub {
        match criar_grupos(plan, dialogo) {
            Ok(recorrente) => {
                escolhida = Some((
                    pergunta.clone(),
                    Resposta::CompromissoNovo {
                        recorrente: Box::new(recorrente),
                        vigiar: true,
                    },
                    "compromisso novo".to_owned(),
                ));
            }
            Err(e) => estado.erro = Some(e),
        }
    }
    if let Some((pergunta, r, rotulo)) = escolhida {
        let uma = [(pergunta.clone(), r)];
        responder(estado, plan, controle, hoje, &pergunta, uma, &rotulo);
    } else if !fechar {
        estado.sub = Some(sub);
    }
}

/// Grava o grupo novo, se o formulário pede um, e devolve o compromisso a criar.
fn criar_grupos(
    plan: &mut dyn Planejamento,
    dialogo: &NovoDialogo,
) -> Result<sbf_planejamento::NovoRecorrente, String> {
    for alteracao in dialogo.alteracoes()? {
        match alteracao {
            Alteracao::CriarRecorrente { recorrente, .. } => return Ok(recorrente),
            outra => {
                plan.aplicar(outra, Autor::Usuario)
                    .map_err(|e| mensagem_de_erro(&e))?;
            }
        }
    }
    Err("O formulário não traz um compromisso.".to_owned())
}
