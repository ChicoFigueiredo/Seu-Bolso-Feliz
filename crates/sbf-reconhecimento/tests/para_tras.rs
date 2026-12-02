//! Procurar para trás (spec 18, D9, F4-CA-06, 07, 08): os outros Pix do mesmo favorecido no
//! histórico todo. Cofre temporário e dados fictícios ("Diarista", "Fulana de Tal", documento
//! "000.000.000-00"); nenhuma IA.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use rusqlite::Connection;
use sbf_inventario::banco::Inventario;
use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Conciliacao, Data, Fonte, Frequencia,
    IdOcorrencia, Natureza, NovoRecorrente, Planejamento, PlanejamentoSqlite, Prazo, SemSaldos,
    Versao,
};
use sbf_planilha::movimentos::MovimentosDaPluggy;
use sbf_reconhecimento::para_tras::{
    Alvo, Pista, ResultadoParaTras, documentos_do_compromisso, procurar_para_tras,
    procurar_para_tras_com_pistas,
};

const CONTA: &str = "Banco Exemplo 000000-1";
const DOC: &str = "000.000.000-00";
const OUTRO_DOC: &str = "111.111.111-11";

struct Cenario {
    _raiz: tempfile::TempDir,
    cofre: PathBuf,
}

fn cenario() -> Cenario {
    let raiz = tempfile::tempdir().expect("raiz");
    let cofre = raiz.path().join("cofre");
    std::fs::create_dir_all(&cofre).expect("cofre");
    let mut inventario = Inventario::abrir(cofre.join("inventario.sqlite")).expect("abrir");
    inventario
        .migrar(raiz.path().join("copia.sqlite"))
        .expect("migrar");
    Cenario { _raiz: raiz, cofre }
}

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

fn dia(m: u8, d: u8) -> Data {
    Data::nova(2026, m, d).unwrap()
}

fn hoje() -> Data {
    dia(12, 2)
}

fn oc(recorrente: &str, mes: u8) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: recorrente.to_owned(),
        competencia: comp(2026, mes),
        parcela: None,
    }
}

impl Cenario {
    fn conexao(&self) -> Connection {
        Connection::open(self.cofre.join("inventario.sqlite")).expect("abrir")
    }

    fn fonte(&self) -> MovimentosDaPluggy {
        MovimentosDaPluggy::do_cofre(&self.cofre)
    }

    fn plan(&self) -> PlanejamentoSqlite {
        let banco = Banco::abrir(self.cofre.join("planejamento.sqlite")).expect("banco");
        PlanejamentoSqlite::novo(banco, Box::new(SemSaldos)).com_movimentos(Box::new(self.fonte()))
    }

    /// Um compromisso mensal de saída, desde agosto de 2026.
    fn criar(&self, nome: &str, valor: i64, dia: u8) -> String {
        let mut plan = self.plan();
        plan.aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: nome.into(),
                    grupo: "Casa".into(),
                    subgrupo: None,
                    posicao: 0,
                    natureza: Natureza::Saida,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: comp(2026, 8),
                        valor: Some(Centavos(valor)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal { dia },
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
        .expect("criar");
        plan.recorrentes(false)
            .expect("lista")
            .into_iter()
            .find(|r| r.nome == nome)
            .expect("criado")
            .id
    }

    /// Um débito no extrato, com o favorecido nas colunas à parte.
    fn pix(&self, id: &str, data: &str, centavos: i64, nome: &str, doc: &str) {
        let conn = self.conexao();
        conn.execute(
            "INSERT OR IGNORE INTO fonte (id, tipo, descricao)
             VALUES ('conexao:pluggy', 'conexao', 'x')",
            [],
        )
        .expect("fonte");
        conn.execute(
            "INSERT INTO registro (external_ref, fonte_id, tipo, data, data_tipo, valor_centavos,
                                   descricao_original, conta_provavel, extraido_por,
                                   contraparte, contraparte_doc)
             VALUES (?1, 'conexao:pluggy', 'debito', ?2, 'pagamento', ?3, 'PIX ENVIADO', ?4,
                     'pluggy@1', ?5, ?6)",
            rusqlite::params![id, data, -centavos, CONTA, nome, doc],
        )
        .expect("registro");
    }

    fn conciliar(&self, ocorrencia: &IdOcorrencia, movimento: &str, valor: i64, data: Data) {
        self.plan()
            .aplicar(
                Alteracao::Conciliar {
                    conciliacao: Conciliacao {
                        ocorrencia: ocorrencia.clone(),
                        movimento: movimento.into(),
                        valor: Centavos(valor),
                        data,
                        confirmada: true,
                    },
                },
                Autor::Usuario,
            )
            .expect("conciliar");
    }

    fn procurar(&self, alvo: &Alvo) -> ResultadoParaTras {
        procurar_para_tras(&self.plan(), &self.fonte(), alvo, hoje()).expect("procurar")
    }
}

fn ids(achados: &[sbf_reconhecimento::para_tras::Achado]) -> Vec<&str> {
    achados
        .iter()
        .map(|a| a.movimento.movimento.as_str())
        .collect()
}

/// A Diarista de R$ 600,00 (dia 25) com o Pix de outubro já conciliado, que é de onde o CPF
/// vem. Os Pix das outras competências estão soltos no extrato.
fn com_diarista() -> (Cenario, String) {
    let c = cenario();
    let id = c.criar("Diarista", 60_000, 25);
    c.pix("pluggy:txn_out", "2026-10-24", 60_000, "Fulana de Tal", DOC);
    c.conciliar(&oc(&id, 10), "pluggy:txn_out", 60_000, dia(10, 24));
    (c, id)
}

#[test]
fn exata_por_um_debito_e_exata_pela_soma_da_competencia() {
    let (c, id) = com_diarista();
    // Agosto: quatro Pix de R$ 150,00 que somam o previsto.
    for (n, d) in ["06", "13", "20", "27"].iter().enumerate() {
        c.pix(
            &format!("pluggy:txn_ago{n}"),
            &format!("2026-08-{d}"),
            15_000,
            "Fulana de Tal",
            DOC,
        );
    }
    // Setembro: o Pix do valor e um Pix a mais, de outro valor.
    c.pix("pluggy:txn_set", "2026-09-24", 60_000, "Fulana de Tal", DOC);
    c.pix(
        "pluggy:txn_set_extra",
        "2026-09-10",
        4_000,
        "Fulana de Tal",
        DOC,
    );

    let r = c.procurar(&Alvo::Compromisso(id.clone()));

    assert_eq!(
        ids(&r.exatas),
        [
            "pluggy:txn_ago0",
            "pluggy:txn_ago1",
            "pluggy:txn_ago2",
            "pluggy:txn_ago3",
            "pluggy:txn_set",
        ]
    );
    let agosto: Vec<_> = r
        .exatas
        .iter()
        .filter(|a| a.ocorrencia == oc(&id, 8))
        .collect();
    assert_eq!(agosto.len(), 4);
    assert!(agosto.iter().all(|a| a.debitos_do_conjunto == 4));
    let setembro = r
        .exatas
        .iter()
        .find(|a| a.ocorrencia == oc(&id, 9))
        .unwrap();
    assert_eq!(setembro.debitos_do_conjunto, 1);
    assert_eq!(setembro.nome, "Diarista");
    // O Pix a mais de setembro não é de nenhuma lista: não fecha nada e a ocorrência já tem
    // o seu conjunto exato.
    assert!(r.ambiguas.is_empty(), "{:?}", ids(&r.ambiguas));
    // O de outubro já está conciliado ao compromisso.
    assert_eq!(r.ja_ligadas, 1);
}

#[test]
fn dois_pix_iguais_ou_valor_que_nao_fecha_sao_ambiguos() {
    let (c, id) = com_diarista();
    // Novembro: dois Pix de R$ 600,00 (qual é o da ocorrência?).
    c.pix(
        "pluggy:txn_nov1",
        "2026-11-23",
        60_000,
        "Fulana de Tal",
        DOC,
    );
    c.pix(
        "pluggy:txn_nov2",
        "2026-11-26",
        60_000,
        "Fulana de Tal",
        DOC,
    );
    // Setembro: um Pix que não fecha o previsto.
    c.pix("pluggy:txn_set", "2026-09-24", 13_000, "Fulana de Tal", DOC);

    let r = c.procurar(&Alvo::Ocorrencia(oc(&id, 11)));

    assert!(r.exatas.is_empty(), "{:?}", ids(&r.exatas));
    assert_eq!(
        ids(&r.ambiguas),
        ["pluggy:txn_set", "pluggy:txn_nov1", "pluggy:txn_nov2"]
    );
    let set = &r.ambiguas[0];
    assert_eq!(set.ocorrencia, oc(&id, 9));
    assert_eq!(set.diferenca, Some(Centavos(13_000 - 60_000)));
    assert!(set.motivo.as_deref().unwrap().contains("não fecha"));
    let nov = &r.ambiguas[1];
    assert_eq!(nov.ocorrencia, oc(&id, 11));
    assert!(nov.motivo.as_deref().unwrap().contains("mais de um Pix"));
}

#[test]
fn nada_de_outro_documento_nem_de_outro_compromisso_entra() {
    let (c, id) = com_diarista();
    // Mesmo valor, outro favorecido: fora.
    c.pix(
        "pluggy:txn_outro",
        "2026-09-24",
        60_000,
        "Beltrana",
        OUTRO_DOC,
    );
    // O Pix da Fulana já conciliado a outro compromisso: não é desta busca.
    let outro = c.criar("Faxina", 60_000, 24);
    c.pix(
        "pluggy:txn_faxina",
        "2026-09-24",
        60_000,
        "Fulana de Tal",
        DOC,
    );
    c.conciliar(&oc(&outro, 9), "pluggy:txn_faxina", 60_000, dia(9, 24));

    let r = c.procurar(&Alvo::Compromisso(id));

    assert!(r.vazio(), "{:?} {:?}", ids(&r.exatas), ids(&r.ambiguas));
    assert_eq!(r.ja_ligadas, 1, "só o de outubro, que é da Diarista");
}

#[test]
fn par_desfeito_nao_volta_e_proposta_aberta_conta_como_ja_ligada() {
    let (c, id) = com_diarista();
    c.pix("pluggy:txn_set", "2026-09-24", 60_000, "Fulana de Tal", DOC);
    c.pix("pluggy:txn_nov", "2026-11-24", 60_000, "Fulana de Tal", DOC);
    // Setembro: o usuário conciliou e desfez.
    c.conciliar(&oc(&id, 9), "pluggy:txn_set", 60_000, dia(9, 24));
    c.plan()
        .aplicar(
            Alteracao::Desconciliar {
                ocorrencia: oc(&id, 9),
                movimento: "pluggy:txn_set".into(),
            },
            Autor::Usuario,
        )
        .unwrap();
    // Novembro: já há uma proposta esperando.
    c.plan()
        .propor(
            Alteracao::Conciliar {
                conciliacao: Conciliacao {
                    ocorrencia: oc(&id, 11),
                    movimento: "pluggy:txn_nov".into(),
                    valor: Centavos(60_000),
                    data: dia(11, 24),
                    confirmada: true,
                },
            },
            "rita",
            "chave-1",
        )
        .unwrap();

    let r = c.procurar(&Alvo::Compromisso(id));

    assert!(r.vazio(), "{:?} {:?}", ids(&r.exatas), ids(&r.ambiguas));
    assert_eq!(r.ja_ligadas, 2, "outubro conciliado e novembro proposto");
}

#[test]
fn sem_debito_conciliado_o_cpf_vem_da_pista_do_comprovante() {
    let c = cenario();
    let id = c.criar("Diarista", 60_000, 25);
    c.pix("pluggy:txn_set", "2026-09-24", 60_000, "Fulana de Tal", DOC);
    c.pix(
        "pluggy:txn_outra",
        "2026-09-24",
        60_000,
        "Beltrana",
        OUTRO_DOC,
    );

    // Sem conciliação nem pista, não há como saber de quem é o Pix.
    let sem = c.procurar(&Alvo::Compromisso(id.clone()));
    assert!(sem.vazio() && sem.ja_ligadas == 0);

    let pista = Pista {
        favorecido: Some("Fulana de Tal".into()),
        documento_mascarado: Some("***.000.000-**".into()),
    };
    let r = procurar_para_tras_com_pistas(
        &c.plan(),
        &c.fonte(),
        &Alvo::Compromisso(id.clone()),
        std::slice::from_ref(&pista),
        hoje(),
    )
    .unwrap();
    assert_eq!(ids(&r.exatas), ["pluggy:txn_set"]);

    let docs = documentos_do_compromisso(
        &c.plan(),
        &c.fonte(),
        &Alvo::Compromisso(id),
        &[pista],
        hoje(),
    )
    .unwrap();
    assert_eq!(docs.into_iter().collect::<Vec<_>>(), ["00000000000"]);
}

#[test]
fn pista_que_serve_a_dois_documentos_nao_adivinha() {
    let c = cenario();
    let id = c.criar("Diarista", 60_000, 25);
    // Dois favorecidos de mesmo nome e mesmos seis dígitos visíveis.
    c.pix(
        "pluggy:txn_a",
        "2026-09-24",
        60_000,
        "Fulana de Tal",
        "000.123.456-00",
    );
    c.pix(
        "pluggy:txn_b",
        "2026-09-25",
        60_000,
        "Fulana de Tal",
        "999.123.456-11",
    );
    let pista = Pista {
        favorecido: Some("Fulana de Tal".into()),
        documento_mascarado: Some("***.123.456-**".into()),
    };
    let r = procurar_para_tras_com_pistas(
        &c.plan(),
        &c.fonte(),
        &Alvo::Compromisso(id),
        &[pista],
        hoje(),
    )
    .unwrap();
    assert!(r.vazio());
}

#[test]
fn compromisso_que_nao_existe_e_erro_sem_dado_sensivel() {
    let c = cenario();
    let e = procurar_para_tras(
        &c.plan(),
        &c.fonte(),
        &Alvo::Compromisso("nao-existe".into()),
        hoje(),
    )
    .unwrap_err();
    assert!(!e.contains(DOC));
}
