//! O cliente M2M contra o Gateway falso: token, renovação, 401, 409, 204, resultado e alertas.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod comum;

use std::time::Duration;

use comum::{CLIENT_ID, GatewayFalso, SEGREDO};
use sbf_hub::cliente::{ClienteHub, Credenciais, ErroDoGateway};
use serde_json::{Value, json};

const PLUGIN: &str = "br.chico.seu-bolso-feliz";

fn cliente(g: &GatewayFalso) -> ClienteHub {
    ClienteHub::novo(
        &g.url,
        PLUGIN,
        Credenciais::novas(CLIENT_ID, SEGREDO),
        Duration::from_secs(5),
    )
    .unwrap()
}

fn tela(id: &str, versao: i64) -> Value {
    json!({"schemaVersion": 1, "screenId": id, "title": "T", "version": versao, "components": []})
}

#[test]
fn publica_a_tela_com_um_token_so() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    c.publicar_tela(&tela("falta-pagar", 10)).unwrap();
    c.publicar_tela(&tela("falta-pagar", 11)).unwrap();
    assert_eq!(g.estado().emitidos, 1);
    assert_eq!(g.tela("falta-pagar").unwrap()["version"], 11);
}

#[test]
fn apagar_tela_tira_do_gateway_e_uma_que_nao_existe_e_nao_encontrada() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    c.publicar_tela(&tela("ocorrencia-x", 10)).unwrap();
    c.apagar_tela("ocorrencia-x").unwrap();
    assert!(g.tela("ocorrencia-x").is_none());
    assert_eq!(g.estado().apagadas, ["ocorrencia-x"]);
    assert_eq!(
        c.apagar_tela("ocorrencia-x").unwrap_err(),
        ErroDoGateway::NaoEncontrado
    );
    // Um id que sairia do caminho do plugin nem vai à rede.
    assert!(c.apagar_tela("../icons/bolso").is_err());
}

#[test]
fn versao_velha_traz_a_que_o_gateway_ja_tem() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    c.publicar_tela(&tela("falta-pagar", 500)).unwrap();
    assert_eq!(
        c.publicar_tela(&tela("falta-pagar", 400)).unwrap_err(),
        ErroDoGateway::VersaoVelha(Some(500))
    );
}

#[test]
fn token_vencido_e_renovado_sem_erro() {
    let g = GatewayFalso::iniciar();
    g.estado().ttl_s = 1;
    let mut c = cliente(&g);
    c.publicar_tela(&tela("falta-pagar", 1)).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    c.publicar_tela(&tela("falta-pagar", 2)).unwrap();
    assert_eq!(g.estado().emitidos, 2);
}

#[test]
fn gateway_reiniciado_o_401_renova_o_token_e_repete() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    c.publicar_tela(&tela("falta-pagar", 1)).unwrap();
    g.invalidar_tokens();
    c.publicar_tela(&tela("falta-pagar", 2)).unwrap();
    assert_eq!(g.estado().emitidos, 2);
    assert_eq!(g.tela("falta-pagar").unwrap()["version"], 2);
}

#[test]
fn credencial_recusada_nao_e_transitoria() {
    let g = GatewayFalso::iniciar();
    let mut c = ClienteHub::novo(
        &g.url,
        PLUGIN,
        Credenciais::novas(CLIENT_ID, "errado"),
        Duration::from_secs(5),
    )
    .unwrap();
    let e = c.publicar_tela(&tela("falta-pagar", 1)).unwrap_err();
    assert_eq!(e, ErroDoGateway::CredencialRecusada);
    assert!(!e.transitorio());
}

#[test]
fn servidor_fora_e_transitorio() {
    let g = GatewayFalso::iniciar();
    g.estado().falhas_503 = 1;
    let mut c = cliente(&g);
    let e = c.publicar_tela(&tela("falta-pagar", 1)).unwrap_err();
    assert_eq!(e, ErroDoGateway::Servidor(503));
    assert!(e.transitorio());
}

#[test]
fn sem_acao_o_long_poll_devolve_204_e_com_acao_entrega_uma_vez() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    assert!(c.proxima_acao(50).unwrap().is_none());
    g.enfileirar(
        "a1",
        "ocorrencia-oc1",
        "paguei",
        &json!({"ocorrencia": "oc1", "valor": 15000, "data": "2026-12-01"}),
    );
    let a = c.proxima_acao(50).unwrap().unwrap();
    assert_eq!(
        (a.id.as_str(), a.acao.as_str(), a.tela.as_str()),
        ("a1", "paguei", "ocorrencia-oc1")
    );
    assert!(a.duravel);
    assert_eq!(a.params["valor"], 15_000);
    assert!(c.proxima_acao(30).unwrap().is_none());
    c.responder("a1", true, "Pagamento de R$ 150,00 registrado")
        .unwrap();
    assert_eq!(
        g.resultado("a1").unwrap(),
        json!({"ok": true, "message": "Pagamento de R$ 150,00 registrado"})
    );
}

#[test]
fn alerta_repetido_e_o_mesmo_e_resolvido_nao_volta() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    let ev = json!({"eventId": "resumo:2026-12-01", "severity": "important", "title": "Resumo", "message": "x", "ackRequired": false, "requestedPresentation": ["inbox"]});
    let id = c.publicar_alerta(&ev).unwrap();
    assert_eq!(c.publicar_alerta(&ev).unwrap(), id);
    assert_eq!(g.estado().alertas.len(), 1);
    c.resolver_alerta(&id).unwrap();
    assert!(g.estado().alertas[0].resolvido);
    assert_eq!(
        c.publicar_alerta(&ev).unwrap_err(),
        ErroDoGateway::JaResolvido
    );
}

#[test]
fn o_icone_vai_como_svg_com_o_id_bolso() {
    let g = GatewayFalso::iniciar();
    let mut c = cliente(&g);
    c.publicar_icone(7).unwrap();
    let i = g.estado().icones.get("bolso").cloned().unwrap();
    assert_eq!(
        (
            i["format"].as_str(),
            i["version"].as_i64(),
            i["iconId"].as_str()
        ),
        (Some("svg"), Some(7), Some("bolso"))
    );
    assert!(i["data"].as_str().unwrap().starts_with("<svg"));
}
