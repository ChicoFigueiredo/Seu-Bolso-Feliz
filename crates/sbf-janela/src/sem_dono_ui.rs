//! **Sem dono** (spec 19 §6): os documentos que nenhum vigia reivindicou, um por linha, com o
//! botão Decidir. Escolher uma linha abre no dock o cartão do reconhecimento (por que não
//! reconheceu, criar um padrão a partir do documento) e a prévia.

use egui::{
    Align, CornerRadius, FontId, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
};
use sbf_planejamento::{Achado, DocumentoAchado, Motivo, Pergunta};

use crate::caixa_de_entrada::PedidoDaCaixaDeEntrada;
use crate::ciclo::{dia_mes, reais};
use crate::ciclo_ui::{botao_primario, botao_secundario};
use crate::tema;

/// A rota da área.
pub const ROTA: &str = "sem-dono";

/// O que a tela pediu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PedidoDoSemDono {
    /// Abrir o Decidir nesta pergunta.
    Decidir(String),
    Caixa(PedidoDaCaixaDeEntrada),
    /// Tudo o que chegou, com o que já foi resolvido ou dispensado.
    VerTudoQueChegou,
    IrParaATriar,
}

/// O documento de uma pergunta sem dono.
pub fn documento(p: &Pergunta) -> Option<&DocumentoAchado> {
    match (p.motivo, p.achados.first()) {
        (Motivo::SemDono, Some(Achado::Documento(d))) => Some(d),
        _ => None,
    }
}

/// Quantos documentos esperam um dono.
pub fn quantos(perguntas: &[Pergunta]) -> usize {
    perguntas.iter().filter(|p| documento(p).is_some()).count()
}

fn origem(d: &DocumentoAchado) -> String {
    let tipo = match d.tipo.as_str() {
        "boleto" => "Boleto",
        "fatura" => "Fatura",
        "contracheque" => "Contracheque",
        _ if d.comprova_pagamento => "Comprovante",
        _ => "Documento",
    };
    let quando = d
        .vencimento
        .map(|x| format!("vence {}", dia_mes(x)))
        .or_else(|| d.data.map(|x| format!("de {}", dia_mes(x))));
    match quando {
        Some(q) => format!("{tipo} · {q}"),
        None => tipo.to_owned(),
    }
}

/// O título da linha: o favorecido; sem ele, o nome do arquivo sem o que é só da máquina (o
/// resumo posto na frente pela coleta, um nome que é só um resumo, a numeração da foto).
pub(crate) fn titulo(d: &DocumentoAchado) -> String {
    if let Some(f) = &d.favorecido {
        return f.clone();
    }
    let resumo =
        |t: &str, minimo: usize| t.len() >= minimo && t.bytes().all(|b| b.is_ascii_hexdigit());
    let nome = match d.nome.split_once('-') {
        Some((antes, resto)) if antes.len() == 12 && resumo(antes, 12) => resto,
        _ => d.nome.as_str(),
    };
    let sem_extensao = nome.rsplit_once('.').map_or(nome, |(n, _)| n);
    if resumo(sem_extensao, 24) {
        let tipo = origem(d);
        let tipo = tipo.split(" · ").next().unwrap_or("Documento");
        return format!("{tipo} sem nome");
    }
    match sem_extensao.split_once("-foto-") {
        Some((a, b)) if a == b => format!("Foto {a}"),
        _ => nome.to_owned(),
    }
}

/// O que a janela sabe sobre a Caixa de entrada do reconhecimento.
#[derive(Debug, Clone, Default)]
pub struct DaCaixa {
    pub ligada: bool,
    pub selecionada: Option<String>,
    pub reconhecendo: bool,
    pub sem_padrao: i64,
    pub erro: Option<String>,
}

pub fn area(ui: &mut Ui, perguntas: &[Pergunta], caixa: &DaCaixa) -> Vec<PedidoDoSemDono> {
    let p = tema::paleta(ui.ctx());
    let mut pedidos = Vec::new();
    let itens: Vec<(&Pergunta, &DocumentoAchado)> = perguntas
        .iter()
        .filter_map(|q| Some((q, documento(q)?)))
        .collect();
    ScrollArea::vertical()
        .id_salt("sem-dono")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(18)).show(ui, |ui| {
                ui.set_max_width(820.0);
                let (titulo, texto) = if itens.is_empty() {
                    (
                        "Tudo tem dono",
                        "Quando chegar um documento que nenhum vigia conhece, ele aparece aqui.",
                    )
                } else {
                    (
                        "O que nenhum vigia reivindicou",
                        "Diga uma vez o que é. No mês que vem, o vigia reconhece sozinho.",
                    )
                };
                ui.label(
                    RichText::new(titulo)
                        .font(FontId::new(30.0, tema::familia_serifa()))
                        .color(p.tinta),
                );
                ui.label(RichText::new(texto).size(16.0).color(p.tinta_suave));
                if let Some(erro) = &caixa.erro {
                    ui.add_space(6.0);
                    ui.label(RichText::new(erro).color(p.perigo));
                }
                ui.add_space(14.0);
                for (pergunta, d) in &itens {
                    linha(ui, pergunta, d, caixa, &mut pedidos);
                    ui.add_space(8.0);
                }
                if caixa.ligada {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.link("Ver tudo o que chegou").clicked() {
                            pedidos.push(PedidoDoSemDono::VerTudoQueChegou);
                        }
                        if caixa.sem_padrao > 0
                            && ui
                                .link(format!(
                                    "{} sem padrão de reconhecimento em A triar",
                                    caixa.sem_padrao
                                ))
                                .clicked()
                        {
                            pedidos.push(PedidoDoSemDono::IrParaATriar);
                        }
                    });
                }
            });
        });
    pedidos
}

fn linha(
    ui: &mut Ui,
    pergunta: &Pergunta,
    d: &DocumentoAchado,
    caixa: &DaCaixa,
    pedidos: &mut Vec<PedidoDoSemDono>,
) {
    let p = tema::paleta(ui.ctx());
    let escolhida = caixa.selecionada.as_deref() == Some(d.sha256.as_str());
    let nome = titulo(d);
    Frame::new()
        .fill(if escolhida {
            p.destaque_sutil
        } else {
            p.superficie_1
        })
        .stroke(Stroke::new(1.0, p.borda))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Os botões tomam o lugar deles primeiro; o nome, comprido ou não, fica com o resto.
            let tamanho = egui::vec2(ui.available_width(), 46.0);
            ui.allocate_ui_with_layout(tamanho, Layout::right_to_left(Align::Center), |ui| {
                if botao_primario(ui, "Decidir", &p).clicked() {
                    pedidos.push(PedidoDoSemDono::Decidir(pergunta.id.clone()));
                }
                if caixa.ligada
                    && ui
                        .add_enabled_ui(!caixa.reconhecendo, |ui| {
                            botao_secundario(ui, "Reconhecer de novo", &p)
                        })
                        .inner
                        .on_hover_text("Lê o documento outra vez com os padrões de agora, sem IA.")
                        .clicked()
                {
                    pedidos.push(PedidoDoSemDono::Caixa(
                        PedidoDaCaixaDeEntrada::ReconhecerDeNovo(d.sha256.clone()),
                    ));
                }
                if let Some(v) = d.valor {
                    ui.label(
                        RichText::new(reais(v))
                            .font(FontId::new(18.0, tema::familia_serifa()))
                            .color(p.tinta),
                    );
                }
                let texto = ui
                    .with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&nome)
                                    .font(FontId::new(16.0, tema::familia_forte()))
                                    .color(p.tinta),
                            )
                            .truncate(),
                        );
                        ui.label(RichText::new(origem(d)).size(13.0).color(p.tinta_suave));
                    })
                    .response
                    .interact(Sense::click());
                if texto
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(&d.nome)
                    .clicked()
                    && caixa.ligada
                {
                    pedidos.push(PedidoDoSemDono::Caixa(PedidoDaCaixaDeEntrada::Selecionar(
                        d.sha256.clone(),
                    )));
                }
            });
        });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn o_titulo_tira_do_nome_o_que_e_so_da_maquina() {
        let com_nome = |nome: &str| {
            titulo(&DocumentoAchado {
                sha256: "0".repeat(64),
                nome: nome.into(),
                tipo: "boleto".into(),
                favorecido: None,
                doc: None,
                valor: None,
                data: None,
                chegou: None,
                vencimento: None,
                competencia: None,
                comprova_pagamento: false,
                canal_filtrado: true,
            })
        };
        assert_eq!(
            com_nome("0a1b2c3d4e5f-fatura-exemplo.pdf"),
            "fatura-exemplo.pdf"
        );
        assert_eq!(
            com_nome(&format!("{}.pdf", "ab12".repeat(16))),
            "Boleto sem nome"
        );
        assert_eq!(com_nome("123-foto-123.jpg"), "Foto 123");
        assert_eq!(com_nome("conta-de-luz.pdf"), "conta-de-luz.pdf");
    }
}
