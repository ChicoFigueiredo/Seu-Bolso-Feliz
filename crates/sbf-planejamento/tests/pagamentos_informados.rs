//! Pagamentos informados que somam (spec 18, D6, D7, F1-CA-03/04/09/10/11/12/14/15).
//! Dados fictícios.

use std::path::Path;

use rusqlite::{Connection, params};
use sbf_planejamento::{
    Alteracao, AlvoDoDocumento, Autor, Banco, Centavos, Certeza, Competencia, Conciliacao, Data,
    ErroDoPlanejamento, EstadoDaOcorrencia, Excecao, Filtro, Fonte, Frequencia, IdOcorrencia,
    MotivoDaRecusa, Natureza, NovoRecorrente, OrigemDoPagamento, Periodo, Planejamento,
    PlanejamentoSqlite, Prazo, ProvaDoHub, ResultadoDoHub, SemSaldos, TipoDeDocumento, Versao,
    revisao_da_ocorrencia,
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

fn servico_em(caminho: &Path) -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::abrir(caminho).expect("banco"), Box::new(SemSaldos))
}

fn servico() -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
}

/// Um compromisso mensal de saída (dia `dia`), com o valor previsto em centavos.
fn criar(s: &mut PlanejamentoSqlite, nome: &str, valor: i64, dia: u8) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: NovoRecorrente {
                nome: nome.into(),
                grupo: "Essencial".into(),
                subgrupo: None,
                posicao: 1,
                natureza: Natureza::Saida,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde: comp(2026, 10),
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

fn oc(id: &str, c: Competencia) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: id.into(),
        competencia: c,
        parcela: None,
    }
}

fn controle(s: &PlanejamentoSqlite) -> sbf_planejamento::Controle {
    let ciclo = sbf_planejamento::Ciclo::da_data(HOJE, sbf_planejamento::DiaDeCorte::PADRAO);
    s.controle(&Periodo::Ciclo(ciclo), Filtro::Todos, None, HOJE)
        .expect("controle")
}

fn ocorrencia(s: &PlanejamentoSqlite, id: &str, c: Competencia) -> sbf_planejamento::Ocorrencia {
    s.proximas(id, c, 1, HOJE)
        .expect("proximas")
        .into_iter()
        .find(|o| o.id.competencia == c)
        .expect("ocorrência")
}

fn pagar(
    s: &mut PlanejamentoSqlite,
    ocorrencia: &IdOcorrencia,
    valor: i64,
    dia: u8,
) -> sbf_planejamento::Recibo {
    pagar_em(s, ocorrencia, valor, data(2026, 11, dia))
}

fn pagar_em(
    s: &mut PlanejamentoSqlite,
    ocorrencia: &IdOcorrencia,
    valor: i64,
    quando: Data,
) -> sbf_planejamento::Recibo {
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: ocorrencia.clone(),
            valor: Centavos(valor),
            data: quando,
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("informar pagamento")
}

// ---------------------------------------------------------------------- F1-CA-15

/// Monta, num arquivo, um banco na versão 9 (a anterior aos pagamentos): cria pela API de
/// hoje, tira as tabelas novas e volta o `user_version`. As exceções `pago_informado` entram
/// cruas, como o app antigo as gravava.
fn banco_na_versao_9(caminho: &Path) -> String {
    let id = {
        let mut s = servico_em(caminho);
        criar(&mut s, "Diarista", 100_000, 5)
    };
    let c = Connection::open(caminho).expect("abrir cru");
    let inserir = |ocorrencia: &str, competencia: &str, excecao: &Excecao, desfeita: bool| {
        c.execute(
            "INSERT INTO excecoes (id, recorrente_id, ocorrencia, competencia, parcela, tipo,
                                   excecao, quando, autor, desfeita)
             VALUES (?1, ?2, ?3, ?4, NULL, 'pago_informado', ?5, '2026-11-10T12:00:00Z', ?6, ?7)",
            params![
                format!("exc_{ocorrencia}"),
                id,
                ocorrencia,
                competencia,
                serde_json::to_string(excecao).expect("ok"),
                serde_json::to_string(&Autor::Usuario).expect("ok"),
                desfeita
            ],
        )
        .expect("inserir exceção");
    };
    inserir(
        &format!("{id}:2026-11"),
        "2026-11",
        &Excecao::PagoInformado {
            valor: Centavos(30_000),
            data: Some(data(2026, 11, 10)),
        },
        false,
    );
    inserir(
        &format!("{id}:2026-10"),
        "2026-10",
        &Excecao::PagoInformado {
            valor: Centavos(100_000),
            data: None,
        },
        false,
    );
    inserir(
        &format!("{id}:2026-12"),
        "2026-12",
        &Excecao::PagoInformado {
            valor: Centavos(77_700),
            data: Some(data(2026, 12, 1)),
        },
        true,
    );
    c.execute_batch(
        "DROP TABLE pagamento_informado; DROP TABLE hub_acao; DROP TABLE para_resolver; DROP TABLE ordem_do_hub; DROP TABLE proposta_do_hub; DROP TABLE vigias; DROP TABLE vigia_recusas; DROP TABLE vigia_efeitos; DROP TABLE vigia_respostas; DROP INDEX conciliacoes_por_movimento;
         PRAGMA user_version = 9;",
    )
    .expect("voltar à versão 9");
    id
}

fn pastas_de_backup(caminho: &Path) -> Vec<std::path::PathBuf> {
    let raiz = caminho.parent().expect("pasta").join("backups");
    let Ok(lista) = std::fs::read_dir(raiz) else {
        return Vec::new();
    };
    let mut pastas: Vec<_> = lista.filter_map(|e| e.ok().map(|e| e.path())).collect();
    pastas.sort();
    pastas
}

#[test]
fn migracao_converte_cada_pago_informado_em_pagamento_sem_mudar_total() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    let id = banco_na_versao_9(&caminho);

    let s = servico_em(&caminho);
    assert_eq!(s.banco.versao_do_esquema().expect("ok"), 14);

    let nov = ocorrencia(&s, &id, comp(2026, 11));
    assert_eq!(nov.pago_informado, Some(Centavos(30_000)));
    assert_eq!(nov.estado, EstadoDaOcorrencia::Parcial);
    assert_eq!(nov.falta(), Some(Centavos(70_000)));
    let pagamentos = s.pagamentos_informados(&nov.id).expect("pagamentos");
    assert_eq!(pagamentos.len(), 1);
    assert_eq!(pagamentos[0].origem, OrigemDoPagamento::Migrado);
    assert_eq!(pagamentos[0].valor, Centavos(30_000));
    assert_eq!(pagamentos[0].data, data(2026, 11, 10));
    assert_eq!(pagamentos[0].autor, Autor::Usuario);

    // Data nula vira o vencimento da ocorrência.
    let out = ocorrencia(&s, &id, comp(2026, 10));
    assert_eq!(out.pago_informado, Some(Centavos(100_000)));
    let p = s.pagamentos_informados(&out.id).expect("pagamentos");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].data, data(2026, 10, 5));

    // A exceção desfeita não vira pagamento.
    let dez = ocorrencia(&s, &id, comp(2026, 12));
    assert_eq!(dez.pago_informado, None);
    assert!(s.pagamentos_informados(&dez.id).expect("ok").is_empty());

    // A exceção antiga continua no banco, mas não vale mais na projeção.
    let excecoes = s.excecoes_do_recorrente(&id).expect("exceções");
    assert_eq!(
        excecoes
            .iter()
            .filter(|e| matches!(e.excecao, Excecao::PagoInformado { .. }))
            .count(),
        3
    );
}

#[test]
fn migracao_nao_muda_os_totais_do_controle() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    banco_na_versao_9(&caminho);
    let s = servico_em(&caminho);
    let r = controle(&s).resumo;
    // Ciclo 2026-11: a diarista de novembro (previsto 1.000,00, informado 300,00).
    assert_eq!(r.saidas_de_caixa_previstas, Centavos(100_000));
    assert_eq!(r.a_conferir, 1);
}

#[test]
fn desfazer_funciona_nos_pagamentos_migrados() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    let id = banco_na_versao_9(&caminho);
    let mut s = servico_em(&caminho);
    let nov = oc(&id, comp(2026, 11));
    let migrado = s.pagamentos_informados(&nov).expect("ok").remove(0);
    s.aplicar(
        Alteracao::DesfazerPagamento {
            pagamento: migrado.id.clone(),
        },
        Autor::Usuario,
    )
    .expect("desfazer");
    assert_eq!(ocorrencia(&s, &id, comp(2026, 11)).pago_informado, None);
    assert!(s.pagamentos_informados(&nov).expect("ok").is_empty());
}

#[test]
fn migracao_faz_backup_integro_antes_de_migrar_e_so_uma_vez() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    banco_na_versao_9(&caminho);
    assert!(pastas_de_backup(&caminho).is_empty());

    drop(servico_em(&caminho));
    let pastas = pastas_de_backup(&caminho);
    assert_eq!(pastas.len(), 1);
    let nome = pastas[0]
        .file_name()
        .expect("ok")
        .to_string_lossy()
        .into_owned();
    assert!(nome.starts_with("migracao-"), "{nome}");
    let (aaaammdd, hhmmss) = nome["migracao-".len()..].split_once('-').expect("formato");
    assert_eq!((aaaammdd.len(), hhmmss.len()), (8, 6));
    assert!(
        aaaammdd
            .chars()
            .chain(hhmmss.chars())
            .all(|c| c.is_ascii_digit())
    );

    // A cópia é o banco de ANTES: versão 9, com as três exceções, e íntegra.
    let copia = Connection::open(pastas[0].join("planejamento.sqlite")).expect("cópia");
    let versao: u32 = copia
        .query_row("PRAGMA user_version", [], |l| l.get(0))
        .expect("ok");
    assert_eq!(versao, 9);
    let exc: i64 = copia
        .query_row("SELECT count(*) FROM excecoes", [], |l| l.get(0))
        .expect("ok");
    assert_eq!(exc, 3);
    let integro: String = copia
        .query_row("PRAGMA integrity_check", [], |l| l.get(0))
        .expect("ok");
    assert_eq!(integro, "ok");

    // Já na versão atual: abrir de novo não copia nada.
    drop(servico_em(&caminho));
    assert_eq!(pastas_de_backup(&caminho).len(), 1);
}

#[test]
fn banco_novo_e_banco_em_memoria_nao_fazem_backup() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    drop(servico_em(&caminho));
    assert!(pastas_de_backup(&caminho).is_empty());
    drop(servico());
}

#[test]
fn se_o_backup_falha_nao_migra() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    banco_na_versao_9(&caminho);
    // `backups` é um arquivo: a pasta de backup não pode ser criada.
    std::fs::write(pasta.path().join("backups"), b"nao sou uma pasta").expect("ok");
    let erro = Banco::abrir(&caminho).expect_err("tem de recusar");
    assert!(erro.to_string().contains("backup"), "{erro}");
    let c = Connection::open(&caminho).expect("ok");
    let versao: u32 = c
        .query_row("PRAGMA user_version", [], |l| l.get(0))
        .expect("ok");
    assert_eq!(versao, 9, "o banco não pode ter sido migrado");
}

// ------------------------------------------------------------------------ ajudantes do Hub

fn conciliar(s: &mut PlanejamentoSqlite, id: &IdOcorrencia, valor: i64, movimento: &str) {
    s.aplicar(
        Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: id.clone(),
                movimento: movimento.into(),
                valor: Centavos(valor),
                data: data(2026, 11, 5),
                confirmada: true,
            },
        },
        Autor::Usuario,
    )
    .expect("conciliar");
}

/// A revisão da ocorrência como o Hub a publicaria agora.
fn revisao(s: &PlanejamentoSqlite, id: &IdOcorrencia) -> String {
    revisao_da_ocorrencia(&ocorrencia(s, &id.recorrente, id.competencia))
}

fn paguei(
    s: &mut PlanejamentoSqlite,
    acao: &str,
    id: &IdOcorrencia,
    valor: i64,
    dia: u8,
) -> ResultadoDoHub {
    let rev = revisao(s, id);
    paguei_com(s, acao, id, &rev, valor, data(2026, 11, dia))
}

fn paguei_com(
    s: &mut PlanejamentoSqlite,
    acao: &str,
    id: &IdOcorrencia,
    revisao: &str,
    valor: i64,
    quando: Data,
) -> ResultadoDoHub {
    s.informar_pagamento_do_hub(
        acao,
        id,
        revisao,
        Centavos(valor),
        quando,
        Autor::Hub,
        None,
        None,
        OrigemDoPagamento::Manual,
        HOJE,
    )
    .expect("informar pelo hub")
}

fn nao_paguei(
    s: &mut PlanejamentoSqlite,
    acao: &str,
    id: &IdOcorrencia,
    pagamento: &str,
) -> ResultadoDoHub {
    let rev = revisao(s, id);
    s.desfazer_pagamento_do_hub(acao, id, &rev, pagamento, Autor::Hub, HOJE)
        .expect("desfazer pelo hub")
}

fn contar(s: &PlanejamentoSqlite, tabela: &str) -> i64 {
    s.banco
        .conexao()
        .query_row(&format!("SELECT count(*) FROM {tabela}"), [], |l| l.get(0))
        .expect("contar")
}

// ---------------------------------------------------------------------- F1-CA-03 / D7

#[test]
fn ca_03_integral_zera_parcial_reduz_e_varios_somam() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let oc = oc(&id, comp(2026, 11));
    assert_eq!(
        ocorrencia(&s, &id, comp(2026, 11)).falta(),
        Some(Centavos(100_000))
    );

    pagar(&mut s, &oc, 30_000, 10);
    let o = ocorrencia(&s, &id, comp(2026, 11));
    assert_eq!(
        (o.falta(), o.estado),
        (Some(Centavos(70_000)), EstadoDaOcorrencia::Parcial)
    );

    pagar(&mut s, &oc, 20_000, 12);
    assert_eq!(
        ocorrencia(&s, &id, comp(2026, 11)).falta(),
        Some(Centavos(50_000))
    );

    pagar(&mut s, &oc, 50_000, 14);
    let o = ocorrencia(&s, &id, comp(2026, 11));
    assert_eq!(o.falta(), Some(Centavos(0)));
    assert_eq!(o.estado, EstadoDaOcorrencia::PagoInformado);
    assert_eq!(o.pago_informado, Some(Centavos(100_000)));
}

#[test]
fn ca_03_vence_hoje_aparece_com_o_vencimento_de_hoje_e_ciclo_vazio_soma_zero() {
    let mut s = servico();
    let vazio = s.visao_para_o_hub(HOJE).expect("visão vazia");
    assert!(vazio.no_ciclo.is_empty() && vazio.em_atraso_de_antes.is_empty());
    assert_eq!(
        (vazio.ciclo.inicio, vazio.ciclo.fim),
        (data(2026, 10, 20), data(2026, 11, 19))
    );

    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let visao = s.visao_para_o_hub(HOJE).expect("visão");
    assert_eq!(visao.no_ciclo.len(), 1);
    assert_eq!(visao.no_ciclo[0].vencimento, HOJE);
    assert_eq!(visao.no_ciclo[0].id, format!("{id}:2026-11"));
    assert_eq!(visao.no_ciclo[0].falta, Centavos(100_000));
}

// ---------------------------------------------------------------------- F1-CA-04

fn falta_e_a_conferir(s: &PlanejamentoSqlite) -> (Centavos, Centavos) {
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let o = &v.no_ciclo[0];
    (o.falta, o.a_conferir)
}

#[test]
fn ca_04_informado_nao_conta_duas_vezes() {
    // Previsto 100, informado 100, conciliado 100: falta 0 (não −100) e nada a conferir.
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100, 16);
    let o = oc(&id, comp(2026, 11));
    pagar(&mut s, &o, 100, 10);
    conciliar(&mut s, &o, 100, "pluggy:txn_a");
    assert_eq!(falta_e_a_conferir(&s), (Centavos(0), Centavos(0)));

    // Informado 100 e conciliado 40: falta 0 e 60 a conferir.
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100, 16);
    let o = oc(&id, comp(2026, 11));
    pagar(&mut s, &o, 100, 10);
    conciliar(&mut s, &o, 40, "pluggy:txn_a");
    assert_eq!(falta_e_a_conferir(&s), (Centavos(0), Centavos(60)));

    // Só conciliado 40: falta 60.
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100, 16);
    conciliar(&mut s, &oc(&id, comp(2026, 11)), 40, "pluggy:txn_a");
    assert_eq!(falta_e_a_conferir(&s), (Centavos(60), Centavos(0)));
}

#[test]
fn ca_04_o_controle_da_janela_usa_a_mesma_regra() {
    // O resumo e a linha concordam com a visão: informado 100 + conciliado 40 não é "em
    // atraso". O vencimento (25/10) já passou e cai dentro do ciclo.
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100, 25);
    let o = oc(&id, comp(2026, 10));
    pagar_em(&mut s, &o, 100, data(2026, 10, 26));
    conciliar(&mut s, &o, 40, "pluggy:txn_a");
    let c = controle(&s);
    assert_eq!(c.resumo.em_atraso, Centavos(0));
    assert_eq!(c.resumo.a_conferir, 1);
    let linha = c.linhas.iter().find(|l| l.id == o).expect("linha");
    assert_eq!(linha.falta(), Some(Centavos(0)));
    assert_eq!(linha.a_conferir(), Centavos(60));
}

// ---------------------------------------------------------------------- F1-CA-09

#[test]
fn ca_09_quatro_sextas_somam_e_a_visao_lista_os_quatro() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    for (i, (m, d)) in [(10_u8, 23_u8), (10, 30), (11, 6), (11, 13)]
        .into_iter()
        .enumerate()
    {
        let rev = revisao(&s, &o);
        let r = s
            .informar_pagamento_do_hub(
                &format!("acao-{i}"),
                &o,
                &rev,
                Centavos(25_000),
                data(2026, m, d),
                Autor::Hub,
                None,
                None,
                OrigemDoPagamento::Manual,
                HOJE,
            )
            .expect("informar");
        assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    }
    let visao = s.visao_para_o_hub(HOJE).expect("visão");
    let oh = &visao.no_ciclo[0];
    assert_eq!(oh.informado, Centavos(100_000));
    assert_eq!(oh.falta, Centavos(0));
    assert_eq!(oh.pagamentos.len(), 4);
    assert!(
        oh.pagamentos
            .iter()
            .all(|p| p.valor == Centavos(25_000) && p.desfazivel)
    );
    assert_eq!(s.pagamentos_informados(&o).expect("lista").len(), 4);
}

// ---------------------------------------------------------------------- F1-CA-10

#[test]
fn ca_10_nao_paguei_tira_so_aquele_grava_no_rastro_e_preserva_o_historico() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    pagar(&mut s, &o, 25_000, 6);
    pagar(&mut s, &o, 25_000, 13);
    let lista = s.pagamentos_informados(&o).expect("lista");
    let alvo = lista[0].id.clone();

    let r = nao_paguei(&mut s, "acao-x", &o, &alvo);
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");

    let resta = s.pagamentos_informados(&o).expect("lista");
    assert_eq!(resta.len(), 1);
    assert_eq!(resta[0].id, lista[1].id);
    assert_eq!(
        ocorrencia(&s, &id, comp(2026, 11)).pago_informado,
        Some(Centavos(25_000))
    );

    // Preserva o histórico: a linha do pagamento continua no banco, marcada, e o Rastro
    // guarda quem desfez.
    assert_eq!(contar(&s, "pagamento_informado"), 2);
    let h = s.historico(Some(&o.to_string()), 10).expect("rastro");
    assert_eq!(h.len(), 3);
    assert!(h[0].resumo.contains("Desfez um pagamento"));
    assert_eq!(h[0].autor, Autor::Hub);

    // Sem pagamento informado, a visão não lista nenhum (o botão não aparece).
    let outro = criar(&mut s, "Luz", 20_000, 16);
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let luz = v
        .no_ciclo
        .iter()
        .find(|x| x.id.starts_with(&outro))
        .expect("luz");
    assert!(luz.pagamentos.is_empty());
}

#[test]
fn ca_10_desfazer_pelo_rastro_ida_e_volta() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let recibo = pagar(&mut s, &o, 25_000, 6);
    // Desfazer o "Informar" tira o pagamento; desfazer o Desfazer o devolve.
    let tirou = s
        .desfazer(&recibo.alteracao_id, Autor::Usuario)
        .expect("desfazer");
    assert!(s.pagamentos_informados(&o).expect("lista").is_empty());
    assert_eq!(ocorrencia(&s, &id, comp(2026, 11)).pago_informado, None);
    // Um Desfazer não se desfaz (regra geral): quem quer o pagamento de volta informa de novo.
    assert!(s.desfazer(&tirou.alteracao_id, Autor::Usuario).is_err());

    // E o inverso: DesfazerPagamento direto tem inverso que reativa.
    let recibo = pagar(&mut s, &o, 30_000, 7);
    let id_pag = s.pagamentos_informados(&o).expect("lista")[0].id.clone();
    let tira = s
        .aplicar(
            Alteracao::DesfazerPagamento { pagamento: id_pag },
            Autor::Usuario,
        )
        .expect("tirar");
    assert!(s.pagamentos_informados(&o).expect("lista").is_empty());
    s.desfazer(&tira.alteracao_id, Autor::Usuario)
        .expect("reativar");
    assert_eq!(s.pagamentos_informados(&o).expect("lista").len(), 1);
    let _ = recibo;
}

#[test]
fn desfazer_pagamento_que_nao_existe_ou_ja_foi_desfeito_e_erro() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    pagar(&mut s, &o, 25_000, 6);
    let pag = s.pagamentos_informados(&o).expect("lista")[0].id.clone();
    assert!(matches!(
        s.aplicar(
            Alteracao::DesfazerPagamento {
                pagamento: "nao-existe".into()
            },
            Autor::Usuario
        ),
        Err(ErroDoPlanejamento::NaoEncontrado(_))
    ));
    s.aplicar(
        Alteracao::DesfazerPagamento {
            pagamento: pag.clone(),
        },
        Autor::Usuario,
    )
    .expect("uma vez");
    assert!(matches!(
        s.aplicar(
            Alteracao::DesfazerPagamento { pagamento: pag },
            Autor::Usuario
        ),
        Err(ErroDoPlanejamento::Invalida(_))
    ));
}

#[test]
fn excecao_pago_informado_nao_e_mais_gravavel() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let erro = s
        .aplicar(
            Alteracao::Excecao {
                ocorrencia: oc(&id, comp(2026, 11)),
                excecao: Excecao::PagoInformado {
                    valor: Centavos(1),
                    data: None,
                },
            },
            Autor::Usuario,
        )
        .expect_err("recusa");
    assert!(matches!(erro, ErroDoPlanejamento::Invalida(_)));
    assert_eq!(contar(&s, "excecoes"), 0);
}

#[test]
fn a_mesma_prova_na_mesma_ocorrencia_nao_conta_duas_vezes() {
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let informar = |s: &mut PlanejamentoSqlite| {
        s.aplicar(
            Alteracao::InformarPagamento {
                ocorrencia: o.clone(),
                valor: Centavos(25_000),
                data: data(2026, 11, 6),
                prova: Some("sha256:abc".into()),
                ordem: None,
                origem: OrigemDoPagamento::Comprovante,
            },
            Autor::Rita,
        )
        .expect("informar")
    };
    informar(&mut s);
    let segunda = informar(&mut s);
    assert!(segunda.alteracao_id.is_empty(), "nada vai ao histórico");
    assert_eq!(s.pagamentos_informados(&o).expect("lista").len(), 1);
    // Valor zero ou negativo nunca entra.
    for v in [0, -5] {
        assert!(
            s.aplicar(
                Alteracao::InformarPagamento {
                    ocorrencia: o.clone(),
                    valor: Centavos(v),
                    data: data(2026, 11, 6),
                    prova: None,
                    ordem: None,
                    origem: OrigemDoPagamento::Manual,
                },
                Autor::Usuario
            )
            .is_err()
        );
    }
}

#[test]
fn autores_hub_e_rita_gravam_e_leem_com_o_rotulo_certo() {
    assert_eq!(Autor::Hub.rotulo(), "hub");
    assert_eq!(Autor::Rita.rotulo(), "rita");
    let mut s = servico();
    let id = criar(&mut s, "Diarista", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: o.clone(),
            valor: Centavos(10),
            data: data(2026, 11, 6),
            prova: None,
            ordem: Some("ordem-1".into()),
            origem: OrigemDoPagamento::Ordem,
        },
        Autor::Rita,
    )
    .expect("informar");
    let h = s.historico(Some(&o.to_string()), 1).expect("rastro");
    assert_eq!(h[0].autor, Autor::Rita);
    // E a Rita ainda pode desfazer o que ela mesma fez (Desfazer por autor).
    assert!(s.ultima_desfazivel(&Autor::Rita).expect("última").is_some());
    let p = &s.pagamentos_informados(&o).expect("lista")[0];
    assert_eq!(
        (p.autor.clone(), p.origem, p.ordem.as_deref()),
        (Autor::Rita, OrigemDoPagamento::Ordem, Some("ordem-1"))
    );
}

// ---------------------------------------------------------------------- F1-CA-08 / validações

#[test]
fn hub_recusa_valor_invalido_e_data_futura_e_aceita_valor_maior_que_o_previsto() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let rev = revisao(&s, &o);
    for v in [0, -1] {
        assert_eq!(
            paguei_com(&mut s, "a", &o, &rev, v, data(2026, 11, 10)),
            ResultadoDoHub::Recusada {
                motivo: MotivoDaRecusa::ValorInvalido
            }
        );
    }
    assert_eq!(
        paguei_com(&mut s, "a", &o, &rev, 100, data(2026, 11, 17)),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::DataFutura
        }
    );
    assert_eq!(contar(&s, "pagamento_informado"), 0);
    assert_eq!(contar(&s, "hub_acao"), 0, "recusar não guarda o id");

    // Hoje não é futuro; e pagar a mais deixa a falta em 0.
    let r = paguei_com(&mut s, "a", &o, &rev, 150_000, HOJE);
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
    assert_eq!(falta_e_a_conferir(&s), (Centavos(0), Centavos(100_000)));
}

#[test]
fn hub_recusa_ocorrencia_inexistente_e_pagamento_alheio() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let fantasma = oc("nao-existe", comp(2026, 11));
    assert_eq!(
        paguei_com(&mut s, "a", &fantasma, "x", 100, data(2026, 11, 10)),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaNaoEncontrada
        }
    );
    assert_eq!(
        nao_paguei(&mut s, "b", &o, "pag_inexistente"),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PagamentoNaoEncontrado
        }
    );
}

// ---------------------------------------------------------------------- F1-CA-11

#[test]
fn ca_11_nao_paguei_com_conciliada_nao_desfaz_e_abre_para_resolver() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    pagar(&mut s, &o, 100_000, 10);
    conciliar(&mut s, &o, 100_000, "pluggy:txn_a");
    assert_eq!(
        ocorrencia(&s, &id, comp(2026, 11)).estado,
        EstadoDaOcorrencia::Conciliada
    );
    let pag = s.pagamentos_informados(&o).expect("lista")[0].id.clone();

    let r = nao_paguei(&mut s, "acao-1", &o, &pag);
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::Conciliada
        }
    );
    assert_eq!(
        s.pagamentos_informados(&o).expect("lista").len(),
        1,
        "nada foi desfeito"
    );

    let itens = s.para_resolver().expect("para resolver");
    assert_eq!(itens.len(), 1);
    assert_eq!(itens[0].motivo, "o banco diz que pagou");
    assert_eq!(itens[0].ocorrencia, o);
    // O item só cresce: nada o apaga de fato.
    assert!(
        s.banco
            .conexao()
            .execute("DELETE FROM para_resolver", [])
            .is_err()
    );

    // Tocar de novo não abre outro item enquanto o primeiro está aberto.
    let r = nao_paguei(&mut s, "acao-2", &o, &pag);
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::Conciliada
        }
    );
    assert_eq!(s.para_resolver().expect("para resolver").len(), 1);
}

#[test]
fn nao_paguei_sem_pagamento_numa_conciliada_abre_para_resolver_e_nas_outras_nao_acha() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    // Sem pagamento informado e ainda não conciliada: não há o que desfazer.
    assert_eq!(
        nao_paguei(&mut s, "acao-0", &o, ""),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::PagamentoNaoEncontrado
        }
    );
    assert!(s.para_resolver().expect("para resolver").is_empty());

    // Só o banco diz que pagou (nenhum pagamento informado): o "Não paguei" da Tela chega
    // sem pagamento e abre o item de Para resolver.
    conciliar(&mut s, &o, 100_000, "pluggy:txn_b");
    let r = nao_paguei(&mut s, "acao-1", &o, "");
    assert_eq!(
        r,
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::Conciliada
        }
    );
    let itens = s.para_resolver().expect("para resolver");
    assert_eq!(itens.len(), 1);
    assert_eq!(itens[0].motivo, "o banco diz que pagou");
    // Tocar de novo não abre outro item.
    nao_paguei(&mut s, "acao-2", &o, "");
    assert_eq!(s.para_resolver().expect("para resolver").len(), 1);
}

// ---------------------------------------------------------------------- F1-CA-12

#[test]
fn ca_12_o_mesmo_id_produz_uma_unica_alteracao_e_um_unico_resultado() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let rev = revisao(&s, &o);
    let primeira = paguei_com(&mut s, "acao-1", &o, &rev, 40_000, data(2026, 11, 10));
    let ResultadoDoHub::Aplicada {
        mensagem,
        pagamento_id: Some(pag),
    } = primeira
    else {
        panic!("deveria aplicar: {primeira:?}");
    };
    // Mesmo id, mesma revisão velha: não recusa por "mudou", devolve o resultado guardado.
    let segunda = paguei_com(&mut s, "acao-1", &o, &rev, 40_000, data(2026, 11, 10));
    assert_eq!(segunda, ResultadoDoHub::JaAplicada { mensagem });
    assert_eq!(s.pagamentos_informados(&o).expect("lista").len(), 1);
    assert_eq!(contar(&s, "hub_acao"), 1);
    assert_eq!(
        s.historico(Some(&o.to_string()), 10).expect("rastro").len(),
        1
    );

    // O mesmo vale para o "Não paguei".
    let rev = revisao(&s, &o);
    let a = s
        .desfazer_pagamento_do_hub("acao-2", &o, &rev, &pag, Autor::Hub, HOJE)
        .expect("desfazer");
    assert!(matches!(a, ResultadoDoHub::Aplicada { .. }));
    let b = s
        .desfazer_pagamento_do_hub("acao-2", &o, &rev, &pag, Autor::Hub, HOJE)
        .expect("desfazer de novo");
    assert!(matches!(b, ResultadoDoHub::JaAplicada { .. }));
    assert_eq!(
        s.historico(Some(&o.to_string()), 10).expect("rastro").len(),
        2
    );
}

#[test]
fn ca_12_o_id_e_a_alteracao_gravam_na_mesma_transacao() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    // Se gravar o id da ação falha, a alteração não pode ficar: tudo ou nada.
    s.banco
        .conexao()
        .execute_batch(
            "CREATE TRIGGER falha_hub BEFORE INSERT ON hub_acao
             BEGIN SELECT RAISE(ABORT, 'queda no meio'); END;",
        )
        .expect("gatilho");
    let rev = revisao(&s, &o);
    assert!(
        s.informar_pagamento_do_hub(
            "acao-1",
            &o,
            &rev,
            Centavos(100),
            data(2026, 11, 10),
            Autor::Hub,
            None,
            None,
            OrigemDoPagamento::Manual,
            HOJE
        )
        .is_err()
    );
    assert_eq!(contar(&s, "pagamento_informado"), 0);
    assert_eq!(
        s.historico(Some(&o.to_string()), 10).expect("rastro").len(),
        0
    );

    // Na volta, sem a queda, a ação se aplica uma vez só.
    s.banco
        .conexao()
        .execute_batch("DROP TRIGGER falha_hub;")
        .expect("tirar gatilho");
    let r = paguei_com(&mut s, "acao-1", &o, &rev, 100, data(2026, 11, 10));
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }));
    assert_eq!(contar(&s, "pagamento_informado"), 1);
}

#[test]
fn hub_acao_so_cresce() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    paguei(&mut s, "acao-1", &o, 100, 10);
    let c = s.banco.conexao();
    assert!(c.execute("DELETE FROM hub_acao", []).is_err());
    assert!(
        c.execute("UPDATE hub_acao SET resultado = 'x'", [])
            .is_err()
    );
    assert!(c.execute("DELETE FROM pagamento_informado", []).is_err());
}

// ---------------------------------------------------------------------- F1-CA-14

#[test]
fn ca_14_ocorrencia_que_mudou_depois_da_tela_nao_grava() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let da_tela = revisao(&s, &o);

    // A soma informada mudou (outro pagamento entrou pela janela).
    pagar(&mut s, &o, 10_000, 9);
    assert_eq!(
        paguei_com(&mut s, "acao-1", &o, &da_tela, 5_000, data(2026, 11, 10)),
        ResultadoDoHub::Recusada {
            motivo: MotivoDaRecusa::OcorrenciaMudou
        }
    );
    assert_eq!(s.pagamentos_informados(&o).expect("lista").len(), 1);

    // Com a revisão nova, o usuário confirma de novo e aplica.
    let nova = revisao(&s, &o);
    assert_ne!(nova, da_tela);
    let r = paguei_com(&mut s, "acao-2", &o, &nova, 5_000, data(2026, 11, 10));
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }));
}

#[test]
fn ca_14_a_revisao_cobre_previsto_vencimento_estado_informado_e_conciliado() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let r0 = revisao(&s, &o);
    assert_eq!(r0.len(), 12);
    assert!(r0.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(r0, revisao(&s, &o), "determinística");

    // previsto
    s.aplicar(
        Alteracao::Excecao {
            ocorrencia: o.clone(),
            excecao: Excecao::ValorSoDesteMes {
                valor: Centavos(90_000),
            },
        },
        Autor::Usuario,
    )
    .expect("valor");
    let r1 = revisao(&s, &o);
    // vencimento
    s.aplicar(
        Alteracao::Excecao {
            ocorrencia: o.clone(),
            excecao: Excecao::Adiar {
                nova_data: Some(data(2026, 11, 18)),
            },
        },
        Autor::Usuario,
    )
    .expect("adiar");
    let r2 = revisao(&s, &o);
    // soma informada
    pagar(&mut s, &o, 1_000, 9);
    let r3 = revisao(&s, &o);
    // conciliado
    conciliar(&mut s, &o, 500, "pluggy:txn_a");
    let r4 = revisao(&s, &o);
    let todas = [&r0, &r1, &r2, &r3, &r4];
    for (i, a) in todas.iter().enumerate() {
        for b in &todas[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

// ---------------------------------------------------------------------- visão para o Hub

#[test]
fn visao_traz_so_saidas_sem_dispensada_com_adiada_pelo_vencimento_novo() {
    let mut s = servico();
    let aluguel = criar(&mut s, "Aluguel", 100_000, 16);
    let luz = criar(&mut s, "Luz", 20_000, 5);
    let gas = criar(&mut s, "Gás", 8_000, 10);
    // Dispensada fica fora.
    s.aplicar(
        Alteracao::Excecao {
            ocorrencia: oc(&gas, comp(2026, 11)),
            excecao: Excecao::Dispensar {
                motivo: "brinde".into(),
            },
        },
        Autor::Usuario,
    )
    .expect("dispensar");
    // Adiada: vale pelo vencimento novo, e sai do ciclo se o novo cai depois dele.
    s.aplicar(
        Alteracao::Excecao {
            ocorrencia: oc(&luz, comp(2026, 11)),
            excecao: Excecao::Adiar {
                nova_data: Some(data(2026, 11, 25)),
            },
        },
        Autor::Usuario,
    )
    .expect("adiar");
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let nomes: Vec<_> = v.no_ciclo.iter().map(|o| o.nome.as_str()).collect();
    assert_eq!(nomes, ["Aluguel"], "{nomes:?}");
    assert!(v.no_ciclo[0].id.starts_with(&aluguel));
    assert_eq!(v.no_ciclo[0].centro.as_deref(), Some("Casa"));
    assert_eq!(v.no_ciclo[0].grupo, "Essencial");
    assert!(!v.no_ciclo[0].sem_valor_confirmado);
}

#[test]
fn visao_inclui_em_atraso_de_ciclos_anteriores_e_ignora_entradas() {
    let mut s = servico();
    // Dia 5 de outubro (antes do ciclo, que começa em 20/10): em atraso, nunca pago.
    let atrasada = criar(&mut s, "Internet", 12_000, 5);
    // Entrada no ciclo: fora da "Falta pagar".
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: NovoRecorrente {
                nome: "Salário".into(),
                grupo: "Renda".into(),
                subgrupo: None,
                posicao: 1,
                natureza: Natureza::Entrada,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde: comp(2026, 10),
                    valor: Some(Centavos(500_000)),
                    certeza: Certeza::Confirmado,
                    fonte: Fonte::Usuario,
                    frequencia: Frequencia::Mensal { dia: 8 },
                    conta: None,
                    centro: None,
                    fornecedor: None,
                    categoria: None,
                    nota: None,
                },
            },
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("salário");
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    assert!(v.no_ciclo.iter().all(|o| o.nome != "Salário"));
    // Novembro (dia 5) já passou e está no ciclo; outubro (dia 5) ficou para trás.
    let antes: Vec<_> = v.em_atraso_de_antes.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(antes, [format!("{atrasada}:2026-10").as_str()]);
    assert_eq!(v.em_atraso_de_antes[0].estado, EstadoDaOcorrencia::EmAtraso);
    assert_eq!(v.em_atraso_de_antes[0].falta, Centavos(12_000));
}

#[test]
fn visao_marca_estimativa_e_traz_provas_sem_dado_pessoal() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    conciliar(&mut s, &o, 100_000, "pluggy:txn_segredo_000");
    s.aplicar(
        Alteracao::VincularDocumento {
            alvo: AlvoDoDocumento::Ocorrencia { id: o.clone() },
            sha256: "ab".repeat(32),
            tipo_documento: TipoDeDocumento::Comprovante,
            nome: "comprovante-pix.pdf".into(),
            data: Some(data(2026, 11, 10)),
        },
        Autor::Usuario,
    )
    .expect("vincular");
    // Documento da regra inteira (contrato) não é prova desta ocorrência.
    s.aplicar(
        Alteracao::VincularDocumento {
            alvo: AlvoDoDocumento::Recorrente { id: id.clone() },
            sha256: "cd".repeat(32),
            tipo_documento: TipoDeDocumento::Contrato,
            nome: "contrato.pdf".into(),
            data: None,
        },
        Autor::Usuario,
    )
    .expect("vincular contrato");
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let provas = &v.no_ciclo[0].provas;
    assert_eq!(provas.len(), 2, "{provas:?}");
    assert!(provas.contains(&ProvaDoHub::Documento {
        tipo: TipoDeDocumento::Comprovante,
        nome: "comprovante-pix.pdf".into(),
        data: Some(data(2026, 11, 10)),
    }));
    assert!(provas.contains(&ProvaDoHub::Conciliacao {
        data: data(2026, 11, 5),
        valor: Centavos(100_000),
        pluggy: true,
    }));
    // Nada do movimento (id do banco) vaza para a visão serializada.
    let json = serde_json::to_string(&v).expect("json");
    assert!(
        !json.contains("txn_") && !json.contains("segredo"),
        "{json}"
    );

    // Valor só estimado marca o total como estimativa.
    let mut s = servico();
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: NovoRecorrente {
                nome: "Água".into(),
                grupo: "Essencial".into(),
                subgrupo: None,
                posicao: 1,
                natureza: Natureza::Saida,
                prazo: Prazo::SemFim,
                primeira_versao: Versao {
                    id: String::new(),
                    desde: comp(2026, 10),
                    valor: None,
                    certeza: Certeza::Estimado,
                    fonte: Fonte::Usuario,
                    frequencia: Frequencia::Mensal { dia: 16 },
                    conta: None,
                    centro: None,
                    fornecedor: None,
                    categoria: None,
                    nota: None,
                },
            },
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("água");
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    assert!(v.no_ciclo[0].sem_valor_confirmado);
    assert_eq!(v.no_ciclo[0].previsto, None);
    assert_eq!(v.no_ciclo[0].falta, Centavos(0));
}

#[test]
fn a_revisao_da_visao_e_a_que_a_acao_do_hub_confere() {
    let mut s = servico();
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let rev = v.no_ciclo[0].revisao.clone();
    let r = paguei_com(&mut s, "acao-1", &o, &rev, 100, data(2026, 11, 10));
    assert!(matches!(r, ResultadoDoHub::Aplicada { .. }), "{r:?}");
}

#[test]
fn a_prova_diz_se_o_movimento_e_do_pluggy_ou_do_extrato_e_o_comprovante_sem_data_leva_a_do_vinculo()
{
    let mut s = servico().com_relogio(|| 1_796_212_800); // 2026-12-02 12:00:00Z
    let id = criar(&mut s, "Aluguel", 100_000, 16);
    let o = oc(&id, comp(2026, 11));
    conciliar(&mut s, &o, 60_000, "pluggy:txn_a");
    conciliar(&mut s, &o, 40_000, "mov_do_extrato");
    s.aplicar(
        Alteracao::VincularDocumento {
            alvo: AlvoDoDocumento::Ocorrencia { id: o.clone() },
            sha256: "ab".repeat(32),
            tipo_documento: TipoDeDocumento::Comprovante,
            nome: "sem-data.pdf".into(),
            data: None,
        },
        Autor::Usuario,
    )
    .expect("vincular");
    let v = s.visao_para_o_hub(HOJE).expect("visão");
    let provas = &v.no_ciclo[0].provas;
    assert!(
        provas.contains(&ProvaDoHub::Conciliacao {
            data: data(2026, 11, 5),
            valor: Centavos(60_000),
            pluggy: true,
        }),
        "{provas:?}"
    );
    assert!(
        provas.contains(&ProvaDoHub::Conciliacao {
            data: data(2026, 11, 5),
            valor: Centavos(40_000),
            pluggy: false,
        }),
        "{provas:?}"
    );
    assert!(
        provas.contains(&ProvaDoHub::Documento {
            tipo: TipoDeDocumento::Comprovante,
            nome: "sem-data.pdf".into(),
            data: Some(data(2026, 12, 2)),
        }),
        "a data do vínculo no lugar da que faltava: {provas:?}"
    );
}
