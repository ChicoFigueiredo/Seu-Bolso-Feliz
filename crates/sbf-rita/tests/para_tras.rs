//! Aceite da F4 da spec 18 (ID do Pix e "para trás"): F4-CA-04 a 09, 11 e 12, com provedor
//! falso roteirizado, o planejamento em memória e o catálogo de regras num cofre temporário.
//! F4-CA-01, 02 e 03 não se aplicam: o Pluggy não entrega o ID do Pix (ver a spec). Dados
//! fictícios ("Diarista", "Fulana de Tal", CPF 000.000.000-00).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sbf_ia::{
    ChamadaDeFerramenta, Consumo, ErroDeIa, FalsoDeConversa, Mensagem, PedidoDeConversa,
    ProvedorDeConversa, RegistroFalso, RespostaDeConversa,
};
use sbf_planejamento::{
    Alteracao, AlvoDoDocumento, Autor, Banco, Centavos, Certeza, Competencia, Conciliacao, Data,
    Fonte, FonteDeMovimentos, Frequencia, IdOcorrencia, MovimentoDoExtrato, Natureza,
    NovoRecorrente, Periodo, Planejamento, PlanejamentoSqlite, Prazo, ProvaDoHub, SemSaldos,
    Versao,
};
use sbf_reconhecimento::favorecido;
use sbf_reconhecimento::pix::IdsDoPix;
use sbf_reconhecimento::regras::{entrada_do_registro, ler_registro};
use sbf_regras::catalogo::Catalogo;
use sbf_regras::definicao::Condicao;
use sbf_regras::motor::Motor;
use sbf_regras::{Autor as AutorDaRegra, Estado, Quem};
use sbf_rita::ordens::{
    CadeiaDeProvedores, DocumentoDaOrdem, FERRAMENTAS_DA_ORDEM, FerramentasSqlite,
    NaturezaDaProposta, Ordem, PadroesDoCofre, RespostaDaOrdem, processar,
};
use serde_json::{Value, json};

const CPF: &str = "000.000.000-00";
const CPF_DIGITOS: &str = "00000000000";
const OUTRO_CPF: &str = "111.111.111-11";
const CONTA_SECRETA: &str = "CONTA-SECRETA-0001";
const ID_DO_PIX: &str = "E00000000202612011432ABCDE123456";
const ORDEM_DE_TRAS: &str = "procura para trás os outros Pix da Diarista";

const DIA: Data = Data {
    ano: 2026,
    mes: 12,
    dia: 1,
};

fn comp(ano: i32, mes: u8) -> Competencia {
    Competencia { ano, mes }
}

fn data(ano: i32, mes: u8, dia: u8) -> Data {
    Data::nova(ano, mes, dia).unwrap()
}

// ------------------------------------------------------------------ o extrato e o plano

/// O extrato do cofre de mentira: muda entre um ciclo e outro.
#[derive(Clone, Default)]
struct Extrato(Arc<Mutex<Vec<MovimentoDoExtrato>>>);

impl Extrato {
    fn pix(&self, id: &str, d: Data, centavos: i64, nome: &str, doc: &str) {
        self.0.lock().unwrap().push(MovimentoDoExtrato {
            movimento: id.to_owned(),
            data: d,
            valor: Centavos(-centavos),
            conta_do_extrato: CONTA_SECRETA.to_owned(),
            descricao: "PIX ENVIADO".to_owned(),
            tipo: "debito".to_owned(),
            contraparte: Some(nome.to_owned()),
            contraparte_doc: Some(doc.to_owned()),
            cnpj_do_comerciante: None,
        });
    }
}

impl FonteDeMovimentos for Extrato {
    fn movimentos(&self, de: Data, ate: Data) -> Vec<MovimentoDoExtrato> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.data >= de && m.data <= ate)
            .cloned()
            .collect()
    }
}

fn plano(extrato: &Extrato) -> PlanejamentoSqlite {
    PlanejamentoSqlite::novo(Banco::em_memoria().unwrap(), Box::new(SemSaldos))
        .com_movimentos(Box::new(extrato.clone()))
}

fn criar(
    p: &mut PlanejamentoSqlite,
    nome: &str,
    valor: i64,
    dia: u8,
    desde: Competencia,
) -> String {
    p.aplicar(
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
                    desde,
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
    .unwrap()
    .alvo
}

fn conciliar(p: &mut PlanejamentoSqlite, oc: &IdOcorrencia, movimento: &str, valor: i64, d: Data) {
    p.aplicar(
        Alteracao::Conciliar {
            conciliacao: Conciliacao {
                ocorrencia: oc.clone(),
                movimento: movimento.into(),
                valor: Centavos(valor),
                data: d,
                confirmada: true,
            },
        },
        Autor::Usuario,
    )
    .unwrap();
}

fn ocorrencia(rec: &str, ano: i32, mes: u8) -> IdOcorrencia {
    IdOcorrencia {
        recorrente: rec.to_owned(),
        competencia: comp(ano, mes),
        parcela: None,
    }
}

/// A Diarista (R$ 600,00, dia 25, desde agosto) e o histórico dela no extrato:
/// - outubro: um Pix já conciliado (de onde o CPF sai);
/// - agosto: quatro Pix de R$ 150,00 que somam o previsto (exatas, por soma);
/// - setembro: um Pix de R$ 600,00 (exata) e um Pix de outra pessoa, do mesmo valor;
/// - novembro: dois Pix de R$ 600,00 (ambíguas).
fn cenario() -> (PlanejamentoSqlite, String, Extrato) {
    let extrato = Extrato::default();
    let mut p = plano(&extrato);
    let rec = criar(&mut p, "Diarista", 60_000, 25, comp(2026, 8));
    extrato.pix(
        "pluggy:txn_out",
        data(2026, 10, 24),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    conciliar(
        &mut p,
        &ocorrencia(&rec, 2026, 10),
        "pluggy:txn_out",
        60_000,
        data(2026, 10, 24),
    );
    for (n, dia) in [6u8, 13, 20, 27].iter().enumerate() {
        extrato.pix(
            &format!("pluggy:txn_ago{n}"),
            data(2026, 8, *dia),
            15_000,
            "Fulana de Tal",
            CPF,
        );
    }
    extrato.pix(
        "pluggy:txn_set",
        data(2026, 9, 24),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    extrato.pix(
        "pluggy:txn_beltrana",
        data(2026, 9, 24),
        60_000,
        "Beltrana",
        OUTRO_CPF,
    );
    extrato.pix(
        "pluggy:txn_nov1",
        data(2026, 11, 23),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    extrato.pix(
        "pluggy:txn_nov2",
        data(2026, 11, 26),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    (p, rec, extrato)
}

// ------------------------------------------------------------------ o provedor falso

type Passo = Result<RespostaDeConversa, ErroDeIa>;

fn consumo() -> Consumo {
    Consumo {
        tokens_entrada: 100,
        tokens_saida: 10,
        custo_dezmilesimos_usd: 5,
        nominal: false,
    }
}

fn chamadas(lista: &[(&str, Value)]) -> Passo {
    Ok(RespostaDeConversa {
        texto: None,
        chamadas: lista
            .iter()
            .enumerate()
            .map(|(i, (nome, args))| ChamadaDeFerramenta {
                id: format!("c{i}"),
                nome: (*nome).to_owned(),
                argumentos: args.clone(),
            })
            .collect(),
        consumo: consumo(),
        modelo: "falso-1".into(),
        custo_ausente: false,
    })
}

fn fim(texto: &str) -> Passo {
    Ok(RespostaDeConversa {
        texto: Some(texto.to_owned()),
        chamadas: Vec::new(),
        consumo: consumo(),
        modelo: "falso-1".into(),
        custo_ausente: false,
    })
}

/// Quantos resultados de ferramenta o modelo já leu: em que passo do roteiro está.
fn passo(p: &PedidoDeConversa) -> usize {
    p.mensagens
        .iter()
        .filter(|m| matches!(m, Mensagem::Ferramenta { .. }))
        .count()
}

/// O JSON do último resultado de ferramenta (vem dentro de um bloco de dados).
fn ultimo_json(p: &PedidoDeConversa) -> Value {
    let conteudo = p
        .mensagens
        .iter()
        .rev()
        .find_map(|m| match m {
            Mensagem::Ferramenta { conteudo, .. } => Some(conteudo.as_str()),
            _ => None,
        })
        .expect("há resultado de ferramenta");
    let (i, f) = (conteudo.find('{').unwrap(), conteudo.rfind('}').unwrap());
    serde_json::from_str(&conteudo[i..=f]).expect("json da ferramenta")
}

fn ids(v: &Value, lista: &str) -> Vec<String> {
    v[lista]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| x["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn cadeia(falso: &Arc<FalsoDeConversa>) -> CadeiaDeProvedores {
    CadeiaDeProvedores::nova(Arc::clone(falso) as Arc<dyn ProvedorDeConversa>, None)
}

/// Tudo o que saiu para o provedor, em texto.
fn tudo_enviado(pedidos: &[PedidoDeConversa]) -> String {
    let mut s = String::new();
    for p in pedidos {
        for m in &p.mensagens {
            match m {
                Mensagem::Sistema(t) | Mensagem::Usuario(t) => s.push_str(t),
                Mensagem::Assistente { texto, chamadas } => {
                    s.push_str(texto.as_deref().unwrap_or(""));
                    for c in chamadas {
                        s.push_str(&c.argumentos.to_string());
                    }
                }
                Mensagem::Ferramenta { conteudo, .. } => s.push_str(conteudo),
            }
            s.push('\n');
        }
    }
    s
}

/// F4-CA-12: nada sensível chegou ao provedor falso, em nenhuma etapa.
fn sem_segredos(enviado: &str) {
    for segredo in [
        CPF,
        CPF_DIGITOS,
        OUTRO_CPF,
        CONTA_SECRETA,
        "txn_",
        ID_DO_PIX,
        "000.000",
    ] {
        assert!(!enviado.contains(segredo), "vazou {segredo}");
    }
}

struct Rodada {
    resposta: RespostaDaOrdem,
    enviado: String,
}

fn rodar(
    p: &mut PlanejamentoSqlite,
    padroes: Option<&mut PadroesDoCofre>,
    ids: Option<&dyn IdsDoPix>,
    ordem: &Ordem,
    prov: &Arc<FalsoDeConversa>,
) -> Rodada {
    let mut registro = RegistroFalso::novo();
    let mut f = FerramentasSqlite::novo(p, vec!["Casa".into()]);
    if let Some(g) = padroes {
        f = f.com_padroes(g);
    }
    if let Some(i) = ids {
        f = f.com_ids_do_pix(i);
    }
    let resposta = processar(ordem, &mut f, &cadeia(prov), &mut registro).expect("resposta");
    let saidas = registro.saidas();
    assert!(!saidas.is_empty(), "a saída foi registrada antes de sair");
    Rodada {
        resposta,
        enviado: tudo_enviado(&prov.pedidos()),
    }
}

/// O roteiro de "procura para trás": acha o compromisso, varre, propõe TODOS os débitos
/// (exatos e ambíguos) e pede o rascunho do padrão.
fn roteiro_para_tras(rec: &str) -> Arc<FalsoDeConversa> {
    let rec = rec.to_owned();
    Arc::new(FalsoDeConversa::com_funcao(move |pedido| {
        match passo(pedido) {
            0 => chamadas(&[("buscar_compromisso", json!({"nome": "Diarista"}))]),
            1 => chamadas(&[("procurar_para_tras", json!({"alvo": rec}))]),
            2 => {
                let v = ultimo_json(pedido);
                let mut todos = ids(&v, "exatas");
                todos.extend(ids(&v, "ambiguas"));
                chamadas(&[("propor_conciliacoes", json!({"debitos": todos}))])
            }
            3 => chamadas(&[(
                "propor_padrao",
                json!({
                    "nome": "Pix da Diarista",
                    "descricao": "Pix do favorecido vai para a Diarista",
                    "compromisso": rec,
                }),
            )]),
            _ => fim("pronto"),
        }
    }))
}

fn regras_do_cofre() -> (tempfile::TempDir, PadroesDoCofre) {
    let cofre = tempfile::tempdir().unwrap();
    let padroes = PadroesDoCofre::abrir(cofre.path()).unwrap();
    (cofre, padroes)
}

fn catalogo(cofre: &tempfile::TempDir) -> Catalogo {
    Catalogo::abrir(&cofre.path().join("regras.sqlite")).unwrap()
}

// ------------------------------------------------------------------ F4-CA-07, 08, 09, 12

#[test]
fn ca07_ca08_ca09_ca12_para_tras_propoe_as_exatas_e_deixa_o_padrao_em_rascunho() {
    let (mut p, rec, extrato) = cenario();
    let (cofre, mut padroes) = regras_do_cofre();
    let prov = roteiro_para_tras(&rec);

    let r = rodar(
        &mut p,
        Some(&mut padroes),
        None,
        &Ordem::nova("ordem-1", ORDEM_DE_TRAS, DIA),
        &prov,
    );
    let resposta = r.resposta;

    // F4-CA-07: o histórico todo (agosto a setembro, fora do ciclo e do período aberto).
    let exatas: Vec<_> = resposta
        .propostas
        .iter()
        .filter(|x| x.natureza == NaturezaDaProposta::Exata)
        .collect();
    assert_eq!(exatas.len(), 5, "quatro de agosto e um de setembro");
    // F4-CA-08: as ambíguas (novembro) não entraram sem escolha do usuário.
    assert!(
        resposta
            .propostas
            .iter()
            .all(|x| x.natureza != NaturezaDaProposta::Individual),
        "nada de ambígua sem escolha"
    );
    let pendentes = p.propostas(true).unwrap();
    assert_eq!(pendentes.len(), 5, "uma proposta por par ocorrência/débito");
    assert!(pendentes.iter().all(|x| x.origem == "rita"));
    // Nada vale até aprovar: só a conciliação de outubro existe.
    assert_eq!(
        p.conciliacoes_do_compromisso(&rec).unwrap().len(),
        1,
        "proposta não concilia"
    );

    // F4-CA-09: o rascunho fica rascunho, de autor ia, com a ordem como motivo; o celular
    // só diz "rascunho criado; ative na janela".
    let rascunhos: Vec<_> = resposta
        .propostas
        .iter()
        .filter(|x| x.natureza == NaturezaDaProposta::RascunhoDePadrao)
        .collect();
    assert_eq!(rascunhos.len(), 1);
    assert_eq!(
        rascunhos[0].descricao,
        "Rascunho de padrão criado; ative na janela."
    );
    assert!(
        resposta
            .mensagem
            .contains("Rascunho de padrão criado; ative na janela.")
    );
    let c = catalogo(&cofre);
    let regras = c.regras().unwrap();
    assert_eq!(regras.len(), 1);
    assert_eq!(regras[0].versao_em_vigor, None, "ninguém ativou");
    let v = c.versao(&regras[0].id, 1).unwrap();
    assert_eq!(v.estado, Estado::Rascunho);
    assert_eq!(v.autor, AutorDaRegra::Ia);
    assert!(v.motivo.contains("procura para trás"), "{}", v.motivo);
    // O CPF resolvido localmente está no rascunho do cofre...
    assert_eq!(
        v.definicao.detectar.todos,
        vec![Condicao::ContraparteDoc(vec![CPF_DIGITOS.to_owned()])]
    );
    // ...e, rascunho, não reconhece nada: o motor só carrega as ativas e as consolidadas.
    let motor = Motor::das_vigentes(&c, None).unwrap();
    let nov = &extrato.movimentos(data(2026, 11, 23), data(2026, 11, 23))[0];
    assert!(ler_registro(&motor, &entrada_do_registro(nov)).is_none());

    // F4-CA-12: nada sensível saiu ao provedor, em nenhuma etapa; nem a resposta o leva.
    sem_segredos(&r.enviado);
    sem_segredos(&resposta.mensagem);
    assert!(
        r.enviado.contains("Fulana de Tal"),
        "o nome vai: é do nível Parcial"
    );

    // Aprovar as exatas, juntas, grava com o autor de quem aprova, a origem `rita` da ordem
    // na proposta, e tem Desfazer.
    let mut recibos = Vec::new();
    for x in &pendentes {
        assert!(
            x.chave.starts_with("rita:ordem-1:conciliar:"),
            "{}",
            x.chave
        );
        recibos.push(p.confirmar_proposta_como(&x.id, Autor::Hub).unwrap());
    }
    assert_eq!(p.conciliacoes_do_compromisso(&rec).unwrap().len(), 6);
    p.desfazer(&recibos[0].alteracao_id, Autor::Usuario)
        .unwrap();
    assert_eq!(p.conciliacoes_do_compromisso(&rec).unwrap().len(), 5);
}

#[test]
fn ca06_ca08_ambigua_so_depois_da_escolha_e_uma_a_uma() {
    let (mut p, rec, _) = cenario();
    let rec_do_roteiro = rec.clone();
    // Ordem 1: varre e pergunta qual dos dois Pix de novembro é o da ocorrência.
    let prov1 = Arc::new(FalsoDeConversa::com_funcao(move |pedido| {
        match passo(pedido) {
            0 => chamadas(&[("procurar_para_tras", json!({"alvo": rec_do_roteiro}))]),
            1 => {
                let v = ultimo_json(pedido);
                let amb = ids(&v, "ambiguas");
                assert_eq!(amb.len(), 2, "os dois Pix de novembro: {v}");
                // O modelo tenta propor a ambígua sem perguntar: a ferramenta recusa.
                chamadas(&[("propor_conciliacoes", json!({"debitos": [amb[0]]}))])
            }
            2 => {
                let v = ultimo_json(pedido);
                let recusadas = v["recusadas"].as_array().unwrap();
                assert_eq!(recusadas.len(), 1, "{v}");
                assert!(recusadas[0]["erro"].as_str().unwrap().contains("ambígua"));
                // Pergunta, uma opção por débito (id = o id curto, que é estável).
                let busca = pedido
                    .mensagens
                    .iter()
                    .find_map(|m| match m {
                        Mensagem::Ferramenta { nome, conteudo, .. }
                            if nome == "procurar_para_tras" =>
                        {
                            let (i, f) = (conteudo.find('{')?, conteudo.rfind('}')?);
                            serde_json::from_str::<Value>(&conteudo[i..=f]).ok()
                        }
                        _ => None,
                    })
                    .unwrap();
                let amb = ids(&busca, "ambiguas");
                chamadas(&[(
                    "perguntar",
                    json!({
                        "texto": "Qual dos dois Pix de novembro é da Diarista?",
                        "opcoes": [
                            {"id": amb[0], "rotulo": "Pix de 23/11, R$ 600,00"},
                            {"id": amb[1], "rotulo": "Pix de 26/11, R$ 600,00"},
                        ],
                    }),
                )])
            }
            _ => fim("ok"),
        }
    }));
    let r1 = rodar(
        &mut p,
        None,
        None,
        &Ordem::nova("ordem-1", ORDEM_DE_TRAS, DIA),
        &prov1,
    );
    assert!(
        r1.resposta.propostas.is_empty(),
        "nada ligado sozinho (F4-CA-06)"
    );
    assert!(r1.resposta.aplicadas.is_empty());
    assert!(p.propostas(true).unwrap().is_empty());
    assert_eq!(r1.resposta.perguntas.len(), 1);
    let pergunta = &r1.resposta.perguntas[0];
    assert_eq!(pergunta.opcoes.len(), 2);
    sem_segredos(&r1.enviado);

    // Ordem 2: a resposta do usuário. Só o escolhido vira proposta, individual.
    let escolhido = pergunta.opcoes[1].id.clone();
    let outro = pergunta.opcoes[0].id.clone();
    let rec2 = rec.clone();
    let prov2 = Arc::new(FalsoDeConversa::com_funcao(move |pedido| {
        match passo(pedido) {
            0 => chamadas(&[("procurar_para_tras", json!({"alvo": rec2}))]),
            1 => chamadas(&[(
                "propor_conciliacoes",
                json!({"debitos": [escolhido.clone(), outro.clone()]}),
            )]),
            _ => fim("ok"),
        }
    }));
    let mut o2 = Ordem::nova("ordem-2", "escolho: Pix de 26/11", DIA);
    o2.responde_a = Some((pergunta.id.clone(), pergunta.opcoes[1].id.clone()));
    let r2 = rodar(&mut p, None, None, &o2, &prov2);
    assert_eq!(r2.resposta.propostas.len(), 1, "só o escolhido");
    assert_eq!(
        r2.resposta.propostas[0].natureza,
        NaturezaDaProposta::Individual
    );
    assert!(r2.resposta.propostas[0].descricao.contains("26/11"));
    sem_segredos(&r2.enviado);
    let pendentes = p.propostas(true).unwrap();
    assert_eq!(pendentes.len(), 1);
    p.confirmar_proposta_como(&pendentes[0].id, Autor::Hub)
        .unwrap();
    let ligadas = p.conciliacoes_do_compromisso(&rec).unwrap();
    assert!(ligadas.iter().any(|c| c.movimento == "pluggy:txn_nov2"));
    assert!(!ligadas.iter().any(|c| c.movimento == "pluggy:txn_nov1"));
}

#[test]
fn repetir_a_ordem_nao_grava_outra_proposta() {
    let (mut p, rec, _) = cenario();
    let (_cofre, mut padroes) = regras_do_cofre();
    for _ in 0..2 {
        let prov = roteiro_para_tras(&rec);
        rodar(
            &mut p,
            Some(&mut padroes),
            None,
            &Ordem::nova("ordem-1", ORDEM_DE_TRAS, DIA),
            &prov,
        );
    }
    assert_eq!(p.propostas(true).unwrap().len(), 5, "as mesmas cinco");
}

#[test]
fn sem_gravador_de_padroes_o_rascunho_e_recusado_e_nada_vaza() {
    let (mut p, rec, _) = cenario();
    let prov = roteiro_para_tras(&rec);
    let r = rodar(
        &mut p,
        None,
        None,
        &Ordem::nova("ordem-1", ORDEM_DE_TRAS, DIA),
        &prov,
    );
    assert!(
        r.resposta
            .propostas
            .iter()
            .all(|x| x.natureza != NaturezaDaProposta::RascunhoDePadrao)
    );
    sem_segredos(&r.enviado);
}

#[test]
fn a_lista_fechada_tem_as_ferramentas_novas_e_nenhuma_que_ative() {
    assert_eq!(FERRAMENTAS_DA_ORDEM.len(), 16);
    for n in [
        "procurar_para_tras",
        "propor_conciliacoes",
        "desfazer_pagamento",
    ] {
        assert!(FERRAMENTAS_DA_ORDEM.contains(&n));
    }
    for proibida in [
        "ativar_regra",
        "ativar_padrao",
        "consolidar_regra",
        "aprovar_proposta",
    ] {
        assert!(!FERRAMENTAS_DA_ORDEM.contains(&proibida));
    }
}

// ------------------------------------------------------------------ F4-CA-11

#[test]
fn ca11_aprendizado_uma_confirmacao_num_ciclo_sugere_no_seguinte_pelo_padrao() {
    let (mut p, rec, extrato) = cenario();
    let (cofre, mut padroes) = regras_do_cofre();
    let prov = roteiro_para_tras(&rec);
    rodar(
        &mut p,
        Some(&mut padroes),
        None,
        &Ordem::nova("ordem-1", ORDEM_DE_TRAS, DIA),
        &prov,
    );
    // O usuário ativa o rascunho, na janela.
    let mut c = catalogo(&cofre);
    let regra = c.regras().unwrap()[0].id.clone();
    c.ativar(&regra, 1, &Quem::Usuario, None).unwrap();

    // Ciclo 1 (janeiro): um Pix novo; o padrão sugere e o usuário confirma.
    extrato.pix(
        "pluggy:txn_jan",
        data(2027, 1, 10),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    let janeiro = Periodo::MesCivil(comp(2027, 1));
    let motor = Motor::das_vigentes(&c, None).unwrap();
    let sugestoes =
        favorecido::sugerir(&p, &motor, &extrato, Some(&c), &janeiro, data(2027, 1, 20)).unwrap();
    let oc_jan = ocorrencia(&rec, 2027, 1);
    let jan: Vec<_> = sugestoes
        .iter()
        .filter(|s| s.ocorrencia == oc_jan)
        .cloned()
        .collect();
    assert_eq!(jan.len(), 1, "o padrão sugere o Pix de janeiro");
    assert_eq!(jan[0].debitos[0].regra, regra);
    favorecido::gravar(&mut p, &mut c, &jan).unwrap();
    let feitas = favorecido::confirmar(&mut p, Some(&mut c), &oc_jan).unwrap();
    assert_eq!(feitas.len(), 1);
    let aceitas = c
        .propostas(Some(sbf_regras::catalogo::EstadoDaProposta::Aceita))
        .unwrap();
    assert_eq!(aceitas.len(), 1, "a confirmação virou retorno do padrão");

    // Ciclo 2 (fevereiro): outro Pix; a sugestão vem do mesmo padrão, sem mecanismo novo.
    extrato.pix(
        "pluggy:txn_fev",
        data(2027, 2, 10),
        60_000,
        "Fulana de Tal",
        CPF,
    );
    let fevereiro = Periodo::MesCivil(comp(2027, 2));
    let oc_fev = ocorrencia(&rec, 2027, 2);
    let hoje_fev = data(2027, 2, 20);
    let motor = Motor::das_vigentes(&c, None).unwrap();
    let sugestoes =
        favorecido::sugerir(&p, &motor, &extrato, Some(&c), &fevereiro, hoje_fev).unwrap();
    let fev: Vec<_> = sugestoes
        .iter()
        .filter(|s| s.ocorrencia == oc_fev)
        .cloned()
        .collect();
    assert_eq!(fev.len(), 1);
    assert_eq!(fev[0].debitos[0].movimento.movimento, "pluggy:txn_fev");
    assert!(!fev[0].automatica, "padrão ativo só sugere");

    // Corrigir um vínculo sugerido: o usuário ignora; conta como recusa e não volta.
    favorecido::gravar(&mut p, &mut c, &fev).unwrap();
    favorecido::ignorar(&mut p, Some(&mut c), &oc_fev).unwrap();
    let recusadas = c
        .propostas(Some(sbf_regras::catalogo::EstadoDaProposta::Recusada))
        .unwrap();
    assert_eq!(recusadas.len(), 1);
    let motor = Motor::das_vigentes(&c, None).unwrap();
    let de_novo =
        favorecido::sugerir(&p, &motor, &extrato, Some(&c), &fevereiro, hoje_fev).unwrap();
    assert!(
        de_novo.iter().all(|s| s.ocorrencia != oc_fev),
        "o que o usuário recusou não volta"
    );
}

// ------------------------------------------------------------------ F4-CA-04 e 05

struct Mapa(HashMap<String, String>);

impl IdsDoPix for Mapa {
    fn id_do_pix(&self, sha256: &str) -> Option<String> {
        self.0.get(sha256).cloned()
    }
}

fn ordem_com_comprovante(id: &str, sha: &str) -> Ordem {
    let mut o = Ordem::nova(id, "paguei a Josi, guarda o comprovante", DIA);
    o.documento = Some(DocumentoDaOrdem {
        sha256: sha.to_owned(),
        campos: [
            ("data".to_owned(), "2026-12-01".to_owned()),
            ("valor_centavos".to_owned(), "15000".to_owned()),
            ("id_transacao".to_owned(), ID_DO_PIX.to_owned()),
            ("favorecido".to_owned(), "Fulana de Tal".to_owned()),
            (
                "documento_favorecido".to_owned(),
                "***.000.000-**".to_owned(),
            ),
        ]
        .into(),
    });
    o
}

fn roteiro_do_comprovante(oc: &str, valor: Option<i64>) -> Arc<FalsoDeConversa> {
    let oc = oc.to_owned();
    Arc::new(FalsoDeConversa::com_funcao(move |pedido| {
        if passo(pedido) == 0 {
            let informar = match valor {
                Some(v) => json!({"ocorrencia": oc, "valor_centavos": v}),
                None => json!({"ocorrencia": oc}),
            };
            chamadas(&[
                ("informar_pagamento", informar),
                ("vincular_documento", json!({"ocorrencia": oc})),
            ])
        } else {
            fim("ok")
        }
    }))
}

fn do_hub(p: &PlanejamentoSqlite, oc: &str) -> sbf_planejamento::OcorrenciaDoHub {
    let v = p.visao_para_o_hub(DIA).unwrap();
    v.no_ciclo
        .into_iter()
        .chain(v.em_atraso_de_antes)
        .find(|o| o.id == oc)
        .expect("ocorrência")
}

#[test]
fn ca04_ca05_tres_provas_um_pagamento_e_o_mesmo_pix_nao_duplica() {
    let extrato = Extrato::default();
    let mut p = plano(&extrato);
    let rec = criar(&mut p, "Josi", 15_000, 5, comp(2026, 12));
    let oc = format!("{rec}:2026-12");
    let id_oc = IdOcorrencia::de_texto(&oc).unwrap();
    let alvo = AlvoDoDocumento::Ocorrencia { id: id_oc.clone() };
    let sha1 = "ab".repeat(32);
    let sha2 = "cd".repeat(32);
    // O padrão já extraiu o ID do Pix do primeiro comprovante (o catálogo o guarda).
    let ids = Mapa([(sha1.clone(), ID_DO_PIX.to_owned())].into());

    // 1. O comprovante pelo celular: informa o pagamento e liga o documento (duas provas
    //    do mesmo Pix: o pagamento informado e o arquivo).
    let r1 = rodar(
        &mut p,
        None,
        Some(&ids),
        &ordem_com_comprovante("ordem-1", &sha1),
        &roteiro_do_comprovante(&oc, None),
    );
    assert_eq!(r1.resposta.aplicadas.len(), 2);
    sem_segredos(&r1.enviado);
    let o = do_hub(&p, &oc);
    assert_eq!((o.informado, o.falta), (Centavos(15_000), Centavos(0)));

    let pagamento = r1.resposta.aplicadas[0].alteracao_id.clone();

    // F4-CA-05: um print do mesmo comprovante (outro sha256, mesmo ID do Pix), mandado por
    // outra ordem, não liga outra prova nem soma outro pagamento: devolve o existente.
    let r2 = rodar(
        &mut p,
        None,
        Some(&ids),
        &ordem_com_comprovante("ordem-2", &sha2),
        &roteiro_do_comprovante(&oc, None),
    );
    assert_eq!(
        r2.resposta.aplicadas.len(),
        1,
        "{:?}",
        r2.resposta.aplicadas
    );
    assert_eq!(r2.resposta.aplicadas[0].alteracao_id, pagamento);
    assert_eq!(
        p.documentos(&alvo).unwrap().len(),
        1,
        "uma prova de documento só"
    );
    assert_eq!(p.pagamentos_informados(&id_oc).unwrap().len(), 1);
    sem_segredos(&r2.enviado);

    // O mesmo arquivo (mesmo sha256) mandado de novo também devolve o existente.
    let r3 = rodar(
        &mut p,
        None,
        Some(&ids),
        &ordem_com_comprovante("ordem-3", &sha1),
        &roteiro_do_comprovante(&oc, None),
    );
    assert_eq!(r3.resposta.aplicadas[0].alteracao_id, pagamento);
    assert_eq!(p.documentos(&alvo).unwrap().len(), 1);
    assert_eq!(p.pagamentos_informados(&id_oc).unwrap().len(), 1);

    // 2. O débito da Pluggy e a linha do extrato do mesmo Pix, na MESMA ocorrência.
    conciliar(&mut p, &id_oc, "pluggy:txn_a", 15_000, data(2026, 12, 1));
    conciliar(&mut p, &id_oc, "extrato:linha-1", 15_000, data(2026, 12, 1));
    let o = do_hub(&p, &oc);
    assert_eq!(
        o.provas.len(),
        3,
        "comprovante, débito e linha de extrato: {:?}",
        o.provas
    );
    assert!(matches!(o.provas[0], ProvaDoHub::Documento { .. }));
    assert_eq!(
        o.provas
            .iter()
            .filter(|x| matches!(x, ProvaDoHub::Conciliacao { .. }))
            .count(),
        2
    );
    // Falta pagar cai uma vez (não três): o maior entre o informado e o conciliado cobre o
    // previsto, e o pagamento informado não somou de novo.
    assert_eq!(o.falta, Centavos(0));
    assert_eq!(o.a_conferir, Centavos(0));
    assert_eq!(o.informado, Centavos(15_000));
    assert_eq!(o.pagamentos.len(), 1);
}

#[test]
fn pagamento_com_id_do_pix_diferente_e_outro_pagamento() {
    let extrato = Extrato::default();
    let mut p = plano(&extrato);
    let rec = criar(&mut p, "Josi", 15_000, 5, comp(2026, 12));
    let oc = format!("{rec}:2026-12");
    let ids = Mapa(HashMap::new());
    rodar(
        &mut p,
        None,
        Some(&ids),
        &ordem_com_comprovante("ordem-1", &"ab".repeat(32)),
        &roteiro_do_comprovante(&oc, None),
    );
    // Outro Pix (outro ID), outra ordem: soma de verdade (a diarista paga toda sexta).
    let mut o2 = ordem_com_comprovante("ordem-2", &"cd".repeat(32));
    o2.documento.as_mut().unwrap().campos.insert(
        "id_transacao".into(),
        "E00000000202612021432ZZZZZ99999".into(),
    );
    rodar(
        &mut p,
        None,
        Some(&ids),
        &o2,
        &roteiro_do_comprovante(&oc, Some(15_000)),
    );
    let id_oc = IdOcorrencia::de_texto(&oc).unwrap();
    assert_eq!(p.pagamentos_informados(&id_oc).unwrap().len(), 2);
}
