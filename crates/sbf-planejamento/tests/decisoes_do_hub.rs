//! As perguntas dos vigias pelo Chico Hub (spec 19 §7). Dados fictícios.

use std::sync::{Arc, Mutex};

use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, DocumentoAchado, EscolhaNoHub,
    EstadoDoVigia, Faixa, Filtro, Fonte, FonteDeDocumentos, FonteDeMovimentos, Frequencia,
    JA_RESOLVIDO, MotivoDaRecusa, MovimentoDoExtrato, Natureza, NovoRecorrente, Ocorrencia,
    Periodo, Planejamento, PlanejamentoSqlite, Prazo, Procura, Quem, ResultadoDoHub, SemSaldos,
    Versao, Vigia, chave_do_achado_no_hub,
};

const HOJE: Data = Data {
    ano: 2026,
    mes: 11,
    dia: 16,
};

/// 2026-11-16 12:00 UTC.
const RELOGIO: i64 = 1_794_830_400;

fn comp(mes: u8) -> Competencia {
    Competencia { ano: 2026, mes }
}

fn dia(mes: u8, d: u8) -> Data {
    Data::nova(2026, mes, d).expect("data")
}

#[derive(Clone, Default)]
struct Extrato(Arc<Mutex<Vec<MovimentoDoExtrato>>>);

impl Extrato {
    fn por(&self, id: &str, data: Data, valor: i64) {
        self.0.lock().expect("trava").push(MovimentoDoExtrato {
            movimento: id.to_owned(),
            data,
            valor: Centavos(valor),
            conta_do_extrato: "BANCO EXEMPLO".to_owned(),
            descricao: "PIX ENVIADO PROVEDOR EXEMPLO".to_owned(),
            tipo: "debito".to_owned(),
            contraparte: None,
            contraparte_doc: None,
            cnpj_do_comerciante: None,
        });
    }
}

impl FonteDeMovimentos for Extrato {
    fn movimentos(&self, de: Data, ate: Data) -> Vec<MovimentoDoExtrato> {
        let todos = self.0.lock().expect("trava");
        todos
            .iter()
            .filter(|m| de <= m.data && m.data <= ate)
            .cloned()
            .collect()
    }
}

struct Documentos(Vec<DocumentoAchado>);

impl FonteDeDocumentos for Documentos {
    fn documentos(&self, _desde: Data) -> Vec<DocumentoAchado> {
        self.0.clone()
    }
}

fn comprovante(valor: i64) -> DocumentoAchado {
    DocumentoAchado {
        sha256: "a".repeat(64),
        nome: "comprovante.pdf".into(),
        tipo: "comprovante".into(),
        favorecido: Some("Provedor Exemplo".into()),
        doc: None,
        valor: Some(Centavos(valor)),
        data: Some(dia(11, 9)),
        vencimento: None,
        competencia: None,
        comprova_pagamento: true,
        canal_filtrado: true,
        chegou: Some(dia(11, 9)),
    }
}

fn servico(extrato: &Extrato) -> PlanejamentoSqlite {
    let mut s = PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
        .com_movimentos(Box::new(extrato.clone()))
        .com_relogio(|| RELOGIO);
    s.definir_inicio_do_acompanhamento(dia(11, 1))
        .expect("início");
    s
}

fn novo(nome: &str) -> NovoRecorrente {
    NovoRecorrente {
        nome: nome.into(),
        grupo: "Geral".into(),
        subgrupo: None,
        posicao: 1,
        natureza: Natureza::Saida,
        prazo: Prazo::SemFim,
        primeira_versao: Versao {
            id: String::new(),
            desde: comp(11),
            valor: Some(Centavos(10_000)),
            certeza: Certeza::Confirmado,
            fonte: Fonte::Usuario,
            frequencia: Frequencia::Mensal { dia: 10 },
            conta: None,
            centro: None,
            fornecedor: None,
            categoria: None,
            nota: None,
        },
    }
}

fn criar(s: &mut PlanejamentoSqlite, nome: &str) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: novo(nome),
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("criar")
    .alvo
}

fn vigiar(s: &mut PlanejamentoSqlite, recorrente: &str, procura: Procura) {
    s.aplicar(
        Alteracao::DefinirVigias {
            recorrente: recorrente.into(),
            desde: comp(11),
            vigias: Some(vec![Vigia {
                id: "v1".into(),
                estado: EstadoDoVigia::Ativo,
                procura,
                faixa: Some(Faixa {
                    de: Centavos(9_000),
                    ate: Centavos(11_000),
                }),
            }]),
        },
        Autor::Usuario,
    )
    .expect("vigiar");
}

fn do_banco() -> Procura {
    Procura::Banco {
        conta: None,
        quem: Quem {
            texto: Some("provedor exemplo".into()),
            ..Quem::default()
        },
    }
}

fn ocorrencia(s: &PlanejamentoSqlite, recorrente: &str) -> Ocorrencia {
    s.controle(&Periodo::MesCivil(comp(11)), Filtro::Todos, None, HOJE)
        .expect("controle")
        .linhas
        .into_iter()
        .find(|o| o.id.recorrente == recorrente)
        .expect("ocorrência")
}

fn com_empate(extrato: &Extrato) -> (PlanejamentoSqlite, String) {
    extrato.por("m1", dia(11, 8), -10_000);
    extrato.por("m2", dia(11, 9), -10_000);
    let mut s = servico(extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    (s, id)
}

fn escolher(movimento: &str) -> EscolhaNoHub {
    EscolhaNoHub::Escolher {
        achado: chave_do_achado_no_hub(movimento),
    }
}

#[test]
fn a_visao_leva_data_valor_e_favorecido_e_o_movimento_vira_chave_opaca() {
    let extrato = Extrato::default();
    let (s, _) = com_empate(&extrato);
    let p = s.perguntas_para_o_hub(HOJE).expect("perguntas");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].compromisso.as_deref(), Some("Internet Exemplo"));
    assert_eq!(p[0].procura.as_deref(), Some("provedor exemplo"));
    assert_eq!(p[0].previsto, Some(Centavos(10_000)));
    assert_eq!(p[0].achados.len(), 2);
    assert!(
        p[0].achados
            .iter()
            .all(|a| a.chave != "m1" && a.chave != "m2")
    );
    assert_eq!(p[0].achados[0].valor, Some(Centavos(10_000)));
}

#[test]
fn a_resposta_vale_uma_vez_e_se_desfaz_pelo_hub() {
    let extrato = Extrato::default();
    let (mut s, id) = com_empate(&extrato);
    let pergunta = s.perguntas_para_o_hub(HOJE).expect("perguntas")[0]
        .id
        .clone();

    let r = s
        .responder_do_hub("a1", &pergunta, &escolher("m2"), HOJE)
        .expect("responder");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    assert_eq!(ocorrencia(&s, &id).conciliado, Some(Centavos(10_000)));
    // O mesmo id de ação: já aplicada. Outro id, mesma pergunta: já resolvida.
    let r = s
        .responder_do_hub("a1", &pergunta, &escolher("m2"), HOJE)
        .expect("reenvio");
    assert!(matches!(r, ResultadoDoHub::JaAplicada { .. }), "{r:?}");
    let r = s
        .responder_do_hub("a2", &pergunta, &escolher("m1"), HOJE)
        .expect("outro toque");
    assert_eq!(
        r,
        ResultadoDoHub::JaAplicada {
            mensagem: JA_RESOLVIDO.to_owned()
        }
    );

    let feitas = s.respondidas_no_hub().expect("respondidas");
    assert_eq!(feitas.len(), 1);
    assert_eq!(feitas[0].pergunta, pergunta);
    assert!(feitas[0].resumo.starts_with("Internet Exemplo"));
    let r = s
        .desfazer_resposta_do_hub("d1", &feitas[0].alteracao)
        .expect("desfazer");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    assert_eq!(ocorrencia(&s, &id).conciliado, None);
    assert!(s.respondidas_no_hub().expect("respondidas").is_empty());
    let r = s
        .desfazer_resposta_do_hub("d2", &feitas[0].alteracao)
        .expect("de novo");
    assert!(matches!(r, ResultadoDoHub::JaAplicada { .. }), "{r:?}");
}

#[test]
fn o_hub_nao_desfaz_o_que_nao_respondeu() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato);
    let recibo = s
        .aplicar(
            Alteracao::CriarRecorrente {
                recorrente: novo("Internet Exemplo"),
                origem: None,
            },
            Autor::Usuario,
        )
        .expect("criar");
    assert_eq!(
        s.desfazer_resposta_do_hub("d1", &recibo.alteracao_id)
            .expect("desfazer"),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::AlteracaoNaoEncontrada
        }
    );
}

#[test]
fn documento_sem_dono_cria_compromisso_no_grupo_escolhido() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato).com_documentos(Box::new(Documentos(vec![comprovante(10_000)])));
    criar(&mut s, "Outro Exemplo");
    let p = s.perguntas_para_o_hub(HOJE).expect("perguntas");
    assert_eq!(p[0].grupos, ["Geral"]);
    assert_eq!(p[0].ligaveis.len(), 1);
    assert_eq!(p[0].achados[0].quem.as_deref(), Some("Provedor Exemplo"));
    let novo_unico = EscolhaNoHub::NovoUnico {
        nome: "Provedor Exemplo".into(),
        grupo: chave_do_achado_no_hub("Geral"),
    };
    let r = s
        .responder_do_hub("a1", &p[0].id, &novo_unico, HOJE)
        .expect("responder");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    assert!(s.perguntas_para_o_hub(HOJE).expect("perguntas").is_empty());
}

#[test]
fn achado_que_nao_e_da_pergunta_nao_grava() {
    let extrato = Extrato::default();
    let (mut s, id) = com_empate(&extrato);
    let pergunta = s.perguntas_para_o_hub(HOJE).expect("perguntas")[0]
        .id
        .clone();
    let r = s
        .responder_do_hub("a1", &pergunta, &escolher("m9"), HOJE)
        .expect("responder");
    assert!(
        matches!(r, ResultadoDoHub::RecusadaComMensagem { .. }),
        "{r:?}"
    );
    assert_eq!(ocorrencia(&s, &id).conciliado, None);
}
