//! As propostas da Rita no Hub (spec 18, F2): a revisão presa à proposta (F2-CA-05), aprovar,
//! descartar e desfazer com o id da ação como chave (F1/F2, hub_acao), e a lista do que a Rita
//! aplicou. Dados fictícios.

use rusqlite::Connection;
use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, EstadoDaProposta, Excecao,
    Fonte, Frequencia, IdOcorrencia, MotivoDaRecusa, Natureza, NovoRecorrente, OrigemDaOrdem,
    OrigemDoPagamento, Planejamento, PlanejamentoSqlite, Prazo, ResultadoDoHub, SemSaldos,
    VERSAO_DO_ESQUEMA, Versao,
};

const HOJE: Data = Data {
    ano: 2026,
    mes: 12,
    dia: 1,
};

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

fn servico() -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
        // 2026-12-02 12:00:00Z
        .com_relogio(|| 1_796_212_800)
}

fn criar(s: &mut PlanejamentoSqlite, nome: &str) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: NovoRecorrente {
                nome: nome.into(),
                grupo: "Lar".into(),
                subgrupo: None,
                posicao: 1,
                natureza: Natureza::Saida,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde: comp(2026, 12),
                    valor: Some(Centavos(60_000)),
                    certeza: Certeza::Confirmado,
                    fonte: Fonte::Usuario,
                    frequencia: Frequencia::Mensal { dia: 10 },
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

fn id_oc(rec: &str) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: rec.into(),
        competencia: comp(2026, 12),
        parcela: None,
    }
}

fn centro(rec: &str, centro: &str) -> Alteracao {
    Alteracao::Excecao {
        ocorrencia: id_oc(rec),
        excecao: Excecao::CentroSoDesteMes {
            centro: centro.into(),
        },
    }
}

/// Um planejamento com um compromisso e uma proposta da Rita (centro) já registrada.
fn com_proposta() -> (PlanejamentoSqlite, String, String) {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    let p = s
        .propor(centro(&rec, "LG"), "rita", "rita:o1:centro")
        .expect("propor");
    let r = s
        .registrar_proposta_do_hub(&p.id, Some("busca:o1"), HOJE)
        .expect("registrar")
        .expect("tem ocorrência");
    assert!(!r.revisao.is_empty());
    (s, rec, p.id)
}

fn aplicada(r: &ResultadoDoHub) -> bool {
    matches!(r, ResultadoDoHub::Aplicada { .. })
}

#[test]
fn a_versao_do_esquema_e_a_13_e_a_tabela_nao_deixa_apagar() {
    assert_eq!(VERSAO_DO_ESQUEMA, 13);
    let (s, _, id) = com_proposta();
    assert_eq!(s.banco.versao_do_esquema().expect("v"), 13);
    let c: &Connection = s.banco.conexao();
    let r = c.execute("DELETE FROM proposta_do_hub WHERE proposta_id = ?1", [&id]);
    assert!(r.is_err(), "o gatilho segura o DELETE");
}

#[test]
fn registrar_guarda_a_ocorrencia_e_a_revisao_uma_vez_so() {
    let (mut s, rec, id) = com_proposta();
    let de_novo = s
        .registrar_proposta_do_hub(&id, Some("busca:outra"), HOJE)
        .expect("de novo")
        .expect("tem");
    let guardada = s.proposta_do_hub(&id).expect("ler").expect("existe");
    assert_eq!(guardada.ocorrencia, id_oc(&rec).to_string());
    assert_eq!(
        guardada.ordem.as_deref(),
        Some("busca:o1"),
        "a primeira vale"
    );
    assert_eq!(guardada.revisao, de_novo.revisao);
}

#[test]
fn proposta_sem_ocorrencia_nao_tem_revisao_e_nunca_precisa_revisar() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    // Um grupo novo não é sobre uma ocorrência.
    let p = s
        .propor(
            Alteracao::CriarGrupo {
                nome: "Extras".into(),
                posicao: 9,
            },
            "rita",
            "rita:o1:grupo",
        )
        .expect("propor");
    assert!(
        s.registrar_proposta_do_hub(&p.id, None, HOJE)
            .expect("registrar")
            .is_none()
    );
    assert!(!s.proposta_precisa_revisar(&p.id, HOJE).expect("revisar"));
    let _ = rec;
}

#[test]
fn aprovar_aplica_com_autor_hub_e_o_mesmo_id_nao_repete() {
    let (mut s, rec, id) = com_proposta();
    let r = s
        .aprovar_proposta_do_hub("acao-1", &id, HOJE)
        .expect("aprovar");
    assert!(aplicada(&r), "{r:?}");
    let propostas = s.propostas(false).expect("propostas");
    assert_eq!(propostas[0].estado, EstadoDaProposta::Confirmada);
    let historico = s.historico(Some(&rec), 10).expect("historico");
    assert!(historico.iter().any(|e| e.autor == Autor::Hub));
    let antes = s.historico(None, 100).expect("h").len();

    let de_novo = s
        .aprovar_proposta_do_hub("acao-1", &id, HOJE)
        .expect("de novo");
    assert!(
        matches!(de_novo, ResultadoDoHub::JaAplicada { .. }),
        "{de_novo:?}"
    );
    assert_eq!(
        s.historico(None, 100).expect("h").len(),
        antes,
        "um efeito só"
    );
}

#[test]
fn aprovar_proposta_ja_decidida_com_outro_id_e_recusado() {
    let (mut s, _, id) = com_proposta();
    s.aprovar_proposta_do_hub("acao-1", &id, HOJE).expect("1");
    let r = s.aprovar_proposta_do_hub("acao-2", &id, HOJE).expect("2");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaJaDecidida
        }
    );
    let r = s
        .aprovar_proposta_do_hub("acao-3", "prop_que_nao_existe", HOJE)
        .expect("3");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaNaoEncontrada
        }
    );
}

#[test]
fn ocorrencia_que_mudou_nao_aplica_e_marca_precisa_revisar() {
    let (mut s, rec, id) = com_proposta();
    assert!(!s.proposta_precisa_revisar(&id, HOJE).expect("antes"));
    // O usuário informou um pagamento depois de a proposta nascer: a revisão é outra.
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id_oc(&rec),
            valor: Centavos(10_000),
            data: HOJE,
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("pagar");
    assert!(s.proposta_precisa_revisar(&id, HOJE).expect("depois"));
    let antes = s.historico(None, 100).expect("h").len();
    let r = s
        .aprovar_proposta_do_hub("acao-1", &id, HOJE)
        .expect("aprovar");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaDesatualizada
        }
    );
    assert_eq!(
        s.historico(None, 100).expect("h").len(),
        antes,
        "nada gravou"
    );
    assert_eq!(
        s.propostas(true).expect("pendentes").len(),
        1,
        "a proposta segue pendente"
    );
    // Recusar não guarda o id: depois de a Rita refazer, o mesmo toque pode valer.
    let c: i64 = s
        .banco
        .conexao()
        .query_row(
            "SELECT count(*) FROM hub_acao WHERE id = 'acao-1'",
            [],
            |l| l.get(0),
        )
        .expect("n");
    assert_eq!(c, 0);
}

#[test]
fn descartar_encerra_e_o_mesmo_id_nao_repete() {
    let (mut s, _, id) = com_proposta();
    let r = s
        .descartar_proposta_do_hub("acao-1", &id)
        .expect("descartar");
    assert!(aplicada(&r), "{r:?}");
    assert_eq!(
        s.propostas(false).expect("p")[0].estado,
        EstadoDaProposta::Recusada
    );
    let de_novo = s.descartar_proposta_do_hub("acao-1", &id).expect("de novo");
    assert!(matches!(de_novo, ResultadoDoHub::JaAplicada { .. }));
    let outro = s.descartar_proposta_do_hub("acao-2", &id).expect("outro");
    assert_eq!(
        outro,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaJaDecidida
        }
    );
}

#[test]
fn desfazer_da_rita_volta_a_alteracao_com_autor_hub_e_so_a_da_rita() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    let da_rita = s
        .aplicar(
            Alteracao::InformarPagamento {
                ocorrencia: id_oc(&rec),
                valor: Centavos(20_000),
                data: HOJE,
                prova: Some("ordem:o1".into()),
                ordem: Some("o1".into()),
                origem: OrigemDoPagamento::Ordem,
            },
            Autor::Rita,
        )
        .expect("rita");
    let do_usuario = s
        .aplicar(
            Alteracao::InformarPagamento {
                ocorrencia: id_oc(&rec),
                valor: Centavos(5_000),
                data: HOJE,
                prova: None,
                ordem: None,
                origem: OrigemDoPagamento::Manual,
            },
            Autor::Usuario,
        )
        .expect("usuario");

    let lista = s
        .alteracoes_desfaziveis_de(&Autor::Rita, 10)
        .expect("lista");
    assert_eq!(lista.len(), 1);
    assert_eq!(lista[0].id, da_rita.alteracao_id);

    // Só o que a Rita aplicou.
    let r = s
        .desfazer_alteracao_da_rita_do_hub("acao-0", &do_usuario.alteracao_id)
        .expect("de outro autor");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::AlteracaoNaoEncontrada
        }
    );

    let r = s
        .desfazer_alteracao_da_rita_do_hub("acao-1", &da_rita.alteracao_id)
        .expect("desfazer");
    assert!(aplicada(&r), "{r:?}");
    let historico = s.historico(Some(&rec), 10).expect("h");
    assert!(historico.iter().any(|e| e.autor == Autor::Hub));
    assert!(
        s.alteracoes_desfaziveis_de(&Autor::Rita, 10)
            .expect("lista")
            .is_empty(),
        "já desfeita não aparece"
    );
    let de_novo = s
        .desfazer_alteracao_da_rita_do_hub("acao-1", &da_rita.alteracao_id)
        .expect("de novo");
    assert!(matches!(de_novo, ResultadoDoHub::JaAplicada { .. }));
    let outra_vez = s
        .desfazer_alteracao_da_rita_do_hub("acao-2", &da_rita.alteracao_id)
        .expect("outra");
    assert_eq!(
        outra_vez,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::AlteracaoNaoEncontrada
        }
    );
}

#[test]
fn a_resposta_a_uma_pergunta_e_uma_ordem_que_guarda_a_escolha() {
    let mut s = servico();
    assert!(
        s.enfileirar_ordem_do_hub(
            "busca:a1",
            OrigemDaOrdem::Busca,
            "paguei a digitalocean",
            HOJE,
            None,
            None
        )
        .expect("ordem")
    );
    assert!(!s.pergunta_ja_respondida("busca:a1-p1").expect("antes"));
    assert!(
        s.enfileirar_resposta_do_hub(
            "escolha:a2",
            "escolho: 05/12",
            HOJE,
            None,
            ("busca:a1-p1", "rec_x:2026-12")
        )
        .expect("resposta")
    );
    assert!(s.pergunta_ja_respondida("busca:a1-p1").expect("depois"));
    let fila = s.ordens_do_hub_novas().expect("fila");
    assert_eq!(fila.len(), 2);
    assert_eq!(
        fila[1].responde_a,
        Some(("busca:a1-p1".to_owned(), "rec_x:2026-12".to_owned()))
    );
    assert_eq!(fila[0].responde_a, None);
}

#[test]
fn as_ordens_recentes_trazem_todos_os_estados_da_mais_nova_para_a_mais_velha() {
    let mut s = servico();
    for i in 0..3 {
        s.enfileirar_ordem_do_hub(
            &format!("busca:{i}"),
            OrigemDaOrdem::Busca,
            &format!("ordem {i}"),
            HOJE,
            None,
            None,
        )
        .expect("enfileirar");
    }
    s.marcar_ordem_do_hub("busca:0", "respondida", r#"{"mensagem":"feito"}"#)
        .expect("marcar");
    let r = s.ordens_do_hub_recentes(2).expect("recentes");
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].id, "busca:2");
    assert_eq!(r[1].id, "busca:1");
    let respondidas = s.ordens_do_hub_em("respondida").expect("respondidas");
    assert_eq!(respondidas.len(), 1);
    assert_eq!(
        respondidas[0].resposta.as_deref(),
        Some(r#"{"mensagem":"feito"}"#)
    );
}

/// Duas propostas de centro sobre compromissos diferentes, as duas registradas.
fn com_duas_propostas() -> (PlanejamentoSqlite, [(String, String); 2]) {
    let mut s = servico();
    let a = criar(&mut s, "Diarista");
    let b = criar(&mut s, "Jardineiro");
    let mut ids = Vec::new();
    for (rec, chave) in [(&a, "rita:o1:a"), (&b, "rita:o1:b")] {
        let p = s.propor(centro(rec, "LG"), "rita", chave).expect("propor");
        s.registrar_proposta_do_hub(&p.id, Some("busca:o1"), HOJE)
            .expect("registrar");
        ids.push((rec.clone(), p.id));
    }
    let b = ids.pop().expect("b");
    let a = ids.pop().expect("a");
    (s, [a, b])
}

#[test]
fn aprovar_varias_aplica_todas_na_mesma_operacao_e_o_mesmo_id_nao_repete() {
    let (mut s, [(_, pa), (_, pb)]) = com_duas_propostas();
    let ids = [pa.clone(), pb.clone()];
    let r = s
        .aprovar_propostas_do_hub("lote-1", &ids, HOJE)
        .expect("aprovar");
    assert!(
        matches!(&r, ResultadoDoHub::Aplicada { mensagem, .. } if mensagem.starts_with("2 ")),
        "{r:?}"
    );
    assert!(
        s.propostas(false)
            .expect("p")
            .iter()
            .all(|p| p.estado == EstadoDaProposta::Confirmada)
    );
    let autores = s.historico(None, 100).expect("h");
    assert!(autores.iter().filter(|e| e.autor == Autor::Hub).count() >= 2);
    let antes = autores.len();
    let de_novo = s
        .aprovar_propostas_do_hub("lote-1", &ids, HOJE)
        .expect("de novo");
    assert!(
        matches!(de_novo, ResultadoDoHub::JaAplicada { .. }),
        "{de_novo:?}"
    );
    assert_eq!(s.historico(None, 100).expect("h").len(), antes);
}

#[test]
fn aprovar_varias_deixa_de_fora_a_que_mudou_e_diz_quantas() {
    let (mut s, [(ra, pa), (_, pb)]) = com_duas_propostas();
    // O usuário pagou a primeira depois de a proposta nascer: ela precisa de nova revisão.
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: id_oc(&ra),
            valor: Centavos(10_000),
            data: HOJE,
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("pagar");
    let r = s
        .aprovar_propostas_do_hub("lote-1", &[pa.clone(), pb.clone()], HOJE)
        .expect("aprovar");
    let ResultadoDoHub::Aplicada { mensagem, .. } = r else {
        panic!("esperava aplicada: {r:?}");
    };
    assert!(mensagem.starts_with("1 "), "{mensagem}");
    assert!(mensagem.contains("precisa"), "{mensagem}");
    let pendentes = s.propostas(true).expect("pendentes");
    assert_eq!(pendentes.len(), 1);
    assert_eq!(pendentes[0].id, pa, "a desatualizada segue pendente");
}

#[test]
fn aprovar_varias_sem_nenhuma_valida_recusa_e_nao_guarda_o_id() {
    let (mut s, [(ra, pa), (rb, pb)]) = com_duas_propostas();
    for rec in [&ra, &rb] {
        s.aplicar(
            Alteracao::InformarPagamento {
                ocorrencia: id_oc(rec),
                valor: Centavos(10_000),
                data: HOJE,
                prova: None,
                ordem: None,
                origem: OrigemDoPagamento::Manual,
            },
            Autor::Usuario,
        )
        .expect("pagar");
    }
    let r = s
        .aprovar_propostas_do_hub("lote-1", &[pa, pb], HOJE)
        .expect("aprovar");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaDesatualizada
        }
    );
    let c: i64 = s
        .banco
        .conexao()
        .query_row(
            "SELECT count(*) FROM hub_acao WHERE id = 'lote-1'",
            [],
            |l| l.get(0),
        )
        .expect("n");
    assert_eq!(c, 0);
}

#[test]
fn duas_propostas_de_centro_na_mesma_ocorrencia_a_segunda_precisa_revisar() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    let primeira = s
        .propor(centro(&rec, "LG"), "rita", "rita:o1:centro")
        .expect("propor 1");
    let segunda = s
        .propor(centro(&rec, "Samsung"), "rita", "rita:o2:centro")
        .expect("propor 2");
    for (p, ordem) in [(&primeira, "busca:o1"), (&segunda, "busca:o2")] {
        s.registrar_proposta_do_hub(&p.id, Some(ordem), HOJE)
            .expect("registrar")
            .expect("tem ocorrência");
    }
    let r = s
        .aprovar_proposta_do_hub("acao-1", &primeira.id, HOJE)
        .expect("aprovar a primeira");
    assert!(aplicada(&r), "{r:?}");
    // O centro da ocorrência mudou: a segunda foi pensada sobre outro estado.
    assert!(
        s.proposta_precisa_revisar(&segunda.id, HOJE)
            .expect("revisar"),
        "a segunda proposta de centro vira precisa revisar"
    );
    let r = s
        .aprovar_proposta_do_hub("acao-2", &segunda.id, HOJE)
        .expect("aprovar a segunda");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaDesatualizada
        }
    );
}

// ------------------------------------------------------------------ pausa e retomada

fn pausar_de(rec: &str, base: i64) -> Alteracao {
    Alteracao::Pausar {
        recorrente: rec.into(),
        desde: comp(2026, 12),
        ate: None,
        motivo: "agora quem paga é a esposa".into(),
        versao_base: base,
    }
}

fn base_de(s: &PlanejamentoSqlite, rec: &str) -> i64 {
    s.recorrente(rec)
        .expect("ler")
        .expect("existe")
        .versao_do_registro
}

fn ocorrencia_de_dezembro(
    s: &PlanejamentoSqlite,
    rec: &str,
) -> Option<sbf_planejamento::OcorrenciaDoHub> {
    let ciclo = sbf_planejamento::Ciclo::da_data(
        Data {
            ano: 2026,
            mes: 12,
            dia: 10,
        },
        sbf_planejamento::DiaDeCorte::PADRAO,
    );
    let v = s.visao_do_ciclo(ciclo, HOJE).expect("visão");
    v.saidas.into_iter().find(|o| o.id.starts_with(rec))
}

#[test]
fn aprovar_pausa_aplica_com_autor_hub_tira_do_falta_pagar_e_o_mesmo_id_nao_repete() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    assert!(ocorrencia_de_dezembro(&s, &rec).is_some());
    let base = base_de(&s, &rec);
    let p = s
        .propor(pausar_de(&rec, base), "rita", "rita:o1:pausar")
        .expect("propor");
    // Não há ocorrência alvo: a proposta não é presa à revisão, e nunca "precisa revisar".
    assert!(
        s.registrar_proposta_do_hub(&p.id, Some("busca:o1"), HOJE)
            .expect("registrar")
            .is_none()
    );
    assert!(!s.proposta_precisa_revisar(&p.id, HOJE).expect("revisar"));

    let r = s
        .aprovar_proposta_do_hub("acao-1", &p.id, HOJE)
        .expect("aprovar");
    assert!(aplicada(&r), "{r:?}");
    assert!(
        ocorrencia_de_dezembro(&s, &rec).is_none(),
        "saiu do falta pagar"
    );
    let historico = s.historico(Some(&rec), 10).expect("historico");
    assert!(historico.iter().any(|e| e.autor == Autor::Hub));
    let antes = s.historico(None, 100).expect("h").len();

    // O mesmo id: um efeito só. Outro id, a mesma proposta: já decidida, nada duplica.
    let de_novo = s
        .aprovar_proposta_do_hub("acao-1", &p.id, HOJE)
        .expect("de novo");
    assert!(
        matches!(de_novo, ResultadoDoHub::JaAplicada { .. }),
        "{de_novo:?}"
    );
    let outra = s
        .aprovar_proposta_do_hub("acao-2", &p.id, HOJE)
        .expect("outra");
    assert_eq!(
        outra,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PropostaJaDecidida
        }
    );
    assert_eq!(s.historico(None, 100).expect("h").len(), antes);
    assert_eq!(
        s.recorrente(&rec).unwrap().unwrap().pausas.len(),
        1,
        "uma pausa só"
    );
}

#[test]
fn descartar_a_pausa_nao_grava_nada() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    let base = base_de(&s, &rec);
    let p = s
        .propor(pausar_de(&rec, base), "rita", "rita:o1:pausar")
        .expect("propor");
    let antes = s.historico(None, 100).expect("h").len();
    let r = s
        .descartar_proposta_do_hub("acao-1", &p.id)
        .expect("descartar");
    assert!(aplicada(&r), "{r:?}");
    assert!(s.recorrente(&rec).unwrap().unwrap().pausas.is_empty());
    assert!(ocorrencia_de_dezembro(&s, &rec).is_some());
    assert_eq!(s.historico(None, 100).expect("h").len(), antes);
    assert_eq!(base_de(&s, &rec), base);
}

#[test]
fn pausa_de_compromisso_que_mudou_e_recusada_sem_gravar_e_segue_pendente() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    let base = base_de(&s, &rec);
    let p = s
        .propor(pausar_de(&rec, base), "rita", "rita:o1:pausar")
        .expect("propor");
    // O usuário edita o compromisso no computador: a versão de base já é outra.
    s.aplicar(
        Alteracao::Renomear {
            recorrente: rec.clone(),
            nome: "Diarista da casa".into(),
            versao_base: base,
        },
        Autor::Usuario,
    )
    .expect("renomear");
    let antes = s.historico(None, 100).expect("h").len();
    let r = s
        .aprovar_proposta_do_hub("acao-1", &p.id, HOJE)
        .expect("aprovar");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::CompromissoMudou
        }
    );
    assert!(s.recorrente(&rec).unwrap().unwrap().pausas.is_empty());
    assert_eq!(s.historico(None, 100).expect("h").len(), antes);
    assert_eq!(
        s.propostas(true).expect("pendentes").len(),
        1,
        "segue pendente"
    );
}

#[test]
fn aprovar_retomada_volta_a_gerar_a_ocorrencia() {
    let mut s = servico();
    let rec = criar(&mut s, "Diarista");
    s.aplicar(pausar_de(&rec, base_de(&s, &rec)), Autor::Usuario)
        .expect("pausar");
    assert!(ocorrencia_de_dezembro(&s, &rec).is_none());
    // A retomada precisa ser DEPOIS do começo da pausa (a pausa começa em 12/2026).
    let retomar = Alteracao::Retomar {
        recorrente: rec.clone(),
        desde: comp(2027, 1),
        versao_base: base_de(&s, &rec),
    };
    let p = s
        .propor(retomar, "rita", "rita:o2:retomar")
        .expect("propor");
    let r = s
        .aprovar_proposta_do_hub("acao-1", &p.id, HOJE)
        .expect("aprovar");
    assert!(aplicada(&r), "{r:?}");
    // Dezembro segue pausado; a partir de janeiro volta a gerar.
    assert!(ocorrencia_de_dezembro(&s, &rec).is_none());
    let ciclo = sbf_planejamento::Ciclo::da_data(
        Data {
            ano: 2027,
            mes: 1,
            dia: 10,
        },
        sbf_planejamento::DiaDeCorte::PADRAO,
    );
    let v = s.visao_do_ciclo(ciclo, HOJE).expect("visão");
    assert!(
        v.saidas.iter().any(|o| o.id.starts_with(&rec)),
        "voltou a gerar"
    );
}
