//! O motor de vigias (spec 19 §3.2), uma regra por vez. Dados fictícios.

use sbf_planejamento::{
    Acao, Achado, Centavos, Certeza, Competencia, Conciliacao, Data, DocumentoAchado,
    EntradaDaRodada, EstadoDaOcorrencia, EstadoDoVigia, Faixa, Fonte, IdOcorrencia, Motivo,
    MovimentoDoExtrato, Natureza, Ocorrencia, Paga, Pergunta, Procura, Quem, Recusa, Rodada, Vigia,
    VigiasDoCompromisso, Vinculo, avaliar, pre_testar, rascunhos_do_historico,
};

fn data(mes: u8, dia: u8) -> Data {
    Data::nova(2026, mes, dia).expect("data")
}

const HOJE: (u8, u8) = (11, 16);

fn comp(mes: u8) -> Competencia {
    Competencia { ano: 2026, mes }
}

fn id(rec: &str, mes: u8) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: rec.into(),
        competencia: comp(mes),
        parcela: None,
    }
}

/// Uma ocorrência de saída que vence no dia `dia` do mês.
fn ocorrencia(rec: &str, mes: u8, dia: u8, previsto: i64) -> Ocorrencia {
    let vencimento = data(mes, dia);
    Ocorrencia {
        id: id(rec, mes),
        nome: rec.into(),
        grupo: "Geral".into(),
        subgrupo: None,
        posicao: 1,
        natureza: Natureza::Saida,
        vencimento,
        vencimento_original: vencimento,
        previsto: Some(Centavos(previsto)),
        certeza: Certeza::Confirmado,
        fonte: Fonte::Usuario,
        pago_informado: None,
        conciliado: None,
        estado: if vencimento < data(HOJE.0, HOJE.1) {
            EstadoDaOcorrencia::EmAtraso
        } else {
            EstadoDaOcorrencia::Prevista
        },
        parcela: None,
        conta: None,
        centro: None,
        fornecedor: None,
        versao: "v".into(),
        calculo: None,
        prazo_desconhecido: false,
        sugestao_de_conciliacao: false,
    }
}

fn faixa(de: i64, ate: i64) -> Option<Faixa> {
    Some(Faixa {
        de: Centavos(de),
        ate: Centavos(ate),
    })
}

fn quem(texto: &str) -> Quem {
    Quem {
        texto: Some(texto.into()),
        ..Quem::default()
    }
}

fn banco(id: &str, texto: &str, f: Option<Faixa>) -> Vigia {
    Vigia {
        id: id.into(),
        estado: EstadoDoVigia::Ativo,
        procura: Procura::Banco {
            conta: None,
            quem: quem(texto),
        },
        faixa: f,
    }
}

fn de_documento(id: &str, tipo: &str, nome: &str, f: Option<Faixa>) -> Vigia {
    Vigia {
        id: id.into(),
        estado: EstadoDoVigia::Ativo,
        procura: Procura::Documento {
            tipo: Some(tipo.into()),
            quem: Quem {
                nome: Some(nome.into()),
                ..Quem::default()
            },
        },
        faixa: f,
    }
}

fn vigias(rec: &str, lista: Vec<Vigia>) -> VigiasDoCompromisso {
    VigiasDoCompromisso {
        recorrente: rec.into(),
        desde: comp(1),
        vigias: lista,
    }
}

fn debito(id: &str, mes: u8, dia: u8, valor: i64, descricao: &str) -> MovimentoDoExtrato {
    MovimentoDoExtrato {
        movimento: id.into(),
        data: data(mes, dia),
        valor: Centavos(-valor),
        conta_do_extrato: "BANCO · 1".into(),
        descricao: descricao.into(),
        tipo: "debito".into(),
        contraparte: None,
        contraparte_doc: None,
        cnpj_do_comerciante: None,
    }
}

fn documento(sha: &str, tipo: &str, valor: i64, mes: u8, dia: u8) -> DocumentoAchado {
    DocumentoAchado {
        sha256: sha.into(),
        nome: format!("{sha}.pdf"),
        tipo: tipo.into(),
        favorecido: Some("Energia Exemplo".into()),
        doc: None,
        valor: Some(Centavos(valor)),
        data: Some(data(mes, dia)),
        vencimento: None,
        competencia: None,
        comprova_pagamento: tipo == "comprovante",
        canal_filtrado: false,
        chegou: None,
    }
}

/// Uma luz com vigia de 90 a 110, e a ocorrência de novembro (vence dia 10).
fn caso_da_luz() -> EntradaDaRodada {
    let mut e = EntradaDaRodada::vazia(data(HOJE.0, HOJE.1));
    e.ocorrencias = vec![ocorrencia("luz", 11, 10, 10_000)];
    e.vigias = vec![vigias(
        "luz",
        vec![banco("v1", "energia exemplo", faixa(9_000, 11_000))],
    )];
    e
}

fn conciliar_acoes(r: &Rodada) -> Vec<(String, String, i64)> {
    r.acoes
        .iter()
        .filter_map(|a| match a {
            Acao::Conciliar {
                ocorrencia,
                movimento,
                valor,
                ..
            } => Some((ocorrencia.to_string(), movimento.clone(), valor.0)),
            Acao::Vincular { .. } => None,
        })
        .collect()
}

fn motivos(r: &Rodada) -> Vec<Motivo> {
    r.perguntas.iter().map(|p| p.motivo).collect()
}

fn so(r: &Rodada, motivo: Motivo) -> &Pergunta {
    let lista: Vec<&Pergunta> = r.perguntas.iter().filter(|p| p.motivo == motivo).collect();
    assert_eq!(lista.len(), 1, "perguntas: {:?}", motivos(r));
    lista[0]
}

fn chaves(p: &Pergunta) -> Vec<&str> {
    p.achados.iter().map(Achado::chave).collect()
}

/// Faz na entrada o que o serviço faria com as ações da rodada.
fn aplicar(e: &mut EntradaDaRodada, r: &Rodada) {
    for acao in &r.acoes {
        match acao {
            Acao::Conciliar {
                ocorrencia,
                movimento,
                valor,
                data,
                ..
            } => {
                e.conciliacoes.push(Conciliacao {
                    ocorrencia: ocorrencia.clone(),
                    movimento: movimento.clone(),
                    valor: *valor,
                    data: *data,
                    confirmada: true,
                });
                let o = e
                    .ocorrencias
                    .iter_mut()
                    .find(|o| o.id == *ocorrencia)
                    .expect("ocorrência");
                o.conciliado = Some(o.conciliado.unwrap_or_default() + *valor);
                o.estado = EstadoDaOcorrencia::Conciliada;
            }
            Acao::Vincular {
                ocorrencia,
                sha256,
                informar,
                ..
            } => {
                let comprova = e
                    .documentos
                    .iter()
                    .any(|d| d.sha256 == *sha256 && d.comprova_pagamento);
                e.vinculados.push(Vinculo {
                    recorrente: ocorrencia.recorrente.clone(),
                    ocorrencia: Some(ocorrencia.clone()),
                    sha256: sha256.clone(),
                    comprova,
                });
                if let Some((valor, _)) = informar {
                    let o = e
                        .ocorrencias
                        .iter_mut()
                        .find(|o| o.id == *ocorrencia)
                        .expect("ocorrência");
                    o.pago_informado = Some(*valor);
                    o.estado = EstadoDaOcorrencia::PagoInformado;
                }
            }
        }
    }
}

// -------------------------------------------------------------------- regra 1: janela

#[test]
fn a_janela_comeca_no_dia_seguinte_ao_vencimento_anterior() {
    let mut e = caso_da_luz();
    let mut outubro = ocorrencia("luz", 10, 10, 10_000);
    outubro.estado = EstadoDaOcorrencia::Dispensada;
    e.ocorrencias.push(outubro);
    e.movimentos = vec![debito("m-velho", 10, 10, 10_000, "PIX ENERGIA EXEMPLO")];
    assert!(avaliar(&e).acoes.is_empty(), "é da janela de outubro");
    e.movimentos = vec![debito("m", 10, 11, 10_000, "PIX ENERGIA EXEMPLO")];
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-11".to_owned(), "m".to_owned(), 10_000)]
    );
}

#[test]
fn nada_vencido_antes_do_inicio_recebe_prova() {
    let mut e = caso_da_luz();
    let mut outubro = ocorrencia("luz", 10, 10, 10_000);
    outubro.estado = EstadoDaOcorrencia::Prevista;
    e.ocorrencias.push(outubro);
    e.inicio = Some(data(10, 15));
    e.movimentos = vec![
        debito("m-antes", 10, 12, 10_000, "ENERGIA EXEMPLO"),
        debito("m-depois", 11, 9, 10_000, "ENERGIA EXEMPLO"),
    ];
    let r = avaliar(&e);
    assert_eq!(
        conciliar_acoes(&r),
        [("luz:2026-11".to_owned(), "m-depois".to_owned(), 10_000)]
    );
}

// ---------------------------------------------------- regras 2 e 3: identidade e sinal

#[test]
fn identidade_vem_antes_do_valor_e_compara_palavras_inteiras() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLOS LTDA")];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty() && r.perguntas.is_empty());
    e.movimentos = vec![debito("m", 11, 10, 10_000, "Pix Enérgia Exemplo S.A.")];
    assert_eq!(avaliar(&e).acoes.len(), 1);
}

#[test]
fn a_conta_do_vigia_e_exigida() {
    let mut e = caso_da_luz();
    if let Procura::Banco { conta, .. } = &mut e.vigias[0].vigias[0].procura {
        *conta = Some("BANCO · 2".into());
    }
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    assert!(avaliar(&e).acoes.is_empty());
    e.movimentos[0].conta_do_extrato = "banco · 2".into();
    assert_eq!(avaliar(&e).acoes.len(), 1);
}

#[test]
fn documento_mascarado_compara_so_os_digitos_visiveis() {
    let mut e = caso_da_luz();
    if let Procura::Banco { quem, .. } = &mut e.vigias[0].vigias[0].procura {
        *quem = Quem {
            doc: Some("12345678901".into()),
            ..Quem::default()
        };
    }
    let com = |doc: &str| {
        let mut e = e.clone();
        let mut m = debito("m", 11, 10, 10_000, "PIX ENVIADO");
        m.contraparte_doc = Some(doc.into());
        e.movimentos = vec![m];
        avaliar(&e).acoes.len()
    };
    assert_eq!(com("***.456.789-**"), 1);
    assert_eq!(com("123.456.789-01"), 1);
    assert_eq!(com("***.456.780-**"), 0, "um dígito visível diferente");
    assert_eq!(com("***.***.**9-01"), 0, "menos de 4 dígitos visíveis");
    assert_eq!(
        com("456.789"),
        0,
        "sem máscara, tem de ser o documento inteiro"
    );
}

#[test]
fn saida_so_casa_debito_e_entrada_so_credito() {
    let mut e = caso_da_luz();
    let mut credito = debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO");
    credito.valor = Centavos(10_000);
    e.movimentos = vec![credito.clone()];
    assert!(avaliar(&e).acoes.is_empty());
    e.ocorrencias[0].natureza = Natureza::Entrada;
    assert_eq!(avaliar(&e).acoes.len(), 1);
    e.movimentos = vec![debito("d", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    assert!(avaliar(&e).acoes.is_empty());
}

#[test]
fn transferencia_interna_fatura_investimento_e_estorno_ficam_fora() {
    for tipo in [
        "transferencia_interna",
        "pagamento_fatura",
        "investimento",
        "estorno",
    ] {
        let mut e = caso_da_luz();
        let mut m = debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO");
        m.tipo = tipo.into();
        e.movimentos = vec![m];
        assert!(avaliar(&e).acoes.is_empty(), "{tipo}");
    }
}

// ------------------------------------------------- regras 4 e 5: único, a mais antiga

#[test]
fn candidato_unico_dentro_da_faixa_concilia_e_nao_repete() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m", 11, 10, 10_500, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert_eq!(
        conciliar_acoes(&r),
        [("luz:2026-11".to_owned(), "m".to_owned(), 10_500)]
    );
    assert!(r.perguntas.is_empty());
    aplicar(&mut e, &r);
    assert_eq!(avaliar(&e), Rodada::default(), "idempotente");
}

#[test]
fn vigia_em_outra_vigencia_nao_vale() {
    let mut e = caso_da_luz();
    e.vigias[0].desde = comp(12);
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    assert_eq!(avaliar(&e), Rodada::default());
}

#[test]
fn com_duas_abertas_o_pagamento_vai_para_a_mais_antiga() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 10, 10, 10_000));
    e.movimentos = vec![debito("m", 11, 9, 10_000, "ENERGIA EXEMPLO")];
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-10".to_owned(), "m".to_owned(), 10_000)]
    );
}

#[test]
fn dois_meses_atrasados_e_dois_pagamentos_um_para_cada() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 10, 10, 10_000));
    e.movimentos = vec![
        debito("m2", 11, 12, 10_100, "ENERGIA EXEMPLO"),
        debito("m1", 11, 9, 10_000, "ENERGIA EXEMPLO"),
    ];
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [
            ("luz:2026-10".to_owned(), "m1".to_owned(), 10_000),
            ("luz:2026-11".to_owned(), "m2".to_owned(), 10_100),
        ]
    );
}

#[test]
fn a_competencia_do_documento_vence_a_ocorrencia_mais_antiga() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 10, 10, 10_000));
    e.vigias = vec![vigias(
        "luz",
        vec![de_documento("d1", "boleto", "energia exemplo", None)],
    )];
    let mut boleto = documento("sha1", "boleto", 10_000, 11, 1);
    boleto.competencia = Some(comp(11));
    e.documentos = vec![boleto];
    let r = avaliar(&e);
    assert_eq!(
        r.acoes,
        [Acao::Vincular {
            ocorrencia: id("luz", 11),
            sha256: "sha1".into(),
            vigia: "d1".into(),
            informar: None,
        }]
    );
    e.documentos[0].competencia = None;
    assert!(
        matches!(&avaliar(&e).acoes[..], [Acao::Vincular { ocorrencia, .. }] if *ocorrencia == id("luz", 10))
    );
}

// --------------------------------------------------------------- regra 6: soma e sobra

#[test]
fn dois_debitos_somam_ate_a_faixa_e_antes_disso_pergunta() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m1", 11, 8, 4_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert_eq!(chaves(so(&r, Motivo::ForaDaFaixa)), ["m1"]);

    e.movimentos
        .push(debito("m2", 11, 12, 6_000, "ENERGIA EXEMPLO"));
    let r = avaliar(&e);
    assert_eq!(
        conciliar_acoes(&r),
        [
            ("luz:2026-11".to_owned(), "m1".to_owned(), 4_000),
            ("luz:2026-11".to_owned(), "m2".to_owned(), 6_000),
        ]
    );
    assert!(r.perguntas.is_empty());
    aplicar(&mut e, &r);
    assert_eq!(avaliar(&e), Rodada::default());
}

#[test]
fn a_sobra_da_soma_vai_para_a_proxima_aberta() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 12, 10, 10_000));
    e.movimentos = vec![
        debito("m1", 11, 8, 6_000, "ENERGIA EXEMPLO"),
        debito("m2", 11, 12, 6_000, "ENERGIA EXEMPLO"),
    ];
    let r = avaliar(&e);
    assert_eq!(
        conciliar_acoes(&r),
        [
            ("luz:2026-11".to_owned(), "m1".to_owned(), 6_000),
            ("luz:2026-11".to_owned(), "m2".to_owned(), 4_000),
            ("luz:2026-12".to_owned(), "m2".to_owned(), 2_000),
        ]
    );
    aplicar(&mut e, &r);
    assert_eq!(
        avaliar(&e),
        Rodada::default(),
        "o movimento não é usado além do valor"
    );

    // Dezembro ficou com 20,00 e completa com mais 80,00.
    e.hoje = data(12, 9);
    e.movimentos
        .push(debito("m3", 12, 9, 8_000, "ENERGIA EXEMPLO"));
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-12".to_owned(), "m3".to_owned(), 8_000)]
    );
}

#[test]
fn um_pagamento_so_quita_dois_meses_atrasados_mas_nao_adianta_o_futuro() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 10, 10, 10_000));
    e.movimentos = vec![debito("m", 11, 9, 20_000, "ENERGIA EXEMPLO")];
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [
            ("luz:2026-10".to_owned(), "m".to_owned(), 10_000),
            ("luz:2026-11".to_owned(), "m".to_owned(), 10_000),
        ]
    );
    // Com o próximo ainda por vencer, o valor alto é pergunta.
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 12, 10, 10_000));
    e.movimentos = vec![debito("m", 11, 9, 20_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert_eq!(motivos(&r), [Motivo::ForaDaFaixa]);
}

// ------------------------------------------------------------------- regra 7: empate

#[test]
fn dois_pix_identicos_nunca_sao_escolhidos() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("luz", 12, 10, 10_000));
    e.movimentos = vec![
        debito("m1", 11, 11, 10_000, "ENERGIA EXEMPLO"),
        debito("m2", 11, 11, 10_000, "ENERGIA EXEMPLO"),
    ];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    let p = so(&r, Motivo::Empate);
    assert_eq!(p.ocorrencia, Some(id("luz", 11)));
    assert_eq!(chaves(p), ["m1", "m2"]);
    // O id é estável, mesmo com o extrato em outra ordem.
    e.movimentos.reverse();
    assert_eq!(so(&avaliar(&e), Motivo::Empate).id, p.id);
}

#[test]
fn movimento_reivindicado_por_dois_compromissos_e_empate() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("outra", 11, 12, 10_000));
    e.vigias.push(vigias(
        "outra",
        vec![banco("v2", "energia", faixa(9_000, 11_000))],
    ));
    e.movimentos = vec![debito("m", 11, 11, 10_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert_eq!(motivos(&r), [Motivo::Empate, Motivo::Empate]);
    assert!(r.perguntas.iter().all(|p| chaves(p) == ["m"]));

    // O usuário disse que não é de um: o outro fica sozinho e age.
    e.recusas.push(Recusa {
        recorrente: "outra".into(),
        ocorrencia: Some(id("outra", 11)),
        achado: "m".into(),
    });
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-11".to_owned(), "m".to_owned(), 10_000)]
    );
}

#[test]
fn faixas_diferentes_separam_os_compromissos_sem_pergunta() {
    let mut e = caso_da_luz();
    e.ocorrencias.push(ocorrencia("outra", 11, 12, 50_000));
    e.vigias.push(vigias(
        "outra",
        vec![banco("v2", "energia", faixa(40_000, 60_000))],
    ));
    e.movimentos = vec![debito("m", 11, 11, 10_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert_eq!(r.acoes.len(), 1);
    assert!(r.perguntas.is_empty(), "{:?}", motivos(&r));
}

// --------------------------------------------- regra 8: fora da faixa e divergência

#[test]
fn fora_da_faixa_pergunta_e_nao_age() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m", 11, 10, 25_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    let p = so(&r, Motivo::ForaDaFaixa);
    assert_eq!(p.vigia.as_deref(), Some("v1"));
    assert_eq!(chaves(p), ["m"]);
}

#[test]
fn banco_e_pago_informado_discordando_concilia_pelo_banco_e_pergunta() {
    let mut e = caso_da_luz();
    e.ocorrencias[0].pago_informado = Some(Centavos(9_900));
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert_eq!(r.acoes.len(), 1);
    assert_eq!(chaves(so(&r, Motivo::Divergencia)), ["m"]);
    let pergunta = so(&r, Motivo::Divergencia).id.clone();
    aplicar(&mut e, &r);
    let depois = avaliar(&e);
    assert!(depois.acoes.is_empty());
    assert_eq!(so(&depois, Motivo::Divergencia).id, pergunta);
    e.respondidas.insert(pergunta);
    assert_eq!(avaliar(&e), Rodada::default());

    // Batendo, não há divergência.
    e.respondidas.clear();
    e.ocorrencias[0].pago_informado = Some(Centavos(10_000));
    assert!(avaliar(&e).perguntas.is_empty());
}

#[test]
fn uma_sugestao_pendente_nao_bloqueia_o_vigia() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    e.ocorrencias[0].sugestao_de_conciliacao = true;
    e.conciliacoes.push(Conciliacao {
        ocorrencia: id("luz", 11),
        movimento: "m".into(),
        valor: Centavos(10_000),
        data: data(11, 10),
        confirmada: false,
    });
    assert_eq!(avaliar(&e).acoes.len(), 1);
}

// ------------------------------------------------------------------ regra 9: rascunho

#[test]
fn rascunho_nunca_age_e_pergunta_uma_vez_com_o_pre_teste() {
    let mut e = caso_da_luz();
    e.vigias[0].vigias[0].estado = EstadoDoVigia::Rascunho;
    e.ocorrencias.push(ocorrencia("luz", 12, 10, 10_000));
    e.movimentos = vec![
        debito("velho", 10, 9, 10_000, "ENERGIA EXEMPLO"),
        debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO"),
    ];
    e.historico = vec![Paga {
        ocorrencia: id("luz", 10),
        vencimento: data(10, 10),
        movimento: "velho".into(),
        valor: Centavos(10_000),
        data: data(10, 9),
    }];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    let p = so(&r, Motivo::Rascunho);
    let teste = p.pre_teste.as_ref().expect("pré-teste");
    assert_eq!((teste.meses, teste.achados, teste.empates), (1, 1, 0));
    assert!(teste.certeiro());

    // Sem ocorrência no ciclo de hoje, nem pergunta.
    e.ocorrencias = vec![ocorrencia("luz", 12, 10, 10_000)];
    assert!(avaliar(&e).perguntas.is_empty());
}

// ------------------------------------------------------ regra 10: o desfeito não volta

#[test]
fn o_par_recusado_e_ignorado() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    e.recusas.push(Recusa {
        recorrente: "luz".into(),
        ocorrencia: Some(id("luz", 11)),
        achado: "m".into(),
    });
    assert_eq!(avaliar(&e), Rodada::default());
}

// ------------------------------------------------------------------- regra 11: sem dono

#[test]
fn sem_dono_e_o_financeiro_que_nenhum_vigia_reivindica() {
    let mut e = caso_da_luz();
    e.vigias[0]
        .vigias
        .push(de_documento("d1", "boleto", "energia exemplo", None));
    e.inicio = Some(data(11, 1));
    let mut alheio = documento("alheio", "boleto", 5_000, 11, 3);
    alheio.favorecido = Some("Gas Exemplo".into());
    let mut antigo = alheio.clone();
    antigo.sha256 = "antigo".into();
    antigo.data = Some(data(10, 3));
    let mut sem_padrao = documento("foto", "", 0, 11, 3);
    sem_padrao.valor = None;
    sem_padrao.favorecido = None;
    sem_padrao.canal_filtrado = true;
    let mut ruido = sem_padrao.clone();
    ruido.sha256 = "ruido".into();
    ruido.canal_filtrado = false;
    e.documentos = vec![
        documento("dono", "boleto", 10_000, 11, 3),
        alheio,
        antigo,
        sem_padrao,
        ruido,
    ];
    let r = avaliar(&e);
    let sem_dono: Vec<&str> = r
        .perguntas
        .iter()
        .filter(|p| p.motivo == Motivo::SemDono)
        .flat_map(chaves)
        .collect();
    assert_eq!(sem_dono, ["alheio", "foto"]);
}

// --------------------------------------------------------------- regra 12: comprovante

#[test]
fn comprovante_sem_debito_vincula_e_informa_e_boleto_so_vincula() {
    let mut e = caso_da_luz();
    e.vigias = vec![vigias(
        "luz",
        vec![
            banco("v1", "energia exemplo", faixa(9_000, 11_000)),
            de_documento("c", "comprovante", "energia exemplo", None),
            de_documento("b", "boleto", "energia exemplo", None),
        ],
    )];
    e.documentos = vec![
        documento("boleto", "boleto", 10_000, 11, 2),
        documento("comp", "comprovante", 10_000, 11, 9),
    ];
    let r = avaliar(&e);
    assert_eq!(
        r.acoes,
        [
            Acao::Vincular {
                ocorrencia: id("luz", 11),
                sha256: "comp".into(),
                vigia: "c".into(),
                informar: Some((Centavos(10_000), data(11, 9))),
            },
            Acao::Vincular {
                ocorrencia: id("luz", 11),
                sha256: "boleto".into(),
                vigia: "b".into(),
                informar: None,
            },
        ]
    );
    assert!(r.perguntas.is_empty());
    aplicar(&mut e, &r);
    assert_eq!(avaliar(&e), Rodada::default());

    // Chega o débito: o banco concilia, sem divergência.
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    assert_eq!(r.acoes.len(), 1);
    assert!(r.perguntas.is_empty());
}

#[test]
fn comprovante_junto_do_debito_nao_informa_pagamento() {
    let mut e = caso_da_luz();
    e.vigias[0]
        .vigias
        .push(de_documento("c", "comprovante", "energia exemplo", None));
    e.movimentos = vec![debito("m", 11, 10, 10_000, "ENERGIA EXEMPLO")];
    e.documentos = vec![documento("comp", "comprovante", 10_000, 11, 10)];
    let r = avaliar(&e);
    assert!(
        matches!(r.acoes[1], Acao::Vincular { informar: None, .. }),
        "{:?}",
        r.acoes
    );
}

#[test]
fn documento_fora_da_faixa_ou_em_dobro_vira_pergunta() {
    let mut e = caso_da_luz();
    e.vigias = vec![vigias(
        "luz",
        vec![de_documento(
            "b",
            "boleto",
            "energia exemplo",
            faixa(9_000, 11_000),
        )],
    )];
    e.documentos = vec![documento("caro", "boleto", 30_000, 11, 2)];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert_eq!(chaves(so(&r, Motivo::ForaDaFaixa)), ["caro"]);

    e.documentos = vec![
        documento("um", "boleto", 10_000, 11, 2),
        documento("dois", "boleto", 10_000, 11, 3),
    ];
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert_eq!(chaves(so(&r, Motivo::Empate)), ["um", "dois"]);
}

// -------------------------------------------------------------- pré-teste e rascunhos

fn pagas(valores: &[(u8, i64)]) -> (Vec<Paga>, Vec<MovimentoDoExtrato>) {
    valores
        .iter()
        .map(|&(mes, valor)| {
            let mut m = debito(&format!("m{mes}"), mes, 9, valor, "PIX ENVIADO");
            m.contraparte = Some("Fulana de Tal".into());
            (
                Paga {
                    ocorrencia: id("diarista", mes),
                    vencimento: data(mes, 10),
                    movimento: m.movimento.clone(),
                    valor: Centavos(valor),
                    data: m.data,
                },
                m,
            )
        })
        .unzip()
}

#[test]
fn rascunho_exige_dois_pagamentos_e_da_folga_de_dez_por_cento_ou_cinco_reais() {
    let (historico, movimentos) = pagas(&[(9, 20_000)]);
    assert!(rascunhos_do_historico(&historico, &movimentos).is_empty());

    let (historico, movimentos) = pagas(&[(9, 2_000), (10, 20_000)]);
    let rascunho = rascunhos_do_historico(&historico, &movimentos).remove(0);
    assert_eq!(rascunho.estado, EstadoDoVigia::Rascunho);
    assert_eq!(rascunho.faixa, faixa(1_500, 22_000));
    let Procura::Banco { conta, quem } = &rascunho.procura else {
        panic!("é do banco");
    };
    assert_eq!(conta.as_deref(), Some("BANCO · 1"));
    assert_eq!(
        quem.nome.as_deref(),
        Some("fulana de tal"),
        "nome antes de texto"
    );
    assert_eq!(quem.texto, None);
    assert!(rascunho.motivo_de_invalidez().is_none());
}

#[test]
fn rascunho_prefere_o_documento_e_cai_no_texto_quando_so_ha_descricao() {
    let (historico, mut movimentos) = pagas(&[(9, 2_000), (10, 2_000)]);
    for m in &mut movimentos {
        m.contraparte_doc = Some("123.456.789-01".into());
    }
    let r = rascunhos_do_historico(&historico, &movimentos).remove(0);
    let quem = r.procura.quem();
    assert_eq!(
        (quem.doc.as_deref(), &quem.nome),
        (Some("12345678901"), &None)
    );
    assert!(!format!("{r:?}").contains("12345678901"), "o Debug esconde");

    for (n, m) in movimentos.iter_mut().enumerate() {
        m.contraparte_doc = None;
        m.contraparte = None;
        m.descricao = format!("PGTO ACADEMIA EXEMPLO 00{n}");
    }
    let r = rascunhos_do_historico(&historico, &movimentos).remove(0);
    assert_eq!(
        r.procura.quem().texto.as_deref(),
        Some("pgto academia exemplo")
    );

    // Só palavras genéricas em comum: não há o que procurar.
    for (n, m) in movimentos.iter_mut().enumerate() {
        m.descricao = format!("PIX ENVIADO {n}");
    }
    assert!(rascunhos_do_historico(&historico, &movimentos).is_empty());
}

#[test]
fn pre_teste_conta_achados_empates_e_meses_que_faltaram() {
    let (historico, mut movimentos) = pagas(&[(8, 2_000), (9, 2_000), (10, 2_000)]);
    let vigia = rascunhos_do_historico(&historico, &movimentos).remove(0);
    let testar = |historico: &[Paga], movimentos: &[MovimentoDoExtrato]| {
        let vigias = std::slice::from_ref(&vigia);
        pre_testar("diarista", vigias, &[], historico, movimentos)
    };
    let tudo = testar(&historico, &movimentos);
    assert_eq!((tudo.meses, tudo.achados, tudo.empates), (3, 3, 0));

    let mut gemeo = movimentos[1].clone();
    gemeo.movimento = "gemeo".into();
    movimentos.push(gemeo);
    movimentos[2].contraparte = Some("Outra Pessoa".into());
    let teste = testar(&historico, &movimentos);
    assert_eq!((teste.meses, teste.achados, teste.empates), (3, 1, 1));
    assert_eq!(teste.faltaram, [comp(10)]);
    assert!(!teste.certeiro());
}

/// Regra 13: o débito de 45,00 em 09/11 e o comprovante dele, sem vigia que o reivindique.
fn caso_do_comprovante() -> EntradaDaRodada {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m1", 11, 9, 4_500, "PIX ENVIADO LOJA EXEMPLO")];
    e.documentos = vec![documento("aaa", "comprovante", 4_500, 11, 10)];
    e
}

#[test]
fn comprovante_de_debito_conciliado_vai_para_a_ocorrencia_dele() {
    let mut e = caso_do_comprovante();
    e.conciliacoes = vec![Conciliacao {
        ocorrencia: id("outro", 11),
        movimento: "m1".into(),
        valor: Centavos(4_500),
        data: data(11, 9),
        confirmada: true,
    }];
    let r = avaliar(&e);
    assert_eq!(
        r.acoes,
        vec![Acao::Vincular {
            ocorrencia: id("outro", 11),
            sha256: "aaa".into(),
            vigia: "debito".into(),
            informar: None,
        }]
    );
    assert!(!motivos(&r).contains(&Motivo::SemDono));
    aplicar(&mut e, &r);
    let de_novo = avaliar(&e);
    assert!(de_novo.acoes.is_empty());
    assert!(!motivos(&de_novo).contains(&Motivo::SemDono));
}

#[test]
fn comprovante_de_debito_sem_dono_nao_vira_pergunta() {
    let e = caso_do_comprovante();
    let r = avaliar(&e);
    assert!(r.acoes.is_empty());
    assert!(!motivos(&r).contains(&Motivo::SemDono), "{:?}", motivos(&r));
}

#[test]
fn dois_debitos_iguais_ou_um_distante_deixam_o_comprovante_sem_dono() {
    let mut e = caso_do_comprovante();
    e.movimentos
        .push(debito("m2", 11, 10, 4_500, "PIX ENVIADO LOJA EXEMPLO"));
    assert!(motivos(&avaliar(&e)).contains(&Motivo::SemDono));
    let mut e = caso_do_comprovante();
    e.movimentos = vec![debito("m1", 11, 8, 4_500, "PIX ENVIADO LOJA EXEMPLO")];
    assert!(motivos(&avaliar(&e)).contains(&Motivo::SemDono));
}

#[test]
fn um_debito_prova_um_comprovante_so() {
    let mut e = caso_do_comprovante();
    e.documentos
        .push(documento("bbb", "comprovante", 4_500, 11, 9));
    let r = avaliar(&e);
    assert_eq!(chaves(so(&r, Motivo::SemDono)), vec!["bbb"]);
}

#[test]
fn comprovante_acompanha_o_movimento_que_a_rodada_concilia() {
    let mut e = caso_da_luz();
    e.movimentos = vec![debito("m1", 11, 9, 10_000, "PIX ENERGIA EXEMPLO")];
    e.documentos = vec![documento("aaa", "comprovante", 10_000, 11, 9)];
    let r = avaliar(&e);
    assert!(r.acoes.iter().any(|a| matches!(
        a,
        Acao::Vincular { ocorrencia, informar: None, .. } if *ocorrencia == id("luz", 11)
    )));
    assert!(!motivos(&r).contains(&Motivo::SemDono));
}

#[test]
fn sem_dono_corta_pela_data_de_origem_e_ignora_o_que_nao_e_pdf_nem_imagem() {
    let mut e = caso_da_luz();
    e.inicio = Some(data(11, 1));
    let foto = |sha: &str, nome: &str, chegou: Option<Data>| {
        let mut d = documento(sha, "", 0, 11, 3);
        d.nome = nome.into();
        d.valor = None;
        d.favorecido = None;
        d.data = None;
        d.canal_filtrado = true;
        d.chegou = chegou;
        d
    };
    e.documentos = vec![
        foto("novo", "foto.JPG", Some(data(11, 3))),
        foto("antigo", "foto.jpg", Some(data(10, 3))),
        foto("sem-data", "foto.jpg", None),
        foto("audio", "voz.ogg", Some(data(11, 3))),
        foto("programa", "instalar.apk", Some(data(11, 3))),
    ];
    assert_eq!(chaves(so(&avaliar(&e), Motivo::SemDono)), ["novo"]);
}

#[test]
fn rascunho_so_cobre_o_documento_enquanto_pergunta_e_par_recusado_nao_cobre() {
    let mut e = caso_da_luz();
    let mut d = documento("conta", "boleto", 10_000, 11, 3);
    d.vencimento = Some(data(11, 10));
    e.documentos = vec![d];
    let mut vigia = de_documento("d1", "boleto", "energia exemplo", None);
    vigia.estado = EstadoDoVigia::Rascunho;
    e.vigias = vec![vigias("luz", vec![vigia])];
    // Com a pergunta do rascunho na tela, o documento não é perguntado à parte.
    let r = avaliar(&e);
    assert_eq!(motivos(&r), [Motivo::Rascunho]);
    // Sem ocorrência no ciclo não há pergunta: o documento não pode sumir.
    let ocorrencias = std::mem::take(&mut e.ocorrencias);
    assert_eq!(chaves(so(&avaliar(&e), Motivo::SemDono)), ["conta"]);
    // O par que o usuário desfez não é de ninguém.
    e.ocorrencias = ocorrencias;
    e.vigias[0].vigias[0].estado = EstadoDoVigia::Ativo;
    e.recusas = vec![Recusa {
        recorrente: "luz".into(),
        ocorrencia: Some(id("luz", 11)),
        achado: "conta".into(),
    }];
    assert_eq!(chaves(so(&avaliar(&e), Motivo::SemDono)), ["conta"]);
}

/// Uma linha de cartão.
fn cartao(id: &str, dia: u8, valor: i64, descricao: &str) -> MovimentoDoExtrato {
    MovimentoDoExtrato {
        tipo: "compra".into(),
        ..debito(id, 11, dia, valor, descricao)
    }
}

#[test]
fn o_iof_entra_com_a_compra_e_a_faixa_compara_a_soma() {
    // A compra sozinha (8.800) fica abaixo da faixa de 9.000; com o IOF (308), dentro.
    for (descricao, dia) in [("ENERGIA EXEMPLO", 9), ("IOF de compra internacional", 10)] {
        let mut e = caso_da_luz();
        e.movimentos = vec![
            cartao("compra", 9, 8_800, "ENERGIA EXEMPLO"),
            cartao("iof", dia, 308, descricao),
        ];
        let r = avaliar(&e);
        assert_eq!(
            conciliar_acoes(&r),
            [
                ("luz:2026-11".to_owned(), "compra".to_owned(), 8_800),
                ("luz:2026-11".to_owned(), "iof".to_owned(), 308),
            ],
            "{descricao}"
        );
        assert!(r.perguntas.is_empty());
        aplicar(&mut e, &r);
        assert_eq!(avaliar(&e), Rodada::default());
    }
}

#[test]
fn o_iof_que_chega_depois_acompanha_a_compra_conciliada() {
    let mut e = caso_da_luz();
    e.movimentos = vec![cartao("compra", 9, 10_000, "ENERGIA EXEMPLO")];
    let r = avaliar(&e);
    aplicar(&mut e, &r);
    e.movimentos
        .push(cartao("iof", 10, 350, "IOF de compra internacional"));
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-11".to_owned(), "iof".to_owned(), 350)]
    );
    // O que o usuário desfez não volta.
    e.recusas = vec![Recusa {
        recorrente: "luz".into(),
        ocorrencia: Some(id("luz", 11)),
        achado: "iof".into(),
    }];
    assert_eq!(avaliar(&e), Rodada::default());
}

#[test]
fn iof_que_serve_a_duas_compras_nao_se_casa() {
    let mut e = caso_da_luz();
    e.movimentos = vec![
        cartao("a", 9, 10_000, "ENERGIA EXEMPLO"),
        cartao("b", 9, 10_100, "OUTRA LOJA"),
        cartao("iof", 9, 350, "IOF de compra internacional"),
    ];
    assert_eq!(
        conciliar_acoes(&avaliar(&e)),
        [("luz:2026-11".to_owned(), "a".to_owned(), 10_000)]
    );
}

#[test]
fn rascunho_junta_o_mesmo_lugar_sem_cidade_pais_nem_numero() {
    let compra = |n: u8, descricao: &str, conta: &str, valor: i64| {
        let mut m = cartao(&format!("c{n}"), 9, valor, descricao);
        m.data = data(n, 9);
        m.conta_do_extrato = conta.into();
        let paga = Paga {
            ocorrencia: id("assinaturas", n),
            vencimento: data(n, 10),
            movimento: m.movimento.clone(),
            valor: Centavos(valor),
            data: m.data,
        };
        (paga, m)
    };
    let (mut historico, mut movimentos): (Vec<_>, Vec<_>) = [
        compra(
            7,
            "PAYPAL *LOJA INC     4029357733    USA",
            "CARTAO 1",
            10_000,
        ),
        compra(8, "Paypal *Loja Inc", "CARTAO 2", 10_200),
        compra(9, "LOJA.COM   AMSTERDAM   NLD", "CARTAO 1", 40_000),
        compra(10, "LOJA.COM   AMSTERDAM   NLD", "CARTAO 1", 40_000),
        compra(11, "PADARIA EXEMPLO", "CARTAO 1", 900),
    ]
    .into_iter()
    .unzip();
    // O IOF conciliado à parte não é um pagamento: soma na compra dele.
    let mut iof = cartao("iof", 9, 1_400, "IOF de compra internacional");
    iof.data = data(10, 9);
    iof.conta_do_extrato = "CARTAO 1".into();
    historico.push(Paga {
        ocorrencia: id("assinaturas", 10),
        vencimento: data(10, 10),
        movimento: "iof".into(),
        valor: Centavos(1_400),
        data: iof.data,
    });
    movimentos.push(iof);
    let vigias = rascunhos_do_historico(&historico, &movimentos);
    let lidos: Vec<(Option<String>, Option<String>, Option<Faixa>)> = vigias
        .iter()
        .map(|v| {
            let Procura::Banco { conta, quem } = &v.procura else {
                panic!("é do banco");
            };
            (quem.texto.clone(), conta.clone(), v.faixa)
        })
        .collect();
    assert_eq!(
        lidos,
        [
            (
                Some("loja com".into()),
                Some("CARTAO 1".into()),
                faixa(36_000, 45_540)
            ),
            (Some("paypal loja inc".into()), None, faixa(9_000, 11_220)),
        ]
    );
    assert_eq!(vigias, rascunhos_do_historico(&historico, &movimentos));
}

#[test]
fn pagamento_atrasado_nao_empata_mas_o_sem_dono_e_o_de_outro_empatam() {
    let (mut historico, mut movimentos) = pagas(&[(8, 2_000), (9, 2_000), (10, 2_000)]);
    // O de agosto saiu atrasado, dentro da janela de setembro.
    movimentos[0].data = data(9, 2);
    historico[0].data = data(9, 2);
    let vigias = rascunhos_do_historico(&historico, &movimentos);
    let testar = |outros: &[VigiasDoCompromisso], h: &[Paga], m: &[MovimentoDoExtrato]| {
        pre_testar("diarista", &vigias, outros, h, m)
    };
    let teste = testar(&[], &historico, &movimentos);
    assert!(teste.certeiro(), "{teste:?}");

    // Um pagamento igual de outro compromisso, que o mesmo vigia pegaria: empate de verdade.
    let mut outro = movimentos[1].clone();
    outro.movimento = "de-outro".into();
    let mut com_outro = movimentos.clone();
    com_outro.push(outro);
    let mut h = historico.clone();
    h.push(Paga {
        ocorrencia: id("faxina", 9),
        vencimento: data(9, 10),
        movimento: "de-outro".into(),
        valor: Centavos(2_000),
        data: data(9, 9),
    });
    assert_eq!(testar(&[], &h, &com_outro).empates, 1);

    // Outro compromisso procura a mesma pessoa na mesma faixa: nenhum dos dois é certeiro.
    let gemeos = [self::vigias("faxina", vigias.clone())];
    assert!(!testar(&gemeos, &historico, &movimentos).certeiro());
}

#[test]
fn conta_que_nenhuma_coleta_mostra_vale_a_fonte_mais_parada() {
    let coleta = |conta: &str, dia: u8| sbf_planejamento::ColetaDaFonte {
        fonte: format!("pluggy:{conta}"),
        conta_do_extrato: Some(conta.into()),
        // Meio-dia UTC de novembro de 2026.
        dado_ate: Some(1_793_534_400 + i64::from(dia - 1) * 86_400),
        erro: None,
    };
    let coletas = [coleta("CARTAO · 1", HOJE.1), coleta("CARTAO · 2", 1)];
    let banco_da = |conta: &str| {
        let mut vigia = banco("v", "energia", None);
        vigia.procura = Procura::Banco {
            conta: Some(conta.into()),
            quem: quem("energia"),
        };
        let hoje = data(HOJE.0, HOJE.1);
        sbf_planejamento::luzes_da_ocorrencia(&[vigia], false, false, Some(&coletas), hoje).banco
    };
    assert_eq!(
        banco_da("cartao · 1"),
        sbf_planejamento::LuzDaProva::Procurando
    );
    assert!(matches!(
        banco_da("CARTAO · 9"),
        sbf_planejamento::LuzDaProva::Cega { dias: Some(_) }
    ));
}

#[test]
fn iof_sem_par_e_pagamento_de_fatura_nao_viram_rascunho() {
    let (historico, mut movimentos) = pagas(&[(9, 2_000), (10, 2_000)]);
    for m in &mut movimentos {
        m.contraparte = None;
        m.descricao = "IOF de compra internacional".into();
    }
    assert!(rascunhos_do_historico(&historico, &movimentos).is_empty());
    for m in &mut movimentos {
        m.descricao = "PGTO FATURA EXEMPLO".into();
        m.tipo = "pagamento_fatura".into();
    }
    assert!(rascunhos_do_historico(&historico, &movimentos).is_empty());
}

#[test]
fn o_iof_generico_vale_ate_quatro_dias_e_fica_com_a_compra_mais_proxima() {
    let juntos = |compras: &[(&str, u8)], dia: u8| {
        let mut e = caso_da_luz();
        e.movimentos = compras
            .iter()
            // "b" é menor: cabe na razão do IOF e fica fora da faixa do vigia.
            .map(|(id, dia)| {
                let valor = if *id == "b" { 8_000 } else { 10_000 };
                cartao(id, *dia, valor, "ENERGIA EXEMPLO")
            })
            .collect();
        e.movimentos
            .push(cartao("iof", dia, 350, "IOF de compra internacional"));
        conciliar_acoes(&avaliar(&e))
            .into_iter()
            .filter(|a| a.1 == "iof")
            .count()
    };
    assert_eq!(juntos(&[("a", 6)], 10), 1);
    assert_eq!(juntos(&[("a", 5)], 10), 0, "cinco dias é longe");
    // A mais próxima leva; duas no mesmo dia mais próximo não se decidem.
    assert_eq!(juntos(&[("a", 10), ("b", 6)], 10), 1);
    assert_eq!(juntos(&[("a", 9), ("b", 9), ("c", 6)], 10), 0);
}

#[test]
fn faixa_do_rascunho_de_valor_pequeno_nao_nasce_em_zero() {
    let (historico, movimentos) = pagas(&[(9, 600), (10, 600)]);
    let r = rascunhos_do_historico(&historico, &movimentos).remove(0);
    assert_eq!(r.faixa, faixa(300, 1_100));
}

#[test]
fn linha_com_cara_de_iof_nao_entra_na_faixa_nem_sem_par() {
    let (mut historico, mut movimentos) = pagas(&[(9, 10_000), (10, 10_000)]);
    // Duas linhas de 3,5% no mesmo dia: não há como casar, e nenhuma é pagamento.
    for n in 0..2 {
        let mut iof = movimentos[1].clone();
        iof.movimento = format!("iof{n}");
        iof.valor = Centavos(-350);
        historico.push(Paga {
            movimento: iof.movimento.clone(),
            valor: Centavos(350),
            ..historico[1].clone()
        });
        movimentos.push(iof);
    }
    let r = rascunhos_do_historico(&historico, &movimentos).remove(0);
    assert_eq!(r.faixa, faixa(9_000, 11_000));

    // A compra em moeda estrangeira no extrato: a razão aparece no que foi conciliado.
    for m in &mut movimentos {
        if m.valor.0 == -10_000 {
            m.valor = Centavos(-2_000);
        }
    }
    let r = rascunhos_do_historico(&historico, &movimentos).remove(0);
    assert_eq!(r.faixa, faixa(9_000, 11_000));
}

#[test]
fn pre_teste_de_pagamento_em_partes_nao_e_empate() {
    let (mut historico, mut movimentos) = pagas(&[(9, 2_000), (10, 2_000)]);
    let mut parte = movimentos[1].clone();
    parte.movimento = "parte".into();
    movimentos.push(parte);
    historico.push(Paga {
        movimento: "parte".into(),
        ..historico[1].clone()
    });
    let vigias = rascunhos_do_historico(&historico, &movimentos);
    let teste = pre_testar("diarista", &vigias, &[], &historico, &movimentos);
    assert!(teste.certeiro(), "{teste:?}");
}
