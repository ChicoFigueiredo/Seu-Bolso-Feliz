//! Os quatro lugares da janela (spec 19, §6): Ciclo, Sem dono, Dinheiro e Oficina, na barra
//! verde do alto, com a barra "Procurar ou mandar" à direita.
//!
//! O padrão da janela é o **menu clássico**, completo: Ribbon, menu lateral, dock e barra de
//! status, com todas as telas (o Ciclo é o "Controle mensal" do menu, e o Sem dono está em
//! Documentos). O arranjo enxuto é uma opção: o Modo Foco da casca, sem Ribbon, menu lateral,
//! dock nem barra de status, só com os quatro lugares. F10 (ou o menu "⋮" do enxuto) troca de um
//! para o outro, e a escolha fica guardada nas preferências, nos dois sentidos. A barra de
//! título da casca e a trilha da tela Ciclo ficam por baixo da barra verde: a janela é desenhada
//! um pouco mais acima e a barra é pintada por cima.

use bancada_casca::{Casca, egui::emath::TSTransform};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Id, LayerId, Layout, Order, Rect, RichText,
    Sense, Ui, UiBuilder, pos2, vec2,
};
use sbf_inventario::consulta::Area;

use crate::app::AppSbf;
use crate::areas;
use crate::navegacao::Destino;
use crate::sem_dono_ui;
use crate::tema;

/// A rota da Oficina.
pub const ROTA_DA_OFICINA: &str = "oficina";
/// A rota da lista Sem dono (a tela é de quem cuida do Decidir).
/// A rota da tela Ciclo.
pub const ROTA_DO_CICLO: &str = "controle";

/// A altura da barra verde.
pub const ALTURA_DA_BARRA: f32 = 60.0;

/// Um dos quatro destinos da barra do alto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lugar {
    Ciclo,
    SemDono,
    Dinheiro,
    Oficina,
}

impl Lugar {
    pub const TODOS: [Lugar; 4] = [
        Lugar::Ciclo,
        Lugar::SemDono,
        Lugar::Dinheiro,
        Lugar::Oficina,
    ];

    pub fn rotulo(self) -> &'static str {
        match self {
            Lugar::Ciclo => "Ciclo",
            Lugar::SemDono => "Sem dono",
            Lugar::Dinheiro => "Dinheiro",
            Lugar::Oficina => "Oficina",
        }
    }

    /// A rota aberta ao clicar no lugar.
    pub fn rota(self) -> String {
        match self {
            Lugar::Ciclo => ROTA_DO_CICLO.to_owned(),
            Lugar::SemDono => sem_dono_ui::ROTA.to_owned(),
            Lugar::Dinheiro => Destino::Area(Area::ContasECartoes).rota(),
            Lugar::Oficina => ROTA_DA_OFICINA.to_owned(),
        }
    }
}

/// As três abas do Dinheiro: a tela que cada uma hospeda e o nome.
pub const ABAS_DO_DINHEIRO: [(Area, &str); 3] = [
    (Area::ContasECartoes, "Contas"),
    (Area::Movimentacoes, "Movimentações"),
    (Area::Dividas, "Dívidas"),
];

/// As consultas que se abrem de dentro de Movimentações.
pub const DE_MOVIMENTACOES: [Area; 3] =
    [Area::Centros, Area::FornecedoresDoLivro, Area::Relatorios];

/// A aba do Dinheiro em que a área mora; `None` quando a área não é do Dinheiro.
pub fn aba_do_dinheiro(area: Area) -> Option<Area> {
    match area {
        Area::ContasECartoes | Area::Dividas | Area::Movimentacoes => Some(area),
        Area::Centros | Area::FornecedoresDoLivro | Area::Relatorios => Some(Area::Movimentacoes),
        Area::Hoje | Area::Recorrentes => Some(Area::ContasECartoes),
        _ => None,
    }
}

/// Em que lugar a rota mora (para a barra acender o destino certo).
pub fn lugar_da_rota(rota: &str) -> Lugar {
    match rota {
        ROTA_DO_CICLO => return Lugar::Ciclo,
        sem_dono_ui::ROTA => return Lugar::SemDono,
        _ => {}
    }
    let area = match Destino::da_rota(rota) {
        Some(Destino::Area(a)) => Some(a),
        Some(Destino::Item(r)) => match areas::destino_do_tipo(r.tipo) {
            Some(Destino::Area(a)) => Some(a),
            _ => None,
        },
        _ => None,
    };
    match area.and_then(aba_do_dinheiro) {
        Some(_) => Lugar::Dinheiro,
        None => Lugar::Oficina,
    }
}

/// Deixa a casca no arranjo enxuto, de quatro lugares. A janela **não** abre assim: o padrão é
/// o menu clássico (o que a casca já faz sozinha). Serve às capturas e aos testes do enxuto, e
/// a quem escolheu o enxuto (a escolha vem das preferências, por `aplicar_preferencias`).
pub fn enxugar(casca: &mut Casca<AppSbf>) {
    casca.estado.modo_foco = true;
}

/// Um quadro inteiro: o teclado da barra única, a casca, a barra verde e a barra única.
pub fn quadro(casca: &mut Casca<AppSbf>, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    casca.app.antes_da_casca(&ctx);
    if casca.estado.modo_foco {
        enxuto(casca, ui);
    } else {
        casca.app.janela().enxuta = false;
        casca.desenhar(ui);
    }
    casca.app.depois_da_casca(&ctx);
}

/// O botão flutuante "Sair do Foco" da casca ficaria em cima da barra: vai para fora da tela
/// (a tecla F10 e o menu "⋮" fazem o mesmo).
fn esconder_botao_de_sair(ctx: &egui::Context) {
    ctx.set_transform_layer(
        LayerId::new(Order::Foreground, Id::new("casca.sair-do-foco")),
        TSTransform::from_translation(vec2(0.0, -10_000.0)),
    );
}

fn enxuto(casca: &mut Casca<AppSbf>, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    esconder_botao_de_sair(&ctx);
    let tela = ui.max_rect();
    let altura_do_titulo = (casca.tema().medidas.altura_controle * 0.75).max(22.0) + 6.0;
    // Nos quatro lugares não há trilha, como no protótipo; nas páginas de item ela fica.
    let sem_trilha = e_um_lugar(casca.estado.historico.atual().como_texto());
    let coberto = match casca.app.topo_da_pagina {
        Some(topo) if sem_trilha => topo,
        _ => altura_do_titulo,
    };
    let topo = tela.top() + ALTURA_DA_BARRA - coberto;
    casca.app.topo_da_casca = topo;
    casca.app.janela().enxuta = true;
    let rect = Rect::from_min_max(pos2(tela.left(), topo), tela.max);
    let mut filho = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    casca.desenhar(&mut filho);
    // KeyTips não têm onde aparecer sem o Ribbon; ligados, engoliriam as letras.
    casca.estado.keytips.fechar();
    let barra = Rect::from_min_size(tela.min, vec2(tela.width(), ALTURA_DA_BARRA));
    barra_do_alto(casca, ui, barra);
}

/// A rota é a tela de um dos quatro lugares (e não uma página aberta a partir deles).
pub(crate) fn e_um_lugar(rota: &str) -> bool {
    match Destino::da_rota(rota) {
        Some(Destino::Area(a)) => aba_do_dinheiro(a).is_some(),
        _ => matches!(rota, ROTA_DO_CICLO | ROTA_DA_OFICINA | sem_dono_ui::ROTA),
    }
}

/// A coluna centrada de até 1280 px, igual à da tela Ciclo.
pub(crate) fn coluna(rect: Rect) -> Rect {
    let largura = rect.width().min(1280.0);
    let margem = (rect.width() * 0.025).max(16.0);
    let x = rect.left() + (rect.width() - largura) / 2.0 + margem;
    Rect::from_min_max(
        pos2(x, rect.top()),
        pos2(x + largura - 2.0 * margem, rect.bottom()),
    )
}

fn barra_do_alto(casca: &mut Casca<AppSbf>, ui: &mut Ui, rect: Rect) {
    let ctx = ui.ctx().clone();
    let p = tema::paleta(&ctx);
    let atual = lugar_da_rota(casca.estado.historico.atual().como_texto());
    let sem_dono = casca.app.janela().sem_dono();
    let (aviso, selo) = (
        casca.app.barra.aviso_de_disco.clone(),
        casca.app.barra.selo.clone(),
    );
    let pode_voltar = casca.estado.historico.pode_voltar();
    // Engole os cliques do que está por baixo (a barra de título da casca).
    ui.interact(rect, Id::new("sbf-barra-do-alto"), Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.hero_fundo);
    let mut filho = ui.new_child(
        UiBuilder::new()
            .max_rect(coluna(rect))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut filho;
    ui.spacing_mut().item_spacing.x = 4.0;
    logo(ui, p.hero_texto, p.ouro, p.hero_fundo);
    ui.add_space(8.0);
    for l in Lugar::TODOS {
        let contagem = (l == Lugar::SemDono)
            .then(|| usize::try_from(sem_dono).unwrap_or(usize::MAX))
            .filter(|n| *n > 0);
        if botao_de_lugar(ui, l, l == atual, contagem).clicked() {
            bancada_casca::abrir(&ctx, l.rota());
        }
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let largura = (rect.width() * 0.24).clamp(150.0, 330.0);
        if procurar(ui, largura).clicked() {
            casca.app.barra_unica.abrir();
        }
        egui::containers::menu::MenuButton::from_button(
            egui::Button::new(crate::icones::icone_cor("more_vert", 22.0, p.hero_texto))
                .frame(false)
                .min_size(vec2(32.0, 40.0)),
        )
        .ui(ui, |ui| {
            if ui
                .add_enabled(pode_voltar, egui::Button::new("Voltar (Alt+←)"))
                .clicked()
            {
                bancada_casca::executar(ui.ctx(), bancada_casca::ids::VOLTAR);
                ui.close();
            }
            if ui.button("Voltar ao menu clássico (F10)").clicked() {
                bancada_casca::executar(ui.ctx(), bancada_casca::ids::MODO_FOCO);
                ui.close();
            }
        })
        .0
        .on_hover_text("Exibir");
        if let Some(a) = &aviso {
            ui.label(crate::icones::icone_cor("warning", 20.0, p.ouro))
                .on_hover_text(a);
        }
        if selo.is_some() && rect.width() >= 1000.0 {
            ui.label(RichText::new("Demonstração").size(12.0).color(p.hero_sub))
                .on_hover_text(selo.unwrap_or_default());
        }
    });
}

/// O alto das telas do Dinheiro: as três abas e, em Movimentações, o caminho para Centros,
/// Fornecedores e Relatórios. Fora do Dinheiro não desenha nada.
pub(crate) fn abas(ui: &mut Ui, area: Area) {
    let Some(acesa) = aba_do_dinheiro(area) else {
        return;
    };
    let p = tema::paleta(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (aba, nome) in ABAS_DO_DINHEIRO {
            if aba_de_texto(ui, nome, aba == acesa, &p) {
                bancada_casca::abrir(ui.ctx(), Destino::Area(aba).rota());
            }
        }
        if acesa != Area::Movimentacoes {
            return;
        }
        ui.add_space(16.0);
        ui.label(RichText::new("Ver também").color(p.tinta_suave));
        for a in DE_MOVIMENTACOES {
            if aba_de_texto(ui, areas::rotulo_da_area(a), a == area, &p) {
                bancada_casca::abrir(ui.ctx(), Destino::Area(a).rota());
            }
        }
    });
    ui.add_space(6.0);
}

fn aba_de_texto(ui: &mut Ui, nome: &str, acesa: bool, p: &tema::Paleta) -> bool {
    let cor = if acesa {
        p.destaque_tinta
    } else {
        p.tinta_suave
    };
    ui.add(
        egui::Button::new(
            RichText::new(nome)
                .family(tema::familia_forte())
                .size(15.0)
                .color(cor),
        )
        .fill(if acesa {
            p.destaque_sutil
        } else {
            Color32::TRANSPARENT
        })
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(0.0, 36.0)),
    )
    .clicked()
}

/// A marca: uma moeda sobre uma bolsa sorridente, só formas.
fn logo(ui: &mut Ui, claro: Color32, ouro: Color32, fundo: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(30.0, 34.0), Sense::hover());
    let pintor = ui.painter();
    let c = r.center();
    pintor.rect_filled(
        Rect::from_min_max(pos2(c.x - 10.0, c.y - 5.0), pos2(c.x + 10.0, c.y + 12.0)),
        CornerRadius {
            nw: 1,
            ne: 1,
            sw: 9,
            se: 9,
        },
        claro,
    );
    pintor.circle_filled(pos2(c.x, c.y - 10.0), 5.5, ouro);
    pintor.line(
        vec![
            pos2(c.x - 5.0, c.y + 3.0),
            pos2(c.x, c.y + 6.5),
            pos2(c.x + 5.0, c.y + 3.0),
        ],
        egui::Stroke::new(1.8, fundo),
    );
}

fn botao_de_lugar(
    ui: &mut Ui,
    lugar: Lugar,
    aceso: bool,
    contagem: Option<usize>,
) -> egui::Response {
    let p = tema::paleta(ui.ctx());
    let cor = if aceso { p.hero_texto } else { p.hero_sub };
    let texto = ui.painter().layout_no_wrap(
        lugar.rotulo().to_owned(),
        FontId::new(16.0, tema::familia_forte()),
        cor,
    );
    let numero = contagem.filter(|n| *n > 0).map(|n| {
        ui.painter().layout_no_wrap(
            n.to_string(),
            FontId::new(12.0, tema::familia_forte()),
            p.hero_fundo,
        )
    });
    let extra = numero.as_ref().map_or(0.0, |g| g.size().x.max(8.0) + 20.0);
    let (r, resposta) =
        ui.allocate_exact_size(vec2(texto.size().x + extra + 24.0, 40.0), Sense::click());
    resposta.widget_info(|| {
        let n = contagem.filter(|n| *n > 0);
        let rotulo = match n {
            Some(n) => format!("{}, {n}", lugar.rotulo()),
            None => lugar.rotulo().to_owned(),
        };
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, aceso, rotulo)
    });
    if aceso || resposta.hovered() {
        let alfa = if aceso { 31 } else { 18 };
        ui.painter().rect_filled(
            r,
            CornerRadius::same(10),
            crate::ciclo_ui::com_alfa(p.hero_texto, alfa),
        );
    }
    if resposta.has_focus() {
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(10),
            egui::Stroke::new(2.0, p.ouro),
            egui::StrokeKind::Inside,
        );
    }
    let largura = texto.size().x;
    ui.painter().galley(
        pos2(r.left() + 12.0, r.center().y - texto.size().y / 2.0),
        texto,
        cor,
    );
    if let Some(n) = numero {
        let l = n.size().x.max(8.0) + 14.0;
        let pilula = Rect::from_min_size(
            pos2(r.left() + 18.0 + largura, r.center().y - 9.0),
            vec2(l, 18.0),
        );
        ui.painter()
            .rect_filled(pilula, CornerRadius::same(9), p.ouro);
        ui.painter()
            .galley(pilula.center() - n.size() / 2.0, n, p.hero_fundo);
    }
    resposta.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// O campo "Procurar ou mandar  Ctrl K" (um botão com cara de campo).
fn procurar(ui: &mut Ui, largura: f32) -> egui::Response {
    let p = tema::paleta(ui.ctx());
    let (r, resposta) = ui.allocate_exact_size(vec2(largura, 40.0), Sense::click());
    resposta.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Procurar ou mandar")
    });
    let alfa = if resposta.hovered() { 40 } else { 26 };
    ui.painter().rect_filled(
        r,
        CornerRadius::same(10),
        crate::ciclo_ui::com_alfa(p.hero_texto, alfa),
    );
    let pintor = ui.painter().with_clip_rect(r.shrink2(vec2(8.0, 0.0)));
    pintor.text(
        pos2(r.left() + 14.0, r.center().y),
        Align2::LEFT_CENTER,
        "Procurar ou mandar",
        FontId::proportional(15.0),
        p.hero_texto,
    );
    if largura >= 230.0 {
        let tecla = Rect::from_min_size(
            pos2(r.right() - 66.0, r.center().y - 11.0),
            vec2(52.0, 22.0),
        );
        pintor.rect_stroke(
            tecla,
            CornerRadius::same(6),
            egui::Stroke::new(1.0, p.hero_sub),
            egui::StrokeKind::Inside,
        );
        pintor.text(
            tecla.center(),
            Align2::CENTER_CENTER,
            "Ctrl K",
            FontId::new(12.0, tema::familia_forte()),
            p.hero_sub,
        );
    }
    resposta
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Procurar um lugar, um compromisso ou mandar (Ctrl+K)")
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_inventario::{Ref, Tipo};

    #[test]
    fn cada_rota_acende_o_seu_lugar() {
        for l in Lugar::TODOS {
            assert_eq!(lugar_da_rota(&l.rota()), l, "{}", l.rota());
        }
        for (a, _) in ABAS_DO_DINHEIRO {
            assert_eq!(lugar_da_rota(&Destino::Area(a).rota()), Lugar::Dinheiro);
        }
        for a in DE_MOVIMENTACOES {
            assert_eq!(lugar_da_rota(&Destino::Area(a).rota()), Lugar::Dinheiro);
        }
        // A página de uma movimentação é do Dinheiro; a de um documento e o acervo, da Oficina.
        let item = |t| Destino::Item(Ref::nova(t, "1")).rota();
        assert_eq!(lugar_da_rota(&item(Tipo::Movimentacao)), Lugar::Dinheiro);
        assert_eq!(lugar_da_rota(&item(Tipo::Documento)), Lugar::Oficina);
        assert_eq!(lugar_da_rota("conexoes"), Lugar::Oficina);
        assert_eq!(lugar_da_rota("qualquer-coisa"), Lugar::Oficina);
    }

    #[test]
    fn centros_e_relatorios_ficam_na_aba_de_movimentacoes() {
        assert_eq!(aba_do_dinheiro(Area::Centros), Some(Area::Movimentacoes));
        assert_eq!(aba_do_dinheiro(Area::Dividas), Some(Area::Dividas));
        assert_eq!(aba_do_dinheiro(Area::ATriar), None);
    }
}
