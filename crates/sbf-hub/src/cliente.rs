//! O cliente M2M do Gateway do Chico Hub: HTTP síncrono, só conexões de saída.
//!
//! - Token `client_credentials` (`client_secret_basic`), renovado antes de vencer e no primeiro 401.
//!   Credencial recusada no endpoint do token é [`ErroDoGateway::CredencialRecusada`]: a ponte
//!   não tenta de novo.
//! - Nunca devolve, nem em erro, o corpo da resposta, o token ou o segredo.
//!
//! O Gateway 0.8 tem `DELETE /screens/{id}`: o cache de detalhes da ponte apaga o que sai dele.

use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Method;
use reqwest::blocking::Client;
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::manifesto::{ID_DO_ICONE, corpo_do_icone};

/// A credencial M2M do plugin (vem do Chaveiro).
#[derive(Clone)]
pub struct Credenciais {
    /// O `client_id`.
    pub client_id: String,
    /// O segredo; apagado da memória ao sair.
    pub client_secret: Zeroizing<String>,
}

impl Credenciais {
    /// Monta a credencial.
    #[must_use]
    pub fn novas(client_id: &str, client_secret: &str) -> Self {
        Self {
            client_id: client_id.to_owned(),
            client_secret: Zeroizing::new(client_secret.to_owned()),
        }
    }
}

impl std::fmt::Debug for Credenciais {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credenciais").finish_non_exhaustive()
    }
}

/// O que deu errado, sem o corpo da resposta.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ErroDoGateway {
    /// O endereço do Gateway não serve (precisa ser https, ou http só em 127.0.0.1).
    #[error("endereço do Gateway inválido")]
    BaseInvalida,
    /// O endpoint do token recusou o `client_id`/segredo.
    #[error("credencial recusada")]
    CredencialRecusada,
    /// 401 mesmo com token novo, ou 403.
    #[error("não autorizado")]
    NaoAutorizado,
    /// Sem rede, tempo esgotado ou conexão caída.
    #[error("sem conexão com o Gateway")]
    Rede,
    /// 429 ou 5xx.
    #[error("o Gateway respondeu {0}")]
    Servidor(u16),
    /// 409 `STALE_VERSION`: a versão tem de subir. Traz a versão que o Gateway já tem, se disse.
    #[error("versão velha")]
    VersaoVelha(Option<i64>),
    /// 409 `ALREADY_RESOLVED`.
    #[error("alerta já resolvido")]
    JaResolvido,
    /// 404.
    #[error("não encontrado")]
    NaoEncontrado,
    /// Outro 4xx.
    #[error("o Gateway recusou ({0})")]
    Recusado(u16),
    /// A resposta não tem o formato do contrato.
    #[error("resposta fora do contrato")]
    Resposta,
}

impl ErroDoGateway {
    /// Vale tentar de novo mais tarde (rede, 429, 5xx).
    #[must_use]
    pub fn transitorio(&self) -> bool {
        matches!(self, Self::Rede | Self::Servidor(_))
    }
}

/// Uma ação que o celular enviou (`actions/next`).
#[derive(Debug, Clone, PartialEq)]
pub struct AcaoRecebida {
    /// O `actionRequestId`: a chave de idempotência.
    pub id: String,
    /// A Tela de onde veio.
    pub tela: String,
    /// O `actionId`.
    pub acao: String,
    /// Os params (fixos mais os campos do formulário).
    pub params: Map<String, Value>,
    /// Ação durável (extensão c).
    pub duravel: bool,
    /// Quando o celular a criou (`createdAt`), em ms Unix; `None` se o Gateway não disse. A
    /// ordem usa o **dia** disto como o "hoje" dela, mesmo que o computador a atenda depois.
    pub criada_em_ms: Option<i64>,
}

/// O maior corpo JSON que o cliente aceita do Gateway.
const LIMITE_DO_JSON: usize = 4 * 1024 * 1024;

/// O maior arquivo de um envio (8 MiB, `MAX_SHARE_FILE_BYTES` do contrato).
pub const MAXIMO_DO_ARQUIVO: usize = 8 * 1024 * 1024;

/// O arquivo de um envio, como o Gateway o descreve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArquivoDoEnvio {
    /// O nome original (sem pastas).
    pub nome: String,
    /// O tipo (`image/jpeg`, `image/png`, `image/webp` ou `application/pdf` no contrato).
    pub mime: String,
    /// Bytes.
    pub tamanho: u64,
    /// SHA-256 em hexadecimal minúsculo.
    pub sha256: String,
}

/// Um envio do celular (`shares/next`). Nunca mostra a nota nem o texto do OCR, nem em `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvioRecebido {
    /// O `shareId`: a chave de idempotência.
    pub id: String,
    /// O arquivo; `None` quando o envio é um link (`kind: "url"`).
    pub arquivo: Option<ArquivoDoEnvio>,
    /// O texto que o OCR do aparelho leu (até 20 000 caracteres).
    pub texto_do_ocr: Option<String>,
    /// Quando a foto foi tirada (EXIF), ISO com deslocamento.
    pub capturado_em: Option<String>,
    /// A nota do usuário (até 2000 caracteres).
    pub nota: Option<String>,
    /// Quando o usuário mandou (`sharedAt`), ISO.
    pub enviado_em: Option<String>,
}

impl std::fmt::Debug for EnvioRecebido {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvioRecebido")
            .field(
                "arquivo",
                &self.arquivo.as_ref().map(|a| (&a.mime, a.tamanho)),
            )
            .finish_non_exhaustive()
    }
}

fn id_de_envio_valido(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Um token e quando deixa de valer.
#[derive(Debug)]
struct Token {
    valor: Zeroizing<String>,
    vence: Instant,
}

/// O cliente do Gateway para um plugin.
#[derive(Debug)]
pub struct ClienteHub {
    http: Client,
    base: String,
    plugin: String,
    credenciais: Credenciais,
    token: Option<Token>,
    /// O tempo de HTTP além da espera do long-poll.
    folga: Duration,
}

fn codificar(texto: &str) -> String {
    let mut s = String::new();
    for b in texto.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            s.push(char::from(b));
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn numero_da_mensagem(texto: &str) -> Option<i64> {
    let digitos: String = texto
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digitos.parse().ok()
}

fn base_valida(base: &str) -> bool {
    let sem_barra = base.trim_end_matches('/');
    if sem_barra.contains('@') {
        return false;
    }
    sem_barra.starts_with("https://")
        || sem_barra.starts_with("http://127.0.0.1")
        || sem_barra.starts_with("http://localhost")
}

impl ClienteHub {
    /// Prepara o cliente. Nada vai à rede até o primeiro pedido.
    ///
    /// # Errors
    /// [`ErroDoGateway::BaseInvalida`] se o endereço não é https (ou http local de teste).
    pub fn novo(
        base: &str,
        plugin: &str,
        credenciais: Credenciais,
        folga: Duration,
    ) -> Result<Self, ErroDoGateway> {
        if !base_valida(base) || plugin.is_empty() || plugin.contains(['/', '?', '#', ' ']) {
            return Err(ErroDoGateway::BaseInvalida);
        }
        let http = Client::builder()
            .user_agent("sbf-hub")
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| ErroDoGateway::Rede)?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            plugin: plugin.to_owned(),
            credenciais,
            token: None,
            folga,
        })
    }

    /// Esquece o token (o próximo pedido pede outro).
    pub fn esquecer_token(&mut self) {
        self.token = None;
    }

    fn pedir_token(&mut self) -> Result<(), ErroDoGateway> {
        let basico = STANDARD.encode(format!(
            "{}:{}",
            codificar(&self.credenciais.client_id),
            codificar(&self.credenciais.client_secret)
        ));
        let resposta = self
            .http
            .post(format!("{}/v1/oauth/token", self.base))
            .header("authorization", format!("Basic {basico}"))
            .form(&[("grant_type", "client_credentials")])
            .timeout(self.folga)
            .send()
            .map_err(|_| ErroDoGateway::Rede)?;
        let status = resposta.status().as_u16();
        match status {
            200 => {}
            400 | 401 | 403 => return Err(ErroDoGateway::CredencialRecusada),
            s if s == 429 || s >= 500 => return Err(ErroDoGateway::Servidor(s)),
            s => return Err(ErroDoGateway::Recusado(s)),
        }
        let corpo: Value = resposta.json().map_err(|_| ErroDoGateway::Resposta)?;
        let valor = corpo["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or(ErroDoGateway::Resposta)?;
        let segundos = corpo["expires_in"].as_u64().unwrap_or(300).max(1);
        // Renova antes de vencer: 20% de folga, no máximo 30 s.
        let margem = (segundos / 5).clamp(0, 30);
        self.token = Some(Token {
            valor: Zeroizing::new(valor.to_owned()),
            vence: Instant::now() + Duration::from_secs(segundos - margem),
        });
        Ok(())
    }

    fn token_valido(&mut self) -> Result<String, ErroDoGateway> {
        if self
            .token
            .as_ref()
            .is_none_or(|t| Instant::now() >= t.vence)
        {
            self.pedir_token()?;
        }
        self.token
            .as_ref()
            .map(|t| t.valor.to_string())
            .ok_or(ErroDoGateway::Resposta)
    }

    /// Um pedido autenticado, sem interpretar o corpo: `(status, corpo, Content-Type)`. Renova o
    /// token no primeiro 401. Só devolve `Ok` para 2xx; o resto vira [`ErroDoGateway`].
    fn executar(
        &mut self,
        metodo: Method,
        caminho: &str,
        corpo: Option<&Value>,
        chave: Option<&str>,
        espera: Duration,
        limite_do_corpo: usize,
    ) -> Result<(u16, Vec<u8>, Option<String>), ErroDoGateway> {
        let mut renovou = false;
        loop {
            let token = self.token_valido()?;
            let mut pedido = self
                .http
                .request(metodo.clone(), format!("{}{caminho}", self.base))
                .bearer_auth(&token)
                .header("accept", "application/json, */*")
                .timeout(espera + self.folga);
            if let Some(c) = chave {
                pedido = pedido.header("idempotency-key", c);
            }
            if let Some(c) = corpo {
                pedido = pedido.json(c);
            }
            let resposta = pedido.send().map_err(|_| ErroDoGateway::Rede)?;
            let status = resposta.status().as_u16();
            if status == 401 {
                self.token = None;
                if renovou {
                    return Err(ErroDoGateway::NaoAutorizado);
                }
                renovou = true;
                continue;
            }
            if status == 204 {
                return Ok((204, Vec::new(), None));
            }
            let tipo = resposta
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            // Um corpo que passa do limite é lixo ou ataque: nem chega a ser lido inteiro.
            if resposta
                .content_length()
                .is_some_and(|n| n > limite_do_corpo as u64)
            {
                return Err(ErroDoGateway::Resposta);
            }
            let bytes = resposta.bytes().map_err(|_| ErroDoGateway::Rede)?.to_vec();
            if bytes.len() > limite_do_corpo {
                return Err(ErroDoGateway::Resposta);
            }
            let json = || serde_json::from_slice::<Value>(&bytes).ok();
            return match status {
                200..=299 => Ok((status, bytes, tipo)),
                403 => Err(ErroDoGateway::NaoAutorizado),
                404 => Err(ErroDoGateway::NaoEncontrado),
                409 => {
                    let json = json();
                    let codigo = json
                        .as_ref()
                        .and_then(|j| j["code"].as_str())
                        .unwrap_or_default();
                    match codigo {
                        "STALE_VERSION" => Err(ErroDoGateway::VersaoVelha(
                            json.as_ref()
                                .and_then(|j| j["message"].as_str())
                                .and_then(numero_da_mensagem),
                        )),
                        "ALREADY_RESOLVED" => Err(ErroDoGateway::JaResolvido),
                        _ => Err(ErroDoGateway::Recusado(409)),
                    }
                }
                429 | 500..=599 => Err(ErroDoGateway::Servidor(status)),
                outro => Err(ErroDoGateway::Recusado(outro)),
            };
        }
    }

    /// Um pedido autenticado. Devolve `(status, corpo)`; o corpo é `None` no 204.
    fn enviar(
        &mut self,
        metodo: Method,
        caminho: &str,
        corpo: Option<&Value>,
        chave: Option<&str>,
        espera: Duration,
    ) -> Result<(u16, Option<Value>), ErroDoGateway> {
        let (status, bytes, _) =
            self.executar(metodo, caminho, corpo, chave, espera, LIMITE_DO_JSON)?;
        Ok((status, serde_json::from_slice(&bytes).ok()))
    }

    fn caminho(&self, resto: &str) -> String {
        format!("/v1/plugins/{}/{resto}", self.plugin)
    }

    /// `PUT /screens/{screenId}`.
    ///
    /// # Errors
    /// [`ErroDoGateway`]; `VersaoVelha` quando o Gateway tem versão igual ou maior.
    pub fn publicar_tela(&mut self, tela: &Value) -> Result<(), ErroDoGateway> {
        let id = tela["screenId"].as_str().ok_or(ErroDoGateway::Resposta)?;
        let caminho = self.caminho(&format!("screens/{id}"));
        self.enviar(Method::PUT, &caminho, Some(tela), None, Duration::ZERO)
            .map(|_| ())
    }

    /// `DELETE /screens/{screenId}`: apaga uma Tela do próprio plugin (204). Uma Tela que já não
    /// existe é [`ErroDoGateway::NaoEncontrado`]: quem chama costuma ignorar.
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn apagar_tela(&mut self, tela_id: &str) -> Result<(), ErroDoGateway> {
        if tela_id.is_empty() || tela_id.contains(['/', '?', '#']) {
            return Err(ErroDoGateway::Resposta);
        }
        let caminho = self.caminho(&format!("screens/{tela_id}"));
        self.enviar(Method::DELETE, &caminho, None, None, Duration::ZERO)
            .map(|_| ())
    }

    /// `PUT /icons/bolso` com o SVG da marca.
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn publicar_icone(&mut self, versao: i64) -> Result<(), ErroDoGateway> {
        let caminho = self.caminho(&format!("icons/{ID_DO_ICONE}"));
        self.enviar(
            Method::PUT,
            &caminho,
            Some(&corpo_do_icone(versao)),
            None,
            Duration::ZERO,
        )
        .map(|_| ())
    }

    /// `GET /actions/next?waitMs=`: a próxima ação ou `None` (204: chamar de novo).
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn proxima_acao(&mut self, espera_ms: u64) -> Result<Option<AcaoRecebida>, ErroDoGateway> {
        let caminho = self.caminho(&format!("actions/next?waitMs={}", espera_ms.min(30_000)));
        let (_, corpo) = self.enviar(
            Method::GET,
            &caminho,
            None,
            None,
            Duration::from_millis(espera_ms.min(30_000)),
        )?;
        let Some(corpo) = corpo else {
            return Ok(None);
        };
        let a = corpo.get("action").ok_or(ErroDoGateway::Resposta)?;
        let texto = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned);
        Ok(Some(AcaoRecebida {
            id: texto("actionRequestId")
                .or_else(|| texto("id"))
                .ok_or(ErroDoGateway::Resposta)?,
            tela: texto("screenId").unwrap_or_default(),
            acao: texto("actionId").ok_or(ErroDoGateway::Resposta)?,
            params: a
                .get("params")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            duravel: a.get("durable").and_then(Value::as_bool).unwrap_or(false),
            criada_em_ms: texto("createdAt")
                .and_then(|t| crate::formato::instante_de_iso(&t))
                .map(|s| s.saturating_mul(1000)),
        }))
    }

    /// `POST /actions/{id}/result`.
    ///
    /// # Errors
    /// [`ErroDoGateway`]; 409 `ACTION_EXPIRED` aparece como `Recusado(409)`.
    pub fn responder(&mut self, id: &str, ok: bool, mensagem: &str) -> Result<(), ErroDoGateway> {
        if id.is_empty() || id.contains(['/', '?', '#']) {
            return Err(ErroDoGateway::Resposta);
        }
        let caminho = self.caminho(&format!("actions/{id}/result"));
        let corpo = json!({"ok": ok, "message": crate::formato::cortar(mensagem, 200)});
        self.enviar(Method::POST, &caminho, Some(&corpo), None, Duration::ZERO)
            .map(|_| ())
    }

    /// `POST /alerts`. Devolve o `alertId` do Gateway (novo ou já existente: o `eventId` é a chave).
    ///
    /// # Errors
    /// [`ErroDoGateway::JaResolvido`] se o alerta do mesmo `eventId` já foi resolvido.
    pub fn publicar_alerta(&mut self, evento: &Value) -> Result<String, ErroDoGateway> {
        let chave = evento["eventId"].as_str().ok_or(ErroDoGateway::Resposta)?;
        let caminho = self.caminho("alerts");
        let (_, corpo) = self.enviar(
            Method::POST,
            &caminho,
            Some(evento),
            Some(chave),
            Duration::ZERO,
        )?;
        corpo
            .as_ref()
            .and_then(|c| c["alertId"].as_str())
            .map(str::to_owned)
            .ok_or(ErroDoGateway::Resposta)
    }

    /// `POST /alerts/{alertId}/resolve`.
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn resolver_alerta(&mut self, alert_id: &str) -> Result<(), ErroDoGateway> {
        if alert_id.is_empty() || alert_id.contains(['/', '?', '#']) {
            return Err(ErroDoGateway::Resposta);
        }
        let caminho = self.caminho(&format!("alerts/{alert_id}/resolve"));
        self.enviar(
            Method::POST,
            &caminho,
            Some(&json!({})),
            Some(&format!("resolve:{alert_id}")),
            Duration::ZERO,
        )
        .map(|_| ())
    }

    /// `GET /shares/next?waitMs=`: o próximo envio ou `None` (204: chamar de novo). A entrega é
    /// "ao menos uma vez": um envio sem `ack` volta depois de 5 minutos.
    ///
    /// # Errors
    /// [`ErroDoGateway`]; 403 (a credencial não tem `shares.consume`) é `NaoAutorizado`.
    pub fn proximo_envio(
        &mut self,
        espera_ms: u64,
    ) -> Result<Option<EnvioRecebido>, ErroDoGateway> {
        let caminho = self.caminho(&format!("shares/next?waitMs={}", espera_ms.min(30_000)));
        let (_, corpo) = self.enviar(
            Method::GET,
            &caminho,
            None,
            None,
            Duration::from_millis(espera_ms.min(30_000)),
        )?;
        let Some(corpo) = corpo else {
            return Ok(None);
        };
        let e = corpo.get("share").ok_or(ErroDoGateway::Resposta)?;
        let texto = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_owned);
        let id = texto("shareId").ok_or(ErroDoGateway::Resposta)?;
        if !id_de_envio_valido(&id) {
            return Err(ErroDoGateway::Resposta);
        }
        let arquivo = match e.get("kind").and_then(Value::as_str) {
            Some("file") => {
                let a = e.get("file").ok_or(ErroDoGateway::Resposta)?;
                let t = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned);
                Some(ArquivoDoEnvio {
                    nome: t("name").ok_or(ErroDoGateway::Resposta)?,
                    mime: t("mime").ok_or(ErroDoGateway::Resposta)?,
                    tamanho: a
                        .get("size")
                        .and_then(Value::as_u64)
                        .ok_or(ErroDoGateway::Resposta)?,
                    sha256: t("sha256").ok_or(ErroDoGateway::Resposta)?,
                })
            }
            Some("url") => None,
            _ => return Err(ErroDoGateway::Resposta),
        };
        Ok(Some(EnvioRecebido {
            id,
            arquivo,
            texto_do_ocr: texto("ocrText"),
            capturado_em: texto("capturedAt"),
            nota: texto("note"),
            enviado_em: texto("sharedAt"),
        }))
    }

    /// `GET /shares/{id}/file`: os bytes crus do envio. Baixe ANTES de confirmar: o `ack` apaga o
    /// arquivo no Gateway. Quem chama confere tamanho e `sha256`.
    ///
    /// # Errors
    /// [`ErroDoGateway`]; `NaoEncontrado` se o arquivo não está mais lá.
    pub fn baixar_arquivo(&mut self, id: &str) -> Result<Vec<u8>, ErroDoGateway> {
        if !id_de_envio_valido(id) {
            return Err(ErroDoGateway::Resposta);
        }
        let caminho = self.caminho(&format!("shares/{id}/file"));
        let (_, bytes, _) = self.executar(
            Method::GET,
            &caminho,
            None,
            None,
            Duration::from_secs(30),
            MAXIMO_DO_ARQUIVO,
        )?;
        Ok(bytes)
    }

    /// `POST /shares/{id}/ack` com `confirmed`: o SBF guardou o envio. O Gateway apaga o arquivo.
    /// Repetir é inofensivo (o mesmo desfecho devolve o mesmo envio).
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn confirmar_envio(&mut self, id: &str) -> Result<(), ErroDoGateway> {
        self.ack(id, &json!({"outcome": "confirmed"}))
    }

    /// `POST /shares/{id}/ack` com `rejected` e o motivo (curto, o usuário o lê no celular).
    ///
    /// # Errors
    /// [`ErroDoGateway`].
    pub fn rejeitar_envio(&mut self, id: &str, motivo: &str) -> Result<(), ErroDoGateway> {
        let motivo = crate::formato::cortar(motivo.trim(), 200);
        let motivo = if motivo.is_empty() {
            "recusado".to_owned()
        } else {
            motivo
        };
        self.ack(id, &json!({"outcome": "rejected", "message": motivo}))
    }

    fn ack(&mut self, id: &str, corpo: &Value) -> Result<(), ErroDoGateway> {
        if !id_de_envio_valido(id) {
            return Err(ErroDoGateway::Resposta);
        }
        let caminho = self.caminho(&format!("shares/{id}/ack"));
        self.enviar(
            Method::POST,
            &caminho,
            Some(corpo),
            Some(&format!("share:{id}")),
            Duration::ZERO,
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_aceita_https_ou_http_local() {
        let c = || Credenciais::novas("id", "segredo");
        let f = Duration::from_secs(1);
        assert!(ClienteHub::novo("https://hub.exemplo.test", "br.x.y", c(), f).is_ok());
        assert!(ClienteHub::novo("http://127.0.0.1:8080", "br.x.y", c(), f).is_ok());
        assert_eq!(
            ClienteHub::novo("http://hub.exemplo.test", "br.x.y", c(), f).unwrap_err(),
            ErroDoGateway::BaseInvalida
        );
        assert!(ClienteHub::novo("https://u:p@hub.exemplo.test", "br.x.y", c(), f).is_err());
        assert!(ClienteHub::novo("https://hub.exemplo.test", "br/x", c(), f).is_err());
    }

    #[test]
    fn credencial_vai_percent_encoded_e_a_versao_sai_da_mensagem() {
        assert_eq!(codificar("a b:c/é"), "a%20b%3Ac%2F%C3%A9");
        assert_eq!(
            numero_da_mensagem("Version must be greater than 1796139000123."),
            Some(1_796_139_000_123)
        );
        assert_eq!(numero_da_mensagem("sem número"), None);
    }

    #[test]
    fn o_debug_da_credencial_nao_mostra_o_segredo() {
        let c = Credenciais::novas("meu-id", "segredo-secreto");
        let t = format!("{c:?}");
        assert!(!t.contains("segredo-secreto") && !t.contains("meu-id"));
    }
}
