//! Um Gateway falso, em axum, com o que a ponte usa: token (`client_credentials`), Telas com
//! versão crescente, ícone, ações duráveis com long-poll, resultado e alertas. Roda numa thread
//! própria, com a porta do sistema. Aceita injetar falhas: token invalidado (o Gateway
//! "reiniciou"), `409 STALE_VERSION`, 503.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde_json::{Value, json};

pub const CLIENT_ID: &str = "cliente-de-teste";
pub const SEGREDO: &str = "segredo:de/teste";

#[derive(Debug, Default)]
pub struct Estado {
    pub ttl_s: u64,
    pub tokens: HashMap<String, Instant>,
    pub emitidos: usize,
    pub telas: HashMap<String, Value>,
    pub puts_de_tela: Vec<(String, i64)>,
    pub icones: HashMap<String, Value>,
    pub pendentes: VecDeque<Value>,
    pub entregues: HashMap<String, Value>,
    pub resultados: HashMap<String, Value>,
    pub alertas: Vec<Alerta>,
    pub conflitos_forcados: usize,
    pub falhas_503: usize,
    pub rejeitar_credencial: bool,
    pub pedidos_sem_token: usize,
    /// Os envios (shares) que ainda não receberam `ack`, na ordem de chegada.
    pub envios: Vec<Envio>,
    /// O `ack` de cada envio: o corpo recebido.
    pub acks: HashMap<String, Value>,
    /// Quantas vezes cada envio foi entregue por `shares/next`.
    pub entregas: HashMap<String, usize>,
    /// Quantos downloads foram feitos de cada envio.
    pub downloads: HashMap<String, usize>,
    /// Depois de quantos ms um envio entregue e sem `ack` volta (o Gateway real: 5 min).
    pub lease_ms: u64,
    /// Os próximos downloads vêm com um byte trocado.
    pub corromper_downloads: usize,
    /// O `shares/next` e o resto de `shares.consume` respondem 403 (credencial sem o escopo).
    pub sem_escopo_de_envios: bool,
    /// Os próximos downloads respondem 503.
    pub falhas_503_no_download: usize,
    /// Os próximos `ack` respondem 503.
    pub falhas_503_no_ack: usize,
    /// Os `screenId` apagados por `DELETE`, na ordem.
    pub apagadas: Vec<String>,
    /// Os `screenId` que a poda por proximidade tirou (§3 do contrato 0.8).
    pub podadas: Vec<String>,
    /// Quantas páginas por grupo o Gateway guarda (0 = 60, o do contrato).
    pub maximo_por_grupo: usize,
    /// O `DELETE` de Tela responde 403 (nada é apagado).
    pub delete_recusado: bool,
}

#[derive(Debug, Clone)]
pub struct Envio {
    pub registro: Value,
    pub bytes: Vec<u8>,
    pub entregue_em: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct Alerta {
    pub id: String,
    pub evento: Value,
    pub resolvido: bool,
}

type Compartilhado = Arc<Mutex<Estado>>;

pub struct GatewayFalso {
    pub url: String,
    estado: Compartilhado,
    parar: Option<tokio::sync::oneshot::Sender<()>>,
    fio: Option<std::thread::JoinHandle<()>>,
}

fn resposta(status: u16, corpo: &Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        corpo.to_string(),
    )
        .into_response()
}

fn erro(status: u16, codigo: &str, mensagem: &str) -> Response {
    resposta(status, &json!({"code": codigo, "message": mensagem}))
}

fn autenticado(e: &mut Estado, h: &HeaderMap) -> bool {
    let Some(t) = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        e.pedidos_sem_token += 1;
        return false;
    };
    e.tokens.get(t).is_some_and(|vence| Instant::now() < *vence)
}

async fn token(State(s): State<Compartilhado>, h: HeaderMap, corpo: Bytes) -> Response {
    let mut e = s.lock().unwrap();
    let basico = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b64| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.decode(b64).ok()
        })
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default();
    // O cliente codifica o id e o segredo em percent-encoding.
    let esperado = format!(
        "{CLIENT_ID}:{}",
        SEGREDO.replace(':', "%3A").replace('/', "%2F")
    );
    let texto = String::from_utf8_lossy(&corpo);
    if e.rejeitar_credencial
        || basico != esperado
        || !texto.contains("grant_type=client_credentials")
    {
        return resposta(401, &json!({"error": "invalid_client"}));
    }
    e.emitidos += 1;
    let t = format!("tok-{}", e.emitidos);
    let ttl = if e.ttl_s == 0 { 300 } else { e.ttl_s };
    e.tokens
        .insert(t.clone(), Instant::now() + Duration::from_secs(ttl));
    resposta(
        200,
        &json!({"access_token": t, "token_type": "Bearer", "expires_in": ttl}),
    )
}

async fn por_tela(
    State(s): State<Compartilhado>,
    Path((_plugin, tela_id)): Path<(String, String)>,
    h: HeaderMap,
    corpo: Bytes,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    if e.falhas_503 > 0 {
        e.falhas_503 -= 1;
        return erro(503, "DELIVERY_DEGRADED", "fora");
    }
    let Ok(tela) = serde_json::from_slice::<Value>(&corpo) else {
        return erro(400, "VALIDATION_ERROR", "json");
    };
    if tela["screenId"] != tela_id.as_str() {
        return erro(400, "VALIDATION_ERROR", "screenId");
    }
    let versao = tela["version"].as_i64().unwrap_or(0);
    let atual = e
        .telas
        .get(&tela_id)
        .map_or(0, |t| t["version"].as_i64().unwrap_or(0));
    if e.conflitos_forcados > 0 {
        e.conflitos_forcados -= 1;
        return erro(
            409,
            "STALE_VERSION",
            &format!("Version must be greater than {}.", versao.max(atual) + 5),
        );
    }
    if versao <= atual {
        return erro(
            409,
            "STALE_VERSION",
            &format!("Version must be greater than {atual}."),
        );
    }
    e.puts_de_tela.push((tela_id.clone(), versao));
    e.telas.insert(tela_id.clone(), tela);
    podar_o_grupo(&mut e, &tela_id);
    resposta(
        200,
        &json!({"screenId": tela_id, "version": versao, "receivedAt": "2026-12-01T12:00:00.000Z"}),
    )
}

/// A poda do contrato 0.8 (§3): com `order` em todas as páginas do grupo, ao passar do máximo sai
/// a de `order` mais distante da âncora (a da última página publicada), nunca a `home`.
fn podar_o_grupo(e: &mut Estado, publicada: &str) {
    let Some(grupo) = e.telas[publicada]["group"]["id"]
        .as_str()
        .map(str::to_owned)
    else {
        return;
    };
    let maximo = if e.maximo_por_grupo == 0 {
        60
    } else {
        e.maximo_por_grupo
    };
    let ordem = |t: &Value| t["group"]["order"].as_i64();
    let ancora = ordem(&e.telas[publicada]);
    loop {
        let paginas: Vec<(String, Option<i64>, bool)> = e
            .telas
            .iter()
            .filter(|(_, t)| t["group"]["id"] == grupo.as_str())
            .map(|(id, t)| (id.clone(), ordem(t), t["group"]["home"] == true))
            .collect();
        if paginas.len() <= maximo || paginas.iter().any(|(_, o, _)| o.is_none()) {
            return;
        }
        let ancora = ancora.unwrap();
        let Some((alvo, _, _)) = paginas
            .iter()
            .filter(|(_, _, home)| !home)
            .max_by_key(|(_, o, _)| (o.unwrap() - ancora).abs())
            .cloned()
        else {
            return;
        };
        e.telas.remove(&alvo);
        e.podadas.push(alvo);
    }
}

async fn apagar_tela(
    State(s): State<Compartilhado>,
    Path((_plugin, tela_id)): Path<(String, String)>,
    h: HeaderMap,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    if e.delete_recusado {
        return erro(403, "FORBIDDEN", "sem permissão");
    }
    if e.telas.remove(&tela_id).is_none() {
        return erro(404, "NOT_FOUND", "tela");
    }
    e.apagadas.push(tela_id);
    StatusCode::NO_CONTENT.into_response()
}

async fn por_icone(
    State(s): State<Compartilhado>,
    Path((_plugin, icone_id)): Path<(String, String)>,
    h: HeaderMap,
    corpo: Bytes,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    let icone: Value = serde_json::from_slice(&corpo).unwrap_or(Value::Null);
    e.icones.insert(icone_id.clone(), icone.clone());
    resposta(
        200,
        &json!({"iconId": icone_id, "version": icone["version"], "receivedAt": "2026-12-01T12:00:00.000Z"}),
    )
}

#[derive(serde::Deserialize)]
struct Espera {
    #[serde(rename = "waitMs")]
    espera: Option<u64>,
}

async fn proxima(
    State(s): State<Compartilhado>,
    Path(_plugin): Path<String>,
    Query(q): Query<Espera>,
    h: HeaderMap,
) -> Response {
    let limite = Instant::now() + Duration::from_millis(q.espera.unwrap_or(0).min(30_000));
    loop {
        {
            let mut e = s.lock().unwrap();
            if !autenticado(&mut e, &h) {
                return erro(401, "UNAUTHENTICATED", "token");
            }
            if let Some(a) = e.pendentes.pop_front() {
                let id = a["actionRequestId"].as_str().unwrap().to_owned();
                e.entregues.insert(id, a.clone());
                return resposta(200, &json!({"action": a}));
            }
        }
        if Instant::now() >= limite {
            return StatusCode::NO_CONTENT.into_response();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn resultado(
    State(s): State<Compartilhado>,
    Path((_plugin, id)): Path<(String, String)>,
    h: HeaderMap,
    corpo: Bytes,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    if !e.entregues.contains_key(&id) {
        return erro(404, "NOT_FOUND", "ação");
    }
    let r: Value = serde_json::from_slice(&corpo).unwrap_or(Value::Null);
    if !r["ok"].is_boolean() {
        return erro(400, "VALIDATION_ERROR", "ok");
    }
    e.resultados.insert(id, r);
    resposta(200, &json!({"action": {}}))
}

async fn alerta(
    State(s): State<Compartilhado>,
    Path(_plugin): Path<String>,
    h: HeaderMap,
    corpo: Bytes,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    let ev: Value = serde_json::from_slice(&corpo).unwrap_or(Value::Null);
    let (Some(_), Some(_)) = (ev["eventId"].as_str(), ev["title"].as_str()) else {
        return erro(400, "VALIDATION_ERROR", "evento");
    };
    if let Some(a) = e
        .alertas
        .iter()
        .find(|a| a.evento["eventId"] == ev["eventId"])
    {
        if a.resolvido {
            return erro(409, "ALREADY_RESOLVED", "resolvido");
        }
        return resposta(
            200,
            &json!({"alertId": a.id, "deduplicated": true, "requestId": "r"}),
        );
    }
    let id = format!("al{}", e.alertas.len() + 1);
    e.alertas.push(Alerta {
        id: id.clone(),
        evento: ev,
        resolvido: false,
    });
    resposta(
        201,
        &json!({"alertId": id, "deduplicated": false, "requestId": "r"}),
    )
}

async fn resolver(
    State(s): State<Compartilhado>,
    Path((_plugin, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Response {
    let mut e = s.lock().unwrap();
    if !autenticado(&mut e, &h) {
        return erro(401, "UNAUTHENTICATED", "token");
    }
    match e.alertas.iter_mut().find(|a| a.id == id) {
        Some(a) => {
            a.resolvido = true;
            resposta(
                200,
                &json!({"alert": {"alertId": id, "state": "resolved"}, "requestId": "r"}),
            )
        }
        None => erro(404, "NOT_FOUND", "alerta"),
    }
}

fn escopo_de_envios(e: &mut Estado, h: &HeaderMap) -> Option<Response> {
    if !autenticado(e, h) {
        return Some(erro(401, "UNAUTHENTICATED", "token"));
    }
    if e.sem_escopo_de_envios {
        return Some(erro(403, "CAPABILITY_DENIED", "shares.consume"));
    }
    None
}

async fn proximo_envio(
    State(s): State<Compartilhado>,
    Path(_plugin): Path<String>,
    Query(q): Query<Espera>,
    h: HeaderMap,
) -> Response {
    let limite = Instant::now() + Duration::from_millis(q.espera.unwrap_or(0).min(30_000));
    loop {
        {
            let mut e = s.lock().unwrap();
            if let Some(r) = escopo_de_envios(&mut e, &h) {
                return r;
            }
            let lease = Duration::from_millis(e.lease_ms);
            let devido = e
                .envios
                .iter()
                .position(|x| x.entregue_em.is_none_or(|quando| quando.elapsed() >= lease));
            if let Some(i) = devido {
                e.envios[i].entregue_em = Some(Instant::now());
                let registro = e.envios[i].registro.clone();
                let id = registro["shareId"].as_str().unwrap().to_owned();
                *e.entregas.entry(id).or_default() += 1;
                return resposta(200, &json!({"share": registro, "requestId": "r"}));
            }
        }
        if Instant::now() >= limite {
            return StatusCode::NO_CONTENT.into_response();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn arquivo_do_envio(
    State(s): State<Compartilhado>,
    Path((_plugin, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Response {
    let mut e = s.lock().unwrap();
    if let Some(r) = escopo_de_envios(&mut e, &h) {
        return r;
    }
    if e.falhas_503_no_download > 0 {
        e.falhas_503_no_download -= 1;
        return erro(503, "DELIVERY_DEGRADED", "fora");
    }
    let corromper = e.corromper_downloads > 0;
    let Some(envio) = e
        .envios
        .iter()
        .find(|x| x.registro["shareId"] == id.as_str() && x.entregue_em.is_some())
        .cloned()
    else {
        return erro(404, "NOT_FOUND", "arquivo");
    };
    *e.downloads.entry(id).or_default() += 1;
    let mut bytes = envio.bytes;
    if corromper {
        e.corromper_downloads -= 1;
        if let Some(b) = bytes.first_mut() {
            *b ^= 0xff;
        }
    }
    let mime = envio.registro["file"]["mime"].as_str().unwrap().to_owned();
    (StatusCode::OK, [("content-type", mime)], bytes).into_response()
}

async fn ack_do_envio(
    State(s): State<Compartilhado>,
    Path((_plugin, id)): Path<(String, String)>,
    h: HeaderMap,
    corpo: Bytes,
) -> Response {
    let mut e = s.lock().unwrap();
    if let Some(r) = escopo_de_envios(&mut e, &h) {
        return r;
    }
    if e.falhas_503_no_ack > 0 {
        e.falhas_503_no_ack -= 1;
        return erro(503, "DELIVERY_DEGRADED", "fora");
    }
    let ack: Value = serde_json::from_slice(&corpo).unwrap_or(Value::Null);
    let resultado = ack["outcome"].as_str();
    // O contrato: `outcome` confirmed|rejected; `message` (1 a 200) é obrigatório ao rejeitar.
    let mensagem_ok = ack["message"]
        .as_str()
        .is_some_and(|m| (1..=200).contains(&m.chars().count()));
    match resultado {
        Some("confirmed") => {}
        Some("rejected") if mensagem_ok => {}
        _ => return erro(400, "VALIDATION_ERROR", "ack"),
    }
    if let Some(antes) = e.acks.get(&id) {
        return if antes["outcome"] == ack["outcome"] {
            resposta(200, &json!({"share": {"shareId": id}, "requestId": "r"}))
        } else {
            erro(409, "IDEMPOTENCY_CONFLICT", "outro desfecho")
        };
    }
    let entregue = e
        .envios
        .iter()
        .any(|x| x.registro["shareId"] == id.as_str() && x.entregue_em.is_some());
    if !entregue {
        return erro(404, "NOT_FOUND", "envio");
    }
    // O ack apaga o arquivo (e o envio sai da fila).
    e.envios.retain(|x| x.registro["shareId"] != id.as_str());
    e.acks.insert(id.clone(), ack);
    resposta(200, &json!({"share": {"shareId": id}, "requestId": "r"}))
}

impl GatewayFalso {
    pub fn iniciar() -> Self {
        let estado: Compartilhado = Arc::new(Mutex::new(Estado {
            // O prazo de reentrega do Gateway real é 5 min; nos testes, quase na hora.
            lease_ms: 30,
            ..Estado::default()
        }));
        let ouvinte = TcpListener::bind("127.0.0.1:0").unwrap();
        ouvinte.set_nonblocking(true).unwrap();
        let porta = ouvinte.local_addr().unwrap().port();
        let (parar, ouvir) = tokio::sync::oneshot::channel::<()>();
        let app = Router::new()
            .route("/v1/oauth/token", post(token))
            .route(
                "/v1/plugins/{p}/screens/{s}",
                put(por_tela).delete(apagar_tela),
            )
            .route("/v1/plugins/{p}/icons/{i}", put(por_icone))
            .route("/v1/plugins/{p}/actions/next", get(proxima))
            .route("/v1/plugins/{p}/actions/{a}/result", post(resultado))
            .route("/v1/plugins/{p}/alerts", post(alerta))
            .route("/v1/plugins/{p}/alerts/{a}/resolve", post(resolver))
            .route("/v1/plugins/{p}/shares/next", get(proximo_envio))
            .route("/v1/plugins/{p}/shares/{s}/file", get(arquivo_do_envio))
            .route("/v1/plugins/{p}/shares/{s}/ack", post(ack_do_envio))
            .with_state(Arc::clone(&estado));
        let fio = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::from_std(ouvinte).unwrap();
                axum::serve(l, app)
                    .with_graceful_shutdown(async {
                        let _ = ouvir.await;
                    })
                    .await
                    .unwrap();
            });
        });
        Self {
            url: format!("http://127.0.0.1:{porta}"),
            estado,
            parar: Some(parar),
            fio: Some(fio),
        }
    }

    pub fn estado(&self) -> MutexGuard<'_, Estado> {
        self.estado.lock().unwrap()
    }

    /// Põe uma ação (durável) na fila do plugin.
    pub fn enfileirar(&self, id: &str, tela: &str, acao: &str, params: &Value) {
        // 2026-12-01 12:00 em São Paulo.
        self.enfileirar_criada_em(id, tela, acao, params, "2026-12-01T15:00:00.000Z");
    }

    /// Como [`GatewayFalso::enfileirar`], com o `createdAt` da ação (o dia do envio da ordem).
    pub fn enfileirar_criada_em(
        &self,
        id: &str,
        tela: &str,
        acao: &str,
        params: &Value,
        criada_em: &str,
    ) {
        self.estado().pendentes.push_back(json!({
            "actionRequestId": id,
            "pluginId": "br.chico.seu-bolso-feliz",
            "screenId": tela,
            "actionId": acao,
            "params": params,
            "state": "pending",
            "durable": true,
            "clientRequestId": format!("c-{id}"),
            "createdAt": criada_em,
        }));
    }

    /// Põe um envio de arquivo na fila do plugin (`extras`: `ocrText`, `capturedAt`, `note`,
    /// `sharedAt`, `tags`). O `sha256` e o tamanho vêm dos bytes.
    pub fn enfileirar_envio(&self, id: &str, nome: &str, mime: &str, bytes: &[u8], extras: &Value) {
        use sha2::{Digest as _, Sha256};
        let sha: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut registro = json!({
            "shareId": id,
            "pluginId": "br.chico.seu-bolso-feliz",
            "targetId": "comprovante",
            "kind": "file",
            "file": {"name": nome, "mime": mime, "size": bytes.len(), "sha256": sha},
            "tags": [],
            "state": "pending",
            "createdAt": "2026-12-01T15:00:00.000Z",
            "deliveryCount": 0,
        });
        for (k, v) in extras.as_object().into_iter().flatten() {
            registro[k] = v.clone();
        }
        self.estado().envios.push(Envio {
            registro,
            bytes: bytes.to_vec(),
            entregue_em: None,
        });
    }

    /// Põe um envio de link (`kind: "url"`) na fila.
    pub fn enfileirar_envio_de_link(&self, id: &str, url: &str) {
        self.estado().envios.push(Envio {
            registro: json!({
                "shareId": id, "pluginId": "br.chico.seu-bolso-feliz", "targetId": "comprovante",
                "kind": "url", "url": url, "tags": [], "state": "pending",
                "createdAt": "2026-12-01T15:00:00.000Z", "deliveryCount": 0,
            }),
            bytes: Vec::new(),
            entregue_em: None,
        });
    }

    pub fn ack(&self, id: &str) -> Option<Value> {
        self.estado().acks.get(id).cloned()
    }

    pub fn downloads_de(&self, id: &str) -> usize {
        self.estado().downloads.get(id).copied().unwrap_or(0)
    }

    pub fn entregas(&self, id: &str) -> usize {
        self.estado().entregas.get(id).copied().unwrap_or(0)
    }

    /// O Gateway "reiniciou": todos os tokens deixam de valer.
    pub fn invalidar_tokens(&self) {
        self.estado().tokens.clear();
    }

    pub fn tela(&self, id: &str) -> Option<Value> {
        self.estado().telas.get(id).cloned()
    }

    pub fn resultado(&self, id: &str) -> Option<Value> {
        self.estado().resultados.get(id).cloned()
    }

    /// Os `screenId` das Telas do grupo `ciclos` que estão no Gateway, na ordem do carrossel.
    /// (Não chame dentro de `esperar`: ela já segura a trava. Lá use [`ciclos_em`].)
    pub fn ciclos_publicados(&self) -> Vec<String> {
        ciclos_em(&self.estado())
    }

    /// Quantas Telas `oc-*` estão no Gateway.
    pub fn detalhes_publicados(&self) -> usize {
        detalhes_em(&self.estado())
    }

    pub fn puts(&self) -> usize {
        self.estado().puts_de_tela.len()
    }

    /// Espera `condicao` por até `ms`.
    pub fn esperar(&self, ms: u64, condicao: impl Fn(&Estado) -> bool) -> bool {
        let limite = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < limite {
            if condicao(&self.estado()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        condicao(&self.estado())
    }
}

/// Os `screenId` do grupo `ciclos` em `e`, na ordem do carrossel (para usar dentro de `esperar`).
pub fn ciclos_em(e: &Estado) -> Vec<String> {
    let mut v: Vec<(i64, String)> = e
        .telas
        .iter()
        .filter(|(_, t)| t["group"]["id"] == "ciclos")
        .map(|(id, t)| (t["group"]["order"].as_i64().unwrap_or(0), id.clone()))
        .collect();
    v.sort();
    v.into_iter().map(|(_, id)| id).collect()
}

/// Quantas Telas `oc-*` há em `e`.
pub fn detalhes_em(e: &Estado) -> usize {
    e.telas.keys().filter(|id| id.starts_with("oc-")).count()
}

impl Drop for GatewayFalso {
    fn drop(&mut self) {
        if let Some(p) = self.parar.take() {
            let _ = p.send(());
        }
        if let Some(f) = self.fio.take() {
            let _ = f.join();
        }
    }
}
