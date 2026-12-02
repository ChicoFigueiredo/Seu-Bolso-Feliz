//! A visão de UM ciclo para o card do Hub, os limites dos ciclos e o "Paguei os marcados"
//! (cards por ciclo, revisão de 2026-12-02 da spec 18). Dados fictícios.

use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Ciclo, Competencia, Conciliacao, Data, DiaDeCorte,
    EstadoDaOcorrencia, Fonte, Frequencia, IdOcorrencia, MotivoDaRecusa, Natureza, NovoRecorrente,
    OrigemDoPagamento, Planejamento, PlanejamentoSqlite, Prazo, ResultadoDoHub, SemSaldos, Versao,
};

const HOJE: Data = Data {
    ano: 2026,
    mes: 11,
    dia: 16,
};

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

fn data(ano: i32, mes: u8, dia: u8) -> Data {
    Data::nova(ano, mes, dia).expect("data")
}

fn servico() -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
}

fn ciclo(nome: &str) -> Ciclo {
    Ciclo::do_nome(nome, DiaDeCorte::PADRAO).expect("ciclo")
}

#[allow(clippy::too_many_arguments)]
fn criar(
    s: &mut PlanejamentoSqlite,
    nome: &str,
    grupo: &str,
    subgrupo: Option<&str>,
    posicao: i64,
    natureza: Natureza,
    valor: i64,
    dia: u8,
) -> String {
    criar_desde(
        s,
        nome,
        grupo,
        subgrupo,
        posicao,
        natureza,
        valor,
        dia,
        comp(2026, 10),
    )
}

#[allow(clippy::too_many_arguments)]
fn criar_desde(
    s: &mut PlanejamentoSqlite,
    nome: &str,
    grupo: &str,
    subgrupo: Option<&str>,
    posicao: i64,
    natureza: Natureza,
    valor: i64,
    dia: u8,
    desde: Competencia,
) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: NovoRecorrente {
                nome: nome.into(),
                grupo: grupo.into(),
                subgrupo: subgrupo.map(Into::into),
                posicao,
                natureza,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde,
                    valor: Some(Centavos(valor)),
                    certeza: Certeza::Confirmado,
                    fonte: Fonte::Usuario,
                    frequencia: Frequencia::Mensal { dia },
                    conta: None,
                    centro: Some("Casa".into()),
                    fornecedor: None,
                    categoria: None,
                    nota: None,
                },
            },
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("criar")
    .alvo
}

fn id(recorrente: &str, c: Competencia) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: recorrente.into(),
        competencia: c,
        parcela: None,
    }
}

fn visao(s: &PlanejamentoSqlite, nome: &str) -> sbf_planejamento::VisaoDoCicloDoPlano {
    s.visao_do_ciclo(ciclo(nome), HOJE).expect("visão")
}

fn nomes(v: &[sbf_planejamento::OcorrenciaDoHub]) -> Vec<&str> {
    v.iter().map(|o| o.nome.as_str()).collect()
}

#[test]
fn o_ciclo_traz_so_as_ocorrencias_dele_na_ordem_da_janela_e_sem_atrasadas_de_antes() {
    let mut s = servico();
    criar(
        &mut s,
        "Diarista",
        "Essencial",
        None,
        2,
        Natureza::Saida,
        60_000,
        5,
    );
    criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        100_000,
        10,
    );
    criar(
        &mut s,
        "Streaming",
        "Lar",
        Some("Telas"),
        1,
        Natureza::Saida,
        4_000,
        8,
    );
    criar(&mut s, "Luz", "Lar", None, 2, Natureza::Saida, 20_000, 12);

    let atual = visao(&s, "2026-10");
    assert_eq!(atual.ciclo, ciclo("2026-10"));
    // Grupo pela posição; dentro dele, subgrupo pela menor posição e linha pela posição.
    assert_eq!(
        nomes(&atual.saidas),
        vec!["Aluguel", "Diarista", "Streaming", "Luz"]
    );
    let streaming = &atual.saidas[2];
    assert_eq!(streaming.subgrupo.as_deref(), Some("Telas"));
    assert_eq!(streaming.grupo, "Lar");
    assert_eq!(streaming.posicao, 1);
    assert_eq!(streaming.natureza, Natureza::Saida);
    // Tudo vence entre 20/10 e 19/11.
    assert!(
        atual
            .saidas
            .iter()
            .all(|o| ciclo("2026-10").contem(o.vencimento))
    );

    // As de outubro (05/10 e as demais) moram no ciclo 2026-09, que não é o de hoje: o card dele
    // mostra o que é dele, e o atual não repete atrasada de antes.
    let antes = visao(&s, "2026-09");
    assert!(nomes(&antes.saidas).contains(&"Diarista"));
    assert!(
        antes
            .saidas
            .iter()
            .all(|o| o.vencimento.mes == 10 || o.vencimento.mes == 9)
    );
    assert_eq!(
        atual.saidas.iter().filter(|o| o.nome == "Diarista").count(),
        1,
        "a Diarista atrasada de outubro não entra no ciclo de novembro"
    );
}

#[test]
fn entradas_e_outras_naturezas_ficam_a_parte_das_saidas() {
    let mut s = servico();
    criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        100_000,
        10,
    );
    let salario = criar(
        &mut s,
        "Salário",
        "Renda",
        None,
        1,
        Natureza::Entrada,
        500_000,
        25,
    );
    criar(
        &mut s,
        "Reembolso",
        "Renda",
        None,
        2,
        Natureza::Entrada,
        30_000,
        28,
    );
    criar(
        &mut s,
        "INSS",
        "Renda",
        None,
        3,
        Natureza::DescontoEmFolha,
        50_000,
        25,
    );

    // Ciclo 2026-10 (20/10 a 19/11): o salário e o reembolso de outubro (25/10 e 28/10).
    let v = visao(&s, "2026-10");
    assert_eq!(nomes(&v.saidas), vec!["Aluguel"]);
    assert_eq!(nomes(&v.outras), vec!["INSS"]);
    assert_eq!(v.outras[0].natureza, Natureza::DescontoEmFolha);
    assert_eq!(v.entradas.salario_previsto, Centavos(500_000));
    assert_eq!(v.entradas.outras_previsto, Centavos(30_000));
    assert_eq!(v.entradas.salario_recebido, Centavos(0));
    assert_eq!(v.entradas.outras_recebido, Centavos(0));

    // O salário recebido (pago informado) soma ao recebido, separado do resto.
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id(&salario, comp(2026, 10)),
            valor: Centavos(500_000),
            data: data(2026, 11, 16),
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("recebi");
    let v = visao(&s, "2026-10");
    assert_eq!(v.entradas.salario_recebido, Centavos(500_000));
    assert_eq!(v.entradas.outras_recebido, Centavos(0));
}

#[test]
fn os_limites_vao_da_primeira_competencia_ou_do_inicio_ao_horizonte() {
    let mut s = servico();
    criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        100_000,
        10,
    );
    // Sem início do acompanhamento: a primeira competência de algum compromisso (outubro, o
    // dia 1 cai no ciclo que começou em 20/09).
    let l = s.limites_dos_ciclos(HOJE).expect("limites");
    assert_eq!(l.primeiro, ciclo("2026-09"));
    // 360 meses a partir de novembro/2026: o último é o ciclo de outubro de 2056.
    assert_eq!(l.ultimo, ciclo("2056-10"));

    // Um início posterior à primeira competência não encolhe a janela: o passado continua lá.
    s.definir_inicio_do_acompanhamento(data(2026, 10, 20))
        .expect("início");
    let l = s.limites_dos_ciclos(HOJE).expect("limites");
    assert_eq!(l.primeiro, ciclo("2026-09"));
}

#[test]
fn o_inicio_recente_nao_tira_os_ciclos_anteriores_e_neles_nada_esta_atrasado() {
    let mut s = servico();
    // Compromisso desde janeiro: o dia 1 de janeiro cai no ciclo 2025-12 (começou em 20/12).
    criar_desde(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        100_000,
        10,
        comp(2026, 1),
    );
    // O início do acompanhamento está no ciclo corrente (2026-10: 20/10 a 19/11).
    s.definir_inicio_do_acompanhamento(data(2026, 11, 1))
        .expect("início");

    let l = s.limites_dos_ciclos(HOJE).expect("limites");
    assert_eq!(l.primeiro, ciclo("2025-12"));
    assert!(l.primeiro < Ciclo::da_data(HOJE, DiaDeCorte::PADRAO));

    // O card de um ciclo anterior ao início mostra o que vence nele (10/03 está no ciclo
    // 2026-02, que vai de 20/02 a 19/03) e nada vira atrasada; a falta é a do previsto.
    let v = visao(&s, "2026-02");
    assert_eq!(nomes(&v.saidas), vec!["Aluguel"]);
    let o = &v.saidas[0];
    assert!(ciclo("2026-02").contem(o.vencimento));
    assert_eq!(
        o.estado,
        EstadoDaOcorrencia::Prevista,
        "antes do início do acompanhamento nada atrasa"
    );
    assert_eq!(o.falta, Centavos(100_000));
}

fn marcada(s: &PlanejamentoSqlite, nome: &str, rec: &str, c: Competencia) -> (String, String) {
    let o = s
        .visao_do_ciclo(ciclo(nome), HOJE)
        .expect("visão")
        .saidas
        .into_iter()
        .find(|o| o.id == id(rec, c).to_string())
        .expect("ocorrência no ciclo");
    (id(rec, c).to_string(), o.revisao)
}

#[test]
fn paguei_marcados_num_ciclo_passado_usa_o_vencimento_e_no_corrente_usa_hoje() {
    let mut s = servico();
    let diarista = criar(
        &mut s,
        "Diarista",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        60_000,
        5,
    );
    let aluguel = criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        2,
        Natureza::Saida,
        100_000,
        10,
    );

    // Ciclo passado (2026-09: 20/09 a 19/10): a Diarista de 05/10 e o Aluguel de 10/10.
    let marcadas = vec![
        marcada(&s, "2026-09", &diarista, comp(2026, 10)),
        marcada(&s, "2026-09", &aluguel, comp(2026, 10)),
    ];
    let r = s
        .informar_marcados_do_hub("acao-1", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("aplicar");
    assert!(
        matches!(&r, ResultadoDoHub::Aplicada { mensagem, .. } if mensagem == "2 pagamentos informados."),
        "{r:?}"
    );
    let v = visao(&s, "2026-09");
    let d = v.saidas.iter().find(|o| o.nome == "Diarista").expect("d");
    assert_eq!(d.falta, Centavos(0));
    assert_eq!(d.pagamentos.len(), 1);
    assert_eq!(d.pagamentos[0].valor, Centavos(60_000));
    assert_eq!(
        d.pagamentos[0].data,
        data(2026, 10, 5),
        "a data é o vencimento"
    );
    let a = v.saidas.iter().find(|o| o.nome == "Aluguel").expect("a");
    assert_eq!(a.pagamentos[0].data, data(2026, 10, 10));

    // O mesmo id de ação: um efeito só.
    let de_novo = s
        .informar_marcados_do_hub("acao-1", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("de novo");
    assert!(matches!(de_novo, ResultadoDoHub::JaAplicada { .. }));
    let v = visao(&s, "2026-09");
    assert_eq!(
        v.saidas.iter().map(|o| o.pagamentos.len()).sum::<usize>(),
        2,
        "nada foi somado outra vez"
    );

    // Ciclo corrente (2026-10: 20/10 a 19/11): a data é hoje, mesmo que o vencimento seja antes.
    let marcadas = vec![marcada(&s, "2026-10", &diarista, comp(2026, 11))];
    s.informar_marcados_do_hub("acao-2", ciclo("2026-10"), &marcadas, Autor::Hub, HOJE)
        .expect("corrente");
    let v = visao(&s, "2026-10");
    let d = v.saidas.iter().find(|o| o.nome == "Diarista").expect("d");
    assert_eq!(d.pagamentos[0].data, HOJE);
    assert!(d.pagamentos[0].data <= HOJE, "nunca futura");
}

#[test]
fn paguei_marcados_deixa_de_fora_o_que_mudou_e_diz_quantas() {
    let mut s = servico();
    let diarista = criar(
        &mut s,
        "Diarista",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        60_000,
        5,
    );
    let aluguel = criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        2,
        Natureza::Saida,
        100_000,
        10,
    );
    let marcadas = vec![
        marcada(&s, "2026-09", &diarista, comp(2026, 10)),
        marcada(&s, "2026-09", &aluguel, comp(2026, 10)),
    ];
    // O Aluguel mudou depois de a Tela ser publicada (alguém pagou parte).
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id(&aluguel, comp(2026, 10)),
            valor: Centavos(10_000),
            data: data(2026, 10, 10),
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("mudou");
    let r = s
        .informar_marcados_do_hub("acao-9", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("aplicar");
    match r {
        ResultadoDoHub::Aplicada { mensagem, .. } => {
            assert_eq!(
                mensagem,
                "1 pagamento informado. 1 mudou e ficou de fora: confira e marque de novo."
            );
        }
        outro => panic!("{outro:?}"),
    }
    let v = visao(&s, "2026-09");
    let a = v.saidas.iter().find(|o| o.nome == "Aluguel").expect("a");
    assert_eq!(a.pagamentos.len(), 1, "só o pagamento que já existia");
    assert_eq!(a.falta, Centavos(90_000));
}

#[test]
fn paguei_marcados_sem_nada_a_aplicar_recusa_e_nao_guarda_o_id() {
    let mut s = servico();
    let diarista = criar(
        &mut s,
        "Diarista",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        60_000,
        5,
    );
    let marcadas = vec![(
        id(&diarista, comp(2026, 10)).to_string(),
        "velha".to_owned(),
    )];
    let r = s
        .informar_marcados_do_hub("acao-x", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("recusa");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaMudou
        }
    );
    // Recusar não guarda o id: com a revisão certa, o mesmo id aplica.
    let marcadas = vec![marcada(&s, "2026-09", &diarista, comp(2026, 10))];
    let r = s
        .informar_marcados_do_hub("acao-x", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("aplica");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
}

#[test]
fn paguei_marcados_leva_o_informado_ate_o_previsto_mesmo_com_conciliado_parcial() {
    let mut s = servico();
    let aluguel = criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        100_000,
        10,
    );
    // O banco já casou 30% do previsto; nada foi informado.
    s.aplicar(
        Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: id(&aluguel, comp(2026, 10)),
                movimento: "pluggy:txn_a".into(),
                valor: Centavos(30_000),
                data: data(2026, 10, 10),
                confirmada: true,
            },
        },
        Autor::Usuario,
    )
    .expect("conciliar");
    let marcadas = vec![marcada(&s, "2026-09", &aluguel, comp(2026, 10))];
    s.informar_marcados_do_hub("acao-1", ciclo("2026-09"), &marcadas, Autor::Hub, HOJE)
        .expect("aplicar");
    let v = visao(&s, "2026-09");
    let a = v.saidas.iter().find(|o| o.nome == "Aluguel").expect("a");
    assert_eq!(
        a.pagamentos[0].valor,
        Centavos(100_000),
        "previsto − informado"
    );
    assert_eq!(a.informado, Centavos(100_000));
    assert_eq!(a.falta, Centavos(0));
    // Marcar de novo (a revisão da Tela mudou, e mesmo com a antiga) não grava nada.
    let nova = vec![marcada(&s, "2026-09", &aluguel, comp(2026, 10))];
    for (acao, m) in [("acao-2", &marcadas), ("acao-3", &nova)] {
        let r = s
            .informar_marcados_do_hub(acao, ciclo("2026-09"), m, Autor::Hub, HOJE)
            .expect("de novo");
        assert_eq!(
            r,
            ResultadoDoHub::Recusada {
                motivo: MotivoDaRecusa::OcorrenciaMudou
            }
        );
    }
    let v = visao(&s, "2026-09");
    let a = v.saidas.iter().find(|o| o.nome == "Aluguel").expect("a");
    assert_eq!(a.pagamentos.len(), 1, "nada foi pago a mais");
}

#[test]
fn a_entrada_de_nome_salarial_conta_como_salario() {
    let mut s = servico();
    criar(
        &mut s,
        "Abono salarial",
        "Renda",
        None,
        1,
        Natureza::Entrada,
        200_000,
        25,
    );
    criar(
        &mut s,
        "Reembolso",
        "Renda",
        None,
        2,
        Natureza::Entrada,
        30_000,
        28,
    );
    let v = visao(&s, "2026-10");
    assert_eq!(v.entradas.salario_previsto, Centavos(200_000));
    assert_eq!(v.entradas.outras_previsto, Centavos(30_000));
}

fn com_mensagem(r: &ResultadoDoHub, esperada: &str) {
    assert_eq!(
        r,
        &ResultadoDoHub::RecusadaComMensagem {
            motivo: MotivoDaRecusa::NaoAplicavel,
            mensagem: esperada.to_owned()
        }
    );
}

fn pausar(s: &mut PlanejamentoSqlite, rec: &str, desde: Competencia, ate: Option<Competencia>) {
    let base = s
        .recorrente(rec)
        .expect("ler")
        .expect("existe")
        .versao_do_registro;
    s.aplicar(
        Alteracao::Pausar {
            recorrente: rec.into(),
            desde,
            ate,
            motivo: "agora quem paga é a esposa".into(),
            versao_base: base,
        },
        Autor::Usuario,
    )
    .expect("pausar");
}

#[test]
fn a_pausada_do_ciclo_vem_separada_com_o_previsto_a_pagar_zero_e_o_motivo() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    criar(
        &mut s,
        "Aluguel",
        "Essencial",
        None,
        2,
        Natureza::Saida,
        100_000,
        10,
    );
    pausar(&mut s, &psi, comp(2026, 11), None);

    let v = visao(&s, "2026-10");
    assert_eq!(nomes(&v.saidas), ["Aluguel"], "a pausada não é saída");
    assert_eq!(v.pausadas.len(), 1);
    let p = &v.pausadas[0];
    assert_eq!(p.ocorrencia.nome, "Psicóloga");
    assert_eq!(p.ocorrencia.estado, EstadoDaOcorrencia::SuprimidaPorPausa);
    assert_eq!(
        p.ocorrencia.previsto,
        Some(Centavos(40_000)),
        "fica o previsto"
    );
    assert_eq!(p.ocorrencia.falta, Centavos(0), "a pagar zero");
    assert_eq!(p.desde, comp(2026, 11));
    assert_eq!(p.ate, None);
    assert_eq!(p.motivo, "agora quem paga é a esposa");

    // O ciclo anterior à pausa não traz pausada, e a saída dele segue como era.
    assert!(visao(&s, "2026-09").pausadas.is_empty());
    assert_eq!(
        nomes(&visao(&s, "2026-09").saidas),
        ["Psicóloga", "Aluguel"]
    );
}

#[test]
fn pausa_com_fim_so_suprime_o_intervalo_e_a_retomada_devolve_a_saida() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    pausar(&mut s, &psi, comp(2026, 11), Some(comp(2027, 1)));
    let v = visao(&s, "2026-10");
    assert_eq!(v.pausadas.len(), 1);
    assert_eq!(v.pausadas[0].ate, Some(comp(2027, 1)));
    // Janeiro já não é pausa.
    assert!(
        visao(&s, "2026-12")
            .pausadas
            .iter()
            .all(|p| p.ocorrencia.id.ends_with("2026-12"))
    );
    assert_eq!(nomes(&visao(&s, "2026-12").saidas), ["Psicóloga"]);

    let base = s.recorrente(&psi).unwrap().unwrap().versao_do_registro;
    s.aplicar(
        Alteracao::Retomar {
            recorrente: psi.clone(),
            desde: comp(2026, 12),
            versao_base: base,
        },
        Autor::Usuario,
    )
    .expect("retomar");
    assert_eq!(nomes(&visao(&s, "2026-11").saidas), ["Psicóloga"]);
    assert_eq!(
        visao(&s, "2026-10").pausadas.len(),
        1,
        "novembro segue pausado"
    );
}

#[test]
fn pausada_com_pagamento_continua_como_saida_paga_e_cancelada_fica_fora() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    let cancelada = criar(
        &mut s,
        "Revista",
        "Essencial",
        None,
        2,
        Natureza::Saida,
        3_000,
        6,
    );
    pausar(&mut s, &psi, comp(2026, 11), None);
    let base = s
        .recorrente(&cancelada)
        .unwrap()
        .unwrap()
        .versao_do_registro;
    s.aplicar(
        Alteracao::Cancelar {
            recorrente: cancelada,
            desde: comp(2026, 11),
            motivo: "não quero mais".into(),
            comprovado: false,
            versao_base: base,
        },
        Autor::Usuario,
    )
    .expect("cancelar");
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id(&psi, comp(2026, 11)),
            valor: Centavos(40_000),
            data: data(2026, 11, 5),
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("pagar");
    let v = visao(&s, "2026-10");
    assert!(
        v.pausadas.is_empty(),
        "paga, ela continua onde aparece hoje: {:?}",
        v.pausadas
    );
    assert_eq!(nomes(&v.saidas), ["Psicóloga"]);
    assert_eq!(v.saidas[0].falta, Centavos(0));
}

#[test]
fn so_saida_entra_nas_pausadas() {
    let mut s = servico();
    let renda = criar(
        &mut s,
        "Aluguel recebido",
        "Renda",
        None,
        1,
        Natureza::Entrada,
        200_000,
        8,
    );
    pausar(&mut s, &renda, comp(2026, 11), None);
    assert!(visao(&s, "2026-10").pausadas.is_empty());
}

#[test]
fn pagar_uma_pausada_pelo_hub_vale_e_a_tira_das_pausadas() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    pausar(&mut s, &psi, comp(2026, 11), None);
    let antes = visao(&s, "2026-10");
    let o = &antes.pausadas[0].ocorrencia;
    let ocorrencia = IdOcorrencia::de_texto(&o.id).expect("id");
    let r = s
        .informar_pagamento_do_hub(
            "acao-1",
            &ocorrencia,
            &o.revisao,
            Centavos(40_000),
            data(2026, 11, 5),
            Autor::Hub,
            None,
            None,
            OrigemDoPagamento::Manual,
            HOJE,
        )
        .expect("pagar");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    let depois = visao(&s, "2026-10");
    assert!(depois.pausadas.is_empty());
    assert_eq!(nomes(&depois.saidas), ["Psicóloga"]);
    assert_eq!(depois.saidas[0].falta, Centavos(0));
}

// ------------------------------------------------------------------ pausar e retomar pelo Hub

fn ocorrencia_de(
    s: &PlanejamentoSqlite,
    ciclo_nome: &str,
    rec: &str,
    c: Competencia,
) -> (IdOcorrencia, String) {
    let v = visao(s, ciclo_nome);
    let alvo = id(rec, c).to_string();
    let o = v
        .saidas
        .iter()
        .chain(v.pausadas.iter().map(|p| &p.ocorrencia))
        .find(|o| o.id == alvo)
        .expect("a ocorrência está no ciclo");
    (id(rec, c), o.revisao.clone())
}

#[test]
fn pausar_pelo_hub_pausa_dali_em_diante_com_autor_hub_e_o_mesmo_id_nao_repete() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    let r = s
        .pausar_do_hub(
            "acao-1",
            &oc,
            &rev,
            "agora quem paga é ela",
            Autor::Hub,
            HOJE,
        )
        .expect("pausar");
    assert_eq!(
        r,
        ResultadoDoHub::Aplicada {
            mensagem: "Pausado a partir de 11/2026.".into(),
            pagamento_id: None
        }
    );
    let pausa = &s.recorrente(&psi).unwrap().unwrap().pausas[0];
    assert_eq!((pausa.desde, pausa.ate), (comp(2026, 11), None));
    assert_eq!(pausa.motivo, "agora quem paga é ela");
    assert!(
        s.historico(Some(&psi), 10)
            .unwrap()
            .iter()
            .any(|e| e.autor == Autor::Hub)
    );
    // Pausa dali em diante: o ciclo seguinte também está pausado.
    assert_eq!(visao(&s, "2026-10").pausadas.len(), 1);
    assert!(!visao(&s, "2026-11").pausadas.is_empty());
    let antes = s.historico(None, 100).unwrap().len();
    // O mesmo id: um efeito só.
    let de_novo = s
        .pausar_do_hub("acao-1", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("de novo");
    assert!(
        matches!(de_novo, ResultadoDoHub::JaAplicada { .. }),
        "{de_novo:?}"
    );
    // Outro id sobre a ocorrência que já mudou: recusa pela revisão, sem gravar.
    let velha = s
        .pausar_do_hub("acao-2", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("velha");
    assert_eq!(
        velha,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaMudou
        }
    );
    assert_eq!(s.historico(None, 100).unwrap().len(), antes);
}

#[test]
fn pausar_pelo_hub_sem_motivo_usa_o_padrao_e_ocorrencia_inexistente_ou_suprimida_e_recusada() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    let r = s
        .pausar_do_hub("acao-1", &oc, &rev, "   ", Autor::Hub, HOJE)
        .expect("pausar");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }));
    assert_eq!(
        s.recorrente(&psi).unwrap().unwrap().pausas[0].motivo,
        "pausado pelo celular"
    );
    // Já pausada: pausar de novo (revisão nova) é recusado, e nada se grava.
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    let r = s
        .pausar_do_hub("acao-2", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("de novo");
    com_mensagem(&r, "Esta ocorrência já está pausada.");
    // Não existe.
    let fantasma = id("rec_que_nao_existe", comp(2026, 11));
    let r = s
        .pausar_do_hub("acao-3", &fantasma, "x", "x", Autor::Hub, HOJE)
        .expect("fantasma");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaNaoEncontrada
        }
    );
}

#[test]
fn retomar_pelo_hub_volta_a_partir_do_mes_e_so_vale_para_pausada() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    pausar(&mut s, &psi, comp(2026, 11), None);
    // Retomar a de dezembro (ciclo 2026-11): novembro segue pausado, dezembro em diante volta.
    let (oc, rev) = ocorrencia_de(&s, "2026-11", &psi, comp(2026, 12));
    let r = s
        .retomar_do_hub("acao-1", &oc, &rev, Autor::Hub, HOJE)
        .expect("retomar");
    assert_eq!(
        r,
        ResultadoDoHub::Aplicada {
            mensagem: "Retomado a partir de 12/2026.".into(),
            pagamento_id: None
        }
    );
    assert_eq!(
        visao(&s, "2026-10").pausadas.len(),
        1,
        "novembro segue pausado"
    );
    assert!(visao(&s, "2026-11").pausadas.is_empty());
    assert_eq!(nomes(&visao(&s, "2026-11").saidas), ["Psicóloga"]);
    let de_novo = s
        .retomar_do_hub("acao-1", &oc, &rev, Autor::Hub, HOJE)
        .expect("de novo");
    assert!(matches!(de_novo, ResultadoDoHub::JaAplicada { .. }));
    // Uma ocorrência que não está pausada não se retoma; revisão velha também é recusada.
    let (oc2, rev2) = ocorrencia_de(&s, "2026-11", &psi, comp(2026, 12));
    let r = s
        .retomar_do_hub("acao-2", &oc2, &rev2, Autor::Hub, HOJE)
        .expect("não pausada");
    com_mensagem(&r, "Esta ocorrência não está pausada.");
    let r = s
        .retomar_do_hub("acao-3", &oc, "revisao-velha", Autor::Hub, HOJE)
        .expect("velha");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaMudou
        }
    );
    // Retomar a ocorrência do mês em que a pausa começa não vale (a pausa tem de começar antes).
    let (oc3, rev3) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    let r = s
        .retomar_do_hub("acao-4", &oc3, &rev3, Autor::Hub, HOJE)
        .expect("início");
    com_mensagem(&r, "A pausa começa neste mês: use Desfazer a pausa.");
}

// ------------------------------------------------------------------ revisão independente

#[test]
fn desfazer_a_pausa_pelo_hub_remove_a_pausa_do_mes_com_historico_e_idempotencia() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    s.pausar_do_hub("acao-1", &oc, &rev, "por engano", Autor::Hub, HOJE)
        .expect("pausar");
    assert_eq!(visao(&s, "2026-10").pausadas.len(), 1);

    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    // A pausa não começa antes deste mês: Retomar é recusado e manda usar o Desfazer.
    let r = s
        .retomar_do_hub("acao-2", &oc, &rev, Autor::Hub, HOJE)
        .expect("retomar");
    com_mensagem(&r, "A pausa começa neste mês: use Desfazer a pausa.");
    let antes = s.historico(None, 100).unwrap().len();
    let r = s
        .desfazer_pausa_do_hub("acao-3", &oc, &rev, Autor::Hub, HOJE)
        .expect("desfazer");
    assert_eq!(
        r,
        ResultadoDoHub::Aplicada {
            mensagem: "Pausa de 11/2026 desfeita.".into(),
            pagamento_id: None
        }
    );
    assert!(visao(&s, "2026-10").pausadas.is_empty());
    assert_eq!(nomes(&visao(&s, "2026-10").saidas), ["Psicóloga"]);
    assert_eq!(s.historico(None, 100).unwrap().len(), antes + 1);
    assert!(s.historico(Some(&psi), 3).unwrap()[0].autor == Autor::Hub);
    // O mesmo id: um efeito só; outro id sobre a revisão velha: recusa.
    let r = s
        .desfazer_pausa_do_hub("acao-3", &oc, &rev, Autor::Hub, HOJE)
        .expect("de novo");
    assert!(matches!(r, ResultadoDoHub::JaAplicada { .. }));
    let r = s
        .desfazer_pausa_do_hub("acao-4", &oc, &rev, Autor::Hub, HOJE)
        .expect("velha");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaMudou
        }
    );
    // Tem inversa: desfazer o desfazer (pela janela) devolve a pausa.
    let entrada = s.historico(Some(&psi), 1).unwrap().remove(0);
    s.desfazer(&entrada.id, Autor::Usuario).expect("inversa");
    assert_eq!(visao(&s, "2026-10").pausadas.len(), 1);
}

#[test]
fn desfazer_a_pausa_so_vale_no_mes_em_que_ela_comeca_e_a_vazia_nao_bloqueia_pausar_antes() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    pausar(&mut s, &psi, comp(2026, 11), None);
    let (oc, rev) = ocorrencia_de(&s, "2026-11", &psi, comp(2026, 12));
    let r = s
        .desfazer_pausa_do_hub("acao-1", &oc, &rev, Autor::Hub, HOJE)
        .expect("desfazer");
    com_mensagem(
        &r,
        "A pausa não começa neste mês: use Retomar a partir deste mês.",
    );
    // Desfaz a de novembro, que fica vazia; pausar de outubro em diante deixa de ser sobreposição.
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    s.desfazer_pausa_do_hub("acao-2", &oc, &rev, Autor::Hub, HOJE)
        .expect("desfazer");
    let (oc, rev) = ocorrencia_de(&s, "2026-09", &psi, comp(2026, 10));
    let r = s
        .pausar_do_hub("acao-3", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("pausar");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
}

#[test]
fn pausar_recusa_pausa_que_se_sobrepoe_a_outra_aberta_ou_fechada_com_o_periodo() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    // Fechada: de 12/2026 a 02/2027 (fim exclusivo 03/2027).
    pausar(&mut s, &psi, comp(2026, 12), Some(comp(2027, 3)));
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    // Pausar de novembro sem fim cobriria a de dezembro: sobreposição.
    let r = s
        .pausar_do_hub("acao-1", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("pausar");
    com_mensagem(&r, "Já há uma pausa nesse período (de 12/2026 a 02/2027).");
    assert_eq!(s.recorrente(&psi).unwrap().unwrap().pausas.len(), 1);
    // Depois do fim da fechada, vale.
    let (oc, rev) = ocorrencia_de(&s, "2027-02", &psi, comp(2027, 3));
    let r = s
        .pausar_do_hub("acao-2", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("pausar");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    // Agora há uma aberta: pausar em qualquer mês depois dela, ou antes, é sobreposição.
    let (oc, rev) = ocorrencia_de(&s, "2027-04", &psi, comp(2027, 5));
    let r = s
        .pausar_do_hub("acao-3", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("pausar");
    assert!(
        matches!(r, ResultadoDoHub::RecusadaComMensagem { .. }),
        "{r:?}"
    );
}

#[test]
fn pausar_recusa_ocorrencia_com_pagamento_parcial_ou_conciliada_e_diz_para_pausar_no_mes_seguinte()
{
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id(&psi, comp(2026, 11)),
            valor: Centavos(10_000),
            data: data(2026, 11, 5),
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("pagar em parte");
    let (oc, rev) = ocorrencia_de(&s, "2026-10", &psi, comp(2026, 11));
    let r = s
        .pausar_do_hub("acao-1", &oc, &rev, "x", Autor::Hub, HOJE)
        .expect("pausar");
    com_mensagem(
        &r,
        "Esta ocorrência já tem pagamento; pause a partir do mês seguinte.",
    );
    assert!(s.recorrente(&psi).unwrap().unwrap().pausas.is_empty());
}

#[test]
fn com_duas_pausas_cobrindo_o_mes_a_tela_e_a_retomada_usam_a_mesma_a_de_inicio_mais_recente() {
    let mut s = servico();
    let psi = criar(
        &mut s,
        "Psicóloga",
        "Essencial",
        None,
        1,
        Natureza::Saida,
        40_000,
        5,
    );
    // Duas pausas que a escrita de domínio aceita sobrepostas (legado): A e B cobrem 2027-01.
    pausar(&mut s, &psi, comp(2026, 11), Some(comp(2027, 6)));
    pausar(&mut s, &psi, comp(2026, 12), Some(comp(2027, 3)));
    let v = visao(&s, "2026-12");
    let p = v
        .pausadas
        .iter()
        .find(|p| p.ocorrencia.id == id(&psi, comp(2027, 1)).to_string())
        .expect("janeiro pausado");
    assert_eq!(
        p.desde,
        comp(2026, 12),
        "a Tela mostra a de início mais recente"
    );
    let (oc, rev) = ocorrencia_de(&s, "2026-12", &psi, comp(2027, 1));
    let r = s
        .retomar_do_hub("acao-1", &oc, &rev, Autor::Hub, HOJE)
        .expect("retomar");
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    let pausas = s.recorrente(&psi).unwrap().unwrap().pausas;
    let b = pausas.iter().find(|p| p.desde == comp(2026, 12)).unwrap();
    let a = pausas.iter().find(|p| p.desde == comp(2026, 11)).unwrap();
    assert_eq!(
        b.ate,
        Some(comp(2027, 1)),
        "a que a Tela mostrou foi a retomada"
    );
    assert_eq!(a.ate, Some(comp(2027, 6)), "a outra ficou como estava");
}
