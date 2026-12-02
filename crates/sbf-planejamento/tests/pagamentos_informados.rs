//! Pagamentos informados que somam (spec 18, D6, D7, F1-CA-03/04/09/10/11/12/14/15).
//! Dados fictícios.

use std::path::Path;

use rusqlite::{Connection, params};
use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, EstadoDaOcorrencia, Excecao,
    Filtro, Fonte, Frequencia, IdOcorrencia, Natureza, NovoRecorrente, OrigemDoPagamento, Periodo,
    Planejamento, PlanejamentoSqlite, Prazo, SemSaldos, Versao,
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

#[allow(dead_code)]
fn pagar(
    s: &mut PlanejamentoSqlite,
    ocorrencia: &IdOcorrencia,
    valor: i64,
    dia: u8,
) -> sbf_planejamento::Recibo {
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: ocorrencia.clone(),
            valor: Centavos(valor),
            data: data(2026, 11, dia),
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
        "DROP TABLE pagamento_informado; DROP TABLE hub_acao; DROP TABLE para_resolver;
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
    assert_eq!(s.banco.versao_do_esquema().expect("ok"), 10);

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

    // Já na versão 10: abrir de novo não copia nada.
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
