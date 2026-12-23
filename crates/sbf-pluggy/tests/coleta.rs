//! A coleta contra uma API falsa e um inventário temporário (nunca rede nem dados reais).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use rusqlite::Connection;
use sbf_inventario::banco::Inventario;
use sbf_pluggy::api::Api;
use sbf_pluggy::coleta::{Opcoes, Resumo, coletar, converter_pelos_brutos};
use sbf_pluggy::{Erro, Resultado};
use serde_json::{Value, json};

/// Respostas por `caminho` (ou `caminho?valor-do-primeiro-parametro[&after=x]`).
#[derive(Default)]
struct Falsa {
    respostas: BTreeMap<String, Value>,
    recusa: bool,
    pedidos: RefCell<Vec<String>>,
}

impl Api for Falsa {
    fn pegar(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Value> {
        if self.recusa {
            return Err(Erro::Autorizacao);
        }
        let mut chave = caminho.to_owned();
        if let Some((_, v)) = parametros.first() {
            chave.push('?');
            chave.push_str(v);
        }
        if let Some((_, v)) = parametros.iter().find(|(k, _)| *k == "after") {
            chave.push('&');
            chave.push_str(v);
        }
        let completo: Vec<String> = parametros.iter().map(|(k, v)| format!("{k}={v}")).collect();
        self.pedidos
            .borrow_mut()
            .push(format!("{caminho} {}", completo.join(" ")));
        self.respostas.get(&chave).cloned().ok_or(Erro::Api {
            status: 404,
            caminho: caminho.to_owned(),
        })
    }
}

fn api() -> Falsa {
    let mut f = Falsa::default();
    let mut por = |k: &str, v: Value| {
        f.respostas.insert(k.to_owned(), v);
    };
    por(
        "/items/i1",
        json!({"lastUpdatedAt": "2026-03-20T12:00:00.000Z"}),
    );
    por(
        "/accounts?i1",
        json!({"results": [
            {"id": "cc", "itemId": "i1", "name": "BANCO EXEMPLO", "type": "BANK", "number": "1",
             "balance": 10.5, "owner": "Fulano Meio Sobrenome"},
            {"id": "cart", "itemId": "i1", "name": "CARTAO EXEMPLO", "type": "CREDIT"},
        ]}),
    );
    por(
        "/v2/transactions?cc",
        json!({"results": [
            {"id": "a", "type": "DEBIT", "amount": -20, "date": "2026-03-10",
             "description": "PIX ENVIADO", "category": "Cat",
             "paymentData": {"receiver": {"name": "Loja Ficticia LTDA"}}}],
         "next": "?accountId=cc&after=p2"}),
    );
    por(
        "/v2/transactions?cc&p2",
        json!({"results": [
            {"id": "b", "type": "DEBIT", "amount": -30, "date": "2026-03-11",
             "description": "Pix enviado para Fulano Sobrenome"},
            {"id": "sem-data", "amount": 1}]}),
    );
    por(
        "/v2/transactions?cart",
        json!({"results": [
            {"id": "c", "type": "DEBIT", "amount": 38.99, "date": "2026-03-12",
             "description": "LOJA EXEMPLO 2/3",
             "creditCardMetadata": {"installmentNumber": 2, "totalInstallments": 3,
                                    "totalAmount": 116.97}}]}),
    );
    por(
        "/bills?cart",
        json!({"results": [{"id": "f1", "dueDate": "2026-04-05", "totalAmount": 100}]}),
    );
    por("/loans?i1", json!({"results": []}));
    f
}

struct Cenario {
    _d: tempfile::TempDir,
    cofre: PathBuf,
    pasta: PathBuf,
}

fn cenario() -> Cenario {
    let d = tempfile::tempdir().unwrap();
    let cofre = d.path().join("cofre");
    let pasta = d.path().join("dados");
    std::fs::create_dir_all(&cofre).unwrap();
    std::fs::create_dir_all(&pasta).unwrap();
    std::fs::write(pasta.join("pluggy.json"), r#"{"itens":["i1"]}"#).unwrap();
    // O esquema de verdade, com as migrações do Rust.
    Inventario::abrir(cofre.join("inventario.sqlite"))
        .unwrap()
        .migrar(d.path().join("copia.sqlite"))
        .unwrap();
    Cenario {
        _d: d,
        cofre,
        pasta,
    }
}

impl Cenario {
    fn rodar(&self, api: &Falsa, hoje: &str, opcoes: &Opcoes) -> Resultado<Resumo> {
        coletar(
            api,
            &self.cofre,
            &self.pasta,
            hoje,
            opcoes,
            &AtomicBool::new(false),
        )
    }

    fn texto(&self, sql: &str) -> String {
        Connection::open(self.cofre.join("inventario.sqlite"))
            .unwrap()
            .query_row(sql, [], |l| l.get::<_, Option<String>>(0))
            .unwrap()
            .unwrap_or_default()
    }

    fn executar(&self, sql: &str) {
        Connection::open(self.cofre.join("inventario.sqlite"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    fn linhas(&self) -> String {
        self.texto(
            "SELECT group_concat(external_ref || ' ' || tipo || ' ' || valor_centavos || ' ' ||
                    ciclo_id || ' ' || coalesce(fornecedor_normalizado, '-'), x'0a')
               FROM (SELECT * FROM registro ORDER BY external_ref)",
        )
    }
}

#[test]
fn grava_registros_parcela_fatura_ciclo_varredura_e_bruto() {
    let c = cenario();
    let r = c.rodar(&api(), "2026-03-21", &Opcoes::default()).unwrap();
    assert_eq!(r.desde, "2025-12-21", "a primeira vez vai 90 dias atrás");
    assert_eq!((r.transacoes, r.erros), (4, 1));
    assert_eq!(
        (r.contagem.novos, r.contagem.faturas, r.contagem.parcelas),
        (3, 1, 1)
    );
    assert_eq!(r.conexoes_com_erro, 0);
    assert_eq!(r.contas[0].nome, "BANCO EXEMPLO · 1");
    assert_eq!(r.contas[0].dado_ate, Some(1_774_008_000));
    assert_eq!(
        c.linhas(),
        "pluggy:bill_f1 fatura_cartao -10000 2026-03 -\n\
         pluggy:txn_a debito -2000 2026-02 LOJA FICTICIA\n\
         pluggy:txn_b transferencia_interna -3000 2026-02 -\n\
         pluggy:txn_c compra -3899 2026-02 LOJA EXEMPLO"
    );
    assert_eq!(
        c.texto("SELECT tipo_original || ' ' || contraparte FROM registro WHERE external_ref = 'pluggy:txn_a'"),
        "debito Loja Ficticia LTDA"
    );
    assert_eq!(
        c.texto(
            "SELECT descricao_original || ' ' || valor_centavos || ' ' || parcela_numero
               FROM sub_registro"
        ),
        "parcela 2/3 de 116.97 -3899 2"
    );
    assert_eq!(
        c.texto("SELECT inicio || ' ' || fim FROM ciclo WHERE id = '2026-02'"),
        "2026-02-20 2026-03-19"
    );
    assert_eq!(
        c.texto(
            "SELECT etapa || ' ' || status || ' ' || vistos || ' ' || novos || ' ' || erros || ' ' ||
                    responsavel || ' ' || escopo FROM varredura"
        ),
        "E2 concluida 4 3 1 sbf-pluggy@1 api bruto 2025-12-21 a 2026-03-21"
    );
    let pasta = c.cofre.join("entrada/pluggy/bruto-2026-03-21");
    let contas = std::fs::read_to_string(pasta.join("contas.jsonl")).unwrap();
    let primeira: Value = serde_json::from_str(contas.lines().next().unwrap()).unwrap();
    assert_eq!(primeira["balance"], json!(10.5), "o saldo vai cru");
    let transacoes = std::fs::read_to_string(pasta.join("transacoes.jsonl")).unwrap();
    assert_eq!(transacoes.lines().count(), 4);
    assert!(transacoes.contains(r#""_conta""#));
    let extras = std::fs::read_to_string(pasta.join("emprestimos-investimentos.json")).unwrap();
    assert!(
        extras.contains(r#""investments:i1":"indisponível (404)""#),
        "{extras}"
    );
}

#[test]
fn a_segunda_vez_repete_sem_duplicar_e_nao_mexe_no_que_o_usuario_decidiu() {
    let c = cenario();
    let f = api();
    c.rodar(&f, "2026-03-21", &Opcoes::default()).unwrap();
    c.executar(
        "UPDATE registro SET tipo = 'outro', categoria_provavel = 'Minha', decidido_por = 'usuario'
          WHERE external_ref IN ('pluggy:txn_a', 'pluggy:bill_f1');
         UPDATE registro SET estado = 'conferido' WHERE external_ref = 'pluggy:txn_c';",
    );
    let antes = c.linhas();
    let r = c.rodar(&f, "2026-03-22", &Opcoes::default()).unwrap();
    assert_eq!((r.contagem.novos, r.contagem.repetidos), (0, 3));
    // Dez dias antes da última coleta boa (a data dela é a de quando rodou).
    assert!(r.desde.as_str() > "2026-03-01", "{}", r.desde);
    assert_eq!(c.linhas(), antes);
    assert_eq!(
        c.texto("SELECT categoria_provavel FROM registro WHERE external_ref = 'pluggy:txn_a'"),
        "Minha"
    );
    assert_eq!(
        c.texto("SELECT estado FROM registro WHERE external_ref = 'pluggy:txn_c'"),
        "conferido"
    );
    assert_eq!(
        c.texto("SELECT CAST(count(*) AS TEXT) FROM sub_registro"),
        "1"
    );
}

#[test]
fn simular_nao_grava_nada_e_conta_o_que_gravaria() {
    let c = cenario();
    let opcoes = Opcoes {
        simular: true,
        desde: Some("2026-01-01".into()),
        ..Opcoes::default()
    };
    let r = c.rodar(&api(), "2026-03-21", &opcoes).unwrap();
    assert!(r.simulado);
    assert_eq!((r.contagem.novos, r.desde.as_str()), (3, "2026-01-01"));
    assert_eq!(c.texto("SELECT CAST(count(*) AS TEXT) FROM registro"), "0");
    assert_eq!(c.texto("SELECT CAST(count(*) AS TEXT) FROM varredura"), "0");
    assert!(!c.cofre.join("entrada").exists());
}

#[test]
fn conexao_pela_metade_guarda_o_que_veio_e_nao_conta_como_coleta_boa() {
    let c = cenario();
    let mut f = api();
    f.respostas.remove("/v2/transactions?cart");
    let r = c.rodar(&f, "2026-03-21", &Opcoes::default()).unwrap();
    assert_eq!((r.conexoes_com_erro, r.contagem.novos), (1, 2));
    assert_eq!(c.texto("SELECT status FROM varredura"), "interrompida");
    let r = c.rodar(&api(), "2026-03-21", &Opcoes::default()).unwrap();
    assert_eq!(r.desde, "2025-12-21", "a janela não andou");
}

#[test]
fn credencial_recusada_e_prazo_nao_gravam() {
    let c = cenario();
    let f = Falsa {
        recusa: true,
        ..Falsa::default()
    };
    assert!(matches!(
        c.rodar(&f, "2026-03-21", &Opcoes::default()),
        Err(Erro::Autorizacao)
    ));
    let opcoes = Opcoes {
        prazo: std::time::Duration::ZERO,
        ..Opcoes::default()
    };
    let f = api();
    assert!(matches!(
        c.rodar(&f, "2026-03-21", &opcoes),
        Err(Erro::Prazo)
    ));
    assert!(f.pedidos.borrow().is_empty());
    assert_eq!(c.texto("SELECT CAST(count(*) AS TEXT) FROM varredura"), "0");
}

/// Um registro que o inventário já tinha como transferência entre contas próprias.
fn ja_interno(c: &Cenario, id: &str, descricao: &str) {
    c.executar(&format!(
        "INSERT OR IGNORE INTO fonte (id, tipo, descricao) VALUES ('conexao:pluggy', 'conexao', 'x');
         INSERT INTO registro (external_ref, fonte_id, tipo, tipo_original, data, data_tipo,
           valor_centavos, descricao_original, extraido_por, estado)
         VALUES ('pluggy:txn_{id}', 'conexao:pluggy', 'transferencia_interna', 'credito',
           '2026-03-01', 'pagamento', 100, '{descricao}', 'pluggy-sync', 'extraido')"
    ));
}

#[test]
fn apelido_aprendido_vale_para_o_novo_e_o_que_era_interno_nao_regride() {
    let c = cenario();
    ja_interno(&c, "v1", "Pix recebido de Fufu Sobrenome");
    ja_interno(&c, "v2", "Transferencia enviada para Fufu Sobrenome");
    ja_interno(&c, "so-um", "Pix recebido de Ciclana Sobrenome");
    let mut f = api();
    f.respostas.insert(
        "/v2/transactions?cc".into(),
        json!({"results": [
            {"id": "novo", "type": "CREDIT", "amount": 10, "date": "2026-03-10",
             "description": "Pix recebido de Fufu Sobrenome"},
            {"id": "homonimo", "type": "CREDIT", "amount": 10, "date": "2026-03-10",
             "description": "Pix recebido de Ciclana Sobrenome"},
            {"id": "so-um", "type": "CREDIT", "amount": 1, "date": "2026-03-01",
             "description": "Pix recebido de Ciclana Sobrenome"}]}),
    );
    c.rodar(&f, "2026-03-21", &Opcoes::default()).unwrap();
    let tipo = |id: &str| {
        c.texto(&format!(
            "SELECT tipo FROM registro WHERE external_ref = 'pluggy:txn_{id}'"
        ))
    };
    assert_eq!(tipo("novo"), "transferencia_interna");
    assert_eq!(tipo("homonimo"), "credito", "um registro só não ensina");
    assert_eq!(tipo("so-um"), "transferencia_interna", "já era, fica");
    let antes = c.linhas();
    let r = c.rodar(&f, "2026-03-21", &Opcoes::default()).unwrap();
    assert_eq!((r.contagem.novos, r.contagem.classificados), (0, 0));
    assert_eq!(c.linhas(), antes);
}

#[test]
fn o_valor_estrangeiro_gravado_se_corrige_uma_vez_e_sobrevive_ao_reprojetar() {
    let cen = cenario();
    let cofre = cen.cofre.as_path();
    let pasta = cofre.join("entrada/pluggy/bruto-2026-03-20");
    std::fs::create_dir_all(&pasta).unwrap();
    let linha = |id: &str, convertido: Option<f64>| {
        json!({"id": id, "type": "DEBIT", "amount": 10, "currencyCode": "USD",
            "amountInAccountCurrency": convertido, "date": "2026-03-10",
            "_conta": {"id": "cart", "name": "CARTAO EXEMPLO", "type": "CREDIT",
                       "currencyCode": "BRL"}})
        .to_string()
    };
    let brutos = [
        linha("errado", Some(54.3)),
        linha("corrigido-a-mao", Some(54.3)),
        linha("outro-numero", Some(54.3)),
        linha("sem-conversao", None),
    ];
    std::fs::write(pasta.join("transacoes.jsonl"), brutos.join("\n")).unwrap();
    let c = Connection::open(cofre.join("inventario.sqlite")).unwrap();
    c.execute_batch(
        "INSERT INTO fonte (id, tipo, descricao) VALUES ('f', 'conexao', 'x');
         INSERT INTO ciclo (id, inicio, fim) VALUES ('2026-02', '2026-02-20', '2026-03-19');",
    )
    .unwrap();
    for (id, valor) in [
        ("errado", -1_000),
        ("corrigido-a-mao", -1_000),
        ("outro-numero", -777),
        ("sem-conversao", -1_000),
    ] {
        c.execute(
            "INSERT INTO registro (external_ref, fonte_id, tipo, data, data_tipo, ciclo_id,
               valor_centavos, extraido_por, estado)
             VALUES ('pluggy:txn_' || ?1, 'f', 'compra', '2026-03-10', 'compra', '2026-02',
               ?2, 'pluggy-sync', 'extraido')",
            rusqlite::params![id, valor],
        )
        .unwrap();
    }
    c.execute_batch(
        "INSERT INTO decisao (alvo_tipo, alvo_id, campo, depois, autor)
         SELECT 'registro', id, 'data_e_valor', '{\"valor_centavos\":-1000}', 'usuario'
           FROM registro WHERE external_ref = 'pluggy:txn_corrigido-a-mao';",
    )
    .unwrap();
    let valores = |c: &Connection| -> Vec<i64> {
        let mut q = c
            .prepare("SELECT valor_centavos FROM registro ORDER BY id")
            .unwrap();
        q.query_map([], |l| l.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let antes = vec![-1_000, -1_000, -777, -1_000];
    let depois = vec![-5_430, -1_000, -777, -1_000];
    assert_eq!(converter_pelos_brutos(cofre, true).unwrap(), 1);
    assert_eq!(valores(&c), antes);
    assert_eq!(converter_pelos_brutos(cofre, false).unwrap(), 1);
    assert_eq!(valores(&c), depois);
    assert_eq!(converter_pelos_brutos(cofre, false).unwrap(), 0);

    // O log refaz a correção sobre o fato antigo.
    c.execute_batch(
        "UPDATE registro SET valor_centavos = -1000 WHERE external_ref = 'pluggy:txn_errado'",
    )
    .unwrap();
    let mut c = c;
    let t = c.transaction().unwrap();
    sbf_inventario::projecao::reprojetar(&t).unwrap();
    t.commit().unwrap();
    assert_eq!(valores(&c), depois);
}

#[test]
fn a_coleta_converte_o_que_ja_estava_e_deixa_de_fora_o_que_espera_conversao() {
    let cen = cenario();
    let api = |convertido: Option<f64>| {
        let mut f = Falsa::default();
        for (k, v) in [
            (
                "/items/i1",
                json!({"lastUpdatedAt": "2026-03-20T12:00:00Z"}),
            ),
            (
                "/accounts?i1",
                json!({"results": [{"id": "cart", "name": "CARTAO EXEMPLO", "type": "CREDIT",
                    "currencyCode": "BRL"}]}),
            ),
            (
                "/v2/transactions?cart",
                json!({"results": [
                    {"id": "us", "type": "DEBIT", "amount": 10, "currencyCode": "USD",
                     "amountInAccountCurrency": convertido, "date": "2026-03-10"}]}),
            ),
        ] {
            f.respostas.insert(k.to_owned(), v);
        }
        f
    };
    let valor = "SELECT CAST(coalesce(sum(valor_centavos), 0) AS TEXT) FROM registro";
    let r = cen
        .rodar(&api(None), "2026-03-20", &Opcoes::default())
        .unwrap();
    assert_eq!((r.a_espera, r.erros, r.contagem.novos), (1, 0, 0));

    let r = cen
        .rodar(&api(Some(54.3)), "2026-03-21", &Opcoes::default())
        .unwrap();
    assert_eq!((r.contagem.novos, r.contagem.convertidos), (1, 0));
    assert_eq!(cen.texto(valor), "-5430");

    // Como a versão anterior gravava.
    Connection::open(cen.cofre.join("inventario.sqlite"))
        .unwrap()
        .execute_batch("UPDATE registro SET valor_centavos = -1000")
        .unwrap();
    for esperados in [1, 0] {
        let r = cen
            .rodar(&api(Some(54.3)), "2026-03-22", &Opcoes::default())
            .unwrap();
        assert_eq!(r.contagem.convertidos, esperados);
        assert_eq!(cen.texto(valor), "-5430");
    }
}
