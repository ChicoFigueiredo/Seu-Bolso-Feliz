//! O que a ponte publica passa nos JSON Schemas reais do SDK 0.7.1 (cópia em `tests/esquemas/`):
//! a Tela inicial, a de detalhe (com `form`, `list.items[].screenId` e `durable`), o corpo de
//! resultado de ação, o alerta do resumo, o ícone e o manifesto.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use jsonschema::{Resource, Validator};
use sbf_hub::despacho::{ACAO_DESFAZER, ACAO_NAO_PAGUEI, ACAO_PAGUEI};
use sbf_hub::falso::{linha_de_teste, revisao_de};
use sbf_hub::manifesto::{MANIFESTO, corpo_do_icone};
use sbf_hub::plano::{EstadoDaLinha, PagamentoDoHub, ProvaDoHub, VisaoDoCiclo};
use sbf_hub::resumo::evento;
use sbf_hub::telas::{
    Carimbo, TELA_INICIAL, id_da_tela_da_ocorrencia, tela_encerrada, tela_falta_pagar,
    tela_ocorrencia, totais,
};
use sbf_livro::Data;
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

/// Um validador para `raiz` (um `$ref` ou o próprio esquema), com `screen` e `action` à mão.
fn validador(raiz: &Value) -> Validator {
    jsonschema::options()
        .with_resource(
            format!("{BASE}screen.schema.json"),
            Resource::from_contents(esquema("screen")).expect("recurso"),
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
    let mut anterior = linha_de_teste("oc0", "Seguro", d("2026-11-10"), 30_000);
    anterior.estado = EstadoDaLinha::EmAtraso;
    VisaoDoCiclo {
        inicio: d("2026-11-20"),
        fim: d("2026-12-19"),
        linhas: vec![prevista, atraso, hoje, parcial, conciliada],
        atrasadas_de_antes: vec![anterior],
    }
}

#[test]
fn a_tela_inicial_passa_no_esquema_de_tela() {
    let v = validador(&esquema("screen"));
    let tela = tela_falta_pagar(&visao(), d("2026-12-01"), C);
    assert_eq!(tela["screenId"], TELA_INICIAL);
    conferir(&v, &tela, "tela inicial");
    // Sem nenhuma linha também.
    let vazia = VisaoDoCiclo {
        inicio: d("2026-11-20"),
        fim: d("2026-12-19"),
        linhas: vec![],
        atrasadas_de_antes: vec![],
    };
    conferir(
        &v,
        &tela_falta_pagar(&vazia, d("2026-12-01"), C),
        "tela inicial vazia",
    );
}

#[test]
fn as_telas_de_detalhe_passam_com_form_screen_id_e_durable() {
    let v = validador(&esquema("screen"));
    let visao = visao();
    let inicial = serde_json::to_string(&tela_falta_pagar(&visao, d("2026-12-01"), C)).unwrap();
    assert!(
        inicial.contains("\"screenId\":\"ocorrencia-"),
        "list.screenId"
    );
    for l in visao.linhas.iter().chain(&visao.atrasadas_de_antes) {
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
fn a_tela_encerrada_passa_no_esquema() {
    let v = validador(&esquema("screen"));
    conferir(&v, &tela_encerrada("ocorrencia-abc", C), "tela encerrada");
}

#[test]
fn o_esquema_recusa_o_que_nao_e_do_contrato() {
    // Prova de que o validador pega coisa errada (e não passa tudo por engano).
    let v = validador(&esquema("screen"));
    let mut tela = tela_falta_pagar(&visao(), d("2026-12-01"), C);
    tela["screenId"] = json!("Falta Pagar");
    recusa(&v, &tela, "screenId fora do padrão");
    let mut sem_versao = tela_falta_pagar(&visao(), d("2026-12-01"), C);
    sem_versao.as_object_mut().unwrap().remove("version");
    recusa(&v, &sem_versao, "tela sem version");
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
    conferir(&v, &evento(d("2026-12-01"), &t), "alerta do resumo");
}

#[test]
fn o_icone_passa_no_esquema() {
    let v = validador(&esquema("icon"));
    conferir(&v, &corpo_do_icone(1_796_139_000_000), "ícone");
}

#[test]
fn o_manifesto_passa_no_esquema_e_pede_as_versoes_certas() {
    let v = validador(&esquema("plugin-manifest"));
    let arquivo =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("manifesto.json"))
            .expect("ler");
    let m: Value = serde_json::from_str(&arquivo).expect("json");
    assert_eq!(arquivo, MANIFESTO);
    conferir(&v, &m, "manifesto");
    assert_eq!(m["minHubVersion"], "0.13.0");
    assert_eq!(m["minSdkVersion"], "0.7.1");
}
