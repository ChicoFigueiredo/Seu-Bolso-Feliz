//! A ponte inteira contra o Gateway falso: plano falso, relógio falso, thread de verdade.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod comum;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use comum::{CLIENT_ID, GatewayFalso, SEGREDO, ciclos_em};
use sbf_hub::falso::{
    PlanoFalso, RelogioFalso, linha_de_teste, pausada_de_teste, pergunta_de_teste,
};
use sbf_hub::plano::{EstadoDaLinha, MotivoDaDecisao, PlanoDoHub};
use sbf_hub::telas::{ciclo_a, id_da_tela_da_linha, id_da_tela_do_ciclo, ordem_do_ciclo};
use sbf_hub::{Config, Credenciais, EstadoDaPonte, Ponte};
use sbf_livro::{Ciclo, Data, DiaDeCorte};
use serde_json::{Value, json};

/// 2026-12-01 12:30 em São Paulo (15:30Z).
const MEIO_DIA: i64 = 1_796_139_000_000;
/// 2026-12-01 07:00 em São Paulo (10:00Z).
const SETE_DA_MANHA: i64 = 1_796_119_200_000;

fn d(t: &str) -> Data {
    Data::de_iso(t).expect("data")
}

/// O ciclo de 2026-12-01: o 2026-11 (20/11 a 19/12).
fn corrente() -> Ciclo {
    Ciclo::da_data(d("2026-12-01"), DiaDeCorte::PADRAO)
}

/// O `screenId` do detalhe da ocorrência `id` do plano de teste (`velhaN` vence em 10/09).
fn det(id: &str) -> String {
    match plano_de_teste().linha(id) {
        Some(l) => id_da_tela_da_linha(&l),
        None => id_da_tela_da_linha(&linha_de_teste(id, "x", d("2026-09-10"), 1)),
    }
}

fn card_de(c: &Ciclo) -> String {
    id_da_tela_do_ciclo(c)
}

fn plano_de_teste() -> PlanoFalso {
    let mut atraso = linha_de_teste("oc2", "Luz", d("2026-11-25"), 12_000);
    atraso.estado = EstadoDaLinha::EmAtraso;
    let mut antiga = linha_de_teste("antiga", "Seguro", d("2026-09-10"), 30_000);
    antiga.estado = EstadoDaLinha::EmAtraso;
    PlanoFalso::novo(
        d("2026-12-01"),
        vec![
            linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000),
            atraso,
            linha_de_teste("oc3", "Internet", d("2026-12-01"), 8_000),
            // Dois ciclos antigos: 2026-08 (20/08 a 19/09) e 2026-09 (20/09 a 19/10).
            antiga,
            linha_de_teste("aluguel", "Aluguel", d("2026-10-05"), 100_000),
        ],
    )
}

struct Cenario {
    g: GatewayFalso,
    plano: PlanoFalso,
    relogio: RelogioFalso,
    ponte: Ponte,
    parar: Arc<AtomicBool>,
    fio: Option<JoinHandle<()>>,
    /// Onde a ponte lembra a faixa de ciclos (só nos testes de reinício).
    arquivo: Option<std::path::PathBuf>,
}

impl Cenario {
    fn novo(hora_ms: i64) -> Self {
        let g = GatewayFalso::iniciar();
        Self {
            g,
            plano: plano_de_teste(),
            relogio: RelogioFalso::em(hora_ms),
            ponte: Ponte::nova(),
            parar: Arc::new(AtomicBool::new(false)),
            fio: None,
            arquivo: None,
        }
    }

    fn config(&self) -> Config {
        Config {
            base: self.g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            espera_ms: 40,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
            arquivo_dos_ciclos: self.arquivo.clone(),
        }
    }

    fn ligar(&mut self, segredo: &str) {
        let (ponte, plano, relogio, parar) = (
            self.ponte.clone(),
            self.plano.clone(),
            self.relogio.clone(),
            Arc::clone(&self.parar),
        );
        let (config, cred) = (self.config(), Credenciais::novas(CLIENT_ID, segredo));
        self.fio = Some(std::thread::spawn(move || {
            ponte.rodar_completa(
                config,
                cred,
                Box::new(plano.clone()),
                Some(Box::new(plano)),
                None,
                None,
                &relogio,
                &parar,
            );
        }));
    }

    fn iniciar(hora_ms: i64) -> Self {
        let mut c = Self::novo(hora_ms);
        c.ligar(SEGREDO);
        c
    }

    fn esperar_home(&self) {
        assert!(
            self.g
                .esperar(3000, |e| e.telas.contains_key("ciclo-2026-11")),
            "o card do ciclo corrente não chegou"
        );
    }

    /// Espera a janela inicial: 13 cards, a Tela de propostas e os 3 detalhes do ciclo corrente.
    fn esperar_tudo(&self) {
        self.esperar_home();
        assert!(
            self.g.esperar(3000, |e| e.telas.len() == 13 + 1 + 3),
            "esperava 13 cards, as propostas e 3 detalhes; há {}",
            self.g.estado().telas.len()
        );
    }

    fn paguei(&self, id: &str, oc: &str, valor: i64, data: &str) {
        let rev = self.plano.linha(oc).unwrap().revisao;
        self.g.enfileirar(
            id,
            &det(oc),
            "paguei",
            &json!({"ocorrencia": oc, "revisao": rev, "valor": valor, "data": data}),
        );
    }
}

impl Drop for Cenario {
    fn drop(&mut self) {
        self.parar.store(true, Ordering::SeqCst);
        if let Some(f) = self.fio.take() {
            let _ = f.join();
        }
    }
}

fn texto_do_rodape(tela: &Value) -> String {
    tela["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "rodape")
        .and_then(|c| c["text"].as_str())
        .unwrap()
        .to_owned()
}

#[test]
fn publica_o_icone_13_cards_e_so_os_detalhes_do_ciclo_corrente() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    let ciclos = c.g.ciclos_publicados();
    assert_eq!(ciclos.len(), 13, "6 antes, o corrente e 6 depois");
    assert_eq!(ciclos[6], "ciclo-2026-11");
    assert_eq!(ciclos[0], card_de(&ciclo_a(corrente(), -6)));
    assert_eq!(ciclos[12], card_de(&ciclo_a(corrente(), 6)));
    // `order` = ano*12 + (mês-1); só o corrente é `home`; `extend` em todos.
    let casa: Vec<String> = ciclos
        .iter()
        .filter(|id| c.g.tela(id).unwrap()["group"]["home"] == true)
        .cloned()
        .collect();
    assert_eq!(casa, ["ciclo-2026-11"]);
    let atual = c.g.tela("ciclo-2026-11").unwrap();
    assert_eq!(atual["group"]["order"], 2026 * 12 + 10);
    assert_eq!(atual["group"]["extend"]["actionId"], "carregar-ciclos");
    assert!(atual["version"].as_i64().unwrap() >= MEIO_DIA);
    assert_eq!(texto_do_rodape(&atual), "lida às 12:30");
    // Detalhes: só os do corrente. As ocorrências de ciclos antigos esperam o `abrir-tela`.
    for id in [det("oc1"), det("oc2"), det("oc3")] {
        assert!(c.g.tela(&id).is_some(), "{id}");
    }
    assert!(c.g.tela(&det("antiga")).is_none());
    assert!(c.g.tela(&det("aluguel")).is_none());
    // A Tela inicial antiga já não existe.
    assert!(c.g.tela("falta-pagar").is_none());
    assert_eq!(c.g.estado().icones["bolso"]["format"], "svg");
    assert!(c.g.esperar(1000, |_| matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada { .. }
    )));
}

#[test]
fn na_primeira_passada_apaga_a_falta_pagar_e_os_detalhes_fora_do_cache() {
    // O Gateway ainda guarda o que a versão anterior publicou.
    let mut c = Cenario::novo(MEIO_DIA);
    for id in ["falta-pagar".to_owned(), det("antiga"), det("aluguel")] {
        c.g.estado().telas.insert(
            id.clone(),
            json!({"screenId": id, "version": 1, "title": "velha"}),
        );
    }
    c.ligar(SEGREDO);
    c.esperar_tudo();
    assert!(
        c.g.esperar(3000, |e| {
            ["falta-pagar".to_owned(), det("antiga"), det("aluguel")]
                .iter()
                .all(|id| e.apagadas.contains(id))
        }),
        "apagadas: {:?}",
        c.g.estado().apagadas
    );
    assert!(c.g.tela("falta-pagar").is_none());
    // O que está no cache (o corrente) continua.
    assert!(c.g.tela(&det("oc1")).is_some());
}

#[test]
fn conteudo_igual_nao_republica_e_o_card_corrente_anda_a_cada_15_minutos() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let puts = c.g.puts();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(c.g.puts(), puts, "sem mudança, nada é publicado");

    c.relogio.avancar(16 * 60_000);
    assert!(c.g.esperar(3000, |e| e.puts_de_tela.len() == puts + 1));
    let home = c.g.tela("ciclo-2026-11").unwrap();
    assert_eq!(texto_do_rodape(&home), "lida às 12:46");
    assert_eq!(c.g.estado().puts_de_tela.last().unwrap().0, "ciclo-2026-11");
}

#[test]
fn so_o_card_corrente_e_os_vizinhos_sao_relidos_a_cada_passada() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let longe = ciclo_a(corrente(), -6).nome();
    let corr = c.plano.leituras_do_ciclo("2026-11");
    assert!(corr >= 3, "o corrente é relido a cada passada ({corr})");
    assert_eq!(
        c.plano.leituras_do_ciclo(&longe),
        1,
        "os demais só quando pedidos (o custo é recalcular tudo por leitura)"
    );
    let vizinho = ciclo_a(corrente(), 1).nome();
    assert!(
        c.plano.leituras_do_ciclo(&vizinho) >= 3,
        "os vizinhos também"
    );
}

#[test]
fn consome_paguei_republica_e_responde() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    let antes = c.g.tela("ciclo-2026-11").unwrap();
    c.relogio.avancar(5_000);
    c.paguei("acao-1", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-1")));
    assert_eq!(
        c.g.resultado("acao-1").unwrap(),
        json!({"ok": true, "message": "Pagamento de R$ 150,00 registrado"})
    );
    assert_eq!(c.plano.efeitos(), 1);
    let depois = c.g.tela("ciclo-2026-11").unwrap();
    assert!(depois["version"].as_i64() > antes["version"].as_i64());
    // O detalhe já mostra o pagamento e o formulário sugere o que falta.
    let detalhe = c.g.tela(&det("oc1")).unwrap();
    let form = detalhe["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == "form")
        .unwrap();
    assert_eq!(form["fields"][0]["initial"], 45_000);
    assert!(matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada {
            acoes_aplicadas: 1,
            ..
        }
    ));
}

#[test]
fn o_mesmo_id_duas_vezes_e_um_efeito_so() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.paguei("acao-dup", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-dup")));
    // O Gateway entrega de novo o mesmo id (reenvio do aparelho ou queda antes do result).
    let mesma = c.g.estado().entregues["acao-dup"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(c.plano.efeitos(), 1);
    assert_eq!(c.plano.linha("oc1").unwrap().pagamentos.len(), 1);
    assert_eq!(c.g.resultado("acao-dup").unwrap()["ok"], true);
}

#[test]
fn ocorrencia_que_mudou_nao_grava_e_a_tela_e_republicada() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    let rev = c.plano.linha("oc1").unwrap().revisao;
    // O banco concilia depois de a Tela ser publicada: a revisão do aparelho envelheceu.
    c.relogio.avancar(1_000);
    c.plano.conciliar("oc1", 60_000);
    c.g.enfileirar(
        "acao-velha",
        &det("oc1"),
        "paguei",
        &json!({"ocorrencia": "oc1", "revisao": rev, "valor": 100, "data": "2026-12-01"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-velha")));
    assert_eq!(
        c.g.resultado("acao-velha").unwrap(),
        json!({"ok": false, "message": "A ocorrência mudou; confira e envie de novo"})
    );
    assert_eq!(c.plano.efeitos(), 0);
    let detalhe = c.g.tela(&det("oc1")).unwrap();
    assert!(detalhe.to_string().contains("conciliada"));
}

#[test]
fn nao_paguei_de_conciliada_responde_o_banco_diz_que_pagou() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.plano.conciliar("oc1", 60_000);
    c.relogio.avancar(1_000);
    assert!(c.g.esperar(3000, |e| {
        e.telas[&det("oc1")].to_string().contains("nao-paguei")
    }));
    let rev = c.plano.linha("oc1").unwrap().revisao;
    c.g.enfileirar(
        "acao-np",
        &det("oc1"),
        "nao-paguei",
        &json!({"ocorrencia": "oc1", "revisao": rev}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-np")));
    assert_eq!(
        c.g.resultado("acao-np").unwrap(),
        json!({"ok": false, "message": "O banco diz que pagou: ficou em Para resolver"})
    );
}

#[test]
fn acao_desconhecida_volta_ok_false() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.g.enfileirar("acao-x", "ciclo-2026-11", "apagar-tudo", &json!({}));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-x")));
    assert_eq!(c.g.resultado("acao-x").unwrap()["ok"], false);
}

#[test]
fn token_vencido_e_renovado_no_meio_do_trabalho() {
    let c = {
        let mut c = Cenario::novo(MEIO_DIA);
        c.g.estado().ttl_s = 1;
        c.ligar(SEGREDO);
        c
    };
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(1300));
    c.paguei("acao-t", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-t")));
    assert!(
        c.g.estado().emitidos >= 2,
        "emitidos: {}",
        c.g.estado().emitidos
    );
}

#[test]
fn gateway_reiniciado_com_token_invalido_a_ponte_renova() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.g.invalidar_tokens();
    c.paguei("acao-r", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-r")));
    assert!(c.g.estado().emitidos >= 2);
    assert!(matches!(c.ponte.estado(), EstadoDaPonte::Conectada { .. }));
}

#[test]
fn conflito_409_sobe_a_versao_e_publica() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.g.estado().conflitos_forcados = 1;
    c.ligar(SEGREDO);
    c.esperar_home();
    let v = c.g.tela("ciclo-2026-11").unwrap()["version"]
        .as_i64()
        .unwrap();
    assert!(
        v > MEIO_DIA,
        "a versão tinha de passar a que o Gateway disse ({v})"
    );
    assert!(c.ponte.colher_eventos().contains(&"versao_velha"));
}

#[test]
fn rede_falhando_recua_e_volta_sozinha() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.g.estado().falhas_503 = 3;
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(2000, |_| matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada { .. }
    )));
    let eventos = c.ponte.colher_eventos();
    assert!(
        eventos.contains(&"sem_conexao") && eventos.contains(&"reconectada"),
        "{eventos:?}"
    );
}

#[test]
fn sem_acao_o_204_so_chama_de_novo() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(matches!(
        c.ponte.estado(),
        EstadoDaPonte::Conectada {
            acoes_aplicadas: 0,
            ..
        }
    ));
}

#[test]
fn credencial_recusada_vira_desconectada_sem_laco() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.ligar("segredo-errado");
    let f = c.fio.take().unwrap();
    // A thread termina sozinha: não fica tentando.
    let limite = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !f.is_finished() && std::time::Instant::now() < limite {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        f.is_finished(),
        "a ponte devia parar com a credencial recusada"
    );
    f.join().unwrap();
    assert_eq!(
        c.ponte.estado(),
        EstadoDaPonte::Desconectada {
            motivo: "credencial recusada".to_owned()
        }
    );
    assert!(c.g.estado().telas.is_empty());
}

#[test]
fn a_ocorrencia_que_sai_do_ciclo_tem_o_detalhe_apagado() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    c.relogio.avancar(1_000);
    c.plano.remover("oc3");
    assert!(
        c.g.esperar(3000, |e| e.apagadas.contains(&det("oc3"))),
        "o detalhe devia ser apagado"
    );
    assert!(c.g.tela(&det("oc3")).is_none());
}

#[test]
fn resumo_das_8h_so_depois_das_8h_e_resolve_quando_nada_resta() {
    // 07:00: nada. Depois das 8h: publica uma vez. Tudo pago: resolve.
    let c = Cenario::iniciar(SETE_DA_MANHA);
    c.esperar_home();
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(c.g.estado().alertas.is_empty());

    c.relogio.definir(MEIO_DIA);
    assert!(c.g.esperar(3000, |e| e.alertas.len() == 1));
    let ev = c.g.estado().alertas[0].evento.clone();
    assert_eq!(ev["eventId"], "resumo:2026-12-01");
    assert_eq!(ev["severity"], "important");
    // A "Seguro" atrasada de agosto é do ciclo dela: não entra no resumo de hoje.
    assert_eq!(ev["message"], "1 vence hoje · R$ 80,00; 1 em atraso");
    assert_eq!(ev["target"]["route"], "grupo/ciclos/ciclo-2026-11");

    c.paguei("p-luz", "oc2", 12_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("p-luz")));
    c.paguei("p-net", "oc3", 8_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("p-net")));
    assert!(
        c.g.esperar(3000, |e| e.alertas[0].resolvido),
        "o resumo devia ser resolvido"
    );
    assert_eq!(c.g.estado().alertas.len(), 1);
}

#[test]
fn nenhum_json_publicado_leva_dado_sensivel() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_home();
    c.paguei("acao-p", "oc1", 15_000, "2026-12-01");
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("acao-p")));
    assert!(c.g.esperar(3000, |e| !e.alertas.is_empty()));
    let sensiveis = [
        r"\d{3}\.\d{3}\.\d{3}-\d{2}",
        r"\d{2}\.\d{3}\.\d{3}/\d{4}-\d{2}",
        r"\b\d{11}\b",
        r"\b\d{14}\b",
        r"E\d{8}\d{12}[A-Za-z0-9]{11}",
        r"(?i)ag[êe]ncia|conta corrente|chave pix",
    ];
    let e = c.g.estado();
    let tudo: Vec<String> = e
        .telas
        .values()
        .map(Value::to_string)
        .chain(e.alertas.iter().map(|a| a.evento.to_string()))
        .chain(e.resultados.values().map(Value::to_string))
        .collect();
    assert!(tudo.len() >= 17);
    for texto in &tudo {
        for padrao in sensiveis {
            assert!(
                !regex::Regex::new(padrao).unwrap().is_match(texto),
                "{padrao} em {texto}"
            );
        }
    }
}

#[test]
fn plano_indisponivel_nao_derruba_a_ponte() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.plano.definir_indisponivel(true);
    c.ligar(SEGREDO);
    assert!(c.g.esperar(3000, |_| {
        c.ponte.colher_eventos().contains(&"plano_indisponivel")
    }));
    assert!(c.g.estado().telas.is_empty());
    c.plano.definir_indisponivel(false);
    c.esperar_home();
}

/// Os ids de item dos checklists de um card (`paguei-marcados`), por nome da ocorrência.
fn itens_marcaveis(tela: &Value) -> Vec<(String, String)> {
    fn colher(v: &Value, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("checklist") {
                    for g in m["groups"].as_array().unwrap() {
                        for i in g["items"].as_array().unwrap() {
                            out.push((
                                i["title"].as_str().unwrap().to_owned(),
                                i["id"].as_str().unwrap().to_owned(),
                            ));
                        }
                    }
                } else {
                    m.values().for_each(|x| colher(x, out));
                }
            }
            Value::Array(a) => a.iter().for_each(|x| colher(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    colher(tela, &mut out);
    out
}

fn extend(c: &Cenario, id: &str, direcao: &str, ordem: i64) {
    c.g.enfileirar(
        id,
        "ciclo-2026-11",
        "carregar-ciclos",
        &json!({"group": "ciclos", "direction": direcao, "order": ordem}),
    );
}

#[test]
fn pedir_mais_ciclos_publica_os_6_seguintes_naquela_direcao() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    let primeiro = ordem_do_ciclo(&ciclo_a(corrente(), -6));
    extend(&c, "ext-1", "before", primeiro);
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("ext-1")));
    assert_eq!(c.g.resultado("ext-1").unwrap()["ok"], true);
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 19));
    let ciclos = c.g.ciclos_publicados();
    assert_eq!(ciclos[0], card_de(&ciclo_a(corrente(), -12)));
    assert_eq!(ciclos[5], card_de(&ciclo_a(corrente(), -7)));

    let ultimo = ordem_do_ciclo(&ciclo_a(corrente(), 6));
    extend(&c, "ext-2", "after", ultimo);
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("ext-2")));
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 25));
    assert_eq!(
        c.g.ciclos_publicados().last().unwrap(),
        &card_de(&ciclo_a(corrente(), 12))
    );
    // Um pedido torto não publica nada e diz que é inválido.
    c.g.enfileirar(
        "ext-3",
        "ciclo-2026-11",
        "carregar-ciclos",
        &json!({"group": "outro", "direction": "before", "order": primeiro}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("ext-3")));
    assert_eq!(c.g.resultado("ext-3").unwrap()["ok"], false);
    assert_eq!(c.g.ciclos_publicados().len(), 25);
}

#[test]
fn as_pontas_respeitam_o_edge_e_nao_passam_do_limite() {
    let mut c = Cenario::novo(MEIO_DIA);
    // O primeiro ciclo com dado está 8 antes do corrente; o último do horizonte, 7 depois.
    c.plano
        .definir_limites(ciclo_a(corrente(), -8), ciclo_a(corrente(), 7));
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 13));

    extend(&c, "e1", "before", ordem_do_ciclo(&ciclo_a(corrente(), -6)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("e1")));
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 15));
    let primeira = c.g.tela(&card_de(&ciclo_a(corrente(), -8))).unwrap();
    assert_eq!(primeira["group"]["edge"], "first");
    let vizinha = c.g.tela(&card_de(&ciclo_a(corrente(), -7))).unwrap();
    assert!(vizinha["group"].get("edge").is_none());

    extend(&c, "e2", "after", ordem_do_ciclo(&ciclo_a(corrente(), 6)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("e2")));
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 16));
    let ultima = c.g.tela(&card_de(&ciclo_a(corrente(), 7))).unwrap();
    assert_eq!(ultima["group"]["edge"], "last");

    // Pedir além da ponta: ok, nenhum ciclo novo, e a página da ponta é republicada (com `edge`).
    let puts_da_ponta = |e: &comum::Estado| {
        e.puts_de_tela
            .iter()
            .filter(|(id, _)| *id == card_de(&ciclo_a(corrente(), -8)))
            .count()
    };
    let antes = puts_da_ponta(&c.g.estado());
    extend(&c, "e3", "before", ordem_do_ciclo(&ciclo_a(corrente(), -8)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("e3")));
    assert_eq!(c.g.resultado("e3").unwrap()["ok"], true);
    assert_eq!(c.g.ciclos_publicados().len(), 16);
    assert!(
        puts_da_ponta(&c.g.estado()) > antes,
        "a ponta foi republicada"
    );
    // O app repete o pedido ao reabrir o carrossel (clientRequestId novo): mesma resposta, mesmas
    // Telas, sem erro nem Tela a mais.
    extend(&c, "e4", "before", ordem_do_ciclo(&ciclo_a(corrente(), -8)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("e4")));
    assert_eq!(c.g.resultado("e4").unwrap()["ok"], true);
    extend(&c, "e5", "before", ordem_do_ciclo(&ciclo_a(corrente(), -6)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("e5")));
    assert_eq!(c.g.resultado("e5").unwrap()["ok"], true);
    assert_eq!(c.g.ciclos_publicados().len(), 16);
    assert_eq!(
        c.g.tela(&card_de(&ciclo_a(corrente(), -8))).unwrap()["group"]["edge"],
        "first"
    );
}

#[test]
fn na_virada_do_dia_20_o_home_muda_para_o_ciclo_novo() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    // 2026-12-20 12:30 em São Paulo: o ciclo 2026-12 começa.
    c.plano.definir_hoje(d("2026-12-20"));
    c.relogio.avancar(19 * 86_400_000);
    assert!(
        c.g.esperar(3000, |e| e
            .telas
            .get("ciclo-2026-12")
            .is_some_and(|t| t["group"]["home"] == true)),
        "o card novo devia virar home"
    );
    assert!(
        c.g.esperar(3000, |e| e.telas["ciclo-2026-11"]["group"]
            .get("home")
            .is_none()),
        "o antigo deixa de ser home"
    );
    let casa =
        c.g.ciclos_publicados()
            .iter()
            .filter(|id| c.g.tela(id).unwrap()["group"]["home"] == true)
            .count();
    assert_eq!(casa, 1, "no máximo UM home no grupo");
}

#[test]
fn abrir_tela_publica_o_detalhe_de_uma_ocorrencia_de_outro_ciclo() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    assert!(c.g.tela(&det("aluguel")).is_none());
    c.g.enfileirar(
        "abrir-1",
        "ciclo-2026-09",
        "abrir-tela",
        &json!({"screenId": det("aluguel")}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-1")));
    assert_eq!(c.g.resultado("abrir-1").unwrap()["ok"], true);
    let detalhe =
        c.g.tela(&det("aluguel"))
            .expect("o detalhe devia estar publicado");
    assert_eq!(detalhe["title"], "Aluguel");
    // O app repete o pedido a cada abertura: republica e responde ok de novo.
    c.g.enfileirar(
        "abrir-1b",
        "ciclo-2026-09",
        "abrir-tela",
        &json!({"screenId": det("aluguel")}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-1b")));
    assert_eq!(c.g.resultado("abrir-1b").unwrap()["ok"], true);
    // Uma Tela que a ponte não sabe de onde vem: ok=false, nada publicado.
    c.g.enfileirar(
        "abrir-2",
        "ciclo-2026-09",
        "abrir-tela",
        &json!({"screenId": "ocorrencia-desconhecida"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-2")));
    assert_eq!(c.g.resultado("abrir-2").unwrap()["ok"], false);
    c.g.enfileirar("abrir-3", "ciclo-2026-09", "abrir-tela", &json!({}));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-3")));
    assert_eq!(c.g.resultado("abrir-3").unwrap()["ok"], false);
}

#[test]
fn abrir_tela_de_um_ciclo_fora_da_janela_publica_o_card() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    let longe = ciclo_a(corrente(), -10);
    assert!(c.g.tela(&card_de(&longe)).is_none());
    c.g.enfileirar(
        "abrir-c",
        "ciclo-2026-11",
        "abrir-tela",
        &json!({"screenId": card_de(&longe)}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-c")));
    assert_eq!(c.g.resultado("abrir-c").unwrap()["ok"], true);
    assert!(c.g.tela(&card_de(&longe)).is_some());
    // Fora dos limites (24 antes): recusa.
    let alem = ciclo_a(corrente(), -30);
    c.g.enfileirar(
        "abrir-d",
        "ciclo-2026-11",
        "abrir-tela",
        &json!({"screenId": card_de(&alem)}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-d")));
    assert_eq!(c.g.resultado("abrir-d").unwrap()["ok"], false);
}

#[test]
fn o_cache_de_detalhes_nunca_passa_de_150_e_apaga_os_mais_antigos() {
    let mut c = Cenario::novo(MEIO_DIA);
    // 200 ocorrências no ciclo 2026-08: cada abrir-tela põe um detalhe no cache.
    for i in 0..200 {
        c.plano.acrescentar(linha_de_teste(
            &format!("velha{i}"),
            "Conta antiga",
            d("2026-09-10"),
            1_000,
        ));
    }
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 13));
    for i in 0..200 {
        c.g.enfileirar(
            &format!("ab{i}"),
            "ciclo-2026-08",
            "abrir-tela",
            &json!({"screenId": det(&format!("velha{i}"))}),
        );
        // O app pede uma de cada vez: espera o resultado antes da próxima.
        assert!(c.g.esperar(3000, |e| e.resultados.contains_key(&format!("ab{i}"))));
        assert!(
            c.g.detalhes_publicados() <= 150,
            "{} detalhes depois de {i}",
            c.g.detalhes_publicados()
        );
    }
    // Ficaram os 150 de uso mais recente (os do corrente não se apagam).
    assert_eq!(c.g.detalhes_publicados(), 150);
    assert!(c.g.tela(&det("velha199")).is_some());
    assert!(c.g.tela(&det("velha0")).is_none(), "o mais antigo saiu");
    assert!(c.g.tela(&det("oc1")).is_some(), "o corrente é fixo");
    assert!(c.g.estado().apagadas.contains(&det("velha0")));
}

#[test]
fn a_poda_do_gateway_por_proximidade_nunca_tira_o_home() {
    let mut c = Cenario::novo(MEIO_DIA);
    c.g.estado().maximo_por_grupo = 15;
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 13));
    extend(&c, "p1", "before", ordem_do_ciclo(&ciclo_a(corrente(), -6)));
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("p1")));
    // 19 páginas passam de 15: o Gateway tira as mais distantes da âncora (a última publicada).
    assert!(c.g.esperar(3000, |e| !e.podadas.is_empty()));
    assert!(c.g.tela("ciclo-2026-11").is_some(), "a home nunca sai");
    assert!(c.g.ciclos_publicados().len() <= 15);
}

#[test]
fn paguei_marcados_num_ciclo_passado_informa_com_a_data_do_vencimento() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    // O card do ciclo 2026-09 (20/09 a 19/10) tem o Aluguel de 05/10 em aberto.
    let card = c.g.tela("ciclo-2026-09").unwrap();
    let itens = itens_marcaveis(&card);
    let (_, item) = itens
        .iter()
        .find(|(n, _)| n == "Aluguel")
        .expect("o Aluguel");
    c.relogio.avancar(1_000);
    c.g.enfileirar(
        "marcados-1",
        "ciclo-2026-09",
        "paguei-marcados",
        &json!({"checklist": item, "approve": item, "reject": ""}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("marcados-1")));
    assert_eq!(
        c.g.resultado("marcados-1").unwrap(),
        json!({"ok": true, "message": "1 pagamento informado."})
    );
    let l = c.plano.linha("aluguel").unwrap();
    assert_eq!(l.falta, 0);
    assert_eq!(l.pagamentos.len(), 1);
    assert_eq!(l.pagamentos[0].valor, 100_000);
    assert_eq!(
        l.pagamentos[0].data,
        d("2026-10-05"),
        "a data é o vencimento"
    );
    // O card daquele ciclo foi republicado: o Aluguel já não está em aberto.
    assert!(c.g.esperar(3000, |e| {
        itens_marcaveis(&e.telas["ciclo-2026-09"]).is_empty()
    }));
    // O mesmo id de ação outra vez: um efeito só.
    let mesma = c.g.estado().entregues["marcados-1"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(c.plano.linha("aluguel").unwrap().pagamentos.len(), 1);
}

#[test]
fn paguei_marcados_no_ciclo_corrente_usa_hoje_e_o_que_mudou_fica_de_fora() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    let card = c.g.tela("ciclo-2026-11").unwrap();
    let itens = itens_marcaveis(&card);
    assert_eq!(itens.len(), 3, "as 3 saídas do corrente estão em aberto");
    let luz = itens.iter().find(|(n, _)| n == "Luz").unwrap().1.clone();
    let diarista = itens
        .iter()
        .find(|(n, _)| n == "Diarista")
        .unwrap()
        .1
        .clone();
    // A Diarista muda depois de a Tela ser publicada.
    c.relogio.avancar(1_000);
    c.plano.conciliar("oc1", 60_000);
    let ambos = format!("{luz},{diarista}");
    c.g.enfileirar(
        "marcados-2",
        "ciclo-2026-11",
        "paguei-marcados",
        &json!({"checklist": ambos, "approve": ambos, "reject": ""}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("marcados-2")));
    let r = c.g.resultado("marcados-2").unwrap();
    assert_eq!(r["ok"], true);
    assert_eq!(
        r["message"],
        "1 pagamento informado. 1 mudou e ficou de fora: confira e marque de novo."
    );
    let l = c.plano.linha("oc2").unwrap();
    assert_eq!(l.pagamentos[0].data, d("2026-12-01"), "no corrente, hoje");
    assert_eq!(c.plano.linha("oc1").unwrap().pagamentos.len(), 0);
    // Item torto ou sem nada marcado: ok=false.
    c.g.enfileirar(
        "marcados-3",
        "ciclo-2026-11",
        "paguei-marcados",
        &json!({"checklist": "", "approve": "", "reject": ""}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("marcados-3")));
    assert_eq!(c.g.resultado("marcados-3").unwrap()["ok"], false);
}

#[test]
fn a_ordem_do_card_leva_o_ciclo_a_rita() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    c.g.enfileirar(
        "ord-1",
        "ciclo-2026-09",
        "ordem",
        &json!({"query": "paguei o aluguel", "ciclo": "2026-09"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("ord-1")));
    let ordens = c.plano.ordens();
    assert_eq!(ordens.len(), 1);
    assert_eq!(
        ordens[0].ciclo.map(|c| c.nome()),
        Some("2026-09".to_owned()),
        "o plano recebe o ciclo do card"
    );
    // Um `ciclo` que não é AAAA-MM vira "sem ciclo", não um erro.
    c.g.enfileirar(
        "ord-2",
        "ciclo-2026-11",
        "ordem",
        &json!({"query": "e agora?", "ciclo": "hoje"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("ord-2")));
    assert!(c.plano.ordens()[1].ciclo.is_none());
}

#[test]
fn nenhum_card_leva_dado_sensivel_nem_mesmo_com_nomes_sujos() {
    let mut c = Cenario::novo(MEIO_DIA);
    let mut suja = linha_de_teste(
        "suja",
        "Fulano PIX 12345678901 fulano@exemplo.com",
        d("2026-12-04"),
        100,
    );
    suja.grupo = "Grupo 123.456.789-01".to_owned();
    suja.subgrupo = Some("Sub (31) 98765-4321".to_owned());
    suja.centro = Some("Chave 123e4567-e89b-12d3-a456-426614174000".to_owned());
    c.plano.acrescentar(suja);
    c.ligar(SEGREDO);
    c.esperar_home();
    // 13 cards, as propostas e 4 detalhes (os 3 de sempre e o da linha suja).
    assert!(c.g.esperar(3000, |e| e.telas.len() == 13 + 1 + 4));
    let proibidos = [
        r"\d{9,}",
        r"@",
        r"\d{3}\.\d{3}\.\d{3}-\d{2}",
        r"\d{5}-?\d{4}",
        r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-",
    ];
    let e = c.g.estado();
    for (id, tela) in &e.telas {
        // Só o texto: ids e params não são texto livre.
        let mut texto = String::new();
        fn livres(v: &Value, out: &mut String) {
            match v {
                Value::String(t) => {
                    out.push_str(t);
                    out.push('\n');
                }
                Value::Array(a) => a.iter().for_each(|x| livres(x, out)),
                Value::Object(m) => {
                    for (k, x) in m {
                        if !matches!(
                            k.as_str(),
                            "id" | "screenId" | "params" | "actionId" | "generatedAt"
                        ) {
                            livres(x, out);
                        }
                    }
                }
                _ => {}
            }
        }
        livres(tela, &mut texto);
        for p in proibidos {
            assert!(
                !regex::Regex::new(p).unwrap().is_match(&texto),
                "{p} em {id}: {texto}"
            );
        }
    }
}

// O trait é objeto-seguro e Send: o adaptador real entra assim.
#[allow(dead_code)]
fn _o_plano_e_send(p: Box<dyn PlanoDoHub>) -> Box<dyn PlanoDoHub + Send> {
    p
}

// ------------------------------------------------ cards e detalhes fora da janela

/// Uma ocorrência de abril (o ciclo 2026-03, 8 ciclos antes do corrente: fora da janela de ±6).
fn linha_longe() -> sbf_hub::plano::LinhaDoHub {
    linha_de_teste("longe", "Conta de abril", d("2026-04-05"), 7_000)
}

fn cenario_com_ocorrencia_longe() -> Cenario {
    let mut c = Cenario::novo(MEIO_DIA);
    c.plano.acrescentar(linha_longe());
    c.ligar(SEGREDO);
    c.esperar_tudo();
    c
}

#[test]
fn abrir_tela_acha_a_ocorrencia_de_qualquer_ciclo_so_pelo_id_sem_indice_em_memoria() {
    let c = cenario_com_ocorrencia_longe();
    let tela_id = id_da_tela_da_linha(&linha_longe());
    assert!(tela_id.starts_with("oc-202603-"), "{tela_id}");
    assert!(c.g.tela(&tela_id).is_none());
    c.g.enfileirar(
        "longe-1",
        "ciclo-2026-11",
        "abrir-tela",
        &json!({"screenId": tela_id}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("longe-1")));
    assert_eq!(c.g.resultado("longe-1").unwrap()["ok"], true);
    assert_eq!(c.g.tela(&tela_id).unwrap()["title"], "Conta de abril");
    // O id no formato antigo segue recusado com a mensagem de sempre.
    c.g.enfileirar(
        "longe-2",
        "ciclo-2026-11",
        "abrir-tela",
        &json!({"screenId": "ocorrencia-longe"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("longe-2")));
    assert_eq!(
        c.g.resultado("longe-2").unwrap(),
        json!({"ok": false, "message": "Não achei esta ocorrência; abra o ciclo de novo"})
    );
    // Um id do formato novo cuja ocorrência não existe: sai do ciclo.
    let outra = id_da_tela_da_linha(&linha_de_teste("nao-existe", "x", d("2026-04-05"), 1));
    c.g.enfileirar(
        "longe-3",
        "ciclo-2026-11",
        "abrir-tela",
        &json!({"screenId": outra}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("longe-3")));
    assert_eq!(c.g.resultado("longe-3").unwrap()["ok"], false);
}

#[test]
fn acao_de_um_card_fora_da_janela_republica_esse_card_depois_de_aplicar() {
    let c = cenario_com_ocorrencia_longe();
    let longe = ciclo_a(corrente(), -8);
    let card = card_de(&longe);
    assert_eq!(card, "ciclo-2026-03");
    assert!(c.g.tela(&card).is_none(), "fora da janela");
    // O Paguei do detalhe dessa ocorrência (o celular guardou a Tela antes de a ponte reiniciar).
    let rev = c.plano.linha("longe").unwrap().revisao;
    c.g.enfileirar(
        "longe-paguei",
        &id_da_tela_da_linha(&linha_longe()),
        "paguei",
        &json!({"ocorrencia": "longe", "revisao": rev, "valor": 7_000, "data": "2026-12-01"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("longe-paguei")));
    assert_eq!(c.g.resultado("longe-paguei").unwrap()["ok"], true);
    assert!(
        c.g.esperar(3000, |e| e.telas.contains_key(&card)),
        "o card do ciclo da ação devia ser republicado"
    );
    assert!(
        c.g.tela(&card)
            .unwrap()
            .to_string()
            .contains("Conta de abril")
    );
}

#[test]
fn apagar_e_so_arrumacao_um_403_no_delete_nao_impede_de_publicar_o_card() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    c.g.estado().delete_recusado = true;
    c.relogio.avancar(1_000);
    c.plano.remover("oc3");
    assert!(
        c.g.esperar(3000, |e| !e.telas["ciclo-2026-11"]
            .to_string()
            .contains("Internet")),
        "o card sem a ocorrência que saiu devia ser publicado mesmo com o DELETE recusado"
    );
}

#[test]
fn carregar_ciclos_com_order_nos_extremos_do_i64_nao_da_panico_e_responde() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    for (i, (direcao, ordem)) in [
        ("after", i64::MAX),
        ("before", i64::MIN),
        ("before", i64::MAX),
        ("after", i64::MIN),
        ("after", i64::MAX - 3),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("ext-big-{i}");
        extend(&c, &id, direcao, ordem);
        assert!(
            c.g.esperar(3000, |e| e.resultados.contains_key(&id)),
            "{id}"
        );
        assert_eq!(c.g.resultado(&id).unwrap()["ok"], true, "{id}");
    }
    // A ponte segue de pé.
    assert!(matches!(c.ponte.estado(), EstadoDaPonte::Conectada { .. }));
    for (i, tela) in ["ciclo-0000-01", "ciclo--001-01", "ciclo-9999-13"]
        .into_iter()
        .enumerate()
    {
        let id = format!("abre-torto-{i}");
        c.g.enfileirar(
            &id,
            "ciclo-2026-11",
            "abrir-tela",
            &json!({"screenId": tela}),
        );
        assert!(
            c.g.esperar(3000, |e| e.resultados.contains_key(&id)),
            "{id}"
        );
        assert_eq!(c.g.resultado(&id).unwrap()["ok"], false, "{id}");
    }
}

// ------------------------------------------------------------------ pausadas

/// O texto de todos os componentes de uma Tela (de qualquer fundura), numa só string.
fn tela_em_texto(c: &Cenario, id: &str) -> String {
    c.g.tela(id).map(|t| t.to_string()).unwrap_or_default()
}

#[test]
fn a_pausada_vai_para_a_secao_pausadas_do_card_o_detalhe_diz_desde_quando_e_pagar_a_tira_de_la() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    assert!(!tela_em_texto(&c, "ciclo-2026-11").contains("\"id\":\"pausadas\""));
    let total_antes = c.g.tela("ciclo-2026-11").unwrap()["components"][1]["value"].clone();

    c.relogio.avancar(5_000);
    c.plano.acrescentar(pausada_de_teste(
        "pa1",
        "Psicóloga",
        d("2026-12-08"),
        40_000,
        "12/2026",
        "agora quem paga é ela",
    ));
    assert!(
        c.g.esperar(3000, |e| e
            .telas
            .get("ciclo-2026-11")
            .is_some_and(|t| t.to_string().contains("\"id\":\"pausadas\""))),
        "a seção Pausadas devia chegar ao card"
    );
    let card = c.g.tela("ciclo-2026-11").unwrap();
    let cs = card["components"].as_array().unwrap();
    let secao = cs.iter().find(|x| x["id"] == "pausadas").unwrap();
    assert_eq!(secao["collapsed"], true);
    assert_eq!(secao["summary"], "1 pausada · R$ 400,00 previsto");
    assert_eq!(
        cs[cs.len() - 2]["id"],
        "pausadas",
        "no fim, antes do rodapé"
    );
    assert_eq!(
        card["components"][1]["value"], total_antes,
        "não entra no Falta pagar"
    );

    // O detalhe do ciclo corrente já está publicado e diz desde quando e por quê.
    let pa = c.plano.linha("pa1").unwrap();
    let tela_id = id_da_tela_da_linha(&pa);
    assert!(
        c.g.esperar(3000, |e| e.telas.contains_key(&tela_id)),
        "o detalhe da pausada devia estar publicado"
    );
    let detalhe = tela_em_texto(&c, &tela_id);
    assert!(
        detalhe.contains("Pausada desde 12/2026 — agora quem paga é ela"),
        "{detalhe}"
    );

    // Pagar uma pausada é legítimo e a tira da seção.
    c.relogio.avancar(5_000);
    c.g.enfileirar(
        "paga-pausada",
        &tela_id,
        "paguei",
        &json!({"ocorrencia": "pa1", "revisao": pa.revisao, "valor": 40_000, "data": "2026-12-01"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("paga-pausada")));
    assert_eq!(c.g.resultado("paga-pausada").unwrap()["ok"], true);
    assert!(
        c.g.esperar(3000, |e| e
            .telas
            .get("ciclo-2026-11")
            .is_some_and(|t| !t.to_string().contains("\"id\":\"pausadas\""))),
        "paga, ela sai das Pausadas"
    );
    assert!(
        tela_em_texto(&c, "ciclo-2026-11").contains("Psicóloga"),
        "e aparece como paga"
    );
}

#[test]
fn abrir_tela_publica_o_detalhe_de_uma_pausada_de_outro_ciclo() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    // Uma pausada de 2026-09 (20/09 a 19/10): fora do ciclo corrente, o detalhe é sob demanda.
    c.plano.acrescentar(pausada_de_teste(
        "pa-velha",
        "Revista",
        d("2026-10-02"),
        3_000,
        "09/2026",
        "viagem",
    ));
    let pa = c.plano.linha("pa-velha").unwrap();
    let tela_id = id_da_tela_da_linha(&pa);
    assert!(c.g.tela(&tela_id).is_none());
    c.g.enfileirar(
        "abrir-pa",
        "ciclo-2026-09",
        "abrir-tela",
        &json!({"screenId": tela_id}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("abrir-pa")));
    assert_eq!(c.g.resultado("abrir-pa").unwrap()["ok"], true);
    let detalhe = tela_em_texto(&c, &tela_id);
    assert!(
        detalhe.contains("Pausada desde 09/2026 — viagem"),
        "{detalhe}"
    );
}

#[test]
fn pausar_daqui_para_frente_aplica_uma_vez_republica_o_card_e_desfazer_a_pausa_volta() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    let oc = c.plano.linha("oc1").unwrap();
    let tela_id = det("oc1");
    // O detalhe oferece Pausar (e não Retomar).
    let detalhe = tela_em_texto(&c, &tela_id);
    assert!(detalhe.contains("\"actionId\":\"pausar\""), "{detalhe}");
    assert!(!detalhe.contains("\"actionId\":\"retomar\""));
    assert!(!tela_em_texto(&c, "ciclo-2026-11").contains("\"id\":\"pausadas\""));

    // Revisão velha: recusa com mensagem curta e nada muda.
    c.g.enfileirar(
        "pausa-velha",
        &tela_id,
        "pausar",
        &json!({"ocorrencia": "oc1", "revisao": "velha", "motivo": "x"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("pausa-velha")));
    assert_eq!(
        c.g.resultado("pausa-velha").unwrap(),
        json!({"ok": false, "message": "A ocorrência mudou; confira e envie de novo"})
    );
    assert_eq!(c.plano.efeitos(), 0);

    c.relogio.avancar(5_000);
    c.g.enfileirar(
        "pausa-1",
        &tela_id,
        "pausar",
        &json!({"ocorrencia": "oc1", "revisao": oc.revisao, "motivo": "agora quem paga é ela"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("pausa-1")));
    assert_eq!(
        c.g.resultado("pausa-1").unwrap(),
        json!({"ok": true, "message": "Pausado a partir de 12/2026."})
    );
    assert_eq!(c.plano.efeitos(), 1);
    // O card foi republicado com a ocorrência nas Pausadas, e o detalhe diz o motivo.
    assert!(
        c.g.esperar(3000, |e| e
            .telas
            .get("ciclo-2026-11")
            .is_some_and(|t| t.to_string().contains("\"id\":\"pausadas\""))),
        "o card devia ganhar as Pausadas"
    );
    let detalhe = tela_em_texto(&c, &tela_id);
    assert!(
        detalhe.contains("Pausada desde 12/2026 — agora quem paga é ela"),
        "{detalhe}"
    );
    assert!(!detalhe.contains("\"actionId\":\"pausar\""), "já pausada");

    // O mesmo id outra vez: um efeito só.
    let mesma = c.g.estado().entregues["pausa-1"].clone();
    c.g.estado().pendentes.push_back(mesma);
    assert!(c.g.esperar(3000, |e| e.pendentes.is_empty()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(c.plano.efeitos(), 1);

    // A pausa começa nesta ocorrência: o botão é "Desfazer a pausa", não "Retomar".
    assert!(
        detalhe.contains("\"actionId\":\"desfazer-pausa\""),
        "{detalhe}"
    );
    assert!(!detalhe.contains("\"actionId\":\"retomar\""));
    // Desfazer a pausa: volta para o Falta pagar e sai das Pausadas.
    let pausada = c.plano.linha("oc1").unwrap();
    c.relogio.avancar(5_000);
    c.g.enfileirar(
        "desfaz-1",
        &tela_id,
        "desfazer-pausa",
        &json!({"ocorrencia": "oc1", "revisao": pausada.revisao}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("desfaz-1")));
    assert_eq!(
        c.g.resultado("desfaz-1").unwrap(),
        json!({"ok": true, "message": "Pausa de 12/2026 desfeita."})
    );
    assert!(
        c.g.esperar(3000, |e| e
            .telas
            .get("ciclo-2026-11")
            .is_some_and(|t| !t.to_string().contains("\"id\":\"pausadas\""))),
        "retomada, ela sai das Pausadas"
    );
    assert_eq!(
        c.plano.linha("oc1").unwrap().estado,
        EstadoDaLinha::Prevista
    );
}

/// Uma ponte "reiniciada": instância nova, Gateway novo (vazio), o mesmo arquivo de estado.
fn reiniciar_com(arquivo: &std::path::Path) -> Cenario {
    let mut c = Cenario::novo(MEIO_DIA);
    c.arquivo = Some(arquivo.to_path_buf());
    c.ligar(SEGREDO);
    c
}

fn ordens_lembradas(arquivo: &std::path::Path) -> Vec<i64> {
    let v: Value = serde_json::from_slice(&std::fs::read(arquivo).unwrap()).unwrap();
    v["ordens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o.as_i64().unwrap())
        .collect()
}

#[test]
fn reiniciar_a_ponte_republica_os_19_cards_que_ela_lembra() {
    let d = tempfile::tempdir().unwrap();
    let arquivo = d.path().join("hub-ciclos.json");
    {
        let mut c = Cenario::novo(MEIO_DIA);
        c.arquivo = Some(arquivo.clone());
        c.ligar(SEGREDO);
        c.esperar_tudo();
        extend(
            &c,
            "ext-1",
            "before",
            ordem_do_ciclo(&ciclo_a(corrente(), -6)),
        );
        assert!(c.g.esperar(3000, |e| ciclos_em(e).len() == 19));
        assert!(c.g.esperar(3000, |_| ordens_lembradas(&arquivo).len() == 19));
    }
    // Só números de ciclo no arquivo.
    let texto = std::fs::read_to_string(&arquivo).unwrap();
    assert!(
        texto
            .chars()
            .all(|c| c.is_ascii_digit() || "{}[]\":,- ".contains(c) || c.is_ascii_lowercase())
    );
    assert!(!d.path().join("hub-ciclos.json.tmp").exists());

    let c = reiniciar_com(&arquivo);
    assert!(
        c.g.esperar(5000, |e| ciclos_em(e).len() == 19),
        "esperava os 19 cards de volta; há {}",
        ciclos_em(&c.g.estado()).len()
    );
    // As bordas e o home continuam certos: o corrente é o home, e a faixa é a mesma.
    let ciclos = c.g.ciclos_publicados();
    assert_eq!(ciclos[0], card_de(&ciclo_a(corrente(), -12)));
    assert_eq!(ciclos.last().unwrap(), &card_de(&ciclo_a(corrente(), 6)));
    assert_eq!(ordens_lembradas(&arquivo).len(), 19);
}

#[test]
fn a_faixa_lembrada_volta_em_fatias_e_a_primeira_passada_so_publica_o_mais_menos_6() {
    let d = tempfile::tempdir().unwrap();
    let arquivo = d.path().join("hub-ciclos.json");
    let centro = ordem_do_ciclo(&corrente());
    let ordens: Vec<i64> = (centro - 20..=centro + 6).collect();
    std::fs::write(
        &arquivo,
        serde_json::to_vec(&json!({"versao": 1, "ordens": ordens})).unwrap(),
    )
    .unwrap();
    let c = reiniciar_com(&arquivo);
    // A janela inicial chega primeiro; o resto vem depois, nunca passando de 60.
    assert!(c.g.esperar(5000, |e| ciclos_em(e).len() == 13));
    assert!(c.g.esperar(8000, |e| ciclos_em(e).len() == 27));
    assert!(ciclos_em(&c.g.estado()).len() <= 60);
}

#[test]
fn a_faixa_respeita_o_teto_de_60_paginas_e_os_limites_do_planejamento() {
    let d = tempfile::tempdir().unwrap();
    let arquivo = d.path().join("hub-ciclos.json");
    let centro = ordem_do_ciclo(&corrente());
    let ordens: Vec<i64> = (centro - 90..=centro + 40).collect();
    std::fs::write(
        &arquivo,
        serde_json::to_vec(&json!({"versao": 1, "ordens": ordens})).unwrap(),
    )
    .unwrap();
    let mut c = Cenario::novo(MEIO_DIA);
    c.arquivo = Some(arquivo.clone());
    // Os limites do planejamento: 20 antes e 20 depois.
    c.plano
        .definir_limites(ciclo_a(corrente(), -20), ciclo_a(corrente(), 20));
    c.ligar(SEGREDO);
    // 41 ciclos cabem nos limites e no teto.
    assert!(c.g.esperar(8000, |e| ciclos_em(e).len() == 41));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(ciclos_em(&c.g.estado()).len(), 41);
    let lembradas = ordens_lembradas(&arquivo);
    assert_eq!(lembradas.len(), 41);
    assert!(
        lembradas
            .iter()
            .all(|o| (centro - 20..=centro + 20).contains(o))
    );
}

#[test]
fn estado_ausente_ou_corrompido_cai_no_comportamento_de_hoje() {
    let d = tempfile::tempdir().unwrap();
    let casos: [(&str, Option<&[u8]>); 5] = [
        ("ausente", None),
        ("lixo", Some(b"\xff\xfe nao e json")),
        ("outro-formato", Some(br#"{"ordens": "x"}"#)),
        (
            "versao-nova",
            Some(br#"{"versao": 99, "ordens": [24000, 24001]}"#),
        ),
        (
            "ordens-absurdas",
            Some(br#"{"versao": 1, "ordens": [9223372036854775807, -9223372036854775808]}"#),
        ),
    ];
    for (nome, conteudo) in casos {
        let arquivo = d.path().join(format!("{nome}.json"));
        if let Some(b) = conteudo {
            std::fs::write(&arquivo, b).unwrap();
        }
        let c = reiniciar_com(&arquivo);
        c.esperar_tudo();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(ciclos_em(&c.g.estado()).len(), 13, "caso {nome}");
        assert_eq!(ordens_lembradas(&arquivo).len(), 13, "caso {nome}");
    }
}

#[test]
fn perguntas_dos_vigias_publicam_respondem_uma_vez_e_se_desfazem() {
    let pergunta = "perg-0123456789abcdef0123";
    let c = Cenario::novo(MEIO_DIA);
    c.plano.definir_perguntas(vec![pergunta_de_teste(
        pergunta,
        MotivoDaDecisao::ForaDaFaixa,
        d("2026-12-04"),
    )]);
    let mut c = c;
    c.ligar(SEGREDO);
    c.esperar_home();
    assert!(c.g.esperar(3000, |e| e.telas.contains_key("decidir")));
    assert!(c.g.tela(pergunta).is_some());
    let card = c.g.tela("ciclo-2026-11").unwrap().to_string();
    assert!(card.contains("1 para decidir"), "{card}");
    // Só o card corrente leva a linha.
    assert!(
        !c.g.tela("ciclo-2026-12")
            .map_or(String::new(), |t| t.to_string())
            .contains("para decidir")
    );

    let params = json!({"pergunta": pergunta, "resposta": "nao_e"});
    c.relogio.avancar(5_000);
    c.g.enfileirar("d-1", pergunta, "decidir", &params);
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("d-1")));
    assert_eq!(c.g.resultado("d-1").unwrap()["ok"], true);
    let tela = c.g.tela(pergunta).unwrap().to_string();
    assert!(
        tela.contains("Respondido") && tela.contains("desfazer-decisao"),
        "{tela}"
    );
    let card = c.g.tela("ciclo-2026-11").unwrap().to_string();
    assert!(!card.contains("para decidir"), "{card}");

    // Outro toque na mesma pergunta: já resolvida, sem erro e sem efeito.
    c.g.enfileirar("d-2", pergunta, "decidir", &params);
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("d-2")));
    assert_eq!(
        c.g.resultado("d-2").unwrap(),
        json!({"ok": true, "message": "Isto já foi resolvido."})
    );
    assert_eq!(c.plano.efeitos(), 1);

    c.g.enfileirar(
        "u-1",
        pergunta,
        "desfazer-decisao",
        &json!({"alteracao": "alt1"}),
    );
    assert!(c.g.esperar(3000, |e| e.resultados.contains_key("u-1")));
    assert!(
        c.g.tela("ciclo-2026-11")
            .unwrap()
            .to_string()
            .contains("1 para decidir")
    );
}

#[test]
fn sem_perguntas_nao_ha_tela_de_decidir() {
    let c = Cenario::iniciar(MEIO_DIA);
    c.esperar_tudo();
    assert!(c.g.tela("decidir").is_none());
}
