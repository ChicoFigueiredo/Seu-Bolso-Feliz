//! Os vigias no serviço (spec 19 §3): rodar, desfazer, responder, luzes e rascunhos.
//! Dados fictícios.

use std::sync::{Arc, Mutex};

use sbf_planejamento::{
    Achado, Alteracao, Assinatura, Autor, Banco, Centavos, Certeza, ColetaDaFonte, Competencia,
    Conciliacao, Data, DocumentoAchado, EstadoDaOcorrencia, EstadoDoVigia, Faixa, Filtro, Fonte,
    FonteDeColetas, FonteDeDocumentos, FonteDeMovimentos, Frequencia, IdOcorrencia, LuzDaProva,
    Motivo, MovimentoDoExtrato, Natureza, NovoRecorrente, Ocorrencia, OrigemDoPagamento, Periodo,
    Planejamento, PlanejamentoSqlite, Prazo, Procura, Quem, Resposta, SemSaldos, Versao, Vigia,
};

const HOJE: Data = Data {
    ano: 2026,
    mes: 11,
    dia: 16,
};

/// 2026-11-16 12:00 UTC.
const RELOGIO: i64 = 1_794_830_400;

fn comp(mes: u8) -> Competencia {
    Competencia { ano: 2026, mes }
}

fn dia(mes: u8, d: u8) -> Data {
    Data::nova(2026, mes, d).expect("data")
}

#[derive(Clone, Default)]
struct Extrato(Arc<Mutex<Vec<MovimentoDoExtrato>>>);

impl Extrato {
    fn por(&self, id: &str, data: Data, valor: i64) {
        self.0.lock().expect("trava").push(MovimentoDoExtrato {
            movimento: id.to_owned(),
            data,
            valor: Centavos(valor),
            conta_do_extrato: "BANCO EXEMPLO".to_owned(),
            descricao: "PIX ENVIADO PROVEDOR EXEMPLO".to_owned(),
            tipo: "debito".to_owned(),
            contraparte: None,
            contraparte_doc: None,
            cnpj_do_comerciante: None,
        });
    }
}

impl FonteDeMovimentos for Extrato {
    fn movimentos(&self, de: Data, ate: Data) -> Vec<MovimentoDoExtrato> {
        let todos = self.0.lock().expect("trava");
        todos
            .iter()
            .filter(|m| de <= m.data && m.data <= ate)
            .cloned()
            .collect()
    }
}

struct Documentos(Vec<DocumentoAchado>);

impl FonteDeDocumentos for Documentos {
    fn documentos(&self, _desde: Data) -> Vec<DocumentoAchado> {
        self.0.clone()
    }
}

struct Coletas(Option<i64>);

impl FonteDeColetas for Coletas {
    fn coletas(&self) -> Vec<ColetaDaFonte> {
        vec![ColetaDaFonte {
            fonte: "pluggy".to_owned(),
            conta_do_extrato: None,
            dado_ate: self.0,
            erro: None,
        }]
    }
}

fn comprovante(valor: i64) -> DocumentoAchado {
    DocumentoAchado {
        sha256: "a".repeat(64),
        nome: "comprovante.pdf".into(),
        tipo: "comprovante".into(),
        favorecido: Some("Provedor Exemplo".into()),
        doc: None,
        valor: Some(Centavos(valor)),
        data: Some(dia(11, 9)),
        vencimento: None,
        competencia: None,
        comprova_pagamento: true,
        canal_filtrado: true,
        chegou: None,
    }
}

fn servico(extrato: &Extrato) -> PlanejamentoSqlite {
    let mut s = PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos))
        .com_movimentos(Box::new(extrato.clone()))
        .com_relogio(|| RELOGIO);
    s.definir_inicio_do_acompanhamento(dia(11, 1))
        .expect("início");
    s
}

fn novo(nome: &str) -> NovoRecorrente {
    NovoRecorrente {
        nome: nome.into(),
        grupo: "Geral".into(),
        subgrupo: None,
        posicao: 1,
        natureza: Natureza::Saida,
        prazo: Prazo::SemFim,
        primeira_versao: Versao {
            id: String::new(),
            desde: comp(11),
            valor: Some(Centavos(10_000)),
            certeza: Certeza::Confirmado,
            fonte: Fonte::Usuario,
            frequencia: Frequencia::Mensal { dia: 10 },
            conta: None,
            centro: None,
            fornecedor: None,
            categoria: None,
            nota: None,
        },
    }
}

fn criar(s: &mut PlanejamentoSqlite, nome: &str) -> String {
    s.aplicar(
        Alteracao::CriarRecorrente {
            recorrente: novo(nome),
            origem: None,
        },
        Autor::Usuario,
    )
    .expect("criar")
    .alvo
}

fn vigiar(s: &mut PlanejamentoSqlite, recorrente: &str, procura: Procura) {
    s.aplicar(
        Alteracao::DefinirVigias {
            recorrente: recorrente.into(),
            desde: comp(11),
            vigias: Some(vec![Vigia {
                id: "v1".into(),
                estado: EstadoDoVigia::Ativo,
                procura,
                faixa: Some(Faixa {
                    de: Centavos(9_000),
                    ate: Centavos(11_000),
                }),
            }]),
        },
        Autor::Usuario,
    )
    .expect("vigiar");
}

fn do_banco() -> Procura {
    Procura::Banco {
        conta: None,
        quem: Quem {
            texto: Some("provedor exemplo".into()),
            ..Quem::default()
        },
    }
}

fn ocorrencia(s: &PlanejamentoSqlite, recorrente: &str) -> Ocorrencia {
    s.controle(&Periodo::MesCivil(comp(11)), Filtro::Todos, None, HOJE)
        .expect("controle")
        .linhas
        .into_iter()
        .find(|o| o.id.recorrente == recorrente)
        .expect("ocorrência")
}

#[test]
fn rodar_concilia_uma_vez_e_o_valor_do_banco_vale_no_mes() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -10_500);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());

    let r = s.rodar_vigias(HOJE).expect("rodar");
    assert_eq!(r.falhas, Vec::<String>::new());
    assert_eq!(r.conciliados.len(), 1);
    assert_eq!(r.conciliados[0].nome, "Internet Exemplo");
    assert_eq!(r.conciliados[0].valor, Some(Centavos(10_500)));
    let o = ocorrencia(&s, &id);
    assert_eq!(o.estado, EstadoDaOcorrencia::Conciliada);
    assert_eq!(o.previsto, Some(Centavos(10_500)));

    let de_novo = s.rodar_vigias(HOJE).expect("rodar de novo");
    assert!(de_novo.conciliados.is_empty() && de_novo.vinculados.is_empty());
}

#[test]
fn o_que_o_usuario_desfaz_nao_e_refeito() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -10_500);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    let r = s.rodar_vigias(HOJE).expect("rodar");

    s.desfazer(&r.conciliados[0].alteracoes[0], Autor::Usuario)
        .expect("desfazer");
    let o = ocorrencia(&s, &id);
    assert_eq!(o.conciliado, None);
    assert_eq!(o.previsto, Some(Centavos(10_000)), "o valor do mês volta");
    let r = s.rodar_vigias(HOJE).expect("rodar de novo");
    assert!(r.conciliados.is_empty());
}

#[test]
fn dois_pix_iguais_viram_pergunta_e_a_resposta_vale_uma_vez() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 8), -10_000);
    extrato.por("m2", dia(11, 9), -10_000);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());

    let r = s.rodar_vigias(HOJE).expect("rodar");
    assert!(r.conciliados.is_empty());
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].motivo, Motivo::Empate);
    let resposta = Resposta::Escolher {
        achado: "m2".into(),
    };
    let primeiro = s
        .responder(&p[0].id, resposta.clone(), HOJE, &Autor::Usuario)
        .expect("responder");
    let segundo = s
        .responder(&p[0].id, resposta, HOJE, &Autor::Usuario)
        .expect("responder de novo");
    assert_eq!(primeiro, segundo);
    assert_eq!(ocorrencia(&s, &id).conciliado, Some(Centavos(10_000)));
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
}

#[test]
fn nao_e_some_com_a_pergunta_ate_ser_desfeito() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -20_000);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());

    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p[0].motivo, Motivo::ForaDaFaixa);
    assert!(
        s.responder(&p[0].id, Resposta::Ativar, HOJE, &Autor::Usuario)
            .is_err(),
        "resposta de outro motivo"
    );
    let recibo = s
        .responder(&p[0].id, Resposta::NaoE, HOJE, &Autor::Usuario)
        .expect("não é");
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
    s.desfazer(&recibo.alteracao_id, Autor::Usuario)
        .expect("desfazer");
    assert_eq!(s.perguntas(HOJE).expect("perguntas").len(), 1);
}

#[test]
fn alargar_a_faixa_concilia_e_muda_o_vigia() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -20_000);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());

    let p = s.perguntas(HOJE).expect("perguntas");
    s.responder(
        &p[0].id,
        Resposta::AlargarFaixa {
            achado: "m1".into(),
        },
        HOJE,
        &Autor::Usuario,
    )
    .expect("alargar");
    let faixa = s.vigias(&id).expect("vigias")[0].vigias[0].faixa;
    assert_eq!(faixa.map(|f| f.ate), Some(Centavos(20_000)));
    assert_eq!(ocorrencia(&s, &id).previsto, Some(Centavos(20_000)));
}

#[test]
fn comprovante_informa_o_pagamento_e_o_desfazer_leva_os_dois() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato).com_documentos(Box::new(Documentos(vec![comprovante(10_200)])));
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(
        &mut s,
        &id,
        Procura::Documento {
            tipo: None,
            quem: Quem {
                nome: Some("Provedor Exemplo".into()),
                ..Quem::default()
            },
        },
    );

    let r = s.rodar_vigias(HOJE).expect("rodar");
    assert_eq!(r.falhas, Vec::<String>::new());
    assert_eq!(r.vinculados.len(), 1);
    let o = ocorrencia(&s, &id);
    assert_eq!(o.pago_informado, Some(Centavos(10_200)));
    assert_eq!(o.previsto, Some(Centavos(10_200)));

    s.desfazer(&r.vinculados[0].alteracoes[0], Autor::Usuario)
        .expect("desfazer");
    let o = ocorrencia(&s, &id);
    assert_eq!(o.pago_informado, None);
    assert_eq!(o.previsto, Some(Centavos(10_000)));
    assert!(s.rodar_vigias(HOJE).expect("rodar").vinculados.is_empty());
}

#[test]
fn documento_sem_dono_vira_compromisso_vigiado() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato).com_documentos(Box::new(Documentos(vec![comprovante(10_000)])));
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].motivo, Motivo::SemDono);
    assert!(matches!(p[0].achados[0], Achado::Documento(_)));
    let recibo = s
        .responder(
            &p[0].id,
            Resposta::CompromissoNovo {
                recorrente: Box::new(novo("Provedor Exemplo")),
                vigiar: true,
            },
            HOJE,
            &Autor::Usuario,
        )
        .expect("compromisso novo");
    let id = recibo.alvo;
    assert_eq!(ocorrencia(&s, &id).pago_informado, Some(Centavos(10_000)));
    assert_eq!(s.vigias(&id).expect("vigias")[0].vigias.len(), 1);
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
}

#[test]
fn coleta_parada_deixa_a_luz_cega_e_prova_achada_continua() {
    let extrato = Extrato::default();
    let tres_dias = RELOGIO - 3 * 86_400;
    let mut s = servico(&extrato).com_coletas(Box::new(Coletas(Some(tres_dias))));
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    let luz = |s: &PlanejamentoSqlite| {
        s.luzes(&Periodo::MesCivil(comp(11)), HOJE)
            .expect("luzes")
            .remove(0)
            .1
    };
    assert_eq!(luz(&s).banco, LuzDaProva::Cega { dias: Some(3) });
    assert_eq!(luz(&s).documento, LuzDaProva::SemVigia);
    extrato.por("m1", dia(11, 9), -10_000);
    s.rodar_vigias(HOJE).expect("rodar");
    assert_eq!(luz(&s).banco, LuzDaProva::Achou);
}

#[test]
fn rascunho_sai_do_historico_pergunta_e_ativa() {
    let extrato = Extrato::default();
    extrato.por("m9", dia(9, 9), -10_000);
    extrato.por("m10", dia(10, 9), -10_000);
    let mut s = servico(&extrato);
    let mut recorrente = novo("Internet Exemplo");
    recorrente.primeira_versao.desde = comp(9);
    let id = s
        .aplicar(
            Alteracao::CriarRecorrente {
                recorrente,
                origem: None,
            },
            Autor::Usuario,
        )
        .expect("criar")
        .alvo;
    for (movimento, mes) in [("m9", 9), ("m10", 10)] {
        s.aplicar(
            Alteracao::Conciliar {
                conciliacao: Conciliacao {
                    ocorrencia: IdOcorrencia {
                        recorrente: id.clone(),
                        competencia: comp(mes),
                        parcela: None,
                    },
                    movimento: movimento.into(),
                    valor: Centavos(10_000),
                    data: dia(mes, 9),
                    confirmada: true,
                },
            },
            Autor::Usuario,
        )
        .expect("conciliar");
    }

    assert_eq!(s.propor_vigias(HOJE).expect("propor").len(), 1);
    assert!(s.propor_vigias(HOJE).expect("de novo").is_empty());
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].motivo, Motivo::Rascunho);
    s.responder(&p[0].id, Resposta::Ativar, HOJE, &Autor::Usuario)
        .expect("ativar");
    assert_eq!(
        s.vigias(&id).expect("vigias")[0].vigias[0].estado,
        EstadoDoVigia::Ativo
    );
}

#[test]
fn a_migracao_14_copia_a_assinatura_para_um_vigia_ativo() {
    let pasta = tempfile::tempdir().expect("pasta");
    let caminho = pasta.path().join("planejamento.sqlite");
    let abrir =
        || PlanejamentoSqlite::novo(Banco::abrir(&caminho).expect("banco"), Box::new(SemSaldos));
    let id = {
        let mut s = abrir();
        let id = criar(&mut s, "Salário Exemplo");
        let versao = s
            .recorrente(&id)
            .expect("ler")
            .expect("existe")
            .versao_do_registro;
        s.aplicar(
            Alteracao::DefinirAssinatura {
                recorrente: id.clone(),
                assinatura: Some(Assinatura {
                    texto: "provedor exemplo".into(),
                    janela_dias: 5,
                }),
                versao_base: versao,
            },
            Autor::Usuario,
        )
        .expect("assinatura");
        let c = s.banco.conexao();
        c.execute_batch(
            "DROP TABLE vigias; DROP TABLE vigia_recusas; DROP TABLE vigia_efeitos;
             DROP TABLE vigia_respostas; DROP INDEX conciliacoes_por_movimento;
             PRAGMA user_version = 13;",
        )
        .expect("voltar à 13");
        id
    };
    let s = abrir();
    let vigias = s.vigias(&id).expect("vigias");
    assert_eq!(vigias.len(), 1);
    assert_eq!(vigias[0].desde, comp(11));
    assert_eq!(vigias[0].vigias[0].estado, EstadoDoVigia::Ativo);
    assert_eq!(
        vigias[0].vigias[0].procura.quem().texto.as_deref(),
        Some("provedor exemplo")
    );
}

#[test]
fn o_caminho_antigo_nao_sugere_o_que_o_vigia_pergunta_nem_o_recusado() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -20_000);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Provedor Exemplo");
    vigiar(&mut s, &id, do_banco());
    let novembro = Periodo::MesCivil(comp(11));

    assert_eq!(s.buscar_conciliacoes(&novembro, HOJE).expect("antigo"), 0);
    let p = s.perguntas(HOJE).expect("perguntas");
    s.responder(&p[0].id, Resposta::NaoE, HOJE, &Autor::Usuario)
        .expect("não é");
    assert_eq!(s.buscar_conciliacoes(&novembro, HOJE).expect("antigo"), 0);
    assert!(
        s.conciliacoes_do_compromisso(&id)
            .expect("conciliações")
            .is_empty()
    );
}

/// Um compromisso vigiado no banco com um débito fora da faixa, e a pergunta dele.
fn fora_da_faixa(extrato: &Extrato) -> (PlanejamentoSqlite, String, String) {
    extrato.por("m1", dia(11, 9), -20_000);
    let mut s = servico(extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    s.rodar_vigias(HOJE).expect("rodar");
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p[0].motivo, Motivo::ForaDaFaixa);
    let pergunta = p[0].id.clone();
    (s, id, pergunta)
}

fn faixa(s: &PlanejamentoSqlite, recorrente: &str) -> (i64, i64) {
    let f = s.vigias(recorrente).expect("vigias")[0].vigias[0]
        .faixa
        .expect("faixa");
    (f.de.0, f.ate.0)
}

fn responder(s: &mut PlanejamentoSqlite, pergunta: &str, resposta: Resposta) -> String {
    s.responder(pergunta, resposta, HOJE, &Autor::Usuario)
        .expect("responder")
        .alteracao_id
}

#[test]
fn so_neste_mes_concilia_sem_mexer_na_faixa() {
    let extrato = Extrato::default();
    let (mut s, id, p) = fora_da_faixa(&extrato);
    responder(
        &mut s,
        &p,
        Resposta::SoNesteMes {
            achado: "m1".into(),
        },
    );
    assert_eq!(ocorrencia(&s, &id).conciliado, Some(Centavos(20_000)));
    assert_eq!(faixa(&s, &id), (9_000, 11_000));
}

#[test]
fn desfazer_o_alargamento_devolve_a_faixa() {
    let extrato = Extrato::default();
    let (mut s, id, p) = fora_da_faixa(&extrato);
    let feito = responder(
        &mut s,
        &p,
        Resposta::AlargarFaixa {
            achado: "m1".into(),
        },
    );
    assert_eq!(faixa(&s, &id), (9_000, 20_000));
    s.desfazer(&feito, Autor::Usuario).expect("desfazer");
    assert_eq!(ocorrencia(&s, &id).conciliado, None);
    assert_eq!(faixa(&s, &id), (9_000, 11_000));
}

#[test]
fn nenhum_do_empate_nao_pergunta_de_novo() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 8), -10_000);
    extrato.por("m2", dia(11, 9), -10_000);
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    s.rodar_vigias(HOJE).expect("rodar");
    let p = s.perguntas(HOJE).expect("perguntas")[0].id.clone();
    responder(&mut s, &p, Resposta::Nenhum);
    let r = s.rodar_vigias(HOJE).expect("rodar de novo");
    assert!(r.conciliados.is_empty());
    assert_eq!(r.perguntas, 0);
}

/// Pagamento informado que não bate com o débito: a pergunta de divergência.
fn divergencia(extrato: &Extrato) -> (PlanejamentoSqlite, String, String) {
    extrato.por("m1", dia(11, 9), -10_000);
    let mut s = servico(extrato);
    let id = criar(&mut s, "Internet Exemplo");
    vigiar(&mut s, &id, do_banco());
    let ocorrencia_id = ocorrencia(&s, &id).id;
    s.aplicar(
        Alteracao::InformarPagamento {
            ocorrencia: ocorrencia_id,
            valor: Centavos(9_500),
            data: dia(11, 9),
            prova: None,
            ordem: None,
            origem: OrigemDoPagamento::Manual,
        },
        Autor::Usuario,
    )
    .expect("informar");
    s.rodar_vigias(HOJE).expect("rodar");
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p[0].motivo, Motivo::Divergencia);
    let pergunta = p[0].id.clone();
    (s, id, pergunta)
}

#[test]
fn vale_o_banco_desfaz_o_pago_informado() {
    let extrato = Extrato::default();
    let (mut s, id, p) = divergencia(&extrato);
    responder(&mut s, &p, Resposta::ValeOBanco);
    let o = ocorrencia(&s, &id);
    assert_eq!(o.pago_informado, None);
    assert_eq!(o.conciliado, Some(Centavos(10_000)));
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
}

#[test]
fn vale_o_informado_desfaz_a_conciliacao() {
    let extrato = Extrato::default();
    let (mut s, id, p) = divergencia(&extrato);
    responder(&mut s, &p, Resposta::ValeOInformado);
    let o = ocorrencia(&s, &id);
    assert_eq!(o.conciliado, None);
    assert_eq!(o.pago_informado, Some(Centavos(9_500)));
    assert!(s.rodar_vigias(HOJE).expect("rodar").conciliados.is_empty());
}

/// Um comprovante que nenhum vigia reivindica.
fn sem_dono() -> (PlanejamentoSqlite, String, String) {
    let extrato = Extrato::default();
    let mut s = servico(&extrato).com_documentos(Box::new(Documentos(vec![comprovante(10_000)])));
    let id = criar(&mut s, "Internet Exemplo");
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p[0].motivo, Motivo::SemDono);
    let pergunta = p[0].id.clone();
    (s, id, pergunta)
}

#[test]
fn ligar_a_um_compromisso_vincula_e_informa() {
    let (mut s, id, p) = sem_dono();
    let alvo = ocorrencia(&s, &id).id;
    responder(&mut s, &p, Resposta::LigarA { ocorrencia: alvo });
    assert_eq!(ocorrencia(&s, &id).pago_informado, Some(Centavos(10_000)));
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
}

#[test]
fn nao_e_meu_cala_a_pergunta() {
    let (mut s, id, p) = sem_dono();
    responder(&mut s, &p, Resposta::NaoEMeu);
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
    assert_eq!(ocorrencia(&s, &id).pago_informado, None);
}

#[test]
fn descartar_tira_o_rascunho() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Internet Exemplo");
    s.aplicar(
        Alteracao::DefinirVigias {
            recorrente: id.clone(),
            desde: comp(11),
            vigias: Some(vec![Vigia {
                id: "r1".into(),
                estado: EstadoDoVigia::Rascunho,
                procura: do_banco(),
                faixa: None,
            }]),
        },
        Autor::Usuario,
    )
    .expect("rascunho");
    let p = s.perguntas(HOJE).expect("perguntas");
    assert_eq!(p[0].motivo, Motivo::Rascunho);
    let pergunta = p[0].id.clone();
    responder(&mut s, &pergunta, Resposta::Descartar);
    assert!(s.vigias(&id).expect("vigias")[0].vigias.is_empty());
    assert!(s.perguntas(HOJE).expect("perguntas").is_empty());
}

#[test]
fn uma_ligacao_que_nao_grava_vai_para_as_falhas_e_nao_derruba_as_outras() {
    let extrato = Extrato::default();
    extrato.por("m1", dia(11, 9), -10_000);
    extrato.por("m2", dia(11, 9), -10_000);
    let mut s = servico(&extrato);
    let a = criar(&mut s, "Primeiro Exemplo");
    let b = criar(&mut s, "Segundo Exemplo");
    for (id, texto) in [(&a, "primeiro"), (&b, "segundo")] {
        vigiar(
            &mut s,
            id,
            Procura::Banco {
                conta: None,
                quem: Quem {
                    texto: Some(texto.into()),
                    ..Quem::default()
                },
            },
        );
    }
    for (i, texto) in ["PIX PRIMEIRO", "PIX SEGUNDO"].iter().enumerate() {
        extrato.0.lock().expect("trava")[i].descricao = (*texto).to_owned();
    }
    s.banco
        .conexao()
        .execute_batch(
            "CREATE TEMP TRIGGER falha BEFORE INSERT ON conciliacoes WHEN NEW.movimento = 'm1'
             BEGIN SELECT RAISE(ABORT, 'falha de teste'); END;",
        )
        .expect("gatilho");
    let r = s.rodar_vigias(HOJE).expect("a rodada não cai");
    assert_eq!(r.falhas.len(), 1);
    assert_eq!(r.conciliados.len(), 1);
    assert_eq!(ocorrencia(&s, &a).conciliado, None);
    assert_eq!(ocorrencia(&s, &b).conciliado, Some(Centavos(10_000)));
}

#[test]
fn redefinir_a_assinatura_muda_o_vigia_e_tirar_o_remove() {
    let extrato = Extrato::default();
    let mut s = servico(&extrato);
    let id = criar(&mut s, "Salário Exemplo");
    let definir = |s: &mut PlanejamentoSqlite, texto: Option<&str>| {
        let versao = s
            .recorrente(&id)
            .expect("ler")
            .expect("existe")
            .versao_do_registro;
        s.aplicar(
            Alteracao::DefinirAssinatura {
                recorrente: id.clone(),
                assinatura: texto.map(|t| Assinatura {
                    texto: t.into(),
                    janela_dias: 5,
                }),
                versao_base: versao,
            },
            Autor::Usuario,
        )
        .expect("assinatura");
        s.vigias(&id)
            .expect("vigias")
            .iter()
            .flat_map(|l| l.vigias.clone())
            .map(|v| v.procura.quem().texto.clone().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(definir(&mut s, Some("empresa antiga")), ["empresa antiga"]);
    assert_eq!(definir(&mut s, Some("empresa nova")), ["empresa nova"]);
    assert!(definir(&mut s, None).is_empty());
}

#[test]
fn desfazer_a_compra_leva_o_iof_junto_inclusive_o_que_chegou_depois() {
    let linha = |s: &Extrato, id: &str, valor: i64, descricao: &str| {
        s.por(id, dia(11, 9), valor);
        let mut todos = s.0.lock().expect("trava");
        let m = todos.last_mut().expect("movimento");
        m.tipo = "compra".into();
        m.descricao = descricao.into();
    };
    for depois in [false, true] {
        let extrato = Extrato::default();
        linha(&extrato, "compra", -10_000, "PROVEDOR EXEMPLO");
        let mut s = servico(&extrato);
        let id = criar(&mut s, "Internet Exemplo");
        vigiar(&mut s, &id, do_banco());
        let iof = || linha(&extrato, "iof", -350, "IOF de compra internacional");
        if !depois {
            iof();
        }
        let primeira = s.rodar_vigias(HOJE).expect("rodar");
        if depois {
            iof();
            s.rodar_vigias(HOJE).expect("rodar de novo");
        }
        let o = ocorrencia(&s, &id);
        assert_eq!(o.conciliado, Some(Centavos(10_350)));
        assert_eq!(o.previsto, Some(Centavos(10_350)));
        s.desfazer(&primeira.conciliados[0].alteracoes[0], Autor::Usuario)
            .expect("desfazer");
        let o = ocorrencia(&s, &id);
        assert_eq!(o.conciliado, None, "depois={depois}");
        assert_eq!(o.previsto, Some(Centavos(10_000)));
        assert!(s.rodar_vigias(HOJE).expect("rodar").conciliados.is_empty());
    }
}
