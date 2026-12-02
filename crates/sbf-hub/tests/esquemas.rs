//! O que a ponte publica passa nos JSON Schemas do SDK (cópia 0.7.1 em `tests/esquemas/`): o card
//! de ciclo, a Tela de detalhe (com `form`, `list.items[].screenId` e `durable`), o corpo de
//! resultado de ação, o alerta do resumo, o ícone e o manifesto.
//!
//! **PROVISÓRIO até o SDK 0.8 sair.** O card usa o que o contrato 0.8 acrescenta (`group.order`,
//! `home`, `edge`, `extend`, `section.collapsed/summary`, seção e checklist dentro de seção) e o
//! manifesto, `homeGroup` e `onDemand`. `esquema_de_tela()` e `esquema_do_manifesto()` aplicam
//! esses acréscimos, tal como o contrato os descreve, sobre a cópia 0.7.1. Quando o SDK 0.8 sair,
//! copie os schemas novos para `tests/esquemas/` e apague os dois remendos.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use jsonschema::{Resource, Validator};
use sbf_hub::despacho::{ACAO_DESFAZER, ACAO_NAO_PAGUEI, ACAO_PAGUEI, ACAO_PAGUEI_MARCADOS};
use sbf_hub::falso::{linha_de_teste, revisao_de};
use sbf_hub::manifesto::{MANIFESTO, corpo_do_icone};
use sbf_hub::plano::{
    AplicadaDoHub, EntradasDoHub, EstadoDaLinha, LinhaDoHub, NaturezaDaLinha, OpcaoDoHub,
    OrdemRecenteDoHub, PagamentoDoHub, PainelDaRita, PerguntaDoHub, PropostaDoHub, ProvaDoHub,
    RascunhoDoHub, SituacaoDaOrdem, VisaoDoCiclo,
};
use sbf_hub::resumo::evento;
use sbf_hub::telas::{
    Borda, Carimbo, LugarNoCarrossel, TELA_PROPOSTAS, id_da_tela_da_ocorrencia,
    id_da_tela_do_ciclo, tela_do_ciclo, tela_do_ciclo_com, tela_ocorrencia, tela_ocorrencia_com,
    tela_propostas, totais,
};
use sbf_livro::{Ciclo, Data, DiaDeCorte};
use serde_json::{Value, json};

const BASE: &str = "https://schemas.chico-hub.example.invalid/v1/";
const C: Carimbo = Carimbo {
    versao: 1_796_139_000_000,
    agora_ms: 1_796_139_000_000,
};

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

fn esquema(nome: &str) -> Value {
    let caminho = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/esquemas")
        .join(format!("{nome}.schema.json"));
    serde_json::from_str(&std::fs::read_to_string(caminho).expect("ler")).expect("json")
}

/// O esquema de Tela com os acréscimos do contrato 0.8 (PROVISÓRIO: apague quando o SDK 0.8 sair).
fn esquema_de_tela() -> Value {
    let mut s = esquema("screen");
    let d = &mut s["$defs"];
    d["screenGroup"]["properties"]["order"] = json!({"type": "integer"});
    d["screenGroup"]["properties"]["home"] = json!({"type": "boolean"});
    d["screenGroup"]["properties"]["edge"] = json!({"enum": ["first", "last"]});
    d["screenGroup"]["properties"]["extend"] = json!({
        "type": "object", "additionalProperties": false, "required": ["actionId"],
        "properties": {"actionId": {"type": "string", "pattern": "^[a-z][a-z0-9_.-]{0,63}$"}},
    });
    d["section"]["properties"]["collapsed"] = json!({"type": "boolean"});
    d["section"]["properties"]["summary"] = json!({"type": "string", "maxLength": 80});
    // Seção dentro de seção (um nível) e checklist dentro de seção.
    d["section"]["properties"]["children"]["items"] = json!({"oneOf": [
        {"$ref": "#/$defs/leaf"}, {"$ref": "#/$defs/section"}, {"$ref": "#/$defs/checklist"},
    ]});
    s
}

/// O esquema do manifesto com `homeGroup` e `onDemand` (PROVISÓRIO, como o de Tela).
fn esquema_do_manifesto() -> Value {
    let mut s = esquema("plugin-manifest");
    s["properties"]["homeGroup"] = json!({"type": "string", "pattern": "^[a-z][a-z0-9-]{0,23}$"});
    s["properties"]["onDemand"] = json!({
        "type": "object", "additionalProperties": false, "required": ["actionId"],
        "properties": {"actionId": {"type": "string", "pattern": "^[a-z][a-z0-9_.-]{0,63}$"}},
    });
    s
}

/// Um validador para `raiz` (um `$ref` ou o próprio esquema), com `screen` e `action` à mão.
fn validador(raiz: &Value) -> Validator {
    jsonschema::options()
        .with_resource(
            format!("{BASE}screen.schema.json"),
            Resource::from_contents(esquema_de_tela()).expect("recurso"),
        )
        .with_resource(
            format!("{BASE}action.schema.json"),
            Resource::from_contents(esquema("action")).expect("recurso"),
        )
        .build(raiz)
        .expect("esquema válido")
}

fn conferir(v: &Validator, instancia: &Value, o_que: &str) {
    let erros: Vec<String> = v
        .iter_errors(instancia)
        .map(|e| format!("{} em {}", e, e.instance_path))
        .collect();
    assert!(
        erros.is_empty(),
        "{o_que} fora do esquema:\n{}\n{instancia:#}",
        erros.join("\n")
    );
}

fn recusa(v: &Validator, instancia: &Value, o_que: &str) {
    assert!(!v.is_valid(instancia), "{o_que} devia ser recusado");
}

fn ciclo() -> Ciclo {
    Ciclo::da_data(d("2026-12-01"), DiaDeCorte::PADRAO)
}

fn no_grupo(mut l: LinhaDoHub, grupo: &str, subgrupo: Option<&str>) -> LinhaDoHub {
    l.grupo = grupo.to_owned();
    l.subgrupo = subgrupo.map(str::to_owned);
    l
}

fn visao() -> VisaoDoCiclo {
    let mut prevista = linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000);
    prevista.centro = Some("Casa".to_owned());
    let mut atraso = linha_de_teste("oc2", "Luz", d("2026-11-25"), 12_000);
    atraso.estado = EstadoDaLinha::EmAtraso;
    let hoje = linha_de_teste("oc3", "Internet", d("2026-12-01"), 8_000);
    let mut parcial = linha_de_teste("oc4", "Condomínio", d("2026-12-02"), 50_000);
    parcial.estado = EstadoDaLinha::Parcial;
    parcial.informado = 20_000;
    parcial.falta = 30_000;
    parcial.pagamentos = vec![PagamentoDoHub {
        id: "pg1".to_owned(),
        valor: 20_000,
        data: d("2026-11-30"),
        origem: "manual".to_owned(),
        desfazivel: true,
    }];
    parcial.provas = vec![
        ProvaDoHub {
            tipo: "comprovante".to_owned(),
            data: d("2026-11-30"),
            valor: Some(20_000),
        },
        ProvaDoHub {
            tipo: "extrato".to_owned(),
            data: d("2026-11-30"),
            valor: None,
        },
    ];
    parcial.revisao = revisao_de(&parcial);
    let mut conciliada = linha_de_teste("oc5", "Água", d("2026-11-28"), 9_000);
    conciliada.estado = EstadoDaLinha::Conciliada;
    conciliada.conciliado = 9_000;
    conciliada.informado = 9_000;
    conciliada.falta = 0;
    conciliada.pagamentos = vec![PagamentoDoHub {
        id: "pg2".to_owned(),
        valor: 9_000,
        data: d("2026-11-28"),
        origem: "comprovante".to_owned(),
        desfazivel: true,
    }];
    conciliada.revisao = revisao_de(&conciliada);
    let mut inss = linha_de_teste("oc6", "INSS", d("2026-11-25"), 50_000);
    inss.natureza = NaturezaDaLinha::DescontoEmFolha;
    VisaoDoCiclo {
        ciclo: ciclo(),
        linhas: vec![
            no_grupo(prevista, "Essencial", None),
            no_grupo(atraso, "Essencial", None),
            no_grupo(hoje, "Lar", Some("Telas")),
            no_grupo(parcial, "Lar", None),
            no_grupo(conciliada, "Lar", None),
        ],
        outras: vec![inss],
        entradas: EntradasDoHub {
            salario_previsto: 500_000,
            salario_recebido: 500_000,
            outras_previsto: 30_000,
            outras_recebido: 0,
        },
    }
}

fn vazia() -> VisaoDoCiclo {
    VisaoDoCiclo {
        ciclo: ciclo(),
        linhas: vec![],
        outras: vec![],
        entradas: EntradasDoHub::default(),
    }
}

#[test]
fn o_card_do_ciclo_passa_no_esquema_de_tela() {
    let v = validador(&esquema_de_tela());
    let casa = LugarNoCarrossel {
        home: true,
        borda: None,
    };
    let tela = tela_do_ciclo(&visao(), casa, d("2026-12-01"), C);
    assert_eq!(tela["screenId"], "ciclo-2026-11");
    conferir(&v, &tela, "card do ciclo");
    // Nas bordas e vazio também.
    for borda in [Borda::Primeira, Borda::Ultima] {
        let lugar = LugarNoCarrossel {
            home: false,
            borda: Some(borda),
        };
        conferir(
            &v,
            &tela_do_ciclo(&visao(), lugar, d("2026-12-01"), C),
            "card na borda",
        );
    }
    conferir(
        &v,
        &tela_do_ciclo(&vazia(), LugarNoCarrossel::default(), d("2026-12-01"), C),
        "card vazio",
    );
    // O checklist, a seção recolhida e a aninhada estão lá (a estrutura do contrato 0.8).
    let texto = tela.to_string();
    assert!(texto.contains("\"type\":\"checklist\""));
    assert!(texto.contains(ACAO_PAGUEI_MARCADOS));
    assert!(texto.contains("\"collapsed\":true"));
}

#[test]
fn as_telas_de_detalhe_passam_com_form_screen_id_e_durable() {
    let v = validador(&esquema_de_tela());
    let visao = visao();
    let card = serde_json::to_string(&tela_do_ciclo(
        &visao,
        LugarNoCarrossel::default(),
        d("2026-12-01"),
        C,
    ))
    .unwrap();
    assert!(card.contains("\"screenId\":\"ocorrencia-"), "list.screenId");
    for l in &visao.linhas {
        let tela = tela_ocorrencia(l, d("2026-12-01"), C);
        assert_eq!(tela["screenId"], id_da_tela_da_ocorrencia(&l.id));
        conferir(&v, &tela, &format!("detalhe de {}", l.nome));
    }
    let tela =
        serde_json::to_string(&tela_ocorrencia(&visao.linhas[0], d("2026-12-01"), C)).unwrap();
    assert!(tela.contains("\"type\":\"form\""));
    assert!(tela.contains("\"durable\":true"));
    assert!(tela.contains(ACAO_PAGUEI));
    let com_pagamento =
        serde_json::to_string(&tela_ocorrencia(&visao.linhas[3], d("2026-12-01"), C)).unwrap();
    assert!(com_pagamento.contains(ACAO_DESFAZER));
    let conciliada =
        serde_json::to_string(&tela_ocorrencia(&visao.linhas[4], d("2026-12-01"), C)).unwrap();
    assert!(conciliada.contains(ACAO_NAO_PAGUEI) || conciliada.contains(ACAO_DESFAZER));
}

#[test]
fn o_esquema_recusa_o_que_nao_e_do_contrato() {
    // Prova de que o validador pega coisa errada (e não passa tudo por engano).
    let v = validador(&esquema_de_tela());
    let hoje = d("2026-12-01");
    let mut tela = tela_do_ciclo(&visao(), LugarNoCarrossel::default(), hoje, C);
    tela["screenId"] = json!("Ciclo 2026-11");
    recusa(&v, &tela, "screenId fora do padrão");
    let mut sem_versao = tela_do_ciclo(&visao(), LugarNoCarrossel::default(), hoje, C);
    sem_versao.as_object_mut().unwrap().remove("version");
    recusa(&v, &sem_versao, "tela sem version");
    let mut edge_torto = tela_do_ciclo(&visao(), LugarNoCarrossel::default(), hoje, C);
    edge_torto["group"]["edge"] = json!("meio");
    recusa(&v, &edge_torto, "edge fora de first/last");
    let mut item_longo = tela_do_ciclo(&visao(), LugarNoCarrossel::default(), hoje, C);
    let ck = &mut item_longo["components"][5]["children"][0]["children"];
    let pos = ck
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["type"] == "checklist")
        .expect("checklist");
    ck[pos]["groups"][0]["items"][0]["id"] = json!("x".repeat(16));
    recusa(
        &v,
        &item_longo,
        "id de item de checklist acima de 15 caracteres",
    );
}

#[test]
fn o_corpo_de_resultado_de_acao_passa_no_esquema() {
    let v = validador(&json!({"$ref": format!("{BASE}action.schema.json#/$defs/result")}));
    // É o que `ClienteHub::responder` envia.
    conferir(
        &v,
        &json!({"ok": true, "message": "Pagamento informado."}),
        "ok",
    );
    conferir(
        &v,
        &json!({"ok": false, "message": "O banco diz que pagou: ficou em Para resolver"}),
        "recusa",
    );
    recusa(
        &v,
        &json!({"ok": false, "message": "x".repeat(201)}),
        "mensagem longa",
    );
}

#[test]
fn o_alerta_do_resumo_passa_no_esquema() {
    let v = validador(&esquema("alert-event"));
    let visao = visao();
    let t = totais(&visao, d("2026-12-01"));
    let alerta = evento(d("2026-12-01"), &visao.ciclo, &t);
    conferir(&v, &alerta, "alerta do resumo");
    assert_eq!(alerta["target"]["route"], "grupo/ciclos/ciclo-2026-11");
}

#[test]
fn o_icone_passa_no_esquema() {
    let v = validador(&esquema("icon"));
    conferir(&v, &corpo_do_icone(1_796_139_000_000), "ícone");
}

#[test]
fn o_manifesto_passa_no_esquema_e_pede_as_versoes_certas() {
    let v = validador(&esquema_do_manifesto());
    let arquivo =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("manifesto.json"))
            .expect("ler");
    let m: Value = serde_json::from_str(&arquivo).expect("json");
    assert_eq!(arquivo, MANIFESTO);
    conferir(&v, &m, "manifesto");
    assert_eq!(m["minHubVersion"], "0.14.0");
    assert_eq!(m["minSdkVersion"], "0.8.0");
    assert_eq!(m["homeGroup"], "ciclos");
    assert_eq!(m["onDemand"]["actionId"], "abrir-tela");
    // O manifesto sem os campos novos ainda é o do 0.7.1 (a prova de que o remendo é só o que o
    // contrato acrescenta).
    let mut antigo = m.clone();
    for k in ["homeGroup", "onDemand"] {
        antigo.as_object_mut().unwrap().remove(k);
    }
    conferir(
        &validador(&esquema("plugin-manifest")),
        &antigo,
        "manifesto 0.7.1",
    );
}

// ------------------------------------------------------------------ a Rita (F2)

fn painel_cheio() -> PainelDaRita {
    let proposta = |id: &str, desc: &str, sugerido: bool, revisar: bool| PropostaDoHub {
        id: id.to_owned(),
        descricao: desc.to_owned(),
        sugeridos: if sugerido {
            vec!["centro".to_owned()]
        } else {
            vec![]
        },
        precisa_revisar: revisar,
        ordem: Some("paguei a digitalocean, coloca no centro LG".to_owned()),
        exatas_da_ordem: None,
        estado_atual: None,
    };
    PainelDaRita {
        perguntas: vec![PerguntaDoHub {
            id: "busca:acao-1-p1".to_owned(),
            texto: "Qual das duas DigitalOcean você pagou?".to_owned(),
            ordem: "paguei a digitalocean".to_owned(),
            opcoes: vec![
                OpcaoDoHub {
                    id: "rec_a:2026-12".to_owned(),
                    rotulo: "05/12 · R$ 120,00".to_owned(),
                },
                OpcaoDoHub {
                    id: "rec_b:2026-12".to_owned(),
                    rotulo: "10/12 · R$ 80,00".to_owned(),
                },
            ],
        }],
        propostas: (0..15)
            .map(|i| {
                let mut p = proposta(
                    &format!("prop_{i}"),
                    "Mudar o centro para LG",
                    i == 0,
                    i == 1,
                );
                // Quatro conciliações exatas do "para trás": juntas, com um toque.
                if (2..6).contains(&i) {
                    p.exatas_da_ordem = Some("busca:acao-2".to_owned());
                }
                p
            })
            .collect(),
        rascunhos: vec![RascunhoDoHub {
            ordem: "procura para trás os outros Pix da Josi".to_owned(),
        }],
        aplicadas: (0..12)
            .map(|i| AplicadaDoHub {
                alteracao: format!("alt_{i}"),
                descricao: "Pagamento informado em DigitalOcean: R$ 120,00".to_owned(),
            })
            .collect(),
        ordens: vec![
            OrdemRecenteDoHub {
                texto: "paguei a digitalocean".to_owned(),
                situacao: SituacaoDaOrdem::Respondida,
                mensagem: "Apliquei o pagamento e propus o centro".to_owned(),
            },
            OrdemRecenteDoHub {
                texto: "paguei a luz".to_owned(),
                situacao: SituacaoDaOrdem::Falhou,
                mensagem:
                    "a Rita não está configurada (sbf rita ordens chave anthropic|openrouter)"
                        .to_owned(),
            },
            OrdemRecenteDoHub {
                texto: "paguei o gás".to_owned(),
                situacao: SituacaoDaOrdem::Aguardando,
                mensagem: String::new(),
            },
        ],
    }
}

#[test]
fn a_tela_de_propostas_passa_no_esquema_cheia_e_vazia() {
    let v = validador(&esquema("screen"));
    let cheia = tela_propostas(&painel_cheio(), C);
    assert_eq!(cheia["screenId"], TELA_PROPOSTAS);
    conferir(&v, &cheia, "tela de propostas cheia");
    conferir(
        &v,
        &tela_propostas(&PainelDaRita::default(), C),
        "tela de propostas vazia",
    );
}

#[test]
fn o_card_e_os_detalhes_com_a_rita_passam_no_esquema_inclusive_o_campo_de_ordem() {
    let v = validador(&esquema_de_tela());
    let hoje = d("2026-12-01");
    let painel = painel_cheio();
    let card = tela_do_ciclo_com(&visao(), &painel, LugarNoCarrossel::default(), hoje, C);
    conferir(&v, &card, "card com a Rita");
    let texto = card.to_string();
    assert!(
        texto.contains("\"type\":\"search\""),
        "campo de ordem no card"
    );
    assert!(texto.contains("\"dictation\":true") && texto.contains("\"durable\":true"));
    assert!(
        texto.contains("\"params\":{\"ciclo\":\"2026-11\"}"),
        "a ordem leva o ciclo"
    );
    for l in &visao().linhas {
        let detalhe = tela_ocorrencia_com(l, &painel, hoje, C);
        conferir(&v, &detalhe, &format!("detalhe com a Rita de {}", l.nome));
    }
    let primeiro =
        serde_json::to_string(&tela_ocorrencia_com(&visao().linhas[0], &painel, hoje, C)).unwrap();
    assert!(
        primeiro.contains("\"params\":{\"ocorrencia\":"),
        "ordem do detalhe leva a ocorrência"
    );
    conferir(&v, &tela_propostas(&painel, C), "propostas");
    assert_eq!(id_da_tela_do_ciclo(&ciclo()), "ciclo-2026-11");
}

#[test]
fn as_acoes_da_tela_de_propostas_cabem_nos_params_do_contrato() {
    // Cada `action` da Tela de propostas: params escalares até 200 caracteres e no máximo 10.
    let tela = tela_propostas(&painel_cheio(), C);
    fn colher(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("action") {
                    out.push(v.clone());
                }
                m.values().for_each(|x| colher(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| colher(x, out)),
            _ => {}
        }
    }
    let mut acoes = Vec::new();
    colher(&tela, &mut acoes);
    assert!(acoes.len() >= 24, "perguntas, 12 propostas e 10 aplicadas");
    for a in acoes {
        assert_eq!(a["durable"], true);
        for (_, v) in a["params"].as_object().unwrap() {
            assert!(v.as_str().unwrap().len() <= 200);
        }
    }
}
