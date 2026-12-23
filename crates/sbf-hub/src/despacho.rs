//! Da ação do Gateway à chamada do plano, e do resultado do plano à frase em português.
//!
//! O id da ação do Gateway é o `acao_id` do plano: a idempotência mora lá (o id entra na mesma
//! transação da alteração). Aqui não há estado.

use serde_json::{Map, Value};

use sbf_livro::Data;

use crate::cliente::AcaoRecebida;
use crate::formato::{brl, cortar, dia_de};
use crate::plano::{
    AUTOR_HUB, AcaoDeDecidir, AcaoDeDesfazer, AcaoDeDesfazerDaRita, AcaoDeDesfazerDecisao,
    AcaoDeDesfazerPausa, AcaoDeEscolher, AcaoDeExatas, AcaoDeInformar, AcaoDeInformarMarcados,
    AcaoDeOrdem, AcaoDePausar, AcaoDeProposta, AcaoDeRetomar, MotivoDaRecusa, PlanoDoHub,
    RespostaDoHub, ResultadoDaAcao, RitaDoHub,
};
use crate::privacidade::mascarar_texto;
use crate::telas::{ciclo_da_tela, ciclo_do_nome, prefixo_da_ocorrencia, revisao_do_item};

/// O `actionId` do formulário Paguei.
pub const ACAO_PAGUEI: &str = "paguei";
/// O `actionId` de "Desfazer este" e do "Não paguei" de quem tem um pagamento.
pub const ACAO_DESFAZER: &str = "desfazer";
/// O `actionId` do "Não paguei" de uma ocorrência conciliada.
pub const ACAO_NAO_PAGUEI: &str = "nao-paguei";
/// O `actionId` do checklist "Paguei os marcados" de um card de ciclo.
pub const ACAO_PAGUEI_MARCADOS: &str = "paguei-marcados";
/// O `actionId` do formulário "Pausar daqui para frente" do detalhe de uma ocorrência.
pub const ACAO_PAUSAR: &str = "pausar";
/// O `actionId` do botão "Desfazer a pausa" (a pausa começa no mês da ocorrência).
pub const ACAO_DESFAZER_PAUSA: &str = "desfazer-pausa";
/// O `actionId` do botão "Retomar a partir deste mês" do detalhe de uma ocorrência pausada.
pub const ACAO_RETOMAR: &str = "retomar";
/// O `actionId` que o app manda para abrir uma Tela que não está publicada (`onDemand`). Quem a
/// atende é a ponte (ela sabe o que está publicado), não o plano.
pub const ACAO_ABRIR_TELA: &str = "abrir-tela";

/// O `actionId` do campo de ordem (`search`).
pub const ACAO_ORDEM: &str = "ordem";
/// O `actionId` do botão de uma pergunta da Rita.
pub const ACAO_ESCOLHER: &str = "escolher";
/// O `actionId` de Aprovar uma proposta da Rita.
pub const ACAO_APROVAR: &str = "aprovar";
/// O `actionId` de Aprovar de uma vez as conciliações exatas do "para trás".
pub const ACAO_APROVAR_EXATAS: &str = "aprovar-exatas";
/// O `actionId` de Descartar uma proposta da Rita.
pub const ACAO_DESCARTAR: &str = "descartar";
/// O `actionId` de Desfazer o que a Rita aplicou.
pub const ACAO_DESFAZER_RITA: &str = "desfazer-rita";

/// O `actionId` de uma resposta a uma pergunta dos vigias.
pub const ACAO_DECIDIR: &str = "decidir";
/// O `actionId` de "Desfazer" uma resposta dada pelo celular.
pub const ACAO_DESFAZER_DECISAO: &str = "desfazer-decisao";

/// O que se responde na hora a uma ordem: o computador só a pôs na fila, a Rita atende depois.
pub const MENSAGEM_DA_ORDEM: &str = "Recebida. A resposta da Rita aparece em Propostas.";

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

fn texto_de(p: &Map<String, Value>, k: &str) -> Option<String> {
    texto(p, k)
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

/// O motivo digitado no celular: sem quebra de linha, mascarado ANTES de cortar em 200 (cortar
/// primeiro poderia partir um CPF ao meio e deixar um pedaço dele passar pela máscara).
fn motivo_do_celular(bruto: &str) -> String {
    let uma_linha = bruto.replace(['\r', '\n'], " ");
    cortar(mascarar_texto(uma_linha.trim()).trim(), 200)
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
        MotivoDaRecusa::PropostaDesatualizada => {
            "A ocorrência mudou; a proposta precisa de nova revisão"
        }
        MotivoDaRecusa::PropostaNaoEncontrada => "Esta proposta não existe mais",
        MotivoDaRecusa::PropostaJaDecidida => "Isto já foi decidido",
        MotivoDaRecusa::AlteracaoNaoEncontrada => {
            "Esta alteração não existe mais ou já foi desfeita"
        }
        MotivoDaRecusa::NaoAplicavel => "O computador não conseguiu aplicar; confira na janela",
        MotivoDaRecusa::CompromissoMudou => {
            "O compromisso mudou; a proposta precisa de nova revisão"
        }
        MotivoDaRecusa::NaoSuportada => "O computador ainda não sabe fazer isso",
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

/// A ordem, quando o plano a pôs na fila: a frase é sempre a mesma (nunca espera o modelo).
fn ordem_recebida(r: ResultadoDaAcao) -> Resposta {
    match r {
        ResultadoDaAcao::Aplicada { .. } | ResultadoDaAcao::JaAplicada { .. } => {
            Resposta::sim(MENSAGEM_DA_ORDEM)
        }
        recusada @ ResultadoDaAcao::Recusada { .. } => traduzir(recusada, MENSAGEM_DA_ORDEM),
    }
}

/// Os params de um `decidir` viram a resposta; `None` se faltar algo.
fn resposta_da_decisao(p: &Map<String, Value>) -> Option<RespostaDoHub> {
    let achado = || texto(p, "achado").filter(|a| !a.is_empty());
    let nome = || {
        let n = motivo_do_celular(&texto(p, "nome")?);
        let n = cortar(&n, 80);
        (!n.is_empty()).then_some(n)
    };
    Some(match texto(p, "resposta")?.as_str() {
        "escolher" => RespostaDoHub::Escolher { achado: achado()? },
        "nenhum" => RespostaDoHub::Nenhum,
        "so_neste_mes" => RespostaDoHub::SoNesteMes { achado: achado()? },
        "alargar" => RespostaDoHub::AlargarFaixa { achado: achado()? },
        "nao_e" => RespostaDoHub::NaoE,
        "vale_o_banco" => RespostaDoHub::ValeOBanco,
        "vale_o_informado" => RespostaDoHub::ValeOInformado,
        "novo_unico" => RespostaDoHub::NovoUnico {
            nome: nome()?,
            grupo: texto(p, "grupo")?,
        },
        "novo_repetido" => RespostaDoHub::NovoRepetido {
            nome: nome()?,
            grupo: texto(p, "grupo")?,
            anual: match texto(p, "repete")?.as_str() {
                "mensal" => false,
                "anual" => true,
                _ => return None,
            },
        },
        "ligar_a" => RespostaDoHub::LigarA {
            ocorrencia: texto(p, "ocorrencia")?,
        },
        "nao_e_meu" => RespostaDoHub::NaoEMeu,
        "ativar" => RespostaDoHub::Ativar,
        "descartar" => RespostaDoHub::Descartar,
        _ => return None,
    })
}

/// Aplica uma ação do celular no plano e diz o que responder ao Gateway. `agora_ms` só entra
/// quando a ação não traz o `createdAt` (o dia da ordem é o do envio, não o do processamento).
///
/// As ações da Rita (`ordem`, `escolher`, `aprovar`, `descartar`, `aprovar-exatas`,
/// `desfazer-rita`) vão para `rita`; sem ela, o computador diz que ainda não sabe fazer isso.
pub fn despachar(
    plano: &mut dyn PlanoDoHub,
    rita: Option<&mut dyn RitaDoHub>,
    a: &AcaoRecebida,
    agora_ms: i64,
) -> Resposta {
    let p = &a.params;
    match a.acao.as_str() {
        ACAO_ORDEM => {
            let Some(rita) = rita else {
                return sem_a_rita();
            };
            let escrito = texto(p, "query")
                .map(|t| t.trim().to_owned())
                .unwrap_or_default();
            if escrito.is_empty() {
                return Resposta::nao("Escreva ou dite o que a Rita deve fazer");
            }
            let acao = AcaoDeOrdem {
                acao_id: a.id.clone(),
                texto: escrito,
                dia_do_envio: dia_de(a.criada_em_ms.unwrap_or(agora_ms)),
                ocorrencia: texto_de(p, "ocorrencia").filter(|o| !o.is_empty()),
                ciclo: texto_de(p, "ciclo").and_then(|c| ciclo_do_nome(&c)),
            };
            match rita.enfileirar_ordem(acao) {
                Ok(r) => ordem_recebida(r),
                Err(_) => indisponivel(),
            }
        }
        ACAO_ESCOLHER => {
            let Some(rita) = rita else {
                return sem_a_rita();
            };
            let (Some(pergunta), Some(opcao)) = (texto_de(p, "pergunta"), texto_de(p, "opcao"))
            else {
                return pedido_invalido();
            };
            let acao = AcaoDeEscolher {
                acao_id: a.id.clone(),
                pergunta,
                opcao,
                dia_do_envio: dia_de(a.criada_em_ms.unwrap_or(agora_ms)),
            };
            match rita.escolher(acao) {
                Ok(r) => ordem_recebida(r),
                Err(_) => indisponivel(),
            }
        }
        ACAO_APROVAR | ACAO_DESCARTAR => {
            let Some(rita) = rita else {
                return sem_a_rita();
            };
            let Some(proposta) = texto_de(p, "proposta") else {
                return pedido_invalido();
            };
            let acao = AcaoDeProposta {
                acao_id: a.id.clone(),
                proposta,
            };
            let (resultado, padrao) = if a.acao == ACAO_APROVAR {
                (rita.aprovar_proposta(acao), "Proposta aprovada e aplicada")
            } else {
                (rita.descartar_proposta(acao), "Proposta descartada")
            };
            match resultado {
                Ok(r) => traduzir(r, padrao),
                Err(_) => indisponivel(),
            }
        }
        ACAO_APROVAR_EXATAS => {
            let Some(rita) = rita else {
                return sem_a_rita();
            };
            let Some(ordem) = texto_de(p, "ordem").filter(|l| !l.is_empty()) else {
                return pedido_invalido();
            };
            let acao = AcaoDeExatas {
                acao_id: a.id.clone(),
                ordem,
            };
            match rita.aprovar_exatas(acao) {
                Ok(r) => traduzir(r, "Propostas aprovadas e aplicadas"),
                Err(_) => indisponivel(),
            }
        }
        ACAO_DESFAZER_RITA => {
            let Some(rita) = rita else {
                return sem_a_rita();
            };
            let Some(alteracao) = texto_de(p, "alteracao") else {
                return pedido_invalido();
            };
            let acao = AcaoDeDesfazerDaRita {
                acao_id: a.id.clone(),
                alteracao,
            };
            match rita.desfazer_da_rita(acao) {
                Ok(r) => traduzir(r, "Alteração desfeita"),
                Err(_) => indisponivel(),
            }
        }
        ACAO_DECIDIR => {
            let (Some(pergunta), Some(resposta)) = (texto(p, "pergunta"), resposta_da_decisao(p))
            else {
                return Resposta::nao("Pedido inválido; abra a pergunta de novo");
            };
            let acao = AcaoDeDecidir {
                acao_id: a.id.clone(),
                pergunta,
                resposta,
                hoje: dia_de(a.criada_em_ms.map_or(agora_ms, |c| c.min(agora_ms))),
            };
            match plano.decidir(acao) {
                Ok(r) => traduzir(r, "Resposta registrada"),
                Err(_) => indisponivel(),
            }
        }
        ACAO_DESFAZER_DECISAO => {
            let Some(alteracao) = texto(p, "alteracao") else {
                return pedido_invalido();
            };
            let acao = AcaoDeDesfazerDecisao {
                acao_id: a.id.clone(),
                alteracao,
            };
            match plano.desfazer_decisao(acao) {
                Ok(r) => traduzir(r, "Resposta desfeita"),
                Err(_) => indisponivel(),
            }
        }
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
        ACAO_PAUSAR | ACAO_RETOMAR | ACAO_DESFAZER_PAUSA => {
            let (Some(ocorrencia), Some(revisao)) = (texto(p, "ocorrencia"), texto(p, "revisao"))
            else {
                return pedido_invalido();
            };
            // O "hoje" é o dia em que o celular criou a ação (nunca depois de agora).
            let hoje = dia_de(a.criada_em_ms.map_or(agora_ms, |c| c.min(agora_ms)));
            if a.acao == ACAO_PAUSAR {
                let acao = AcaoDePausar {
                    acao_id: a.id.clone(),
                    ocorrencia,
                    revisao,
                    motivo: motivo_do_celular(&texto(p, "motivo").unwrap_or_default()),
                    hoje,
                };
                match plano.pausar(acao) {
                    Ok(r) => traduzir(r, "Pausado daqui para frente"),
                    Err(_) => indisponivel(),
                }
            } else if a.acao == ACAO_DESFAZER_PAUSA {
                let acao = AcaoDeDesfazerPausa {
                    acao_id: a.id.clone(),
                    ocorrencia,
                    revisao,
                    hoje,
                };
                match plano.desfazer_pausa(acao) {
                    Ok(r) => traduzir(r, "Pausa desfeita"),
                    Err(_) => indisponivel(),
                }
            } else {
                let acao = AcaoDeRetomar {
                    acao_id: a.id.clone(),
                    ocorrencia,
                    revisao,
                    hoje,
                };
                match plano.retomar(acao) {
                    Ok(r) => traduzir(r, "Retomado a partir deste mês"),
                    Err(_) => indisponivel(),
                }
            }
        }
        ACAO_PAGUEI_MARCADOS => {
            let Some(ciclo) = ciclo_da_tela(&a.tela) else {
                return pedido_invalido();
            };
            let marcados = texto(p, "approve").unwrap_or_default();
            let itens: Vec<&str> = marcados.split(',').filter(|i| !i.is_empty()).collect();
            if itens.is_empty() {
                return Resposta::nao("Marque o que foi pago");
            }
            // O "hoje" é o dia em que o celular criou a ação (nunca depois de agora): se o
            // computador a atende depois da virada do ciclo, a data e o ciclo são os do toque.
            let hoje = dia_de(a.criada_em_ms.map_or(agora_ms, |c| c.min(agora_ms)));
            let Ok(visao) = plano.visao_do_ciclo(ciclo, hoje) else {
                return indisponivel();
            };
            // O item volta só com o prefixo do id e o da revisão que a Tela mostrava: o que mudou
            // vai com a revisão vazia (o plano o deixa de fora e conta); o que não se acha, também.
            let marcadas =
                itens
                    .iter()
                    .map(|item| {
                        let prefixo = item.get(..8).unwrap_or_default();
                        match visao.linhas.iter().find(|l| {
                            !prefixo.is_empty() && prefixo_da_ocorrencia(&l.id) == prefixo
                        }) {
                            Some(l)
                                if revisao_do_item(item).len() == 6
                                    && l.revisao.starts_with(revisao_do_item(item)) =>
                            {
                                (l.id.clone(), l.revisao.clone())
                            }
                            Some(l) => (l.id.clone(), String::new()),
                            None => (String::new(), String::new()),
                        }
                    })
                    .collect();
            let acao = AcaoDeInformarMarcados {
                acao_id: a.id.clone(),
                ciclo,
                marcadas,
                hoje,
            };
            match plano.informar_marcados(acao) {
                Ok(r) => traduzir(r, "Pagamentos informados"),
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

/// A ação é da Rita e esta ponte subiu sem ela.
fn sem_a_rita() -> Resposta {
    Resposta::nao(frase_do_motivo(MotivoDaRecusa::NaoSuportada))
}

pub(crate) fn indisponivel() -> Resposta {
    Resposta::nao("O computador não conseguiu aplicar agora; tente de novo mais tarde")
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::falso::{PlanoFalso, linha_de_teste};
    use crate::plano::{AplicadaDoHub, OpcaoDoHub, PainelDaRita, PerguntaDoHub, PropostaDoHub};
    use serde_json::json;

    #[test]
    fn o_motivo_do_celular_perde_a_quebra_de_linha_e_e_mascarado_antes_de_cortar() {
        // O CPF atravessa a posição 200: cortar primeiro deixaria um pedaço dele passar.
        let bruto = format!("{}\nCPF 123.456.789-01 fim", "a".repeat(190));
        let m = motivo_do_celular(&bruto);
        assert!(
            !m.contains('\n') && !m.contains("456.789") && !m.contains("789-01"),
            "{m}"
        );
        assert!(m.chars().count() <= 200);
        assert!(m.contains(crate::privacidade::MASCARA), "{m}");
        assert_eq!(motivo_do_celular("  viagem  "), "viagem");
        assert_eq!(motivo_do_celular(" \n "), "");
    }

    /// 2026-12-01 12:30 em São Paulo.
    const AGORA: i64 = 1_796_139_000_000;

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    /// O plano falso é também a Rita (o estado é compartilhado entre os clones).
    fn despachar(plano: &mut PlanoFalso, a: &AcaoRecebida, agora_ms: i64) -> Resposta {
        let mut rita = plano.clone();
        super::despachar(plano, Some(&mut rita), a, agora_ms)
    }

    fn plano() -> PlanoFalso {
        PlanoFalso::novo(
            d("2026-12-01"),
            vec![linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000)],
        )
    }

    fn acao(id: &str, nome: &str, params: &Value) -> AcaoRecebida {
        AcaoRecebida {
            id: id.to_owned(),
            tela: "ocorrencia-oc1".to_owned(),
            acao: nome.to_owned(),
            params: params.as_object().cloned().unwrap_or_default(),
            duravel: true,
            criada_em_ms: None,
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
        let mut usado = p.clone();
        let r = despachar(&mut usado, &paguei(&p, "a1", 15_000, "2026-12-01"), AGORA);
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
        let primeira = despachar(&mut usado, &a, AGORA);
        let segunda = despachar(&mut usado, &a, AGORA);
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
        let r = despachar(&mut usado, &a, AGORA);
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
        let zero = despachar(&mut usado, &paguei(&p, "a1", 0, "2026-12-01"), AGORA);
        assert_eq!(zero.mensagem, "Informe um valor maior que zero");
        let futura = despachar(&mut usado, &paguei(&p, "a2", 100, "2026-12-02"), AGORA);
        assert_eq!(futura.mensagem, "A data não pode ser depois de hoje");
        assert!(!zero.ok && !futura.ok);
    }

    #[test]
    fn valor_maior_que_o_previsto_e_aceito() {
        let p = plano();
        let mut usado = p.clone();
        let r = despachar(&mut usado, &paguei(&p, "a1", 70_000, "2026-12-01"), AGORA);
        assert!(r.ok);
        assert_eq!(p.linha("oc1").unwrap().falta, 0);
    }

    #[test]
    fn desfazer_tira_um_pagamento_e_nao_paguei_de_conciliada_e_recusado() {
        let p = plano();
        let mut usado = p.clone();
        despachar(&mut usado, &paguei(&p, "a1", 15_000, "2026-12-01"), AGORA);
        let l = p.linha("oc1").unwrap();
        let desfazer = acao(
            "a2",
            "desfazer",
            &json!({"ocorrencia": "oc1", "revisao": l.revisao, "pagamento": l.pagamentos[0].id}),
        );
        let r = despachar(&mut usado, &desfazer, AGORA);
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
        let r = despachar(&mut usado, &nao, AGORA);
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
        assert!(!despachar(&mut usado, &sem_data, AGORA).ok);
        let sem_pagamento = acao(
            "a2",
            "desfazer",
            &json!({"ocorrencia": "oc1", "revisao": "x"}),
        );
        assert!(!despachar(&mut usado, &sem_pagamento, AGORA).ok);
        let fracao = acao(
            "a3",
            "paguei",
            &json!({"ocorrencia": "oc1", "revisao": "x", "valor": 10.5, "data": "2026-12-01"}),
        );
        assert!(!despachar(&mut usado, &fracao, AGORA).ok);
        let estranha = acao("a4", "apagar-tudo", &json!({}));
        let r = despachar(&mut usado, &estranha, AGORA);
        assert!(!r.ok);
        assert_eq!(p.efeitos(), 0);
    }

    #[test]
    fn plano_indisponivel_responde_ok_false_sem_vazar_nada() {
        let p = plano();
        p.definir_indisponivel(true);
        let mut usado = p.clone();
        let r = despachar(&mut usado, &paguei(&p, "a1", 100, "2026-12-01"), AGORA);
        assert!(!r.ok);
        assert!(r.mensagem.contains("tente de novo"));
    }

    #[test]
    fn mensagem_do_plano_sai_mascarada() {
        let r = Resposta::nao("Recusado para Fulano PIX 12345678901) fulano@exemplo.com");
        assert_eq!(r.mensagem, "Recusado para Fulano PIX •••) •••");
    }

    fn painel() -> PainelDaRita {
        PainelDaRita {
            perguntas: vec![PerguntaDoHub {
                id: "busca:o1-p1".into(),
                texto: "Qual DigitalOcean?".into(),
                ordem: "paguei a digitalocean".into(),
                opcoes: vec![
                    OpcaoDoHub {
                        id: "oc1".into(),
                        rotulo: "05/12 · R$ 120,00".into(),
                    },
                    OpcaoDoHub {
                        id: "oc2".into(),
                        rotulo: "10/12 · R$ 80,00".into(),
                    },
                ],
            }],
            propostas: vec![
                PropostaDoHub {
                    id: "prop_a".into(),
                    descricao: "Mudar o centro para LG".into(),
                    sugeridos: vec!["centro".into()],
                    precisa_revisar: false,
                    ordem: Some("paguei a digitalocean".into()),
                    exatas_da_ordem: None,
                    estado_atual: None,
                },
                PropostaDoHub {
                    id: "prop_b".into(),
                    descricao: "Conciliar".into(),
                    sugeridos: vec![],
                    precisa_revisar: true,
                    ordem: None,
                    exatas_da_ordem: None,
                    estado_atual: None,
                },
            ],
            rascunhos: vec![],
            aplicadas: vec![AplicadaDoHub {
                alteracao: "alt1".into(),
                descricao: "Pagamento informado".into(),
            }],
            ordens: vec![],
        }
    }

    fn com_painel() -> (PlanoFalso, PlanoFalso) {
        let p = plano();
        p.definir_painel(painel());
        let usado = p.clone();
        (p, usado)
    }

    #[test]
    fn a_ordem_enfileira_e_responde_na_hora_com_o_dia_do_envio_em_sao_paulo() {
        let p = plano();
        let mut usado = p.clone();
        let mut a = acao(
            "act-1",
            "ordem",
            &json!({"query": "  Paguei a diarista Josi ", "ocorrencia": "oc1"}),
        );
        // 2026-12-02T01:30:00Z = 01/12 22:30 em São Paulo: o dia do envio ainda é 01/12.
        a.criada_em_ms = Some(1_796_175_000_000);
        let r = despachar(&mut usado, &a, AGORA + 3 * 86_400_000);
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "Recebida. A resposta da Rita aparece em Propostas.".to_owned()
            }
        );
        let ordens = p.ordens();
        assert_eq!(ordens.len(), 1);
        assert_eq!(ordens[0].acao_id, "act-1");
        assert_eq!(ordens[0].texto, "Paguei a diarista Josi");
        assert_eq!(ordens[0].dia_do_envio, d("2026-12-01"));
        assert_eq!(ordens[0].ocorrencia.as_deref(), Some("oc1"));
        // A mesma ação outra vez: a mesma resposta, uma ordem só.
        assert_eq!(despachar(&mut usado, &a, AGORA), r);
        assert_eq!(p.ordens().len(), 1);
    }

    #[test]
    fn sem_created_at_o_dia_e_o_do_relogio_e_ordem_vazia_ou_plano_fora_recusam() {
        let p = plano();
        let mut usado = p.clone();
        let r = despachar(
            &mut usado,
            &acao("a1", "ordem", &json!({"query": "paguei"})),
            AGORA,
        );
        assert!(r.ok);
        assert_eq!(p.ordens()[0].dia_do_envio, d("2026-12-01"));
        assert_eq!(p.ordens()[0].ocorrencia, None);
        let vazia = despachar(
            &mut usado,
            &acao("a2", "ordem", &json!({"query": "   "})),
            AGORA,
        );
        assert!(!vazia.ok);
        let sem = despachar(&mut usado, &acao("a3", "ordem", &json!({})), AGORA);
        assert!(!sem.ok);
        p.definir_indisponivel(true);
        let fora = despachar(
            &mut usado,
            &acao("a4", "ordem", &json!({"query": "x"})),
            AGORA,
        );
        assert!(!fora.ok);
        assert_eq!(p.ordens().len(), 1);
    }

    #[test]
    fn escolher_enfileira_uma_resposta_e_a_segunda_escolha_da_mesma_pergunta_e_recusada() {
        let (p, mut usado) = com_painel();
        let a = acao(
            "e1",
            "escolher",
            &json!({"pergunta": "busca:o1-p1", "opcao": "oc1"}),
        );
        let r = despachar(&mut usado, &a, AGORA);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.mensagem, MENSAGEM_DA_ORDEM);
        assert_eq!(p.escolhas().len(), 1);
        assert_eq!(
            despachar(&mut usado, &a, AGORA),
            r,
            "mesmo id: mesma resposta"
        );
        let outra = acao(
            "e2",
            "escolher",
            &json!({"pergunta": "busca:o1-p1", "opcao": "oc2"}),
        );
        assert!(!despachar(&mut usado, &outra, AGORA).ok, "só aquele");
        assert_eq!(p.escolhas().len(), 1);
        let incompleta = acao("e3", "escolher", &json!({"pergunta": "x"}));
        assert!(!despachar(&mut usado, &incompleta, AGORA).ok);
    }

    #[test]
    fn aprovar_aplica_uma_vez_e_descartar_encerra() {
        let (p, mut usado) = com_painel();
        let a = acao("p1", "aprovar", &json!({"proposta": "prop_a"}));
        let r = despachar(&mut usado, &a, AGORA);
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "Proposta aprovada e aplicada".to_owned()
            }
        );
        let de_novo = despachar(&mut usado, &a, AGORA);
        assert_eq!(de_novo, r);
        assert_eq!(p.efeitos_da_rita(), 1, "um efeito só");
        assert!(p.painel().propostas.iter().all(|x| x.id != "prop_a"));

        let d1 = acao("p2", "descartar", &json!({"proposta": "prop_b"}));
        let r = despachar(&mut usado, &d1, AGORA);
        assert_eq!(r.mensagem, "Proposta descartada");
        assert!(r.ok);
        assert_eq!(p.efeitos_da_rita(), 2);
        let inexistente = acao("p3", "aprovar", &json!({"proposta": "prop_z"}));
        let r = despachar(&mut usado, &inexistente, AGORA);
        assert!(!r.ok);
        assert_eq!(r.mensagem, "Esta proposta não existe mais");
    }

    #[test]
    fn proposta_com_a_ocorrencia_mudada_nao_aplica_e_diz_que_precisa_revisar() {
        let (p, mut usado) = com_painel();
        let a = acao("p1", "aprovar", &json!({"proposta": "prop_b"}));
        let r = despachar(&mut usado, &a, AGORA);
        assert_eq!(
            r,
            Resposta {
                ok: false,
                mensagem: "A ocorrência mudou; a proposta precisa de nova revisão".to_owned()
            }
        );
        assert_eq!(p.efeitos_da_rita(), 0);
        assert!(p.painel().propostas.iter().any(|x| x.id == "prop_b"));
    }

    #[test]
    fn desfazer_da_rita_tira_a_alteracao_uma_vez() {
        let (p, mut usado) = com_painel();
        let a = acao("d1", "desfazer-rita", &json!({"alteracao": "alt1"}));
        let r = despachar(&mut usado, &a, AGORA);
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "Alteração desfeita".to_owned()
            }
        );
        assert_eq!(despachar(&mut usado, &a, AGORA), r);
        assert_eq!(p.efeitos_da_rita(), 1);
        let outra = acao("d2", "desfazer-rita", &json!({"alteracao": "alt1"}));
        assert!(!despachar(&mut usado, &outra, AGORA).ok);
        let sem = acao("d3", "desfazer-rita", &json!({}));
        assert!(!despachar(&mut usado, &sem, AGORA).ok);
    }

    #[test]
    fn as_acoes_da_rita_num_plano_sem_a_rita_dizem_que_nao_sabem() {
        let mut usado = plano();
        let r = super::despachar(
            &mut usado,
            None,
            &acao("a1", "ordem", &json!({"query": "x"})),
            AGORA,
        );
        assert!(!r.ok);
        assert_eq!(r.mensagem, "O computador ainda não sabe fazer isso");
    }

    fn marcados(p: &PlanoFalso, id: &str, itens: &[&str]) -> AcaoRecebida {
        let _ = p;
        let lista = itens.join(",");
        let mut a = acao(
            id,
            "paguei-marcados",
            &json!({"checklist": lista, "approve": lista, "reject": ""}),
        );
        a.tela = "ciclo-2026-11".to_owned();
        a
    }

    fn item_de(p: &PlanoFalso, ocorrencia: &str) -> String {
        let l = p.linha(ocorrencia).unwrap();
        crate::telas::id_do_item_marcavel(&l.id, &l.revisao)
    }

    #[test]
    fn paguei_marcados_acha_a_ocorrencia_pelo_prefixo_e_informa_o_que_falta() {
        let p = plano();
        let mut usado = p.clone();
        let item = item_de(&p, "oc1");
        let r = despachar(&mut usado, &marcados(&p, "m1", &[&item]), AGORA);
        assert_eq!(
            r,
            Resposta {
                ok: true,
                mensagem: "1 pagamento informado.".to_owned()
            }
        );
        let l = p.linha("oc1").unwrap();
        assert_eq!((l.informado, l.falta), (60_000, 0));
        assert_eq!(
            l.pagamentos[0].data,
            d("2026-12-01"),
            "ciclo corrente: hoje"
        );
        // O mesmo id de ação outra vez: um efeito só.
        assert_eq!(
            despachar(&mut usado, &marcados(&p, "m1", &[&item]), AGORA),
            r
        );
        assert_eq!(p.efeitos(), 1);
    }

    #[test]
    fn paguei_marcados_usa_o_dia_em_que_a_acao_foi_criada_no_celular() {
        let p = plano();
        let mut usado = p.clone();
        let item = item_de(&p, "oc1");
        // Criada em 19/12 (último dia do ciclo 2026-11), atendida em 22/12, depois da virada.
        let mut a = marcados(&p, "m5", &[&item]);
        a.criada_em_ms = Some(1_797_692_400_000);
        let r = despachar(&mut usado, &a, 1_797_944_400_000);
        assert!(r.ok, "{r:?}");
        let l = p.linha("oc1").unwrap();
        assert_eq!(
            l.pagamentos[0].data,
            d("2026-12-19"),
            "o dia do toque, não o do processamento"
        );
        // Criada "no futuro" (relógio do celular adiantado): vale agora.
        let q = plano();
        let mut usado2 = q.clone();
        let item2 = item_de(&q, "oc1");
        let mut b = marcados(&q, "m6", &[&item2]);
        b.criada_em_ms = Some(AGORA + 5 * 86_400_000);
        assert!(despachar(&mut usado2, &b, AGORA).ok);
        assert_eq!(q.linha("oc1").unwrap().pagamentos[0].data, d("2026-12-01"));
    }

    #[test]
    fn paguei_marcados_com_a_ocorrencia_mudada_ou_item_torto_nao_aplica() {
        let p = plano();
        let mut usado = p.clone();
        let item = item_de(&p, "oc1");
        p.conciliar("oc1", 60_000);
        let r = despachar(&mut usado, &marcados(&p, "m2", &[&item]), AGORA);
        assert_eq!(
            r,
            Resposta {
                ok: false,
                mensagem: "A ocorrência mudou; confira e envie de novo".to_owned()
            }
        );
        // Item que não é de nenhuma ocorrência, item curto e nada marcado.
        for itens in [&["00000000aaaaaa"][..], &["abc"][..], &[][..]] {
            let r = despachar(&mut usado, &marcados(&p, "m3", itens), AGORA);
            assert!(!r.ok, "{itens:?}");
        }
        // A Tela de onde veio não é um card de ciclo.
        let mut sem_ciclo = marcados(&p, "m4", &[&item]);
        sem_ciclo.tela = "ocorrencia-oc1".to_owned();
        assert!(!despachar(&mut usado, &sem_ciclo, AGORA).ok);
        assert_eq!(p.efeitos(), 0);
    }

    #[test]
    fn a_ordem_do_card_leva_o_ciclo_e_um_ciclo_torto_e_ignorado() {
        let p = plano();
        let mut usado = p.clone();
        let boa = acao(
            "o1",
            "ordem",
            &json!({"query": "paguei", "ciclo": "2026-10"}),
        );
        assert!(despachar(&mut usado, &boa, AGORA).ok);
        let torta = acao(
            "o2",
            "ordem",
            &json!({"query": "paguei", "ciclo": "10/2026"}),
        );
        assert!(despachar(&mut usado, &torta, AGORA).ok);
        let ordens = p.ordens();
        assert_eq!(
            ordens[0].ciclo.map(|c| c.nome()),
            Some("2026-10".to_owned())
        );
        assert!(ordens[1].ciclo.is_none());
    }
}
