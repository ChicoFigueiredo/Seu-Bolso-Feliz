//! O que o motor de ordens da Rita pede ao planejamento (spec 18, F2): compromisso avulso já
//! com o pagamento informado (D20), centro só desta ocorrência (R11) e Desfazer do vínculo de
//! documento (D4). Dados fictícios.

use sbf_planejamento::{
    Alteracao, AlvoDoDocumento, Autor, Banco, Centavos, Certeza, Competencia, Data, Escopo,
    EstadoDaOcorrencia, Filtro, Fonte, Frequencia, IdOcorrencia, MudancaDeVersao, Natureza,
    NovoRecorrente, OrigemDoPagamento, Periodo, Planejamento, PlanejamentoSqlite, Prazo, SemSaldos,
    TipoDeDocumento, Versao,
};

const HOJE: Data = Data {
    ano: 2026,
    mes: 11,
    dia: 25,
};

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

fn servico() -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
}

fn novo(nome: &str, frequencia: Frequencia, desde: Competencia) -> NovoRecorrente {
    NovoRecorrente {
        nome: nome.into(),
        grupo: "Lar".into(),
        subgrupo: None,
        posicao: 1,
        natureza: Natureza::Saida,
        prazo: Prazo::SemFim,
        primeira_versao: Versao {
            id: String::new(),
            desde,
            valor: Some(Centavos(10_000)),
            certeza: Certeza::Confirmado,
            fonte: Fonte::Ia,
            frequencia,
            conta: None,
            centro: Some("Casa".into()),
            fornecedor: None,
            categoria: None,
            nota: None,
        },
    }
}

fn mensal(s: &mut PlanejamentoSqlite, nome: &str) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: novo(nome, Frequencia::Mensal { dia: 28 }, comp(2026, 10)),
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("criar")
    .alvo
}

fn do_mes(s: &PlanejamentoSqlite, id: &str, c: Competencia) -> sbf_planejamento::Ocorrencia {
    s.proximas(id, c, 1, HOJE)
        .expect("proximas")
        .into_iter()
        .find(|o| o.id.competencia == c)
        .expect("ocorrência")
}

fn avulso(nome: &str, valor: i64, dia: Data) -> Alteracao {
    Alteracao::CriarComPagamento {
        recorrente: novo(
            nome,
            Frequencia::Unica { data: dia },
            Competencia::de_data(dia),
        ),
        valor: Centavos(valor),
        data: dia,
        ordem: Some("ordem-1".into()),
        origem: OrigemDoPagamento::Ordem,
    }
}

// ------------------------------------------------------------------ compromisso avulso

#[test]
fn avulso_cria_o_compromisso_e_o_pagamento_juntos() {
    let mut s = servico();
    let recibo = s
        .aplicar(avulso("Encanador", 20_000, HOJE), Autor::Rita)
        .expect("avulso");
    let o = do_mes(&s, &recibo.alvo, comp(2026, 11));
    assert_eq!(o.nome, "Encanador");
    assert_eq!(o.pago_informado, Some(Centavos(20_000)));
    let id = IdOcorrencia::de_texto(&o.id.to_string()).expect("id");
    let pagamentos = s.pagamentos_informados(&id).expect("pagamentos");
    assert_eq!(pagamentos.len(), 1);
    assert_eq!(pagamentos[0].ordem.as_deref(), Some("ordem-1"));
    assert_eq!(pagamentos[0].origem, OrigemDoPagamento::Ordem);
    assert_eq!(pagamentos[0].autor, Autor::Rita);
}

#[test]
fn avulso_exige_frequencia_unica_e_valor_positivo() {
    let mut s = servico();
    let mut mensal_ = avulso("Encanador", 20_000, HOJE);
    if let Alteracao::CriarComPagamento { recorrente, .. } = &mut mensal_ {
        recorrente.primeira_versao.frequencia = Frequencia::Mensal { dia: 3 };
    }
    assert!(s.aplicar(mensal_, Autor::Rita).is_err());
    assert!(
        s.aplicar(avulso("Encanador", 0, HOJE), Autor::Rita)
            .is_err()
    );
    assert!(
        s.recorrentes(false).expect("lista").is_empty(),
        "nada gravou"
    );
}

#[test]
fn desfazer_o_avulso_tira_o_compromisso() {
    let mut s = servico();
    let recibo = s
        .aplicar(avulso("Encanador", 20_000, HOJE), Autor::Rita)
        .expect("avulso");
    s.desfazer(&recibo.alteracao_id, Autor::Usuario)
        .expect("desfazer");
    assert!(s.recorrentes(false).expect("lista").is_empty());
}

#[test]
fn proposta_de_avulso_aprovada_cria_os_dois_e_simular_nao_grava() {
    let mut s = servico();
    let alt = avulso("Encanador", 20_000, HOJE);
    let simulacao = s.simular(&alt, HOJE).expect("simular");
    assert!(!simulacao.meses_afetados.is_empty());
    assert!(
        s.recorrentes(false).expect("lista").is_empty(),
        "simular não grava"
    );
    let proposta = s
        .propor(alt, "rita", "rita:ordem-1:avulso")
        .expect("propor");
    assert!(
        s.recorrentes(false).expect("lista").is_empty(),
        "proposta não grava"
    );
    s.confirmar_proposta(&proposta.id).expect("aprovar");
    let r = s.recorrentes(false).expect("lista");
    assert_eq!(r.len(), 1);
    let o = do_mes(&s, &r[0].id, comp(2026, 11));
    assert_eq!(o.pago_informado, Some(Centavos(20_000)));
}

// ------------------------------------------------------------------ centro só da ocorrência

#[test]
fn centro_so_desta_ocorrencia_nao_muda_as_outras() {
    let mut s = servico();
    let id = mensal(&mut s, "DigitalOcean");
    let recibo = s
        .aplicar(
            Alteracao::Editar {
                recorrente: id.clone(),
                escopo: Escopo::SoEsteMes(comp(2026, 11)),
                mudanca: MudancaDeVersao {
                    centro: Some(Some("LG".into())),
                    ..MudancaDeVersao::default()
                },
                versao_base: 1,
            },
            Autor::Rita,
        )
        .expect("centro só deste mês");
    assert_eq!(
        do_mes(&s, &id, comp(2026, 11)).centro.as_deref(),
        Some("LG")
    );
    assert_eq!(
        do_mes(&s, &id, comp(2026, 12)).centro.as_deref(),
        Some("Casa")
    );
    s.desfazer(&recibo.alteracao_id, Autor::Usuario)
        .expect("desfazer");
    assert_eq!(
        do_mes(&s, &id, comp(2026, 11)).centro.as_deref(),
        Some("Casa")
    );
}

#[test]
fn outro_campo_so_deste_mes_continua_recusado() {
    let mut s = servico();
    let id = mensal(&mut s, "DigitalOcean");
    let r = s.aplicar(
        Alteracao::Editar {
            recorrente: id,
            escopo: Escopo::SoEsteMes(comp(2026, 11)),
            mudanca: MudancaDeVersao {
                conta: Some(Some("x".into())),
                ..MudancaDeVersao::default()
            },
            versao_base: 1,
        },
        Autor::Rita,
    );
    assert!(r.is_err());
}

// ------------------------------------------------------------------ vínculo com Desfazer

#[test]
fn vincular_documento_tem_desfazer() {
    let mut s = servico();
    let id = mensal(&mut s, "DigitalOcean");
    let ocorrencia = do_mes(&s, &id, comp(2026, 11)).id;
    let alvo = AlvoDoDocumento::Ocorrencia {
        id: ocorrencia.clone(),
    };
    let recibo = s
        .aplicar(
            Alteracao::VincularDocumento {
                alvo: alvo.clone(),
                sha256: "ab".repeat(32),
                tipo_documento: TipoDeDocumento::Comprovante,
                nome: "Comprovante".into(),
                data: Some(HOJE),
            },
            Autor::Rita,
        )
        .expect("vincular");
    assert_eq!(s.documentos(&alvo).expect("docs").len(), 1);
    s.desfazer(&recibo.alteracao_id, Autor::Usuario)
        .expect("desfazer o vínculo");
    assert!(s.documentos(&alvo).expect("docs").is_empty());
    let _ = (
        Periodo::MesCivil(comp(2026, 11)),
        Filtro::Todos,
        EstadoDaOcorrencia::Prevista,
    );
}
