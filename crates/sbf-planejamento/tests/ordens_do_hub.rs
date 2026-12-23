//! A fila de ordens do Hub (spec 18, F3, D13): a nota de um envio vira uma Ordem que a Rita
//! atende depois (F2). Aqui só se enfileira e se marca. Dados fictícios.

use rusqlite::Connection;
use sbf_planejamento::{
    Banco, Data, ErroDoPlanejamento, OrdemDoHub, OrigemDaOrdem, PlanejamentoSqlite, SemSaldos,
    VERSAO_DO_ESQUEMA,
};

fn servico() -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
        // 2026-12-02 12:00:00Z
        .com_relogio(|| 1_796_212_800)
}

fn dia(a: i32, m: u8, d: u8) -> Data {
    Data::nova(a, m, d).expect("data")
}

#[test]
fn a_versao_do_esquema_e_a_14() {
    assert_eq!(VERSAO_DO_ESQUEMA, 14);
    let s = servico();
    assert_eq!(s.banco.versao_do_esquema().expect("v"), 14);
}

#[test]
fn enfileira_uma_ordem_nova_com_o_que_o_envio_trouxe() {
    let mut s = servico();
    let nova = s
        .enfileirar_ordem_do_hub(
            "envio:abc123",
            OrigemDaOrdem::Envio,
            "paguei a diarista Fulana",
            dia(2026, 12, 1),
            None,
            Some(&"ab".repeat(32)),
        )
        .expect("enfileirar");
    assert!(nova, "primeira vez entra");
    let fila = s.ordens_do_hub_novas().expect("fila");
    assert_eq!(
        fila,
        vec![OrdemDoHub {
            id: "envio:abc123".to_owned(),
            origem: OrigemDaOrdem::Envio,
            texto: "paguei a diarista Fulana".to_owned(),
            dia_do_envio: dia(2026, 12, 1),
            ocorrencia: None,
            documento_sha256: Some("ab".repeat(32)),
            criada_em: "2026-12-02T12:00:00Z".to_owned(),
            estado: "nova".to_owned(),
            resposta: None,
            responde_a: None,
            ciclo: None,
        }]
    );
}

#[test]
fn o_mesmo_id_duas_vezes_e_uma_ordem_so() {
    let mut s = servico();
    let args = |texto: &'static str| {
        (
            "envio:abc123",
            OrigemDaOrdem::Envio,
            texto,
            dia(2026, 12, 1),
        )
    };
    let (id, o, t, d) = args("paguei a diarista");
    assert!(
        s.enfileirar_ordem_do_hub(id, o, t, d, None, None)
            .expect("1")
    );
    // A reentrega do Gateway (ou a volta depois de uma queda) não duplica nem reescreve.
    let (id, o, t, d) = args("outro texto");
    assert!(
        !s.enfileirar_ordem_do_hub(id, o, t, d, None, None)
            .expect("2")
    );
    let fila = s.ordens_do_hub_novas().expect("fila");
    assert_eq!(fila.len(), 1);
    assert_eq!(fila[0].texto, "paguei a diarista");
}

#[test]
fn ordem_vazia_ou_de_origem_estranha_nao_entra() {
    let mut s = servico();
    let erro = s
        .enfileirar_ordem_do_hub(
            "envio:x",
            OrigemDaOrdem::Envio,
            "   ",
            dia(2026, 12, 1),
            None,
            None,
        )
        .expect_err("vazia");
    assert!(matches!(erro, ErroDoPlanejamento::Invalida(_)), "{erro}");
    // O CHECK do banco também segura uma origem que o código não conhece.
    let c = s.banco.conexao();
    let r = c.execute(
        "INSERT INTO ordem_do_hub (id, origem, texto, dia_do_envio, criada_em)
         VALUES ('x', 'telepatia', 't', '2026-12-01', 'agora')",
        [],
    );
    assert!(r.is_err());
}

#[test]
fn a_fila_so_traz_as_novas_na_ordem_de_chegada() {
    let mut s = servico();
    for (i, id) in ["envio:a", "envio:b", "busca:c"].into_iter().enumerate() {
        let origem = if id.starts_with("busca") {
            OrigemDaOrdem::Busca
        } else {
            OrigemDaOrdem::Envio
        };
        s.enfileirar_ordem_do_hub(
            id,
            origem,
            &format!("ordem {i}"),
            dia(2026, 12, 1),
            None,
            None,
        )
        .expect("enfileirar");
    }
    s.marcar_ordem_do_hub("envio:a", "respondida", r#"{"ok":true}"#)
        .expect("marcar");
    let ids: Vec<String> = s
        .ordens_do_hub_novas()
        .expect("fila")
        .into_iter()
        .map(|o| o.id)
        .collect();
    assert_eq!(ids, ["envio:b", "busca:c"]);
}

#[test]
fn marcar_guarda_o_estado_e_a_resposta_e_recusa_o_que_nao_existe() {
    let mut s = servico();
    s.enfileirar_ordem_do_hub(
        "envio:a",
        OrigemDaOrdem::Envio,
        "paguei",
        dia(2026, 12, 1),
        Some("rec_diarista@2026-12"),
        None,
    )
    .expect("enfileirar");
    s.marcar_ordem_do_hub("envio:a", "respondida", r#"{"mensagem":"feito"}"#)
        .expect("marcar");
    let (estado, resposta, ocorrencia): (String, String, String) = s
        .banco
        .conexao()
        .query_row(
            "SELECT estado, resposta, ocorrencia FROM ordem_do_hub WHERE id = 'envio:a'",
            [],
            |l| Ok((l.get(0)?, l.get(1)?, l.get(2)?)),
        )
        .expect("linha");
    assert_eq!(estado, "respondida");
    assert_eq!(resposta, r#"{"mensagem":"feito"}"#);
    assert_eq!(ocorrencia, "rec_diarista@2026-12");

    assert!(matches!(
        s.marcar_ordem_do_hub("envio:nao-existe", "respondida", "{}"),
        Err(ErroDoPlanejamento::Invalida(_))
    ));
    assert!(matches!(
        s.marcar_ordem_do_hub("envio:a", "Estado Estranho!", "{}"),
        Err(ErroDoPlanejamento::Invalida(_))
    ));
    assert!(matches!(
        s.marcar_ordem_do_hub("envio:a", "respondida", "isto não é json"),
        Err(ErroDoPlanejamento::Invalida(_))
    ));
}

#[test]
fn a_exclusao_e_logica_o_banco_nao_deixa_apagar() {
    let mut s = servico();
    s.enfileirar_ordem_do_hub(
        "envio:a",
        OrigemDaOrdem::Envio,
        "paguei",
        dia(2026, 12, 1),
        None,
        None,
    )
    .expect("enfileirar");
    let r = s
        .banco
        .conexao()
        .execute("DELETE FROM ordem_do_hub WHERE id = 'envio:a'", []);
    assert!(r.is_err(), "o gatilho segura o DELETE");
    assert_eq!(s.ordens_do_hub_novas().expect("fila").len(), 1);
}

#[test]
fn migra_o_banco_da_versao_10_sem_perder_nada_e_faz_o_backup() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    {
        // Um banco "da versão 10": o de hoje, sem a tabela nova.
        drop(Banco::abrir(&caminho).expect("abrir"));
        let c = Connection::open(&caminho).expect("c");
        c.execute_batch(
            "DROP TRIGGER ordem_do_hub_sem_delete; DROP TABLE ordem_do_hub;\n         DROP TRIGGER proposta_do_hub_sem_delete; DROP TABLE proposta_do_hub;\n         DROP TABLE vigias; DROP TABLE vigia_recusas; DROP TABLE vigia_efeitos; DROP TABLE vigia_respostas; DROP INDEX conciliacoes_por_movimento;\n         PRAGMA user_version = 10;",
        )
        .expect("voltar à 10");
        c.execute(
            "INSERT INTO hub_acao (id, tipo, resultado, em) VALUES ('a1', 'informar_pagamento', 'ok', '2026-11-30T12:00:00Z')",
            [],
        )
        .expect("acao");
    }
    let mut s =
        PlanejamentoSqlite::novo(Banco::abrir(&caminho).expect("migrar"), Box::new(SemSaldos));
    assert_eq!(s.banco.versao_do_esquema().expect("v"), 14);
    let acoes: i64 = s
        .banco
        .conexao()
        .query_row("SELECT count(*) FROM hub_acao", [], |l| l.get(0))
        .expect("n");
    assert_eq!(acoes, 1, "o que existia continua");
    assert!(s.ordens_do_hub_novas().expect("fila").is_empty());
    s.enfileirar_ordem_do_hub(
        "envio:a",
        OrigemDaOrdem::Envio,
        "paguei",
        dia(2026, 12, 1),
        None,
        None,
    )
    .expect("enfileirar");
    // O backup de antes de migrar é a cópia íntegra da versão 10.
    let copia = std::fs::read_dir(pasta.path().join("backups"))
        .expect("backups")
        .next()
        .expect("uma pasta")
        .expect("entrada")
        .path()
        .join("planejamento.sqlite");
    let c = Connection::open(copia).expect("cópia");
    let v: u32 = c
        .query_row("PRAGMA user_version", [], |l| l.get(0))
        .expect("v");
    assert_eq!(v, 10);
}

#[test]
fn a_ordem_guarda_o_ciclo_do_card_de_onde_saiu() {
    let mut s = servico();
    assert!(
        s.enfileirar_ordem_do_hub_no_ciclo(
            "busca:c1",
            OrigemDaOrdem::Busca,
            "paguei a diarista",
            dia(2026, 12, 2),
            None,
            Some("2026-10"),
            None,
        )
        .expect("enfileirar")
    );
    // O mesmo id outra vez: a primeira vale, o ciclo não muda.
    assert!(
        !s.enfileirar_ordem_do_hub_no_ciclo(
            "busca:c1",
            OrigemDaOrdem::Busca,
            "paguei a diarista",
            dia(2026, 12, 2),
            None,
            Some("2026-11"),
            None,
        )
        .expect("repetida")
    );
    let o = s.ordem_do_hub("busca:c1").expect("ler").expect("existe");
    assert_eq!(o.ciclo.as_deref(), Some("2026-10"));
    // Sem ciclo continua valendo (ordens do detalhe avulso e dos envios).
    s.enfileirar_ordem_do_hub(
        "busca:c2",
        OrigemDaOrdem::Busca,
        "x",
        dia(2026, 12, 2),
        None,
        None,
    )
    .expect("sem ciclo");
    assert_eq!(s.ordem_do_hub("busca:c2").unwrap().unwrap().ciclo, None);
    // A resposta a uma pergunta também leva o ciclo.
    s.enfileirar_resposta_do_hub_no_ciclo(
        "escolha:e1",
        "a primeira",
        dia(2026, 12, 2),
        None,
        Some("2026-10"),
        ("busca:c1-p1", "oc1"),
    )
    .expect("resposta");
    let r = s.ordem_do_hub("escolha:e1").unwrap().unwrap();
    assert_eq!(r.ciclo.as_deref(), Some("2026-10"));
    assert_eq!(
        r.responde_a,
        Some(("busca:c1-p1".to_owned(), "oc1".to_owned()))
    );
}
