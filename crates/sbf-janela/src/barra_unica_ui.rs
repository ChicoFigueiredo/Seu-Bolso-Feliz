//! O desenho da barra única e o que cada item faz.

use bancada_casca::ids;
use egui::{Align, Align2, CornerRadius, FontId, Id, Layout, Margin, RichText, Sense, Ui, vec2};
use sbf_rita::ordens::Ordem;

use crate::app::AppSbf;
use crate::areas;
use crate::barra_unica::{Alvo, Compromisso, Indice, Item, itens};
use crate::ciclo::Fluxo;
use crate::controle::AcaoDoControle;
use crate::controle_ui::PedidoDoControle;
use crate::navegacao::{Destino, Pedido};
use crate::rita_barra::PedidoDaConversa;
use crate::tema;

/// As telas que a barra abre pelo nome: as que saíram do menu também.
pub(crate) fn telas() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = areas::areas_da_fatia()
        .into_iter()
        .map(|a| (Destino::Area(a).rota(), areas::rotulo_da_area(a).to_owned()))
        .collect();
    v.extend(
        areas::AREAS_FUTURAS
            .iter()
            .filter(|a| {
                !matches!(
                    a.id,
                    crate::lugares::ROTA_DO_CICLO
                        | crate::lugares::ROTA_DA_OFICINA
                        | "alertas"
                        | "destinatarios"
                )
            })
            .map(|a| (a.id.to_owned(), a.rotulo.to_owned())),
    );
    v.push((
        crate::lugares::ROTA_DA_OFICINA.to_owned(),
        "Opções, chaveiro e cópia de segurança".to_owned(),
    ));
    v
}

/// As Ações da casca que o menu escondido tinha. O F10 troca entre o menu clássico (o padrão)
/// e o arranjo enxuto: o rótulo diz para onde ele leva.
fn da_casca(enxuta: bool) -> [(&'static str, &'static str); 5] {
    [
        ("casca.painel.rita", "Rita: padrão deste documento"),
        (
            ids::MODO_FOCO,
            if enxuta {
                "Voltar ao menu clássico (F10)"
            } else {
                "Arranjo enxuto, só os quatro lugares (F10)"
            },
        ),
        (ids::TELA_CHEIA, "Tela cheia (F11)"),
        (ids::DENSIDADE_COMPACTA, "Densidade compacta"),
        (ids::MAPA_DE_ATALHOS, "Mapa de atalhos"),
    ]
}

impl AppSbf {
    fn indice(&mut self) -> Indice {
        // As mesmas condições da faixa do Ciclo para "Decidir" e "Coletar agora".
        let (perguntas, pode_coletar) = {
            let ciclo = &self.janela.get_mut().controle.ciclo;
            (
                if ciclo.decidir_disponivel {
                    ciclo.ronda.perguntas
                } else {
                    0
                },
                ciclo.coletar_disponivel,
            )
        };
        let mut acoes: Vec<(String, String)> = bancada_casca::AppCasca::acoes(self)
            .into_iter()
            .filter(|a| a.esta_habilitada() && a.menu.is_empty())
            .map(|a| (a.id, a.rotulo))
            .collect();
        let enxuta = self.janela.get_mut().enxuta;
        acoes.extend(da_casca(enxuta).map(|(a, b)| (a.to_owned(), b.to_owned())));
        let j = self.janela.get_mut();
        let compromissos = j
            .linhas_de_agora()
            .into_iter()
            .filter(|l| !l.suprimida)
            .map(|l| Compromisso {
                extra: l.grupo.clone(),
                provado: l.provada(),
                saida: l.fluxo == Fluxo::Saida,
                id: l.id,
                nome: l.nome,
                a_pagar: l.a_pagar,
                vencimento: l.vencimento,
                informado: l.informado,
            })
            .collect();
        Indice {
            compromissos,
            telas: telas(),
            acoes,
            pode_coletar,
            tem_rita: self.barra_unica.rita.ligada(),
            perguntas,
        }
    }

    /// Desenha a barra, se aberta, e faz o que a pessoa escolheu.
    pub(crate) fn barra_unica_ui(&mut self, ctx: &egui::Context) {
        if self.barra_unica.rita.recolher() {
            // A Rita pode ter escrito no planejamento por fora da janela.
            self.janela.get_mut().reler();
            ctx.request_repaint();
        } else if self.barra_unica.rita.esperando() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if !self.barra_unica.aberta() {
            return;
        }
        if self.barra_unica.indice.is_none() {
            let indice = self.indice();
            self.barra_unica.indice = Some(indice);
        }
        let tela = ctx.content_rect();
        let p = tema::paleta(ctx);
        let id = Id::new("sbf-barra-unica");
        let mut escolhido: Option<Alvo> = None;
        let mut pedidos = Vec::new();
        let barra = &mut self.barra_unica;
        let modal = egui::Modal::new(id)
            .area(
                egui::Modal::default_area(id)
                    .anchor(Align2::CENTER_TOP, vec2(0.0, tela.height() * 0.12)),
            )
            .backdrop_color(p.veu)
            .frame(
                egui::Frame::new()
                    .fill(p.superficie_1)
                    .corner_radius(CornerRadius::same(18))
                    .stroke(egui::Stroke::new(1.0, p.borda_forte))
                    .inner_margin(Margin::same(8)),
            )
            .show(ctx, |ui| {
                ui.set_width((tela.width() - 24.0).min(624.0));
                let campo = ui.add(
                    egui::TextEdit::singleline(&mut barra.texto)
                        .id(id.with("campo"))
                        .hint_text("internet · oficina · paguei a água")
                        .font(FontId::proportional(19.0))
                        .margin(Margin::symmetric(12, 12))
                        .desired_width(f32::INFINITY),
                );
                if barra.focar {
                    campo.request_focus();
                    barra.focar = false;
                }
                if campo.changed() {
                    barra.selecionado = 0;
                }
                pedidos = barra.rita.desenhar(ui);
                // Com a conversa na tela e o campo vazio, a lista espera.
                let conversando = barra.rita.esperando() || barra.rita.resposta().is_some();
                let lista = barra
                    .indice
                    .as_ref()
                    .filter(|_| !(conversando && barra.texto.trim().is_empty()))
                    .map(|i| itens(&barra.texto, i))
                    .unwrap_or_default();
                barra.selecionado = barra.selecionado.min(lista.len().saturating_sub(1));
                if std::mem::take(&mut barra.confirmar) {
                    escolhido = lista.get(barra.selecionado).map(|i| i.alvo.clone());
                }
                egui::ScrollArea::vertical()
                    .max_height(tela.height() * 0.52)
                    // Sem isto a lista não volta a crescer depois de encolher: a altura
                    // disponível da janelinha é a do quadro anterior.
                    .min_scrolled_height(tela.height() * 0.52)
                    .show(ui, |ui| {
                        for (n, item) in lista.iter().enumerate() {
                            if linha(ui, item, n == barra.selecionado) {
                                escolhido = Some(item.alvo.clone());
                            }
                        }
                    });
                if lista.is_empty() && !conversando {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Nada com esse nome. Tente \u{201c}paguei a água\u{201d}.")
                            .color(p.tinta_suave),
                    );
                }
            });
        if modal.backdrop_response.clicked() {
            self.barra_unica.fechar();
        }
        for pedido in pedidos {
            match pedido {
                PedidoDaConversa::Cancelar => self.barra_unica.rita.cancelar(),
                PedidoDaConversa::Controle(id, p) => {
                    self.barra_unica.rita.marcar_feito(id);
                    self.janela.get_mut().pedir(Pedido::Controle(p));
                    self.processar(ctx);
                }
                PedidoDaConversa::Responder(pergunta, opcao) => {
                    let hoje = self.janela.get_mut().hoje_do_controle();
                    let mut ordem = Ordem::nova("", format!("escolho: {}", opcao.rotulo), hoje);
                    ordem.responde_a = Some((pergunta.id.clone(), opcao.id));
                    ordem.pergunta_aberta = Some(pergunta);
                    self.barra_unica.rita.enviar(ordem);
                }
            }
            ctx.request_repaint();
        }
        match escolhido {
            // A barra fica aberta: a resposta aparece nela.
            Some(Alvo::Rita(texto)) if !self.barra_unica.rita.esperando() => {
                let hoje = self.janela.get_mut().hoje_do_controle();
                let mut ordem = Ordem::nova("", texto, hoje);
                // A ocorrência com a Prova aberta é "a que a tela mostrava".
                let controle = &self.janela.get_mut().controle;
                ordem.ocorrencia = controle
                    .selecionada
                    .as_ref()
                    .filter(|_| controle.ciclo.prova_aberta)
                    .map(ToString::to_string);
                self.barra_unica.rita.enviar(ordem);
                self.barra_unica.texto.clear();
                self.barra_unica.focar = true;
                ctx.request_repaint();
            }
            Some(Alvo::Rita(_)) => {}
            Some(alvo) => {
                self.barra_unica.fechar();
                self.fazer(ctx, alvo);
                ctx.request_repaint();
            }
            None => {}
        }
    }

    fn fazer(&mut self, ctx: &egui::Context, alvo: Alvo) {
        match alvo {
            // Tratado sem fechar a barra.
            Alvo::Rita(_) => {}
            Alvo::Lugar(l) => bancada_casca::abrir(ctx, l.rota()),
            Alvo::Tela(rota) => bancada_casca::abrir(ctx, rota),
            Alvo::Acao(id) => bancada_casca::executar(ctx, id),
            Alvo::Compromisso(id) => self.janela.get_mut().abrir_no_ciclo(ctx, id),
            Alvo::Paguei(ocorrencia, valor) => {
                let j = self.janela.get_mut();
                j.abrir_no_ciclo(ctx, ocorrencia.clone());
                match valor {
                    Some(valor) => j.pedir(Pedido::Controle(PedidoDoControle::JaPaguei {
                        ocorrencia,
                        valor,
                    })),
                    // Sem valor previsto, a pessoa diz quanto foi.
                    None => j.pedir(Pedido::Controle(PedidoDoControle::Acao(
                        AcaoDoControle::InformarPago,
                    ))),
                }
                self.processar(ctx);
            }
            Alvo::Documentos(texto) => {
                *self.janela.get_mut().pesquisa() = texto;
                bancada_casca::abrir(
                    ctx,
                    Destino::Area(sbf_inventario::consulta::Area::Documentos).rota(),
                );
            }
            Alvo::Coletar => {
                let j = self.janela.get_mut();
                j.pedir(Pedido::Controle(PedidoDoControle::ColetarAgora));
                self.processar(ctx);
            }
            Alvo::Decidir => {
                let j = self.janela.get_mut();
                j.pedir(Pedido::Controle(PedidoDoControle::Decidir));
                self.processar(ctx);
            }
        }
    }
}

/// Uma linha da lista. Devolve o clique.
fn linha(ui: &mut Ui, item: &Item, acesa: bool) -> bool {
    let p = tema::paleta(ui.ctx());
    let (r, resposta) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    resposta.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            acesa,
            format!("{}, {}", item.titulo, item.detalhe),
        )
    });
    if acesa || resposta.hovered() {
        ui.painter()
            .rect_filled(r, CornerRadius::same(10), p.superficie_2);
    }
    let mut dentro = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r.shrink2(vec2(14.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    dentro.add(
        egui::Label::new(RichText::new(&item.detalhe).size(14.0).color(p.tinta_suave))
            .selectable(false),
    );
    dentro.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add(
            egui::Label::new(RichText::new(&item.titulo).size(16.0).color(p.tinta))
                .truncate()
                .selectable(false),
        );
    });
    if acesa {
        ui.scroll_to_rect(r, None);
    }
    resposta.clicked()
}
