//! A prova de um Pix no comprovante (spec 18, F4): o CPF do favorecido (mascarado no
//! comprovante) como prova a mais, e o ID do Pix como chave: o mesmo Pix não é prova duas
//! vezes. Cofre temporário e dados fictícios; nenhuma IA.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use rusqlite::Connection;
use sbf_inventario::banco::Inventario;
use sbf_pdf::{ErroDeFonte, FonteDeSegredos};
use sbf_planejamento::{
    Alteracao, AlvoDoDocumento, Autor, Banco, Centavos, Certeza, Competencia, Fonte, Frequencia,
    IdOcorrencia, Natureza, NovoRecorrente, Planejamento, PlanejamentoSqlite, Prazo, SemSaldos,
    Versao,
};
use sbf_reconhecimento::regras::ARQUIVO_DAS_REGRAS;
use sbf_reconhecimento::{Reconhecedor, ReconhecedorDoCofre, Resultado, Sugestao};
use sbf_regras::catalogo::{Catalogo, NovaVersao};
use sbf_regras::definicao::{
    Condicao, Definicao, Extracao, FonteDaExtracao, Formato, ModeloDeProposta,
};
use sbf_regras::{Autor as AutorDaRegra, Quem};
use zeroize::Zeroizing;

const CONTA: &str = "Banco Exemplo 000000-1";
const DOC: &str = "000.000.000-00";
const OUTRO_DOC: &str = "111.111.111-11";
const ID_DO_PIX: &str = "E00000000202611101432ABCDE12345";

struct Segredos;

impl FonteDeSegredos for Segredos {
    fn cpf(&self) -> Result<Zeroizing<String>, ErroDeFonte> {
        Ok(Zeroizing::new("52998224725".to_owned()))
    }
    fn senha_propria(&self, _: &str) -> Result<Zeroizing<String>, ErroDeFonte> {
        Err(ErroDeFonte::SemSenhaPropria)
    }
}

struct Cenario {
    _raiz: tempfile::TempDir,
    cofre: PathBuf,
    soltos: PathBuf,
}

fn cenario() -> Cenario {
    let raiz = tempfile::tempdir().expect("raiz");
    let cofre = raiz.path().join("cofre");
    let soltos = raiz.path().join("soltos");
    std::fs::create_dir_all(&cofre).expect("cofre");
    std::fs::create_dir_all(&soltos).expect("soltos");
    let mut inventario = Inventario::abrir(cofre.join("inventario.sqlite")).expect("abrir");
    inventario
        .migrar(raiz.path().join("copia.sqlite"))
        .expect("migrar");
    Cenario {
        _raiz: raiz,
        cofre,
        soltos,
    }
}

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

impl Cenario {
    fn conexao(&self) -> Connection {
        Connection::open(self.cofre.join("inventario.sqlite")).expect("abrir")
    }

    fn solto(&self, nome: &str, conteudo: &str) -> PathBuf {
        let c = self.soltos.join(nome);
        std::fs::write(&c, conteudo).expect("escrever");
        c
    }

    fn sem_regras(&self) -> ReconhecedorDoCofre {
        ReconhecedorDoCofre::novo(&self.cofre, Arc::new(Segredos), None)
    }

    fn com_regras(&self) -> ReconhecedorDoCofre {
        self.sem_regras().com_regras(None)
    }

    fn rodar(&self, r: &ReconhecedorDoCofre, caminho: &Path) -> Resultado {
        r.reconhecer(caminho, &mut |_| {}, &AtomicBool::new(false))
            .expect("reconhecer")
    }

    fn plan(&self) -> PlanejamentoSqlite {
        let banco = Banco::abrir(self.cofre.join("planejamento.sqlite")).expect("banco");
        PlanejamentoSqlite::novo(banco, Box::new(SemSaldos))
    }

    /// Um recorrente mensal fictício; devolve o id.
    fn criar(
        &self,
        nome: &str,
        natureza: Natureza,
        valor: i64,
        dia: u8,
        conta: Option<&str>,
    ) -> String {
        let mut plan = self.plan();
        plan.aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: nome.into(),
                    grupo: "Casa".into(),
                    subgrupo: None,
                    posicao: 0,
                    natureza,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: comp(2026, 1),
                        valor: Some(Centavos(valor)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal { dia },
                        conta: conta.map(str::to_owned),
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

    fn mapear_conta(&self) {
        self.plan()
            .aplicar(
                Alteracao::MapearConta {
                    codigo: "CX-0001".into(),
                    conta_do_extrato: Some(CONTA.into()),
                },
                Autor::Usuario,
            )
            .expect("mapear");
    }

    /// Um débito no extrato do inventário (a Pluggy), com o favorecido à parte.
    fn debito(&self, id: &str, data: &str, centavos: i64, nome: Option<&str>, doc: Option<&str>) {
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

    fn catalogo(&self) -> Catalogo {
        Catalogo::abrir(&self.cofre.join(ARQUIVO_DAS_REGRAS)).expect("catalogo")
    }

    /// Salva e ativa (pelo usuário) uma regra.
    fn instalar(&self, nova: NovaVersao) {
        let mut c = self.catalogo();
        let v = c.salvar_rascunho(nova).expect("rascunho");
        c.ativar(&v.regra, v.versao, &Quem::Usuario, None)
            .expect("ativar");
    }
}

fn extracao(regex: &str, formato: Formato) -> Extracao {
    Extracao {
        regex: regex.to_owned(),
        grupo: 1,
        formato,
        fonte: FonteDaExtracao::Texto,
    }
}

fn regra_do_comprovante() -> NovaVersao {
    let mut d = Definicao::simples("comprovante", "comprovante pix");
    d.detectar
        .todos
        .push(Condicao::Contem("banco exemplo".into()));
    d.extrair.insert(
        "valor_centavos".into(),
        extracao(r"Valor:\s*R\$\s*([\d.,]+)", Formato::Centavos),
    );
    d.extrair.insert(
        "data".into(),
        extracao(r"Data:\s*(\d{2}/\d{2}/\d{4})", Formato::Data),
    );
    d.extrair.insert(
        "conta".into(),
        extracao(r"Conta de origem:\s*(.+)", Formato::Texto),
    );
    d.extrair.insert(
        "documento_favorecido".into(),
        extracao(r"CPF:\s*([\d.*\-]{11,18})", Formato::Texto),
    );
    d.extrair.insert(
        "id_transacao".into(),
        extracao(r"ID da transação:\s*([A-Za-z0-9]{20,40})", Formato::Texto),
    );
    d.obrigatorios = vec!["valor_centavos".into(), "data".into()];
    d.propor = vec![ModeloDeProposta::ProvarRegistro { janela_dias: 2 }];
    NovaVersao {
        regra: "comprovante-pix-banco-exemplo".to_owned(),
        nome: "comprovante".to_owned(),
        definicao: d,
        script: None,
        autor: AutorDaRegra::Usuario,
        motivo: "teste".to_owned(),
    }
}

/// O comprovante fictício: `cpf` e `conta` entram só se vierem; a autenticação muda de um
/// arquivo para o outro (o código de autenticação nunca é o ID do Pix).
fn comprovante(cpf: Option<&str>, conta: bool, id: Option<&str>, autenticacao: &str) -> String {
    let mut t = String::from(
        "Banco Exemplo\nComprovante PIX\nFavorecido: Fulana de Tal\nValor: R$ 187,50\nData: 12/11/2026\n",
    );
    if let Some(c) = cpf {
        t.push_str(&format!("CPF: {c}\n"));
    }
    if conta {
        t.push_str("Conta de origem: Banco Exemplo 000000-1\n");
    }
    if let Some(i) = id {
        t.push_str(&format!("ID da transação: {i}\n"));
    }
    t.push_str(&format!("Autenticação: {autenticacao}\n"));
    t
}

fn da_regra(r: &Resultado) -> Option<&Sugestao> {
    r.sugestoes.iter().find(|s| s.da_regra().is_some())
}

fn provas(s: &Sugestao) -> u8 {
    match s {
        Sugestao::ProvarRegistro { provas, .. } => *provas,
        outra => panic!("{outra:?}"),
    }
}

fn movimento_da(s: &Sugestao) -> &str {
    match s {
        Sugestao::ProvarRegistro { movimento, .. } => &movimento.movimento,
        outra => panic!("{outra:?}"),
    }
}

fn instalada() -> Cenario {
    let c = cenario();
    c.instalar(regra_do_comprovante());
    c
}

#[test]
fn o_cpf_do_comprovante_escolhe_entre_dois_debitos_iguais() {
    let c = instalada();
    c.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Beltrana"),
        Some(OUTRO_DOC),
    );
    c.debito(
        "pluggy:txn_b",
        "2026-11-12",
        18_750,
        Some("Fulana de Tal"),
        Some(DOC),
    );
    let texto = comprovante(Some("***.000.000-**"), false, None, "AUT0001");

    let r = c.rodar(&c.com_regras(), &c.solto("c.txt", &texto));

    let s = da_regra(&r).expect("o favorecido desempata");
    assert_eq!(movimento_da(s), "pluggy:txn_b");
    // Documento, valor e o favorecido que bate (sem conta no comprovante).
    assert_eq!(provas(s), 3);
}

#[test]
fn dois_pix_do_mesmo_cpf_com_valor_e_data_iguais_exigem_escolha() {
    // F4-CA-06: sem ID do Pix, nem o CPF separa dois Pix iguais; nada é ligado sozinho.
    let c = instalada();
    c.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Fulana de Tal"),
        Some(DOC),
    );
    c.debito(
        "pluggy:txn_b",
        "2026-11-13",
        18_750,
        Some("Fulana de Tal"),
        Some(DOC),
    );
    let texto = comprovante(Some("***.000.000-**"), false, None, "AUT0001");

    let r = c.rodar(&c.com_regras(), &c.solto("c.txt", &texto));

    assert!(da_regra(&r).is_none(), "{:?}", r.sugestoes);
    assert!(r.avisos.iter().any(|a| a.contains("único débito")));
}

#[test]
fn o_cpf_que_diverge_descarta_o_debito() {
    let c = instalada();
    c.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Beltrana"),
        Some(OUTRO_DOC),
    );
    let texto = comprovante(Some("***.000.000-**"), false, None, "AUT0001");

    let r = c.rodar(&c.com_regras(), &c.solto("c.txt", &texto));

    assert!(da_regra(&r).is_none(), "{:?}", r.sugestoes);
    assert!(r.avisos.iter().any(|a| a.contains("único débito")));
}

#[test]
fn debito_sem_documento_nao_diz_nada_e_sem_cpf_no_comprovante_vale_o_de_antes() {
    let c = instalada();
    c.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Fulana de Tal"),
        None,
    );
    let com_cpf = comprovante(Some("***.000.000-**"), false, None, "AUT0001");
    let r = c.rodar(&c.com_regras(), &c.solto("c1.txt", &com_cpf));
    assert_eq!(provas(da_regra(&r).expect("sem base, segue")), 2);

    let c2 = instalada();
    c2.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Fulana de Tal"),
        Some(DOC),
    );
    let sem_cpf = comprovante(None, false, None, "AUT0001");
    let r = c2.rodar(&c2.com_regras(), &c2.solto("c2.txt", &sem_cpf));
    assert_eq!(provas(da_regra(&r).expect("sem cpf, segue")), 2);
}

#[test]
fn mascara_com_poucos_digitos_nao_descarta() {
    let c = instalada();
    c.debito(
        "pluggy:txn_a",
        "2026-11-12",
        18_750,
        Some("Beltrana"),
        Some(OUTRO_DOC),
    );
    let texto = comprovante(Some("***.***.0**-**"), false, None, "AUT0001");
    let r = c.rodar(&c.com_regras(), &c.solto("c.txt", &texto));
    assert_eq!(provas(da_regra(&r).expect("pouca base não descarta")), 2);
}

/// O débito já está conciliado a uma ocorrência: é nela que o comprovante se anexa.
fn com_debito_conciliado() -> (Cenario, IdOcorrencia) {
    let c = instalada();
    let id = c.criar("Diarista", Natureza::Saida, 18_750, 12, Some("CX-0001"));
    c.mapear_conta();
    c.debito(
        "pluggy:txn_1",
        "2026-11-12",
        18_750,
        Some("Fulana de Tal"),
        Some(DOC),
    );
    let ocorrencia = IdOcorrencia {
        recorrente: id,
        competencia: comp(2026, 11),
        parcela: None,
    };
    c.plan()
        .aplicar(
            Alteracao::Conciliar {
                conciliacao: sbf_planejamento::Conciliacao {
                    ocorrencia: ocorrencia.clone(),
                    movimento: "pluggy:txn_1".into(),
                    valor: Centavos(18_750),
                    data: sbf_planejamento::Data::nova(2026, 11, 12).unwrap(),
                    confirmada: true,
                },
            },
            Autor::Usuario,
        )
        .unwrap();
    (c, ocorrencia)
}

fn ligar(c: &Cenario, r: &Resultado, s: &Sugestao) {
    let mut plan = c.plan();
    for a in s.alteracoes(&r.sha256, &r.nome, 0, None) {
        plan.aplicar(a, Autor::Usuario).expect("aplicar");
    }
}

#[test]
fn o_mesmo_id_do_pix_e_a_mesma_prova_mesmo_com_outro_arquivo() {
    let (c, ocorrencia) = com_debito_conciliado();
    let alvo = AlvoDoDocumento::Ocorrencia { id: ocorrencia };
    let primeiro = comprovante(Some("***.000.000-**"), true, Some(ID_DO_PIX), "AUT0001");
    let r1 = c.rodar(&c.com_regras(), &c.solto("c1.txt", &primeiro));
    ligar(&c, &r1, da_regra(&r1).expect("prova o débito"));
    assert_eq!(c.plan().documentos(&alvo).unwrap().len(), 1);

    // Um print do mesmo comprovante: outro arquivo (outro sha256), o mesmo ID do Pix.
    let segundo = comprovante(Some("***.000.000-**"), true, Some(ID_DO_PIX), "AUT9999");
    let r2 = c.rodar(&c.com_regras(), &c.solto("c2.txt", &segundo));
    assert_ne!(r1.sha256, r2.sha256);
    assert!(da_regra(&r2).is_none(), "{:?}", r2.sugestoes);
    assert!(
        r2.avisos.iter().any(|a| a.contains("mesmo ID do Pix")),
        "{:?}",
        r2.avisos
    );
    assert_eq!(c.plan().documentos(&alvo).unwrap().len(), 1, "uma prova só");
}

#[test]
fn a_autenticacao_nunca_casa_nada() {
    let (c, _) = com_debito_conciliado();
    // Sem ID do Pix, nem a mesma autenticação faz um arquivo diferente virar "o mesmo".
    let primeiro = comprovante(Some("***.000.000-**"), true, None, "AUT0001");
    let r1 = c.rodar(&c.com_regras(), &c.solto("c1.txt", &primeiro));
    ligar(&c, &r1, da_regra(&r1).expect("prova o débito"));
    let segundo = comprovante(Some("***.000.000-**"), true, None, "AUT0001 ");
    let r2 = c.rodar(&c.com_regras(), &c.solto("c2.txt", &segundo));
    assert!(da_regra(&r2).is_some(), "sem ID do Pix, é outro documento");
}

#[test]
fn id_do_pix_diferente_e_outra_prova() {
    let (c, _) = com_debito_conciliado();
    let primeiro = comprovante(Some("***.000.000-**"), true, Some(ID_DO_PIX), "AUT0001");
    let r1 = c.rodar(&c.com_regras(), &c.solto("c1.txt", &primeiro));
    ligar(&c, &r1, da_regra(&r1).expect("prova o débito"));
    let outro = comprovante(
        Some("***.000.000-**"),
        true,
        Some("E00000000202611101433ZZZZZ99999"),
        "AUT0002",
    );
    let r2 = c.rodar(&c.com_regras(), &c.solto("c2.txt", &outro));
    assert!(da_regra(&r2).is_some());
}
