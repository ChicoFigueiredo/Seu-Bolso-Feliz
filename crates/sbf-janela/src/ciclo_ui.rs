//! A tela **Ciclo** (spec 19, §4, protótipo `19-vigias.html`): a faixa com a manchete e a
//! linha do dinheiro, a faixa da ronda, a planilha com duas luzes e o painel Prova.
//!
//! Só lê por `&dyn Planejamento`; toda escrita vira um [`PedidoDoControle`].

use std::collections::{HashMap, HashSet};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use sbf_planejamento::{
    AlvoDoDocumento, Controle, Data, Filtro, IdOcorrencia, Natureza, Ocorrencia, Periodo,
    Planejamento,
};

use crate::ciclo::{self, GrupoDoCiclo, LinhaDoCiclo, Luz, Ronda};
use crate::ciclo_grafico::{self, Grafico, circulo_tracejado};
use crate::componentes;
use crate::controle::{self, AcaoDoControle};
use crate::controle_ui::{self, AbaLateral, EstadoDoControle, PedidoDoControle};
use crate::navegacao::Pedido;
use crate::tema::{self, Paleta};
use crate::vigia_edicao::FormularioDoVigia;

/// Abaixo disto o painel Prova deixa de ser coluna e passa a flutuar.
const LARGURA_DUAS_COLUNAS: f32 = 880.0;
const LARGURA_DA_PROVA: f32 = 380.0;
const ENTRE_COLUNAS: f32 = 26.0;
const ALTURA_DA_LINHA: f32 = 46.0;
const LARGURA_MAXIMA: f32 = 1280.0;
/// A parte da altura da janela que a faixa verde pode ocupar.
const FRACAO_DA_FAIXA: f32 = 0.45;

/// O que a tela guarda entre quadros, além do [`EstadoDoControle`].
#[derive(Debug, Default)]
pub struct EstadoDoCiclo {
    /// O que os vigias trouxeram; vazio até a integração ligar.
    pub ronda: Ronda,
    /// "Coletar agora" só aparece quando alguém sabe coletar.
    pub coletar_disponivel: bool,
    pub decidir_disponivel: bool,
    pub vigia_disponivel: bool,
    /// Em tela estreita, o painel Prova está aberto.
    pub prova_aberta: bool,
    /// O Decidir está por cima: as teclas são dele.
    pub(crate) decidir_aberto: bool,
    /// O vigia em edição na Prova.
    pub edicao: Option<FormularioDoVigia>,
    /// Pediram para ajustar o vigia deste compromisso: a Prova abre a edição assim que
    /// tiver os dados dele.
    pub ajustar_vigia: Option<String>,
    /// As setas mexeram na seleção: role até ela.
    pub(crate) rolar_para_selecao: bool,
}

/// O ciclo pronto para desenhar.
#[derive(Debug)]
pub(crate) struct VmDoCiclo {
    pub inicio: Data,
    pub fim: Data,
    pub hoje: Data,
    pub linhas: Vec<LinhaDoCiclo>,
    pub saldos: Option<Vec<sbf_planejamento::Centavos>>,
    /// O que as contas têm agora, antes do que ainda vai sair.
    pub saldo: Option<sbf_planejamento::Centavos>,
    pub saldo_de: Option<Data>,
    pub manchete: String,
    /// As frases de baixo da manchete, cada uma com a linha a que leva.
    pub avisos: Vec<(String, IdOcorrencia)>,
}

/// Lê o que as linhas precisam e monta o modelo. Uma vez por cache.
pub(crate) fn montar_vm(
    plan: &dyn Planejamento,
    c: &Controle,
    periodo: &Periodo,
    hoje: Data,
) -> VmDoCiclo {
    let (inicio, fim) = (periodo.inicio(), periodo.fim());
    let atual = inicio <= hoje && hoje <= fim;
    let motor: HashMap<IdOcorrencia, sbf_planejamento::Luzes> = plan
        .luzes(periodo, hoje)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut linhas = Vec::new();
    let todas = c
        .linhas
        .iter()
        .map(|o| (o, false))
        .chain(c.atrasadas_de_antes.iter().map(|o| (o, true)));
    for (o, de_antes) in todas {
        let do_motor = motor.get(&o.id).copied();
        // Só quem não tem motor pergunta pelos documentos aqui.
        let documentado = do_motor.is_none()
            && plan
                .documentos(&AlvoDoDocumento::Ocorrencia { id: o.id.clone() })
                .is_ok_and(|d| !d.is_empty());
        let luzes = ciclo::luzes_da_ocorrencia(o, do_motor, documentado);
        let mut l = ciclo::linha(o, luzes, dia_do_pagamento(plan, o));
        l.de_antes = de_antes;
        linhas.push(l);
    }
    let saldo: Option<sbf_planejamento::Centavos> = (atual
        && !c.resumo.disponivel_agora.is_empty())
    .then(|| c.resumo.disponivel_agora.iter().map(|s| s.valor).sum());
    let saldos = saldo.map(|s| ciclo::saldo_por_dia(s, &linhas, hoje, inicio, fim));
    let manchete = if atual {
        ciclo::manchete(saldo, saldos.as_deref(), &linhas, inicio, hoje)
    } else if fim < hoje {
        "Este ciclo já terminou.".to_owned()
    } else {
        "Este ciclo ainda não começou.".to_owned()
    };
    let mut avisos = Vec::new();
    if atual {
        if let Some(saldo) = saldo {
            let vencidas = ciclo::vencidas_sem_prova(&linhas, hoje);
            if let Some(t) = ciclo::saldo_nao_cobre(saldo, &vencidas) {
                avisos.push((t, vencidas[0].id.clone()));
            }
        }
        let entradas = ciclo::entradas_sem_prova(&linhas, hoje);
        if let Some(t) = ciclo::falta_provar_entrada(&entradas) {
            avisos.push((t, entradas[0].id.clone()));
        }
    }
    VmDoCiclo {
        avisos,
        inicio,
        fim,
        hoje,
        saldo_de: ciclo::saldo_velho(&c.resumo.disponivel_agora, hoje),
        saldos,
        saldo,
        manchete,
        linhas,
    }
}

fn dia_do_pagamento(plan: &dyn Planejamento, o: &Ocorrencia) -> Option<Data> {
    if o.conciliado.is_some() {
        return plan
            .conciliacoes_da_ocorrencia(&o.id)
            .ok()?
            .into_iter()
            .filter(|c| c.conciliacao.confirmada)
            .map(|c| c.conciliacao.data)
            .max();
    }
    o.pago_informado?;
    plan.pagamentos_informados(&o.id)
        .ok()?
        .into_iter()
        .map(|p| p.data)
        .max()
}

/// As linhas na ordem em que a planilha as mostra (é a ordem das setas).
fn visiveis<'a>(
    de_antes: &'a [LinhaDoCiclo],
    grupos: &'a [GrupoDoCiclo],
    abertos: &HashSet<String>,
) -> Vec<&'a LinhaDoCiclo> {
    let mut v: Vec<&LinhaDoCiclo> = de_antes.iter().collect();
    for g in grupos {
        v.extend(g.abertas.iter());
        if abertos.contains(&chave_das_provadas(&g.nome)) {
            v.extend(g.provadas.iter());
        }
    }
    v
}

pub(crate) fn chave_das_provadas(grupo: &str) -> String {
    format!("p:{grupo}")
}

/// Desenha a tela inteira.
pub fn area(
    ui: &mut Ui,
    plan: &dyn Planejamento,
    estado: &mut EstadoDoControle,
    hoje: Data,
    pedidos: &mut Vec<Pedido>,
) {
    estado.garantir_cache(plan, hoje);
    let p = tema::paleta(ui.ctx());
    if estado.lateral.is_some() {
        egui::Panel::right("controle-lateral")
            .resizable(true)
            .default_size(400.0)
            .min_size(320.0)
            .frame(
                Frame::new()
                    .fill(p.superficie_1)
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| controle_ui::lateral(ui, estado, pedidos));
    }
    escolher_a_primeira(estado);
    teclado(ui, estado);
    estado.garantir_selecao(plan);
    estado.garantir_lateral(plan, hoje);
    estado.garantir_detalhe(plan, hoje);

    let cache = estado.cache.clone();
    let largura_total = ui.available_width();
    let estreita = largura_total < LARGURA_DUAS_COLUNAS;
    ScrollArea::vertical()
        .id_salt("ciclo-pagina")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let Some(c) = &cache else { return };
            match (&c.controle, &c.ciclo) {
                (Ok(controle), Some(vm)) => {
                    faixa(ui, estado, vm);
                    faixa_da_ronda(ui, estado, hoje, pedidos);
                    corpo(ui, estado, controle, c, vm, hoje, estreita, pedidos);
                }
                (Err(e), _) => {
                    componentes::aviso(ui, "error", e, bancada_casca::Tom::Perigo);
                }
                _ => {}
            }
        });

    if estreita && estado.ciclo.prova_aberta {
        prova_flutuante(ui, estado, hoje, pedidos);
    }
}

/// Sem seleção (ou com ela fora do que se vê), a primeira linha aberta.
fn escolher_a_primeira(estado: &mut EstadoDoControle) {
    if estado.linha_selecionada().is_some() {
        return;
    }
    let Some(vm) = estado.cache.as_ref().and_then(|c| c.ciclo.as_ref()) else {
        return;
    };
    let grupos = ciclo::grupos(&vm.linhas);
    let primeira = grupos
        .iter()
        .find_map(|g| g.abertas.first())
        .or_else(|| vm.linhas.first())
        .map(|l| l.id.clone());
    if primeira.is_some() {
        estado.selecionada = primeira;
    }
}

/// Setas sobem e descem na planilha; Enter abre a Prova. Só quando ninguém está digitando.
fn teclado(ui: &mut Ui, estado: &mut EstadoDoControle) {
    if ui.ctx().egui_wants_keyboard_input()
        || estado.dialogo.is_some()
        || estado.ciclo.decidir_aberto
    {
        return;
    }
    let (baixo, cima, enter, esc) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowDown) && !i.modifiers.alt,
            i.key_pressed(egui::Key::ArrowUp) && !i.modifiers.alt,
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if enter {
        estado.ciclo.prova_aberta = true;
    }
    if esc {
        estado.ciclo.prova_aberta = false;
    }
    if !(baixo || cima) {
        return;
    }
    let Some(vm) = estado.cache.as_ref().and_then(|c| c.ciclo.as_ref()) else {
        return;
    };
    let de_antes: Vec<LinhaDoCiclo> = if estado.atrasadas_abertas {
        vm.linhas.iter().filter(|l| l.de_antes).cloned().collect()
    } else {
        Vec::new()
    };
    let grupos = ciclo::grupos(&vm.linhas);
    let ids: Vec<IdOcorrencia> = visiveis(&de_antes, &grupos, &estado.recolhidos)
        .into_iter()
        .map(|l| l.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let atual = estado
        .selecionada
        .as_ref()
        .and_then(|s| ids.iter().position(|i| i == s));
    let novo = match (atual, baixo) {
        (None, _) => 0,
        (Some(i), true) => (i + 1).min(ids.len() - 1),
        (Some(i), false) => i.saturating_sub(1),
    };
    estado.selecionada = Some(ids[novo].clone());
    estado.ciclo.rolar_para_selecao = true;
}

/// Escolhe uma linha por clique, abrindo o grupo de provadas se ela estiver lá.
fn escolher(estado: &mut EstadoDoControle, l: &LinhaDoCiclo) {
    if l.provada() {
        estado.recolhidos.insert(chave_das_provadas(&l.grupo));
    }
    estado.atrasadas_abertas |= l.de_antes;
    estado.selecionada = Some(l.id.clone());
    estado.ciclo.prova_aberta = true;
}

/// A coluna centrada de até 1280 px, com a margem lateral do protótipo.
fn margens(largura: f32) -> (f32, f32) {
    let coluna = largura.min(LARGURA_MAXIMA);
    let margem = (largura * 0.025).max(16.0);
    let x = (largura - coluna) / 2.0 + margem;
    (x, coluna - 2.0 * margem)
}

fn coluna<R>(ui: &mut Ui, f: impl FnOnce(&mut Ui) -> R) -> R {
    let (x, l) = margens(ui.available_width());
    let inicio = ui.cursor().left_top() + vec2(x, 0.0);
    let rect = Rect::from_min_size(inicio, vec2(l, f32::INFINITY));
    let mut filho = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    filho.set_width(l);
    let r = f(&mut filho);
    let usado = filho.min_rect();
    ui.allocate_rect(
        Rect::from_min_max(
            ui.cursor().left_top(),
            pos2(ui.cursor().left() + ui.available_width(), usado.bottom()),
        ),
        Sense::hover(),
    );
    r
}

// ---------------------------------------------------------------------------------------
// A faixa verde
// ---------------------------------------------------------------------------------------

fn seta(ui: &mut Ui, icone: &str, dica: &str, habilitada: bool, cor: Color32) -> bool {
    ui.add_enabled(
        habilitada,
        egui::Button::new(crate::icones::icone_cor(icone, 24.0, cor))
            .frame(false)
            .min_size(vec2(34.0, 34.0)),
    )
    .on_hover_text(dica)
    .clicked()
}

fn faixa(ui: &mut Ui, estado: &mut EstadoDoControle, vm: &VmDoCiclo) {
    let p = tema::paleta(ui.ctx());
    let mut clicado = None;
    let mut do_aviso = None;
    Frame::new().fill(p.hero_fundo).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let topo = ui.cursor().top();
        // A faixa não passa desta altura, para a planilha aparecer.
        let teto = ui.ctx().content_rect().height() * FRACAO_DA_FAIXA;
        ui.add_space(14.0);
        coluna(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(-10.0);
                let n = &mut estado.navegador;
                if seta(
                    ui,
                    "chevron_left",
                    "Ciclo anterior",
                    n.pode_anterior(),
                    p.hero_texto,
                ) {
                    n.anterior();
                }
                ui.label(
                    RichText::new(format!(
                        "Ciclo de {}, {} a {}",
                        ciclo::nome_do_mes(vm.inicio.mes),
                        ciclo::dia_mes(vm.inicio),
                        ciclo::dia_mes(vm.fim)
                    ))
                    .size(16.0)
                    .color(p.hero_sub),
                );
                if seta(
                    ui,
                    "chevron_right",
                    "Próximo ciclo",
                    n.pode_proximo(),
                    p.hero_texto,
                ) {
                    n.proximo();
                }
                if !n.contem_hoje()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Hoje").color(p.hero_texto))
                                .fill(com_alfa(p.hero_texto, 30)),
                        )
                        .clicked()
                {
                    n.ir_para_hoje();
                }
            });
            ui.add_space(4.0);
            manchete_e_total(ui, vm, &p);
            do_aviso = avisos(ui, vm, &p);
            ui.add_space(8.0);
            clicado = ciclo_grafico::desenhar(
                ui,
                &Grafico {
                    inicio: vm.inicio,
                    fim: vm.fim,
                    hoje: vm.hoje,
                    linhas: &vm.linhas,
                    saldos: vm.saldos.as_deref(),
                    saldo: vm.saldo,
                    saldo_de: vm.saldo_de,
                    selecionada: estado.selecionada.as_ref(),
                    altura_maxima: teto - (ui.cursor().top() - topo) - 10.0,
                },
            );
        });
        ui.add_space(10.0);
    });
    if let Some(id) = do_aviso.or(clicado)
        && let Some(l) = vm.linhas.iter().find(|l| l.id == id)
    {
        escolher(estado, l);
        estado.ciclo.rolar_para_selecao = true;
    }
}

pub(crate) fn com_alfa(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// As frases de baixo da manchete, em texto normal; o clique leva à linha.
fn avisos(ui: &mut Ui, vm: &VmDoCiclo, p: &Paleta) -> Option<IdOcorrencia> {
    let mut clicado = None;
    for (texto, id) in &vm.avisos {
        ui.add_space(4.0);
        let r = ui.add(
            egui::Label::new(RichText::new(texto).size(16.0).color(p.hero_texto))
                .wrap()
                .sense(Sense::click()),
        );
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            clicado = Some(id.clone());
        }
    }
    clicado
}

fn manchete_e_total(ui: &mut Ui, vm: &VmDoCiclo, p: &Paleta) {
    let largura = ui.available_width();
    let janela = ui.ctx().content_rect().size();
    let tamanho = (janela.x * 0.042).min(janela.y * 0.046).clamp(30.0, 50.0);
    let lado_a_lado = largura >= 620.0;
    let da_manchete = if lado_a_lado {
        (largura - 270.0).min(tamanho * 12.4)
    } else {
        largura
    };
    let quebrar = |ate: f32| {
        let mut job = egui::text::LayoutJob::simple(
            vm.manchete.clone(),
            FontId::new(tamanho, tema::familia_serifa()),
            p.hero_texto,
            ate,
        );
        for s in &mut job.sections {
            s.format.line_height = Some(tamanho * 1.06);
        }
        ui.painter().layout_job(job)
    };
    // Linhas equilibradas (o `text-wrap: balance` do protótipo): a menor largura que não
    // cria uma linha a mais.
    let mut manchete = quebrar(da_manchete);
    let linhas = manchete.rows.len();
    let (mut curta, mut larga) = (da_manchete / 2.0, da_manchete);
    while linhas > 1 && larga - curta > 8.0 {
        let meio = (curta + larga) / 2.0;
        let tentativa = quebrar(meio);
        if tentativa.rows.len() > linhas {
            curta = meio;
        } else {
            larga = meio;
            manchete = tentativa;
        }
    }
    let falta = ciclo::reais(ciclo::falta_pagar(&vm.linhas));
    let total = ui.painter().layout_no_wrap(
        falta,
        FontId::new(27.0, tema::familia_forte()),
        p.hero_texto,
    );
    let legenda = ui.painter().layout_no_wrap(
        if ciclo::falta_e_estimativa(&vm.linhas) {
            "falta pagar neste ciclo (estimativa)".to_owned()
        } else {
            "falta pagar neste ciclo".to_owned()
        },
        FontId::proportional(14.0),
        p.hero_sub,
    );
    let do_total = total.size().y + legenda.size().y;
    let altura = if lado_a_lado {
        manchete.size().y.max(do_total)
    } else {
        manchete.size().y + 8.0 + do_total
    };
    let (rect, resposta) = ui.allocate_exact_size(vec2(largura, altura), Sense::hover());
    let descricao = format!("{} {} {}", vm.manchete, total.text(), legenda.text());
    resposta.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &descricao));
    let pintor = ui.painter();
    pintor.galley(rect.min, manchete.clone(), p.hero_texto);
    let (x_total, x_legenda, y) = if lado_a_lado {
        (
            rect.right() - total.size().x,
            rect.right() - legenda.size().x,
            rect.bottom() - do_total - 4.0,
        )
    } else {
        (
            rect.left(),
            rect.left(),
            rect.top() + manchete.size().y + 8.0,
        )
    };
    let altura_do_total = total.size().y;
    pintor.galley(pos2(x_total, y), total, p.hero_texto);
    pintor.galley(pos2(x_legenda, y + altura_do_total), legenda, p.hero_sub);
}

// ---------------------------------------------------------------------------------------
// A ronda
// ---------------------------------------------------------------------------------------

fn faixa_da_ronda(ui: &mut Ui, estado: &EstadoDoControle, hoje: Data, pedidos: &mut Vec<Pedido>) {
    let p = tema::paleta(ui.ctx());
    let c = &estado.ciclo;
    let frase = c.ronda.frase(hoje);
    let decidir = c.decidir_disponivel && c.ronda.perguntas > 0;
    if frase.is_none() && !c.coletar_disponivel && !decidir {
        return;
    }
    let r = Frame::new().fill(p.aviso_sutil).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add_space(9.0);
        coluna(ui, |ui| {
            let tamanho = vec2(ui.available_width(), 44.0);
            ui.allocate_ui_with_layout(tamanho, Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                if decidir {
                    let n = c.ronda.perguntas;
                    let t = if n == 1 {
                        "Decidir 1 pergunta".to_owned()
                    } else {
                        format!("Decidir {n} perguntas")
                    };
                    if botao_primario(ui, &t, &p).clicked() {
                        pedidos.push(Pedido::Controle(PedidoDoControle::Decidir));
                    }
                }
                if c.coletar_disponivel && botao_secundario(ui, "Coletar agora", &p).clicked() {
                    pedidos.push(Pedido::Controle(PedidoDoControle::ColetarAgora));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if let Some(f) = frase {
                        ui.add(egui::Label::new(RichText::new(f).size(16.0).color(p.tinta)).wrap());
                    }
                });
            });
        });
        ui.add_space(9.0);
    });
    let linha = r.response.rect;
    ui.painter()
        .hline(linha.x_range(), linha.bottom(), Stroke::new(1.0, p.borda));
}

pub(crate) fn botao_primario(ui: &mut Ui, texto: &str, p: &Paleta) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(texto)
                .font(FontId::new(15.0, tema::familia_forte()))
                .color(p.sobre_destaque),
        )
        .fill(p.destaque)
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(0.0, 42.0)),
    )
}

pub(crate) fn botao_secundario(ui: &mut Ui, texto: &str, p: &Paleta) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(texto)
                .font(FontId::new(15.0, tema::familia_forte()))
                .color(p.tinta),
        )
        .fill(p.superficie_1)
        .stroke(Stroke::new(1.0, p.borda))
        .corner_radius(CornerRadius::same(10))
        .min_size(vec2(0.0, 42.0)),
    )
}

// ---------------------------------------------------------------------------------------
// O corpo: planilha e Prova
// ---------------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn corpo(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    controle: &Controle,
    cache: &controle_ui::CacheDoControle,
    vm: &VmDoCiclo,
    hoje: Data,
    estreita: bool,
    pedidos: &mut Vec<Pedido>,
) {
    ui.add_space(20.0);
    let (x, largura) = margens(ui.available_width());
    let esquerda = ui.cursor().left() + x;
    let topo = ui.cursor().top();
    let largura_da_planilha = if estreita {
        largura
    } else {
        largura - LARGURA_DA_PROVA - ENTRE_COLUNAS
    };
    let mut planilha = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(
                pos2(esquerda, topo),
                vec2(largura_da_planilha, f32::INFINITY),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    planilha.set_width(largura_da_planilha);
    planilha.spacing_mut().item_spacing.y = 0.0;
    desenhar_planilha(&mut planilha, estado, controle, cache, vm, pedidos);
    let mut fim = planilha.min_rect().bottom();

    if !estreita {
        // A Prova acompanha a rolagem (como um `position: sticky`).
        let visivel = ui.clip_rect();
        let teto = visivel.height() - 28.0;
        let altura_antes = ui
            .ctx()
            .data(|d| d.get_temp::<f32>(Id::new("ciclo-prova-altura")))
            .unwrap_or(teto)
            .min(teto);
        let preso = (visivel.top() + 14.0).min(fim - altura_antes);
        let y = topo.max(preso);
        let x_prova = esquerda + largura_da_planilha + ENTRE_COLUNAS;
        let mut lado = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    pos2(x_prova, y),
                    vec2(LARGURA_DA_PROVA, teto),
                ))
                .layout(Layout::top_down(Align::Min)),
        );
        crate::prova_ui::cartao(&mut lado, estado, hoje, teto, false, pedidos);
        let altura = lado.min_rect().height();
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::new("ciclo-prova-altura"), altura));
        fim = fim.max(topo + altura);
    }
    ui.allocate_rect(
        Rect::from_min_max(pos2(esquerda, topo), pos2(esquerda + largura, fim + 60.0)),
        Sense::hover(),
    );
}

fn prova_flutuante(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    hoje: Data,
    pedidos: &mut Vec<Pedido>,
) {
    let area = ui.max_rect();
    let teto = area.height() * 0.74;
    egui::Area::new(Id::new("ciclo-prova-flutuante"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(area.center_bottom())
        .show(ui.ctx(), |ui| {
            let largura = area.width().min(560.0);
            ui.set_width(largura);
            crate::prova_ui::cartao(ui, estado, hoje, teto, true, pedidos);
        });
}

fn desenhar_planilha(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    controle: &Controle,
    cache: &controle_ui::CacheDoControle,
    vm: &VmDoCiclo,
    pedidos: &mut Vec<Pedido>,
) {
    let p = tema::paleta(ui.ctx());
    cabecalho_da_planilha(ui, estado, pedidos);
    if estado.resumo_aberto {
        controle_ui::cartoes(ui, &cache.cartoes);
        ui.add_space(8.0);
    }
    let de_antes: Vec<LinhaDoCiclo> = vm.linhas.iter().filter(|l| l.de_antes).cloned().collect();
    if !de_antes.is_empty() {
        let falta: sbf_planejamento::Centavos = de_antes.iter().map(|l| l.a_pagar).sum();
        titulo_de_grupo(
            ui,
            "Em atraso de antes",
            &format!("falta {}", ciclo::reais(falta)),
            &p,
        );
        if estado.atrasadas_abertas {
            for l in &de_antes {
                linha(ui, estado, cache, l, pedidos);
            }
        }
        let n = de_antes.len();
        if recolhedor(ui, estado.atrasadas_abertas, &format!("{n} em atraso"), &p) {
            estado.atrasadas_abertas = !estado.atrasadas_abertas;
        }
        ui.add_space(20.0);
    }
    let grupos = ciclo::grupos(&vm.linhas);
    if grupos.is_empty() && de_antes.is_empty() {
        ui.add_space(20.0);
        let t = if controle.linhas.is_empty() && estado.busca.is_empty() {
            "Nada vence neste ciclo."
        } else {
            "Nada com esse filtro."
        };
        ui.label(RichText::new(t).size(16.0).color(p.tinta_suave));
    }
    for g in &grupos {
        titulo_de_grupo(ui, &g.nome, &g.subtotal(), &p);
        for l in &g.abertas {
            linha(ui, estado, cache, l, pedidos);
        }
        if !g.provadas.is_empty() {
            let chave = chave_das_provadas(&g.nome);
            let aberto = estado.recolhidos.contains(&chave);
            let n = g.provadas.len();
            let plural = if n == 1 { "provado" } else { "provados" };
            if recolhedor(ui, aberto, &format!("{n} {plural}"), &p) {
                if aberto {
                    estado.recolhidos.remove(&chave);
                } else {
                    estado.recolhidos.insert(chave);
                }
            }
            if aberto {
                for l in &g.provadas {
                    linha(ui, estado, cache, l, pedidos);
                }
            }
        }
        ui.add_space(20.0);
    }
}

/// As colunas da planilha, medidas da direita para a esquerda.
struct Colunas {
    nome: Rect,
    dia: Option<Rect>,
    valor: Rect,
    banco: Pos2,
    documento: Pos2,
}

fn colunas(r: Rect) -> Colunas {
    let estreita = r.width() < 520.0;
    let (luz, valor, dia, vao) = if estreita {
        (40.0, 92.0, 0.0, 8.0)
    } else {
        (66.0, 104.0, 62.0, 12.0)
    };
    let fim = r.right() - 8.0;
    let documento = pos2(fim - luz / 2.0, r.center().y);
    let banco = pos2(fim - luz * 1.5, r.center().y);
    let fim_valor = fim - 2.0 * luz - vao;
    let v = Rect::from_min_max(
        pos2(fim_valor - valor, r.top()),
        pos2(fim_valor, r.bottom()),
    );
    let (d, fim_nome) = if estreita {
        (None, v.left() - vao)
    } else {
        let d = Rect::from_min_max(
            pos2(v.left() - vao - dia, r.top()),
            pos2(v.left() - vao, r.bottom()),
        );
        (Some(d), d.left() - vao)
    };
    Colunas {
        nome: Rect::from_min_max(pos2(r.left() + 8.0, r.top()), pos2(fim_nome, r.bottom())),
        dia: d,
        valor: v,
        banco,
        documento,
    }
}

fn cabecalho_da_planilha(ui: &mut Ui, estado: &mut EstadoDoControle, pedidos: &mut Vec<Pedido>) {
    let p = tema::paleta(ui.ctx());
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let c = colunas(r);
    let fonte = FontId::proportional(13.0);
    let estreita = r.width() < 520.0;
    for (pos, t) in [
        (c.banco, "banco"),
        (c.documento, if estreita { "doc" } else { "documento" }),
    ] {
        ui.painter()
            .text(pos, Align2::CENTER_CENTER, t, fonte.clone(), p.tinta_suave);
    }
    // O que o desenho não mostra: busca, filtro, propostas, arquivados e o resto.
    let mut esquerda = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(r.min, pos2(c.valor.right(), r.bottom())))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let n_propostas = estado.n_propostas();
    let n_resolver = estado.n_para_resolver();
    egui::containers::menu::MenuButton::from_button(
        egui::Button::new(crate::icones::icone_cor("more_vert", 20.0, p.tinta_suave))
            .frame(false)
            .min_size(vec2(28.0, 24.0)),
    )
    .config(
        egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
    )
    .ui(&mut esquerda, |ui| menu_da_planilha(ui, estado, pedidos))
    .0
    .on_hover_text("Buscar, filtrar e mais")
    .widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Mais opções do ciclo")
    });
    if estado.filtro != Filtro::Todos
        && esquerda
            .small_button(format!("Filtro: {}  ✕", rotulo_do_filtro(estado.filtro)))
            .clicked()
    {
        estado.filtro = Filtro::Todos;
    }
    if !estado.busca.trim().is_empty()
        && esquerda
            .small_button(format!("Busca: {}  ✕", estado.busca.trim()))
            .clicked()
    {
        estado.busca.clear();
    }
    if n_propostas > 0
        && esquerda
            .small_button(format!("Propostas do Claude ({n_propostas})"))
            .clicked()
    {
        estado.lateral = Some(AbaLateral::Propostas);
    }
    if n_resolver > 0 {
        esquerda
            .label(RichText::new(format!("Para resolver ({n_resolver})")).color(p.aviso))
            .on_hover_text(
                "Você disse que não pagou, mas o banco diz que pagou. Nada foi desfeito.",
            );
    }
}

fn rotulo_do_filtro(f: Filtro) -> &'static str {
    match f {
        Filtro::Todos => "Todos",
        Filtro::APagar => "A pagar",
        Filtro::EmAtraso => "Em atraso",
        Filtro::Pagos => "Pagos",
        Filtro::SemComprovante => "Sem comprovante",
        Filtro::SemValor => "Sem valor",
        Filtro::PausadosECancelados => "Pausados e cancelados",
    }
}

fn menu_da_planilha(ui: &mut Ui, estado: &mut EstadoDoControle, pedidos: &mut Vec<Pedido>) {
    ui.set_width(260.0);
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.add(
        egui::TextEdit::singleline(&mut estado.busca)
            .hint_text("Buscar por nome, conta ou centro")
            .desired_width(f32::INFINITY),
    );
    egui::ComboBox::from_id_salt("ciclo-filtro")
        .selected_text(format!("Filtro: {}", rotulo_do_filtro(estado.filtro)))
        .show_ui(ui, |ui| {
            for f in [
                Filtro::Todos,
                Filtro::APagar,
                Filtro::EmAtraso,
                Filtro::Pagos,
                Filtro::SemComprovante,
                Filtro::SemValor,
                Filtro::PausadosECancelados,
            ] {
                ui.selectable_value(&mut estado.filtro, f, rotulo_do_filtro(f));
            }
        });
    ui.separator();
    let def = controle::definicao(AcaoDoControle::AdicionarCompromisso);
    if ui
        .button(def.rotulo)
        .on_hover_text(controle_ui::atalho_em_texto(def))
        .clicked()
    {
        pedidos.push(Pedido::Controle(PedidoDoControle::Acao(def.id)));
        ui.close();
    }
    let n = estado.n_propostas();
    if ui.button(format!("Propostas do Claude ({n})")).clicked() {
        estado.lateral = Some(AbaLateral::Propostas);
        ui.close();
    }
    if ui.button("Arquivados").clicked() {
        estado.lateral = Some(AbaLateral::Arquivados);
        ui.close();
    }
    let def = controle::definicao(AcaoDoControle::BuscarNoExtrato);
    if ui.button(def.rotulo).on_hover_text(def.dica).clicked() {
        pedidos.push(Pedido::Controle(PedidoDoControle::Acao(def.id)));
        ui.close();
    }
    ui.checkbox(&mut estado.resumo_aberto, "Cartões do resumo");
    ui.separator();
    ui.label("Ir para o ciclo que começa em");
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("ciclo-ir-mes")
            .selected_text(format!("{:02}", estado.ir_para_mes))
            .width(56.0)
            .show_ui(ui, |ui| {
                for m in 1..=12u8 {
                    ui.selectable_value(&mut estado.ir_para_mes, m, format!("{m:02}"));
                }
            });
        ui.add(egui::DragValue::new(&mut estado.ir_para_ano).range(1990..=2100));
        if ui.button("Ir").clicked() {
            match sbf_planejamento::Competencia::nova(estado.ir_para_ano, estado.ir_para_mes) {
                Some(c) => match estado.navegador.ir_para(c) {
                    Ok(()) => {
                        estado.ir_para_erro = None;
                        ui.close();
                    }
                    Err(e) => estado.ir_para_erro = Some(e),
                },
                None => estado.ir_para_erro = Some("Mês inválido.".into()),
            }
        }
    });
    if let Some(e) = &estado.ir_para_erro {
        ui.colored_label(tema::paleta(ui.ctx()).perigo, e);
    }
}

fn titulo_de_grupo(ui: &mut Ui, nome: &str, subtotal: &str, p: &Paleta) {
    let (r, resposta) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    resposta.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{nome}, {subtotal}"))
    });
    let pintor = ui.painter();
    pintor.text(
        pos2(r.left(), r.center().y - 2.0),
        Align2::LEFT_CENTER,
        nome,
        FontId::new(16.0, tema::familia_forte()),
        p.tinta,
    );
    pintor.text(
        pos2(r.right(), r.center().y - 2.0),
        Align2::RIGHT_CENTER,
        subtotal,
        FontId::proportional(16.0),
        p.tinta_suave,
    );
    pintor.hline(r.x_range(), r.bottom() - 1.0, Stroke::new(2.0, p.tinta));
}

/// O botão "▸ N provados".
fn recolhedor(ui: &mut Ui, aberto: bool, texto: &str, p: &Paleta) -> bool {
    let (r, resposta) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    resposta.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, aberto, texto)
    });
    if resposta.hovered() {
        ui.painter()
            .rect_filled(r, CornerRadius::same(6), p.superficie_2);
    }
    let x = r.left() + 12.0;
    let y = r.center().y;
    let ponta = if aberto {
        vec![
            pos2(x - 4.0, y - 2.0),
            pos2(x + 4.0, y - 2.0),
            pos2(x, y + 3.0),
        ]
    } else {
        vec![
            pos2(x - 2.0, y - 4.0),
            pos2(x + 3.0, y),
            pos2(x - 2.0, y + 4.0),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        ponta,
        p.destaque_tinta,
        Stroke::NONE,
    ));
    ui.painter().text(
        pos2(x + 10.0, y),
        Align2::LEFT_CENTER,
        texto,
        FontId::new(15.0, tema::familia_forte()),
        p.destaque_tinta,
    );
    resposta
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// A luz de uma prova, 20 px.
pub(crate) fn luz(pintor: &egui::Painter, c: Pos2, l: Luz, p: &Paleta) {
    match l {
        Luz::Achou => {
            pintor.circle_filled(c, 9.0, p.destaque);
            pintor.add(egui::Shape::line(
                vec![
                    c + vec2(-4.5, 0.5),
                    c + vec2(-1.5, 3.5),
                    c + vec2(4.5, -3.5),
                ],
                Stroke::new(2.2, p.sobre_destaque),
            ));
        }
        Luz::Procurando => {
            pintor.circle_stroke(c, 8.0, Stroke::new(2.0, p.tinta_suave));
        }
        Luz::Cega { .. } => {
            circulo_tracejado(pintor, c, 8.0, Stroke::new(2.0, p.aviso));
            pintor.line_segment(
                [c + vec2(-6.0, 6.0), c + vec2(6.0, -6.0)],
                Stroke::new(2.0, p.aviso),
            );
        }
        Luz::SemVigia => {
            pintor.hline(
                (c.x - 4.0)..=(c.x + 4.0),
                c.y,
                Stroke::new(2.5, p.borda_forte),
            );
        }
    }
}

pub(crate) fn nome_da_luz(l: Luz) -> &'static str {
    match l {
        Luz::Achou => "achou",
        Luz::Procurando => "procurando",
        Luz::Cega { .. } => "cega",
        Luz::SemVigia => "sem vigia",
    }
}

/// Uma linha de texto com reticências quando não cabe.
fn texto_cortado(
    ui: &Ui,
    texto: &str,
    fonte: FontId,
    cor: Color32,
    largura: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(texto.to_owned(), fonte, cor);
    job.wrap = egui::text::TextWrapping {
        max_width: largura.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// A observação pequena sob o nome, se houver.
fn observacao(
    l: &LinhaDoCiclo,
    o: Option<&Ocorrencia>,
    aviso: Option<&str>,
    p: &Paleta,
) -> Option<(String, Color32)> {
    if let Luz::Cega { dias } = l.banco {
        let t = match dias {
            Some(n) => format!("banco sem coleta há {n} dias"),
            None => "banco sem coleta".to_owned(),
        };
        return Some((t, p.aviso));
    }
    if l.informado && !l.provada() {
        return Some(("informado, a conferir".to_owned(), p.destaque_tinta));
    }
    if aviso.is_some() {
        return Some(("as rubricas não batem".to_owned(), p.aviso));
    }
    let o = o?;
    if o.sugestao_de_conciliacao {
        return Some(("conciliar? o banco tem um parecido".to_owned(), p.aviso));
    }
    if l.suprimida {
        let t = controle::estilo_do_estado(o.estado).rotulo.to_lowercase();
        return Some((t, p.tinta_suave));
    }
    if l.atrasada {
        return Some(("em atraso".to_owned(), p.perigo));
    }
    if o.vencimento != o.vencimento_original
        && o.estado == sbf_planejamento::EstadoDaOcorrencia::Adiada
    {
        return Some((
            format!("adiada de {}", ciclo::dia_mes(o.vencimento_original)),
            p.tinta_suave,
        ));
    }
    match o.natureza {
        Natureza::DentroDaFatura => Some(("no cartão, sai pela fatura".to_owned(), p.tinta_suave)),
        Natureza::DescontoEmFolha => Some(("desconto em folha".to_owned(), p.tinta_suave)),
        _ if o.prazo_desconhecido => Some(("prazo desconhecido".to_owned(), p.aviso)),
        _ => None,
    }
}

fn linha(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    cache: &controle_ui::CacheDoControle,
    l: &LinhaDoCiclo,
    pedidos: &mut Vec<Pedido>,
) {
    let p = tema::paleta(ui.ctx());
    let o = cache.grade.linhas().find(|o| o.id == l.id);
    let aviso = cache.avisos.get(&l.id).map(String::as_str);
    let obs = observacao(l, o, aviso, &p);
    let escolhida = estado.selecionada.as_ref() == Some(&l.id);
    let (r, resposta) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            ALTURA_DA_LINHA + if obs.is_some() { 6.0 } else { 0.0 },
        ),
        Sense::click(),
    );
    resposta.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            escolhida,
            format!(
                "{}, {}, {}, banco: {}, documento: {}",
                l.nome,
                ciclo::dia_mes(l.dia),
                ciclo::reais(l.valor),
                nome_da_luz(l.banco),
                nome_da_luz(l.documento)
            ),
        )
    });
    if escolhida && estado.ciclo.rolar_para_selecao {
        ui.scroll_to_rect(r, None);
        estado.ciclo.rolar_para_selecao = false;
    }
    let pintor = ui.painter();
    if escolhida {
        pintor.rect_filled(r, 0.0, p.destaque_sutil);
    } else if resposta.hovered() {
        pintor.rect_filled(r, 0.0, p.superficie_2);
    }
    pintor.hline(r.x_range(), r.bottom(), Stroke::new(1.0, p.borda));
    if resposta.has_focus() {
        pintor.rect_stroke(r, 4.0, Stroke::new(2.0, p.ouro), StrokeKind::Inside);
    }
    let c = colunas(r);
    let apagada = l.provada() || l.suprimida;
    let cor = if apagada { p.tinta_suave } else { p.tinta };
    let nome = texto_cortado(ui, &l.nome, FontId::proportional(16.0), cor, c.nome.width());
    match obs {
        None => {
            ui.painter().galley(
                pos2(c.nome.left(), r.center().y - nome.size().y / 2.0),
                nome,
                cor,
            );
        }
        Some((texto, cor_obs)) => {
            let sub = texto_cortado(
                ui,
                &texto,
                FontId::new(13.0, tema::familia_forte()),
                cor_obs,
                c.nome.width(),
            );
            let total = nome.size().y + sub.size().y - 2.0;
            let y = r.center().y - total / 2.0;
            let h = nome.size().y;
            ui.painter().galley(pos2(c.nome.left(), y), nome, cor);
            ui.painter()
                .galley(pos2(c.nome.left(), y + h - 2.0), sub, cor_obs);
        }
    }
    let pintor = ui.painter();
    if let Some(d) = c.dia {
        pintor.text(
            d.right_center(),
            Align2::RIGHT_CENTER,
            ciclo::dia_mes(l.dia),
            FontId::proportional(15.0),
            p.tinta_suave,
        );
    }
    let (valor, fonte, cor_valor) = if l.sem_valor {
        ("sem valor".to_owned(), FontId::proportional(14.0), p.aviso)
    } else {
        (
            ciclo::reais(l.valor),
            FontId::new(16.0, tema::familia_forte()),
            cor,
        )
    };
    pintor.text(
        c.valor.right_center(),
        Align2::RIGHT_CENTER,
        valor,
        fonte,
        cor_valor,
    );
    luz(pintor, c.banco, l.banco, &p);
    luz(pintor, c.documento, l.documento, &p);
    let dica = l
        .estimado
        .then_some("Valor estimado, não confirmado.")
        .into_iter()
        .chain(aviso)
        .collect::<Vec<_>>()
        .join("\n");
    let resposta = resposta.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resposta = if dica.is_empty() {
        resposta
    } else {
        resposta.on_hover_text(dica)
    };
    if resposta.clicked() || resposta.secondary_clicked() {
        estado.selecionada = Some(l.id.clone());
        estado.ciclo.prova_aberta |= resposta.clicked();
    }
    let disponiveis: Vec<(AcaoDoControle, Result<(), String>)> = if escolhida {
        let ctx = estado.contexto();
        controle::ACOES_DO_CONTROLE
            .iter()
            .map(|d| (d.id, controle::disponibilidade(d.id, &ctx)))
            .collect()
    } else {
        Vec::new()
    };
    let mut pedir = Vec::new();
    resposta.context_menu(|ui| controle_ui::menu_da_linha(ui, &disponiveis, &mut pedir));
    pedidos.extend(
        pedir
            .into_iter()
            .map(|a| Pedido::Controle(PedidoDoControle::Acao(a))),
    );
}
