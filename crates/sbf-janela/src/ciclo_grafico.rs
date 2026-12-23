//! A linha do ciclo: o dinheiro dia a dia em degraus, a parte negativa em ouro, hoje marcado
//! e um ponto por ocorrência, desenhados sobre a faixa da tela Ciclo.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use sbf_planejamento::{Centavos, Data, IdOcorrencia};

use crate::ciclo::{self, Fluxo, LinhaDoCiclo, Luz};
use crate::tema::{self, Paleta};

/// Altura da área do traçado: a cheia e a menor, em janela baixa.
const PLOT: f32 = 172.0;
const PLOT_MINIMO: f32 = 72.0;
/// O passo entre dois pontos do mesmo dia.
const PASSO_DO_PONTO: f32 = 14.0;
/// Quantos pontos um dia mostra; o resto vira "+N".
const PONTOS_POR_DIA: usize = 4;
/// Do fim do traçado ao centro do primeiro ponto, com os dias do eixo no meio.
const EIXO: f32 = 31.0;
/// A largura em que o saldo de agora aparece antes da queda do que já venceu.
const DEGRAU_DE_HOJE: f32 = 9.0;
/// A menor fatia do traçado que fica para os saldos positivos.
const MINIMO_ACIMA_DO_ZERO: f32 = 0.45;
/// O alto do traçado, reservado ao rótulo de hoje.
const FAIXA_DO_ROTULO: f32 = 22.0;
/// A margem de cada lado, para o primeiro e o último ponto caberem.
const BORDA: f32 = 14.0;

/// O que o gráfico precisa.
#[derive(Debug)]
pub struct Grafico<'a> {
    pub inicio: Data,
    pub fim: Data,
    pub hoje: Data,
    pub linhas: &'a [LinhaDoCiclo],
    /// `None`: sem saldo, ou o ciclo não contém hoje; só os pontos.
    pub saldos: Option<&'a [Centavos]>,
    /// O saldo das contas agora: o rótulo de hoje. O que já venceu cai logo depois dele.
    pub saldo: Option<Centavos>,
    /// A coleta mais velha do saldo, quando passa de um dia: a linha vai tracejada.
    pub saldo_de: Option<Data>,
    pub selecionada: Option<&'a IdOcorrencia>,
    /// O quanto a faixa ainda tem de altura; o traçado encolhe para caber.
    pub altura_maxima: f32,
}

fn com_alfa(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Desenha e devolve o ponto clicado.
pub fn desenhar(ui: &mut Ui, g: &Grafico<'_>) -> Option<IdOcorrencia> {
    let p = tema::paleta(ui.ctx());
    let largura = ui.available_width();
    let dias = g.inicio.dias_ate(g.fim).max(1);
    let dia_de = |l: &LinhaDoCiclo| g.inicio.dias_ate(l.dia).clamp(0, dias);
    let mut no_dia = std::collections::BTreeMap::<i64, Vec<&LinhaDoCiclo>>::new();
    // O atraso de ciclos anteriores não tem dia neste ciclo: fica só na lista.
    for l in g.linhas.iter().filter(|l| !l.de_antes) {
        no_dia.entry(dia_de(l)).or_default().push(l);
    }
    // O dia mais cheio dita a altura, até o limite de pontos (e o "+N").
    let fileiras = no_dia
        .values()
        .map(|v| v.len().min(PONTOS_POR_DIA + 1))
        .max()
        .unwrap_or(1);
    let dos_pontos = EIXO + fileiras as f32 * PASSO_DO_PONTO;
    let plot = if g.saldos.is_some() {
        (g.altura_maxima - dos_pontos).clamp(PLOT_MINIMO, PLOT)
    } else {
        0.0
    };
    let altura = plot + dos_pontos;
    let (rect, _) = ui.allocate_exact_size(vec2(largura, altura), Sense::hover());
    let x = |d: f32| rect.left() + BORDA + d * (rect.width() - 2.0 * BORDA) / dias as f32;
    let pintor = ui.painter_at(rect.expand(2.0));
    let texto = |pos: Pos2, ancora: Align2, t: &str, cor: Color32| {
        pintor.text(
            pos,
            ancora,
            t,
            FontId::new(13.0, tema::familia_forte()),
            cor,
        )
    };

    if let Some(saldos) = g.saldos {
        traco(ui, rect, plot, g, saldos, &p, &x, &texto);
    }

    // Os dias no eixo.
    let y_dias = rect.top() + plot + 13.0;
    let marcas: i64 = if rect.width() < 560.0 { 4 } else { 8 };
    for i in 0..=marcas {
        let d = (i * dias + marcas / 2) / marcas;
        let ancora = if i == 0 {
            Align2::LEFT_CENTER
        } else if i == marcas {
            Align2::RIGHT_CENTER
        } else {
            Align2::CENTER_CENTER
        };
        texto(
            pos2(x(d as f32), y_dias),
            ancora,
            &ciclo::dia_mes(g.inicio.somar_dias(d)),
            p.hero_sub,
        );
    }

    // Um ponto por ocorrência, até o limite do dia.
    let mut clicado = None;
    for (&d, do_dia) in &no_dia {
        let centro = |k: usize| {
            pos2(
                x(d as f32),
                rect.top() + plot + EIXO + k as f32 * PASSO_DO_PONTO,
            )
        };
        let visiveis = do_dia.len().min(PONTOS_POR_DIA);
        for (k, l) in do_dia.iter().take(visiveis).enumerate() {
            let escolhido = g.selecionada == Some(&l.id);
            if ponto(ui, &pintor, &p, centro(k), l, escolhido) {
                clicado = Some(l.id.clone());
            }
        }
        let alem = do_dia.len() - visiveis;
        if alem > 0 {
            let dia = g.inicio.somar_dias(d);
            if let Some(id) = mais_do_dia(ui, &pintor, &p, centro(visiveis), dia, do_dia, g) {
                clicado = Some(id);
            }
        }
    }
    clicado
}

/// O valor como a planilha o diz.
fn valor_de(l: &LinhaDoCiclo) -> String {
    if l.sem_valor {
        "sem valor".to_owned()
    } else {
        ciclo::reais(l.valor)
    }
}

/// O ponto de uma ocorrência; `true` no clique.
fn ponto(
    ui: &Ui,
    pintor: &egui::Painter,
    p: &Paleta,
    centro: Pos2,
    l: &LinhaDoCiclo,
    escolhido: bool,
) -> bool {
    let resposta = ui.interact(
        Rect::from_center_size(centro, vec2(16.0, PASSO_DO_PONTO)),
        ui.id().with(("ponto", &l.id)),
        Sense::click(),
    );
    resposta.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{}, {}", l.nome, valor_de(l)),
        )
    });
    let clicado = resposta.clicked();
    resposta
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{}, {}, {}",
            l.nome,
            valor_de(l),
            ciclo::dia_mes(l.dia)
        ));
    let raio = if escolhido { 7.0 } else { 5.0 };
    let cheio = if l.provada() {
        Some(p.hero_texto)
    } else if l.informado {
        Some(p.hero_sub)
    } else if l.fluxo == Fluxo::Entrada && !matches!(l.banco, Luz::Cega { .. }) {
        Some(com_alfa(p.hero_sub, 170))
    } else {
        None
    };
    if let Some(c) = cheio {
        pintor.circle_filled(centro, raio, c);
    }
    let contorno = if escolhido {
        Stroke::new(3.0, p.ouro)
    } else {
        Stroke::new(1.8, p.hero_texto)
    };
    if matches!(l.banco, Luz::Cega { .. }) {
        circulo_tracejado(pintor, centro, raio, contorno);
    } else {
        pintor.circle_stroke(centro, raio, contorno);
    }
    clicado
}

/// O "+N" do dia: abre a lista dele e devolve a escolhida. Fica em ouro quando a linha
/// selecionada é uma das que não têm ponto.
fn mais_do_dia(
    ui: &Ui,
    pintor: &egui::Painter,
    p: &Paleta,
    centro: Pos2,
    dia: Data,
    do_dia: &[&LinhaDoCiclo],
    g: &Grafico<'_>,
) -> Option<IdOcorrencia> {
    let alem = do_dia.len() - PONTOS_POR_DIA;
    let resposta = ui.interact(
        Rect::from_center_size(centro, vec2(26.0, PASSO_DO_PONTO)),
        ui.id().with(("mais", dia.dia, dia.mes)),
        Sense::click(),
    );
    resposta.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("mais {alem} em {}", ciclo::dia_mes(dia)),
        )
    });
    let escondida = do_dia
        .iter()
        .skip(PONTOS_POR_DIA)
        .any(|l| g.selecionada == Some(&l.id));
    pintor.text(
        centro,
        Align2::CENTER_CENTER,
        format!("+{alem}"),
        FontId::new(12.0, tema::familia_forte()),
        if escondida { p.ouro } else { p.hero_texto },
    );
    let resposta = resposta.on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut escolhida = None;
    egui::Popup::menu(&resposta).show(|ui| {
        ui.set_min_width(260.0);
        ui.label(format!("Dia {}", ciclo::dia_mes(dia)));
        egui::ScrollArea::vertical()
            .max_height(300.0)
            .show(ui, |ui| {
                for l in do_dia {
                    let texto = format!("{}  ·  {}", l.nome, valor_de(l));
                    if ui.button(texto).clicked() {
                        escolhida = Some(l.id.clone());
                    }
                }
            });
    });
    escolhida
}

pub(crate) fn circulo_tracejado(
    pintor: &egui::Painter,
    centro: Pos2,
    raio: f32,
    traco: impl Into<Stroke>,
) {
    let pontos: Vec<Pos2> = (0..=32)
        .map(|i| {
            let a = i as f32 / 32.0 * std::f32::consts::TAU;
            centro + raio * vec2(a.cos(), a.sin())
        })
        .collect();
    pintor.extend(egui::Shape::dashed_line(&pontos, traco, 2.5, 2.5));
}

/// A parte da altura que fica acima do zero: proporcional, mas nunca uma tira ilegível.
fn acima_do_zero(maior: f32, menor: f32) -> f32 {
    (maior / (maior - menor.min(0.0))).clamp(MINIMO_ACIMA_DO_ZERO, 0.94)
}

#[allow(clippy::too_many_arguments)]
fn traco(
    ui: &Ui,
    rect: Rect,
    plot: f32,
    g: &Grafico<'_>,
    saldos: &[Centavos],
    p: &Paleta,
    x: &dyn Fn(f32) -> f32,
    texto: &dyn Fn(Pos2, Align2, &str, Color32) -> Rect,
) {
    let pintor = ui.painter_at(rect.expand(2.0));
    let n = usize::try_from(g.inicio.dias_ate(g.hoje))
        .unwrap_or(0)
        .min(saldos.len() - 1);
    let agora = g.saldo.unwrap_or(saldos[n]);
    let todos = || saldos.iter().chain([&agora]).map(|s| s.0);
    let maior = todos().max().unwrap_or(0).max(1) as f32;
    let menor = todos().min().unwrap_or(0) as f32;
    let (topo_da_escala, fundo_da_escala) = (rect.top() + FAIXA_DO_ROTULO, rect.top() + plot);
    let alto = fundo_da_escala - topo_da_escala;
    let zero = (topo_da_escala + acima_do_zero(maior, menor) * alto).round();
    // Acima e abaixo do zero cada lado tem a sua escala: um buraco muito fundo não achata o
    // dinheiro que há.
    let y = |v: f32| {
        if v >= 0.0 {
            zero - v / maior * (zero - topo_da_escala)
        } else {
            zero + v / menor * (fundo_da_escala - zero)
        }
    };
    let px = |d: usize| x(d as f32).round();

    // O preenchimento, um retângulo por patamar (dias iguais juntos, sem emenda).
    let mut de = 0;
    while de < saldos.len() {
        let mut ate = de + 1;
        while ate < saldos.len() && saldos[ate] == saldos[de] {
            ate += 1;
        }
        let (x0, x1) = (px(de), px(ate.min(saldos.len() - 1)));
        let topo = y(saldos[de].0 as f32).round();
        let cor = if saldos[de].0 < 0 {
            p.ouro
        } else {
            com_alfa(p.hero_texto, 36)
        };
        // O dia de hoje começa com o saldo de agora.
        let x0 = if de == n { x0 + DEGRAU_DE_HOJE } else { x0 };
        if x1 > x0 {
            pintor.rect_filled(Rect::from_two_pos(pos2(x0, topo), pos2(x1, zero)), 0.0, cor);
        }
        if (de..ate).contains(&n) && agora != saldos[n] {
            let xh = px(n);
            let cor = if agora.0 < 0 {
                p.ouro
            } else {
                com_alfa(p.hero_texto, 36)
            };
            let topo = y(agora.0 as f32).round();
            pintor.rect_filled(
                Rect::from_two_pos(pos2(xh, topo), pos2(xh + DEGRAU_DE_HOJE, zero)),
                0.0,
                cor,
            );
        }
        de = ate;
    }
    pintor.hline(
        rect.x_range(),
        zero,
        Stroke::new(1.0, com_alfa(p.hero_texto, 100)),
    );

    let mut linha = vec![pos2(px(0), y(saldos[0].0 as f32))];
    for (d, v) in saldos.iter().enumerate().skip(1) {
        let anterior = y(saldos[d - 1].0 as f32);
        linha.push(pos2(px(d), anterior));
        if d == n && agora != *v {
            linha.push(pos2(px(d), y(agora.0 as f32)));
            linha.push(pos2(px(d) + DEGRAU_DE_HOJE, y(agora.0 as f32)));
            linha.push(pos2(px(d) + DEGRAU_DE_HOJE, y(v.0 as f32)));
        } else {
            linha.push(pos2(px(d), y(v.0 as f32)));
        }
    }
    linha.dedup();
    let traco = Stroke::new(2.5, p.hero_texto);
    if g.saldo_de.is_some() {
        pintor.extend(egui::Shape::dashed_line(&linha, traco, 7.0, 4.0));
    } else {
        pintor.add(egui::Shape::line(linha, traco));
    }

    // Hoje.
    let xh = px(n);
    pintor.vline(
        xh,
        (rect.top() + 2.0)..=(rect.top() + plot + 5.0),
        Stroke::new(2.0, p.ouro),
    );
    let mut rotulo = format!("hoje, {}", ciclo::reais(agora));
    if let Some(d) = g.saldo_de {
        rotulo.push_str(&format!(" (saldo de {})", ciclo::dia_mes(d)));
    }
    let a_direita = xh + 320.0 < rect.right();
    let (ancora, dx) = if a_direita {
        (Align2::LEFT_CENTER, 8.0)
    } else {
        (Align2::RIGHT_CENTER, -8.0)
    };
    texto(pos2(xh + dx, rect.top() + 8.0), ancora, &rotulo, p.ouro);

    // O fundo do buraco.
    if let Some(b) = ciclo::buraco(saldos, g.inicio, g.hoje) {
        let d = usize::try_from(g.inicio.dias_ate(b.dia)).unwrap_or(0);
        let onde = (y(b.fundo.0 as f32) - 8.0).max(zero + 10.0);
        let (ancora, xr) = if px(d) > rect.left() + 110.0 {
            (Align2::RIGHT_CENTER, px(d) - 8.0)
        } else {
            (Align2::LEFT_CENTER, px(d) + 8.0)
        };
        texto(pos2(xr, onde), ancora, &ciclo::reais(b.fundo), p.ouro);
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn um_buraco_fundo_nao_achata_o_dinheiro_que_ha() {
        assert_eq!(acima_do_zero(1_000.0, -100_000.0), MINIMO_ACIMA_DO_ZERO);
        assert_eq!(acima_do_zero(1.0, -1.0), 0.5);
        assert_eq!(acima_do_zero(100_000.0, 0.0), 0.94);
    }
}
