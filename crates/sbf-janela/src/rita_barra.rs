//! A Rita na barra única (spec 19, §6): o que a barra não resolve sozinha vira uma ordem, com
//! as regras do Hub (aplica o que fica a conferir, propõe o que vira fato). A resposta aparece
//! na própria barra.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{RichText, Ui};
use sbf_rita::ordens::{
    Aplicada, CustoDaOrdem, NaturezaDaProposta, Opcao, Ordem, Pergunta, PerguntaAberta,
    PropostaDaOrdem, RespostaDaOrdem,
};

use crate::controle_ui::PedidoDoControle;
use crate::tema;

/// Uma ordem em andamento.
pub struct Envio {
    /// A resposta, ou a frase do que impediu a ordem.
    pub resposta: Receiver<Result<RespostaDaOrdem, String>>,
    /// Pede para parar. O que já foi aplicado continua no histórico.
    pub cancelar: Box<dyn Fn()>,
}

impl std::fmt::Debug for Envio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Envio").finish_non_exhaustive()
    }
}

/// A porta da janela para a Rita. A real roda em outra thread (`sbf::rita_ordem`).
pub trait OrdensDaRita {
    fn enviar(&self, ordem: Ordem) -> Envio;
}

/// A Rita inventada da demonstração: responde na hora, com uma alteração, uma proposta e uma
/// pergunta, sem escrever nada.
#[derive(Debug, Default)]
pub struct RitaFicticia;

impl OrdensDaRita for RitaFicticia {
    fn enviar(&self, ordem: Ordem) -> Envio {
        let (envia, resposta) = channel();
        let _ = envia.send(Ok(RespostaDaOrdem {
            mensagem: format!("Demonstração: entendi \u{201c}{}\u{201d}.", ordem.texto),
            aplicadas: vec![Aplicada {
                alteracao_id: "demonstracao-alteracao".into(),
                descricao: "Pagamento informado de Internet, a conferir".into(),
            }],
            propostas: vec![PropostaDaOrdem {
                proposta_id: "demonstracao-proposta".into(),
                descricao: "Pausar a assinatura de Filmes a partir de janeiro".into(),
                sugeridos: Vec::new(),
                natureza: NaturezaDaProposta::Individual,
            }],
            perguntas: vec![Pergunta {
                id: "demonstracao-pergunta".into(),
                texto: "Qual das duas contas de água?".into(),
                opcoes: vec![
                    Opcao {
                        id: "casa".into(),
                        rotulo: "Casa".into(),
                    },
                    Opcao {
                        id: "sitio".into(),
                        rotulo: "Sítio".into(),
                    },
                ],
            }],
            custo: CustoDaOrdem {
                tokens_entrada: 0,
                tokens_saida: 0,
                custo_dezmilesimos_usd: 0,
                natureza: sbf_ia::NaturezaDoCusto::Zero,
                provedor: "demonstracao".into(),
                modelo: "demonstracao".into(),
                usou_reserva: false,
                chamadas_ao_modelo: 0,
                chamadas_de_ferramenta: 0,
            },
        }));
        Envio {
            resposta,
            cancelar: Box::new(|| {}),
        }
    }
}

/// O que a barra mostra da Rita.
#[derive(Default)]
pub struct Conversa {
    porta: Option<Box<dyn OrdensDaRita>>,
    pendente: Option<(Envio, bool)>,
    resposta: Option<Result<RespostaDaOrdem, String>>,
    /// Ids já desfeitos ou aceitos: o botão não volta.
    feitos: HashSet<String>,
    ordens: u32,
}

impl std::fmt::Debug for Conversa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversa")
            .field("ligada", &self.porta.is_some())
            .field("esperando", &self.pendente.is_some())
            .finish_non_exhaustive()
    }
}

impl Conversa {
    pub fn ligar(&mut self, porta: Box<dyn OrdensDaRita>) {
        self.porta = Some(porta);
    }

    pub fn ligada(&self) -> bool {
        self.porta.is_some()
    }

    pub fn esperando(&self) -> bool {
        self.pendente.is_some()
    }

    pub fn resposta(&self) -> Option<&Result<RespostaDaOrdem, String>> {
        self.resposta.as_ref()
    }

    /// Envia uma ordem. Com outra no ar, não faz nada: uma de cada vez.
    pub fn enviar(&mut self, mut ordem: Ordem) {
        let Some(porta) = &self.porta else {
            return;
        };
        if self.pendente.is_some() {
            return;
        }
        self.ordens += 1;
        // O id entra na chave de idempotência: cada envio da barra é uma ordem nova.
        let agora = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        ordem.id = format!("barra-{agora}-{}", self.ordens);
        self.resposta = None;
        self.feitos.clear();
        self.pendente = Some((porta.enviar(ordem), false));
    }

    pub fn cancelar(&mut self) {
        if let Some((envio, cancelando)) = &mut self.pendente {
            (envio.cancelar)();
            *cancelando = true;
        }
    }

    /// Recolhe a resposta, se chegou. `true` quando algo pode ter mudado no planejamento.
    pub(crate) fn recolher(&mut self) -> bool {
        let Some((envio, _)) = &self.pendente else {
            return false;
        };
        let r = match envio.resposta.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("A ordem foi interrompida.".to_owned()),
        };
        self.pendente = None;
        self.resposta = Some(r);
        true
    }

    /// Desenha a espera ou a resposta. Devolve o que a pessoa pediu.
    pub(crate) fn desenhar(&mut self, ui: &mut Ui) -> Vec<PedidoDaConversa> {
        let p = tema::paleta(ui.ctx());
        let mut pedidos = Vec::new();
        if let Some((_, cancelando)) = &self.pendente {
            let cancelando = *cancelando;
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if cancelando {
                    "Parando a Rita\u{2026}"
                } else {
                    "A Rita está trabalhando\u{2026}"
                });
                if ui
                    .add_enabled(!cancelando, egui::Button::new("Cancelar"))
                    .clicked()
                {
                    pedidos.push(PedidoDaConversa::Cancelar);
                }
            });
            return pedidos;
        }
        let r = match &self.resposta {
            None => return pedidos,
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(p.aviso));
                return pedidos;
            }
            Some(Ok(r)) => r,
        };
        ui.label(&r.mensagem);
        for a in &r.aplicadas {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Aplicado:").color(p.tinta_suave));
                ui.label(&a.descricao);
                if botao_uma_vez(ui, &self.feitos, &a.alteracao_id, "Desfazer", "Desfeito") {
                    pedidos.push(PedidoDaConversa::Controle(
                        a.alteracao_id.clone(),
                        PedidoDoControle::Desfazer(vec![a.alteracao_id.clone()]),
                    ));
                }
            });
        }
        for pr in &r.propostas {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Proposta:").color(p.tinta_suave));
                ui.label(&pr.descricao);
                if pr.natureza == NaturezaDaProposta::RascunhoDePadrao {
                    ui.label(RichText::new("ative em Padrões").color(p.tinta_suave));
                } else if botao_uma_vez(ui, &self.feitos, &pr.proposta_id, "Aceitar", "Aceita") {
                    pedidos.push(PedidoDaConversa::Controle(
                        pr.proposta_id.clone(),
                        PedidoDoControle::ConfirmarProposta(pr.proposta_id.clone()),
                    ));
                }
            });
        }
        for q in &r.perguntas {
            ui.label(&q.texto);
            ui.horizontal_wrapped(|ui| {
                for o in &q.opcoes {
                    if ui.button(&o.rotulo).clicked() {
                        pedidos.push(PedidoDaConversa::Responder(
                            PerguntaAberta {
                                id: q.id.clone(),
                                texto: q.texto.clone(),
                                opcoes: q.opcoes.clone(),
                            },
                            o.clone(),
                        ));
                    }
                }
            });
        }
        pedidos
    }

    pub(crate) fn marcar_feito(&mut self, id: String) {
        self.feitos.insert(id);
    }
}

fn botao_uma_vez(
    ui: &mut Ui,
    feitos: &HashSet<String>,
    id: &str,
    rotulo: &str,
    depois: &str,
) -> bool {
    if feitos.contains(id) {
        ui.label(depois);
        false
    } else {
        ui.button(rotulo).clicked()
    }
}

/// O que um botão da resposta pede.
pub(crate) enum PedidoDaConversa {
    Cancelar,
    /// `(id marcado como feito, pedido ao controle)`.
    Controle(String, PedidoDoControle),
    Responder(PerguntaAberta, Opcao),
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_planejamento::Data;

    fn ordem() -> Ordem {
        Ordem::nova(
            "",
            "pause a assinatura",
            Data::nova(2027, 1, 5).expect("data"),
        )
    }

    #[test]
    fn a_ordem_vai_e_a_resposta_volta() {
        let mut c = Conversa::default();
        c.enviar(ordem());
        assert!(!c.esperando(), "sem porta nada sai");
        c.ligar(Box::new(RitaFicticia));
        c.enviar(ordem());
        assert!(c.esperando());
        assert!(c.recolher());
        assert!(!c.recolher());
        let r = c.resposta().expect("resposta").as_ref().expect("ok");
        assert_eq!(r.aplicadas.len(), 1);
        assert!(r.mensagem.contains("pause a assinatura"));
    }

    #[test]
    fn a_thread_que_morre_vira_uma_frase() {
        struct Muda;
        impl OrdensDaRita for Muda {
            fn enviar(&self, _: Ordem) -> Envio {
                let (_, resposta) = channel();
                Envio {
                    resposta,
                    cancelar: Box::new(|| {}),
                }
            }
        }
        let mut c = Conversa::default();
        c.ligar(Box::new(Muda));
        c.enviar(ordem());
        assert!(c.recolher());
        assert!(matches!(c.resposta(), Some(Err(_))));
    }
}
