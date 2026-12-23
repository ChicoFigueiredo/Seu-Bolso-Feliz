//! O painel **Prova** da tela Ciclo: as duas luzes explicadas, o que se procura, o documento,
//! os cinco meses anteriores e o que dá para fazer.

use egui::{
    Align2, CornerRadius, FontId, Frame, Margin, RichText, ScrollArea, Sense, Stroke, Ui, pos2,
    vec2,
};
use sbf_planejamento::{Data, EstadoDoVigia, Procura, TipoDeDocumento, Vigia};

use crate::ciclo::{self, Fluxo, LinhaDoCiclo, Luz};
use crate::ciclo_ui::{botao_primario, botao_secundario, com_alfa, luz, nome_da_luz};
use crate::controle::{self, AcaoDoControle};
use crate::controle_ui::{self, DadosDoDetalhe, EstadoDoControle, PedidoDoControle};
use crate::navegacao::Pedido;
use crate::tema::{self, Paleta};

/// O documento de papel da Prova.
struct Papel {
    titulo: String,
    fornecedor: String,
    linha: String,
    valor: String,
    sha: String,
    nome: String,
}

/// O cartão da Prova para a linha escolhida. `fechar` mostra o ✕ (painel flutuante).
pub(crate) fn cartao(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    hoje: Data,
    teto: f32,
    fechar: bool,
    pedidos: &mut Vec<Pedido>,
) {
    let p = tema::paleta(ui.ctx());
    Frame::new()
        .fill(p.superficie_1)
        .stroke(Stroke::new(1.0, p.borda))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt("ciclo-prova")
                .max_height((teto - 42.0).max(200.0))
                .auto_shrink([false, true])
                .show(ui, |ui| conteudo(ui, estado, hoje, fechar, pedidos));
        });
}

fn conteudo(
    ui: &mut Ui,
    estado: &mut EstadoDoControle,
    hoje: Data,
    fechar: bool,
    pedidos: &mut Vec<Pedido>,
) {
    let p = tema::paleta(ui.ctx());
    ui.spacing_mut().item_spacing.y = 0.0;
    let linha = estado.linha_do_ciclo().cloned();
    let (Some(l), Some(o)) = (linha, estado.linha_selecionada().cloned()) else {
        ui.label(RichText::new("Escolha um compromisso para ver a prova.").color(p.tinta_suave));
        return;
    };
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&l.nome)
                    .font(FontId::new(30.0, tema::familia_serifa()))
                    .color(p.tinta),
            )
            .wrap(),
        );
        if fechar {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if crate::componentes::botao_icone(ui, "close", "Fechar", true).clicked() {
                    estado.ciclo.prova_aberta = false;
                }
            });
        }
    });
    let quando = if l.provada() {
        format!("pago em {}", ciclo::dia_mes(l.dia))
    } else if l.fluxo == Fluxo::Entrada {
        format!("previsto para {}", ciclo::dia_mes(l.vencimento))
    } else {
        format!("vence em {}", ciclo::dia_mes(l.vencimento))
    };
    let valor = if l.sem_valor {
        "Sem valor".to_owned()
    } else {
        ciclo::reais(l.valor)
    };
    ui.label(
        RichText::new(format!("{valor}, {quando}"))
            .size(16.0)
            .color(p.tinta_suave),
    );
    let onde: Vec<&str> = [o.conta.as_deref(), o.centro.as_deref()]
        .into_iter()
        .flatten()
        .filter(|t| !t.is_empty())
        .collect();
    if !onde.is_empty() {
        ui.label(
            RichText::new(onde.join(" · "))
                .size(13.0)
                .color(p.tinta_suave),
        );
    }
    ui.add_space(14.0);

    let Some(dados) = estado.dados_do_detalhe() else {
        return;
    };
    let fornecedor = o.fornecedor.clone().unwrap_or_else(|| l.nome.clone());
    let (titulo_banco, texto_banco) = banco(&l, &o, dados, &fornecedor, hoje);
    let sugestao = dados.sugestao.is_some() && !l.provada();
    let (titulo_doc, texto_doc, papel) = documento(&l, dados, &fornecedor);
    let anteriores = dados.anteriores.clone();

    bloco(ui, l.banco, &titulo_banco, &texto_banco, &p, |ui, p| {
        if sugestao {
            ui.add_space(8.0);
            if botao_secundario(ui, "Confirmar conciliação", p).clicked() {
                pedidos.push(Pedido::Controle(PedidoDoControle::Acao(
                    AcaoDoControle::ConfirmarConciliacao,
                )));
            }
        }
    });
    bloco(ui, l.documento, &titulo_doc, &texto_doc, &p, |ui, p| {
        if let Some(papel) = &papel {
            ui.add_space(10.0);
            if folha(ui, papel, p).clicked() {
                pedidos.push(Pedido::Controle(PedidoDoControle::DestacarDocumento(
                    papel.sha.clone(),
                )));
            }
        }
    });
    if !anteriores.is_empty() {
        separador(ui, &p);
        ui.horizontal(|ui| {
            ui.add_space(32.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Meses anteriores")
                        .font(FontId::new(16.0, tema::familia_forte()))
                        .color(p.tinta),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for (mes, estado_do_mes) in &anteriores {
                        let (r, resposta) =
                            ui.allocate_exact_size(vec2(28.0, 40.0), Sense::hover());
                        let nome = &ciclo::nome_do_mes(*mes)[..3];
                        luz(
                            ui.painter(),
                            pos2(r.center().x, r.top() + 10.0),
                            *estado_do_mes,
                            &p,
                        );
                        ui.painter().text(
                            pos2(r.center().x, r.bottom() - 8.0),
                            Align2::CENTER_CENTER,
                            nome,
                            FontId::proportional(13.0),
                            p.tinta_suave,
                        );
                        resposta.on_hover_text(format!("{nome}: {}", nome_da_luz(*estado_do_mes)));
                    }
                });
            });
        });
        ui.add_space(4.0);
    }
    ui.add_space(14.0);
    acoes(ui, estado, &l, pedidos, &p);
    ui.add_space(12.0);
    ui.spacing_mut().item_spacing.y = 4.0;
    egui::CollapsingHeader::new("Tudo sobre este compromisso")
        .id_salt("ciclo-prova-tudo")
        .show(ui, |ui| {
            controle_ui::detalhe_ui(ui, estado, hoje, pedidos);
        });
}

fn banco(
    l: &LinhaDoCiclo,
    o: &sbf_planejamento::Ocorrencia,
    dados: &DadosDoDetalhe,
    fornecedor: &str,
    hoje: Data,
) -> (String, String) {
    let entrada = l.fluxo == Fluxo::Entrada;
    let movimento = if entrada {
        "crédito de"
    } else {
        "débito para"
    };
    match l.banco {
        Luz::Achou => {
            let quem = dados
                .conciliacoes
                .iter()
                .filter(|c| c.conciliacao.confirmada)
                .filter_map(|c| c.movimento.as_ref())
                .map(|m| m.contraparte.clone().unwrap_or_else(|| m.descricao.clone()))
                .next()
                .unwrap_or_else(|| fornecedor.to_owned());
            let inicio = if entrada {
                "Crédito de"
            } else {
                "Débito para"
            };
            (
                "Achou no banco".to_owned(),
                format!(
                    "{inicio} {quem} em {}. Está conciliado.",
                    ciclo::dia_mes(l.dia)
                ),
            )
        }
        Luz::Procurando if dados.sugestao.is_none() && vigia_do_banco(dados).is_some() => {
            let vigia = vigia_do_banco(dados);
            let quem = vigia
                .and_then(|v| nome_procurado(&v.procura))
                .unwrap_or_else(|| fornecedor.to_owned());
            let faixa = vigia.and_then(|v| v.faixa).map_or_else(String::new, |f| {
                format!(", entre {} e {}", ciclo::reais(f.de), ciclo::reais(f.ate))
            });
            (
                "Procurando no banco".to_owned(),
                format!("Procura um {movimento} {quem}{faixa}."),
            )
        }
        Luz::Procurando => {
            let mut t = match dados.sugestao.as_ref() {
                Some(s) => format!(
                    "Há um lançamento de {} em {} que parece ser este.",
                    ciclo::reais(s.valor),
                    ciclo::dia_mes(s.data)
                ),
                None => format!("Procura um {movimento} {fornecedor}"),
            };
            if dados.sugestao.is_none() {
                if let Some(a) = &dados.assinatura {
                    t.push_str(&format!(" com o texto “{}”", a.texto));
                }
                if !l.sem_valor {
                    t.push_str(&format!(", de {}", ciclo::reais(l.valor)));
                }
                t.push('.');
            }
            ("Procurando no banco".to_owned(), t)
        }
        Luz::Cega { dias } => {
            let conta = o.conta.as_deref().unwrap_or("A conta");
            let ha = dias.map_or_else(
                || "há dias".to_owned(),
                |n| format!("há {n} {}", if n == 1 { "dia" } else { "dias" }),
            );
            let _ = hoje;
            (
                "O vigia está cego".to_owned(),
                format!("{conta} não é coletada {ha}. Pode já estar pago; não dá para saber."),
            )
        }
        Luz::SemVigia => (
            "Sem vigia no banco".to_owned(),
            "Este não passa pelo extrato.".to_owned(),
        ),
    }
}

/// O vigia ativo do banco desta ocorrência.
fn vigia_do_banco(dados: &DadosDoDetalhe) -> Option<&Vigia> {
    dados
        .vigias
        .iter()
        .find(|v| v.estado == EstadoDoVigia::Ativo && matches!(v.procura, Procura::Banco { .. }))
}

/// Como o vigia chama quem procura: o nome ou o texto. O CPF/CNPJ não vai para a frase.
fn nome_procurado(p: &Procura) -> Option<String> {
    let quem = p.quem();
    quem.nome.clone().or_else(|| quem.texto.clone())
}

fn documento(
    l: &LinhaDoCiclo,
    dados: &DadosDoDetalhe,
    fornecedor: &str,
) -> (String, String, Option<Papel>) {
    let doc = dados.docs_da_ocorrencia.iter().find(|d| !d.desvinculado);
    match (l.documento, doc) {
        (Luz::Achou, Some(d)) => {
            let chegou = d.data.or_else(|| d.quando.get(..10).and_then(Data::de_iso));
            let texto = if l.provada() {
                "Confere com o banco.".to_owned()
            } else {
                match chegou {
                    Some(c) => format!(
                        "Chegou em {}. Ainda não prova o pagamento.",
                        ciclo::dia_mes(c)
                    ),
                    None => "Ainda não prova o pagamento.".to_owned(),
                }
            };
            let titulo = match d.tipo {
                TipoDeDocumento::Fatura => "Fatura",
                TipoDeDocumento::Boleto => "Boleto",
                TipoDeDocumento::Comprovante => "Comprovante",
                TipoDeDocumento::NotaFiscal => "Nota fiscal",
                TipoDeDocumento::Contrato => "Contrato",
                TipoDeDocumento::Contracheque => "Contracheque",
                TipoDeDocumento::Outro => "Documento",
            };
            let papel = Papel {
                titulo: titulo.to_owned(),
                fornecedor: fornecedor.to_owned(),
                linha: if l.provada() {
                    format!("pago {}", ciclo::dia_mes(l.dia))
                } else {
                    format!("vence {}", ciclo::dia_mes(l.vencimento))
                },
                valor: ciclo::reais(l.valor),
                sha: d.sha256.clone(),
                nome: d.nome.clone(),
            };
            ("Documento chegou".to_owned(), texto, Some(papel))
        }
        (Luz::Procurando, _) => (
            "Esperando o documento".to_owned(),
            format!("Procura um documento de {fornecedor}."),
            None,
        ),
        _ => (
            "Não espera documento".to_owned(),
            "Só o banco prova este.".to_owned(),
            None,
        ),
    }
}

fn separador(ui: &mut Ui, p: &Paleta) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(r.x_range(), r.center().y, Stroke::new(1.0, p.borda));
    ui.add_space(12.0);
}

/// Uma prova: a luz à esquerda, o título e a explicação.
fn bloco(
    ui: &mut Ui,
    l: Luz,
    titulo: &str,
    texto: &str,
    p: &Paleta,
    extra: impl FnOnce(&mut Ui, &Paleta),
) {
    separador(ui, p);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let (r, _) = ui.allocate_exact_size(vec2(20.0, 22.0), Sense::hover());
        luz(ui.painter(), r.center(), l, p);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(titulo)
                    .font(FontId::new(16.0, tema::familia_forte()))
                    .color(p.tinta),
            );
            ui.add(egui::Label::new(RichText::new(texto).size(15.0).color(p.tinta_suave)).wrap());
            extra(ui, p);
        });
    });
    ui.add_space(12.0);
}

/// O documento como uma folha, com as barras do boleto. Clicar abre a prévia.
fn folha(ui: &mut Ui, d: &Papel, p: &Paleta) -> egui::Response {
    let largura = ui.available_width();
    let r = Frame::new()
        .fill(p.superficie_2)
        .stroke(Stroke::new(1.0, p.borda))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(14))
        .shadow(egui::Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: com_alfa(p.tinta, 40),
        })
        .show(ui, |ui| {
            ui.set_width(largura - 30.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(&d.titulo)
                    .font(FontId::new(14.0, tema::familia_forte()))
                    .color(p.tinta),
            );
            ui.label(RichText::new(&d.fornecedor).size(14.0).color(p.tinta));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&d.linha).size(14.0).color(p.tinta));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(&d.valor)
                            .font(FontId::new(14.0, tema::familia_forte()))
                            .color(p.tinta),
                    );
                });
            });
            ui.add_space(8.0);
            let (b, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            let mut x = b.left();
            // O desenho do protótipo: 2, 5 e 1 px de tinta alternados a cada 10 px.
            while x + 10.0 <= b.right() {
                for (de, l) in [(0.0, 2.0), (5.0, 1.0)] {
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(pos2(x + de, b.top()), vec2(l, b.height())),
                        0.0,
                        p.tinta,
                    );
                }
                x += 10.0;
            }
        });
    let resposta = r.response.interact(Sense::click());
    resposta.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("Ver o documento {}", d.nome),
        )
    });
    resposta
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Ver {}", d.nome))
}

fn acoes(
    ui: &mut Ui,
    estado: &EstadoDoControle,
    l: &LinhaDoCiclo,
    pedidos: &mut Vec<Pedido>,
    p: &Paleta,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let pedir = |pedidos: &mut Vec<Pedido>, q| pedidos.push(Pedido::Controle(q));
        let cega = matches!(l.banco, Luz::Cega { .. });
        let coleta = cega && estado.ciclo.coletar_disponivel;
        if coleta && botao_primario(ui, "Coletar o banco", p).clicked() {
            pedir(pedidos, PedidoDoControle::ColetarAgora);
        }
        let aberta = !l.provada() && !l.suprimida && l.fluxo != Fluxo::ForaDoCaixa;
        if aberta && (l.a_pagar.0 > 0 || l.sem_valor) {
            let rotulo = if l.fluxo == Fluxo::Entrada {
                "Já recebi"
            } else {
                "Já paguei"
            };
            // Com o vigia cego o primeiro passo é coletar; informar à mão continua à vista.
            let botao = if coleta {
                botao_secundario(ui, rotulo, p)
            } else {
                botao_primario(ui, rotulo, p)
            };
            if botao.clicked() {
                let q = if l.sem_valor {
                    // Sem valor não dá para informar de um clique: o diálogo pergunta.
                    PedidoDoControle::Acao(AcaoDoControle::InformarPago)
                } else {
                    PedidoDoControle::JaPaguei {
                        ocorrencia: l.id.clone(),
                        valor: l.a_pagar,
                    }
                };
                pedir(pedidos, q);
            }
        }
        if (l.provada() || l.informado) && botao_secundario(ui, "Não é este, desfazer", p).clicked()
        {
            pedir(
                pedidos,
                PedidoDoControle::DesfazerLigacao {
                    ocorrencia: l.id.clone(),
                },
            );
        }
        if estado.ciclo.vigia_disponivel && botao_secundario(ui, "Ajustar vigia", p).clicked() {
            pedir(
                pedidos,
                PedidoDoControle::AjustarVigia {
                    recorrente: l.id.recorrente.clone(),
                },
            );
        }
        if botao_secundario(ui, "Editar", p).clicked() {
            pedir(pedidos, PedidoDoControle::Acao(AcaoDoControle::Editar));
        }
        let ctx = estado.contexto();
        let disponiveis: Vec<(AcaoDoControle, Result<(), String>)> = controle::ACOES_DO_CONTROLE
            .iter()
            .map(|d| (d.id, controle::disponibilidade(d.id, &ctx)))
            .collect();
        let mut escolhidas = Vec::new();
        egui::containers::menu::MenuButton::from_button(
            egui::Button::new(crate::icones::icone_cor("more_vert", 20.0, p.tinta))
                .fill(p.superficie_1)
                .stroke(Stroke::new(1.0, p.borda))
                .corner_radius(CornerRadius::same(10))
                .min_size(vec2(42.0, 42.0)),
        )
        .ui(ui, |ui| {
            controle_ui::menu_da_linha(ui, &disponiveis, &mut escolhidas);
        })
        .0
        .widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Mais ações do compromisso")
        });
        for a in escolhidas {
            pedir(pedidos, PedidoDoControle::Acao(a));
        }
    });
}
