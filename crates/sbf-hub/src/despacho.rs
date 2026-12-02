//! Da ação do Gateway à chamada do plano, e do resultado do plano à frase em português.
//!
//! O id da ação do Gateway é o `acao_id` do plano: a idempotência mora lá (o id entra na mesma
//! transação da alteração). Aqui não há estado.

use serde_json::{Map, Value};

use sbf_livro::Data;

use crate::cliente::AcaoRecebida;
use crate::formato::{brl, cortar};
use crate::plano::{
    AUTOR_HUB, AcaoDeDesfazer, AcaoDeInformar, MotivoDaRecusa, PlanoDoHub, ResultadoDaAcao,
};
use crate::privacidade::mascarar_texto;

/// O `actionId` do formulário Paguei.
pub const ACAO_PAGUEI: &str = "paguei";
/// O `actionId` de "Desfazer este" e do "Não paguei" de quem tem um pagamento.
pub const ACAO_DESFAZER: &str = "desfazer";
/// O `actionId` do "Não paguei" de uma ocorrência conciliada.
pub const ACAO_NAO_PAGUEI: &str = "nao-paguei";

/// O corpo do `POST .../result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resposta {
    /// A ação deu certo.
    pub ok: bool,
    /// A frase para o usuário (até 200 caracteres).
    pub mensagem: String,
}

impl Resposta {
    fn sim(m: impl Into<String>) -> Self {
        Self {
            ok: true,
            mensagem: cortar(&mascarar_texto(&m.into()), 200),
        }
    }

    fn nao(m: impl Into<String>) -> Self {
        Self {
            ok: false,
            mensagem: cortar(&mascarar_texto(&m.into()), 200),
        }
    }
}

fn texto(p: &Map<String, Value>, k: &str) -> Option<String> {
    p.get(k).and_then(Value::as_str).map(str::to_owned)
}

/// Inteiro em centavos: o app manda número; aceita `15000` e `15000.0`, nunca fração.
fn inteiro(p: &Map<String, Value>, k: &str) -> Option<i64> {
    let v = p.get(k)?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let i = f as i64;
    (f.fract() == 0.0 && (i as f64 - f).abs() < 0.5).then_some(i)
}

fn pedido_invalido() -> Resposta {
    Resposta::nao("Pedido inválido; abra a ocorrência de novo")
}

fn frase_do_motivo(m: MotivoDaRecusa) -> &'static str {
    match m {
        MotivoDaRecusa::OcorrenciaMudou => "A ocorrência mudou; confira e envie de novo",
        MotivoDaRecusa::Conciliada => "O banco diz que pagou: ficou em Para resolver",
        MotivoDaRecusa::ValorInvalido => "Informe um valor maior que zero",
        MotivoDaRecusa::DataFutura => "A data não pode ser depois de hoje",
        MotivoDaRecusa::PagamentoNaoEncontrado => "Este pagamento não existe mais",
        MotivoDaRecusa::OcorrenciaNaoEncontrada => "A ocorrência não existe mais",
    }
}

fn traduzir(r: ResultadoDaAcao, padrao_ok: &str) -> Resposta {
    match r {
        ResultadoDaAcao::Aplicada { mensagem } | ResultadoDaAcao::JaAplicada { mensagem } => {
            Resposta::sim(if mensagem.is_empty() {
                padrao_ok
            } else {
                &mensagem
            })
        }
        ResultadoDaAcao::Recusada { motivo, mensagem } => Resposta::nao(if mensagem.is_empty() {
            frase_do_motivo(motivo)
        } else {
            &mensagem
        }),
    }
}

/// Aplica uma ação do celular no plano e diz o que responder ao Gateway.
pub fn despachar(plano: &mut dyn PlanoDoHub, a: &AcaoRecebida) -> Resposta {
    let p = &a.params;
    match a.acao.as_str() {
        ACAO_PAGUEI => {
            let (Some(ocorrencia), Some(revisao), Some(valor), Some(data)) = (
                texto(p, "ocorrencia"),
                texto(p, "revisao"),
                inteiro(p, "valor"),
                texto(p, "data").and_then(|d| Data::de_iso(&d)),
            ) else {
                return pedido_invalido();
            };
            let acao = AcaoDeInformar {
                acao_id: a.id.clone(),
                ocorrencia,
                revisao,
                valor,
                data,
                autor: AUTOR_HUB,
            };
            match plano.informar_pagamento(acao) {
                Ok(r) => traduzir(r, &format!("Pagamento de {} registrado", brl(valor))),
                Err(_) => indisponivel(),
            }
        }
        ACAO_DESFAZER | ACAO_NAO_PAGUEI => {
            let (Some(ocorrencia), Some(revisao)) = (texto(p, "ocorrencia"), texto(p, "revisao"))
            else {
                return pedido_invalido();
            };
            let pagamento = texto(p, "pagamento").unwrap_or_default();
            if a.acao == ACAO_DESFAZER && pagamento.is_empty() {
                return pedido_invalido();
            }
            let acao = AcaoDeDesfazer {
                acao_id: a.id.clone(),
                ocorrencia,
                revisao,
                pagamento,
            };
            match plano.desfazer_pagamento(acao) {
                Ok(r) => traduzir(r, "Pagamento desfeito"),
                Err(_) => indisponivel(),
            }
        }
        _ => Resposta::nao("O computador não conhece esta ação"),
    }
}

fn indisponivel() -> Resposta {
    Resposta::nao("O computador não conseguiu aplicar agora; tente de novo mais tarde")
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::falso::{PlanoFalso, linha_de_teste};
    use serde_json::json;

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    fn plano() -> PlanoFalso {
        PlanoFalso::novo(
            d("2026-12-01"),
            d("2026-11-20"),
            d("2026-12-19"),
            vec![linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000)],
            vec![],
        )
    }

    fn acao(id: &str, nome: &str, params: &Value) -> AcaoRecebida {
        AcaoRecebida {
            id: id.to_owned(),
            tela: "ocorrencia-oc1".to_owned(),
            acao: nome.to_owned(),
            params: params.as_object().cloned().unwrap_or_default(),
            duravel: true,
        }
    }

    fn paguei(p: &PlanoFalso, id: &str, valor: i64, data: &str) -> AcaoRecebida {
        let rev = p.linha("oc1").unwrap().revisao;
        acao(
            id,
            "paguei",
            &json!({"ocorrencia": "oc1", "revisao": rev, "valor": valor, "data": data}),
        )
    }

    #[test]
    fn paguei_informa_o_pagamento_e_diz_o_valor() {
        let p = plano();
        let mut usado: Box<dyn PlanoDoHub> = Box::new(p.clone());
        let r = despachar(usado.as_mut(), &paguei(&p, "a1", 15_000, "2026-12-01"));
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "Pagamento de R$ 150,00 registrado".to_owned()
            }
        );
        let l = p.linha("oc1").unwrap();
        assert_eq!(
            (l.informado, l.falta, l.pagamentos.len()),
            (15_000, 45_000, 1)
        );
    }

    #[test]
    fn o_mesmo_id_duas_vezes_e_um_efeito_so() {
        let p = plano();
        let mut usado = p.clone();
        let a = paguei(&p, "a1", 15_000, "2026-12-01");
        let primeira = despachar(&mut usado, &a);
        let segunda = despachar(&mut usado, &a);
        assert_eq!(primeira, segunda);
        assert_eq!(p.efeitos(), 1);
        assert_eq!(p.linha("oc1").unwrap().pagamentos.len(), 1);
    }

    #[test]
    fn revisao_velha_nao_grava_e_pede_para_conferir() {
        let p = plano();
        let mut usado = p.clone();
        let mut a = paguei(&p, "a1", 15_000, "2026-12-01");
        a.params.insert("revisao".into(), json!("velha"));
        let r = despachar(&mut usado, &a);
        assert_eq!(
            r,
            Resposta {
                ok: false,
                mensagem: "A ocorrência mudou; confira e envie de novo".to_owned()
            }
        );
        assert_eq!(p.efeitos(), 0);
    }

    #[test]
    fn valor_invalido_e_data_futura_sao_recusados() {
        let p = plano();
        let mut usado = p.clone();
        let zero = despachar(&mut usado, &paguei(&p, "a1", 0, "2026-12-01"));
        assert_eq!(zero.mensagem, "Informe um valor maior que zero");
        let futura = despachar(&mut usado, &paguei(&p, "a2", 100, "2026-12-02"));
        assert_eq!(futura.mensagem, "A data não pode ser depois de hoje");
        assert!(!zero.ok && !futura.ok);
    }

    #[test]
    fn valor_maior_que_o_previsto_e_aceito() {
        let p = plano();
        let mut usado = p.clone();
        let r = despachar(&mut usado, &paguei(&p, "a1", 70_000, "2026-12-01"));
        assert!(r.ok);
        assert_eq!(p.linha("oc1").unwrap().falta, 0);
    }

    #[test]
    fn desfazer_tira_um_pagamento_e_nao_paguei_de_conciliada_e_recusado() {
        let p = plano();
        let mut usado = p.clone();
        despachar(&mut usado, &paguei(&p, "a1", 15_000, "2026-12-01"));
        let l = p.linha("oc1").unwrap();
        let desfazer = acao(
            "a2",
            "desfazer",
            &json!({"ocorrencia": "oc1", "revisao": l.revisao, "pagamento": l.pagamentos[0].id}),
        );
        let r = despachar(&mut usado, &desfazer);
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "Pagamento desfeito".to_owned()
            }
        );
        assert_eq!(p.linha("oc1").unwrap().informado, 0);

        p.conciliar("oc1", 15_000);
        let rev = p.linha("oc1").unwrap().revisao;
        let nao = acao(
            "a3",
            "nao-paguei",
            &json!({"ocorrencia": "oc1", "revisao": rev}),
        );
        let r = despachar(&mut usado, &nao);
        assert_eq!(
            r,
            Resposta {
                ok: false,
                mensagem: "O banco diz que pagou: ficou em Para resolver".to_owned()
            }
        );
    }

    #[test]
    fn pedido_incompleto_e_acao_desconhecida_dao_ok_false() {
        let p = plano();
        let mut usado = p.clone();
        let sem_data = acao(
            "a1",
            "paguei",
            &json!({"ocorrencia": "oc1", "revisao": "x", "valor": 100}),
        );
        assert!(!despachar(&mut usado, &sem_data).ok);
        let sem_pagamento = acao(
            "a2",
            "desfazer",
            &json!({"ocorrencia": "oc1", "revisao": "x"}),
        );
        assert!(!despachar(&mut usado, &sem_pagamento).ok);
        let fracao = acao(
            "a3",
            "paguei",
            &json!({"ocorrencia": "oc1", "revisao": "x", "valor": 10.5, "data": "2026-12-01"}),
        );
        assert!(!despachar(&mut usado, &fracao).ok);
        let estranha = acao("a4", "apagar-tudo", &json!({}));
        let r = despachar(&mut usado, &estranha);
        assert!(!r.ok);
        assert_eq!(p.efeitos(), 0);
    }

    #[test]
    fn plano_indisponivel_responde_ok_false_sem_vazar_nada() {
        let p = plano();
        p.definir_indisponivel(true);
        let mut usado = p.clone();
        let r = despachar(&mut usado, &paguei(&p, "a1", 100, "2026-12-01"));
        assert!(!r.ok);
        assert!(r.mensagem.contains("tente de novo"));
    }

    #[test]
    fn mensagem_do_plano_sai_mascarada() {
        let r = Resposta::nao("Recusado para Fulano PIX 12345678901) fulano@exemplo.com");
        assert_eq!(r.mensagem, "Recusado para Fulano PIX •••) •••");
    }
}
